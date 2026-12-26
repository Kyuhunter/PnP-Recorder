//! Discord's end-to-end encryption (DAVE): which group key applies when.
//!
//! The cryptography is the davey crate's. This keeps track of the transitions
//! that happen whenever someone joins or leaves, following discord.js, which
//! uses the same crate.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use davey::{DaveSession, MediaType, ProposalsOperationType};
use serde_json::{Value, json};

pub const SILENCE: [u8; 3] = [0xF8, 0xFF, 0xFE];

const TRANSITION_EXPIRY: u32 = 10;
const DOWNGRADE_EXPIRY: u32 = 24;
/// Undecodable packets in a row from one person before we ask for new keys.
const TOLERANCE: u32 = 36;
/// If someone stays undecodable this long, only rejoining the call helps.
const GIVE_UP: Duration = Duration::from_secs(5);

/// Something to send to the voice server.
#[derive(Debug)]
pub enum Outgoing {
    Json(Value),
    Binary(u8, Vec<u8>),
}

pub enum Decrypted {
    Packet(Vec<u8>),
    Failed(String),
    /// Failed for so long that the call should be rejoined.
    Hopeless(String),
}

pub struct Dave {
    user: u64,
    channel: u64,
    version: u16,
    session: Option<DaveSession>,
    pending: HashMap<u16, u16>, // transition id -> protocol version
    last_transition: u16,
    downgraded: bool,
    reinitializing: bool,
    failing: HashMap<u64, (u32, Instant)>, // per person: failures in a row, since when
}

fn ready(transition: u16) -> Outgoing {
    Outgoing::Json(json!({"op": 23, "d": {"transition_id": transition}}))
}

fn split_id(payload: &[u8]) -> Result<(u16, &[u8]), String> {
    let (id, rest) = payload.split_first_chunk::<2>().ok_or("message too short")?;
    Ok((u16::from_be_bytes(*id), rest))
}

impl Dave {
    pub fn new(version: u16, user: u64, channel: u64) -> (Self, Vec<Outgoing>, Result<(), String>) {
        let mut dave = Self { user, channel, version, session: None, pending: HashMap::new(),
            last_transition: 0, downgraded: false, reinitializing: false, failing: HashMap::new() };
        let mut out = Vec::new();
        let result = dave.reinit(&mut out);
        (dave, out, result)
    }

    fn reinit(&mut self, out: &mut Vec<Outgoing>) -> Result<(), String> {
        let Some(version) = NonZeroU16::new(self.version) else {
            if let Some(session) = &mut self.session {
                session.reset().map_err(|e| e.to_string())?;
                session.set_passthrough_mode(true, Some(TRANSITION_EXPIRY));
            }
            return Ok(());
        };
        let session = match &mut self.session {
            Some(session) => {
                session.reinit(version, self.user, self.channel, None).map_err(|e| e.to_string())?;
                session
            }
            none => none.insert(DaveSession::new(version, self.user, self.channel, None)
                .map_err(|e| e.to_string())?),
        };
        out.push(Outgoing::Binary(26, session.create_key_package().map_err(|e| e.to_string())?));
        Ok(())
    }

    /// Our keys are no good: tell the server and start over with new ones.
    fn recover(&mut self, transition: u16, out: &mut Vec<Outgoing>) -> Result<(), String> {
        if self.reinitializing {
            return Ok(());
        }
        self.reinitializing = true;
        out.push(Outgoing::Json(json!({"op": 31, "d": {"transition_id": transition}})));
        self.reinit(out)
    }

    pub fn on_json(&mut self, op: u64, data: &Value, out: &mut Vec<Outgoing>) -> Result<(), String> {
        let transition = data["transition_id"].as_u64().unwrap_or(0) as u16;
        let version = data["protocol_version"].as_u64().unwrap_or(0) as u16;
        match op {
            21 => {
                self.pending.insert(transition, version);
                if let Some(session) = &mut self.session {
                    session.prepare_transition(transition, version).map_err(|e| e.to_string())?;
                }
                if transition == 0 {
                    self.execute(0)?;
                } else {
                    if version == 0 && let Some(session) = &mut self.session {
                        session.set_passthrough_mode(true, Some(DOWNGRADE_EXPIRY));
                    }
                    out.push(ready(transition));
                }
            }
            22 => self.execute(transition)?,
            24 if data["epoch"].as_u64() == Some(1) => {
                self.version = version;
                self.reinit(out)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn execute(&mut self, transition: u16) -> Result<(), String> {
        let Some(version) = self.pending.remove(&transition) else { return Ok(()) };
        if transition > 0 && let Some(session) = &mut self.session {
            session.execute_transition(transition).map_err(|e| e.to_string())?;
        }
        let old = std::mem::replace(&mut self.version, version);
        if old != version && version == 0 {
            self.downgraded = true;
        } else if transition > 0 && self.downgraded {
            self.downgraded = false;
            if let Some(session) = &mut self.session {
                session.set_passthrough_mode(true, Some(TRANSITION_EXPIRY));
            }
        }
        self.reinitializing = false;
        self.last_transition = transition;
        Ok(())
    }

    pub fn on_binary(&mut self, op: u8, payload: &[u8], connected: &HashSet<u64>,
        out: &mut Vec<Outgoing>) -> Result<(), String> {
        let session = self.session.as_mut().ok_or("no encryption session")?;
        // Nobody else may get into the group. We are in it, but the server doesn't mention us.
        let connected: Vec<u64> = connected.iter().copied().chain([self.user]).collect();
        match op {
            25 => session.set_external_sender(payload).map_err(|e| e.to_string())?,
            27 => {
                let (kind, proposals) = payload.split_first().ok_or("message too short")?;
                let kind = if *kind == 0 { ProposalsOperationType::APPEND } else { ProposalsOperationType::REVOKE };
                let commit = session.process_proposals(kind, proposals, Some(&connected))
                    .map_err(|e| e.to_string())?;
                if let Some(commit) = commit {
                    let payload = [commit.commit, commit.welcome.unwrap_or_default()].concat();
                    out.push(Outgoing::Binary(28, payload));
                }
            }
            29 | 30 => {
                let (transition, message) = split_id(payload)?;
                let result = if op == 29 {
                    session.process_commit(message).map_err(|e| e.to_string())
                } else {
                    session.process_welcome(message, Some(&connected)).map(|()| true).map_err(|e| e.to_string())
                };
                // New keys work from here on, and the old ones for a little longer.
                let result = result.and_then(|changed| {
                    if changed {
                        session.prepare_transition(transition, self.version).map_err(|e| e.to_string())?;
                    }
                    Ok(changed)
                });
                match result {
                    Ok(true) => {}
                    Ok(false) => return Ok(()), // about a group that we are not in
                    Err(error) => {
                        self.recover(transition, out)?;
                        return Err(format!("{error}; asked for new keys"));
                    }
                }
                if transition == 0 {
                    self.reinitializing = false;
                    self.last_transition = 0;
                } else {
                    self.pending.insert(transition, self.version);
                    out.push(ready(transition));
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn forget(&mut self, user: u64) {
        self.failing.remove(&user);
    }

    pub fn decrypt(&mut self, user: u64, packet: Vec<u8>, out: &mut Vec<Outgoing>) -> Decrypted {
        let Some(session) = self.session.as_mut()
            .filter(|s| s.is_ready() && (self.version != 0 || s.can_passthrough(user)))
            .filter(|_| packet != SILENCE) else { return Decrypted::Packet(packet) };
        let reason = match session.decrypt(user, MediaType::AUDIO, &packet) {
            Ok(packet) => {
                self.failing.remove(&user);
                return Decrypted::Packet(packet);
            }
            Err(error) => error.to_string(),
        };
        // Counted per person: others decoding fine doesn't help this one.
        let (count, since) = self.failing.entry(user).or_insert((0, Instant::now()));
        *count += 1;
        if since.elapsed() > GIVE_UP && *count > TOLERANCE {
            self.failing.clear();
            return Decrypted::Hopeless(reason);
        }
        if *count == TOLERANCE + 1 && self.pending.is_empty() && self.last_transition > 0 {
            let _ = self.recover(self.last_transition, out);
        }
        Decrypted::Failed(reason)
    }
}
