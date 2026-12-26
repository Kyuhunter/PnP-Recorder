//! The main Discord connection: servers, channels, and who is in which call.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::socket::{Received, Socket};

pub const TOKEN_REJECTED: &str = "Discord rejected the bot's token";
const INTENTS: u64 = 1 | 1 << 7; // servers, and voice states

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Join { guild: u64, channel: u64 },
    Leave { guild: u64 },
}

#[derive(Debug)]
pub enum GatewayEvent {
    Ready { user: u64, application: u64, guilds: usize },
    /// A dispatched event: its name and data.
    Dispatch(String, Value),
    Log(String),
    Fatal(String),
}

const INTERESTING: [&str; 7] = ["GUILD_CREATE", "VOICE_STATE_UPDATE", "VOICE_SERVER_UPDATE", "CHANNEL_CREATE",
    "CHANNEL_UPDATE", "CHANNEL_DELETE", "INTERACTION_CREATE"];

pub fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

/// Runs until the command channel closes or something can't be recovered.
pub fn run(url: &str, token: &str, commands: &Receiver<Command>, report: &dyn Fn(GatewayEvent)) {
    let query = "/?v=10&encoding=json";
    let mut session: Option<(String, String)> = None; // id and address, for resuming
    let mut sequence: Option<u64> = None;
    let mut call: Option<Command> = None;
    let mut failures = 0u32;
    loop {
        let address = session.as_ref().map_or(url, |(_, address)| address);
        let mut socket = match Socket::connect(&format!("{address}{query}")) {
            Ok(socket) => socket,
            Err(error) => {
                failures += 1;
                if failures == 1 {
                    report(GatewayEvent::Log(format!("can't reach Discord: {error}")));
                }
                if failures > 20 {
                    return report(GatewayEvent::Fatal(format!("Can't reach Discord: {error}")));
                }
                if matches!(commands.try_recv(), Err(TryRecvError::Disconnected)) {
                    return;
                }
                thread::sleep(Duration::from_secs(u64::from(failures.min(10))));
                continue;
            }
        };
        let send_join = |socket: &mut Socket, command: Command| {
            let (guild, channel) = match command {
                Command::Join { guild, channel } => (guild, Some(channel.to_string())),
                Command::Leave { guild } => (guild, None),
            };
            socket.send(&json!({"op": 4, "d": {"guild_id": guild.to_string(), "channel_id": channel,
                "self_mute": true, "self_deaf": false}}));
        };
        let mut heartbeat = Duration::from_secs(40);
        let mut last_heartbeat = Instant::now();
        let mut answered = true;
        let (code, reason) = loop {
            match commands.try_recv() {
                Ok(command) => {
                    call = matches!(command, Command::Join { .. }).then_some(command);
                    send_join(&mut socket, command);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return socket.close(),
            }
            if last_heartbeat.elapsed() >= heartbeat {
                if !answered {
                    break (1006, "no answer to heartbeat".to_owned());
                }
                answered = false;
                last_heartbeat = Instant::now();
                socket.send(&json!({"op": 1, "d": sequence}));
            }
            let text = match socket.receive() {
                Received::Text(text) => text,
                Received::Closed(code, reason) => break (code, reason),
                _ => continue,
            };
            let Ok(mut message) = serde_json::from_str::<Value>(&text) else { continue };
            drop(text); // server descriptions can be large
            sequence = message["s"].as_u64().or(sequence);
            match message["op"].as_u64() {
                Some(10) => {
                    heartbeat = Duration::from_millis(message["d"]["heartbeat_interval"].as_u64().unwrap_or(40_000));
                    socket.send(&match &session {
                        Some((session, _)) => json!({"op": 6,
                            "d": {"token": token, "session_id": session, "seq": sequence}}),
                        None => json!({"op": 2, "d": {"token": token, "intents": INTENTS,
                            "properties": {"os": "linux", "browser": "pnp-bot", "device": "pnp-bot"}}}),
                    });
                }
                Some(11) => answered = true,
                Some(1) => socket.send(&json!({"op": 1, "d": sequence})),
                Some(7) => break (1012, "reconnect requested".to_owned()),
                Some(9) => {
                    if message["d"] != true {
                        session = None;
                        sequence = None;
                    }
                    thread::sleep(Duration::from_secs(2));
                    break (1012, "session expired".to_owned());
                }
                Some(0) => {
                    failures = 0;
                    let data = message["d"].take();
                    let kind = message["t"].as_str().unwrap_or_default();
                    if kind == "READY" {
                        let resume = data["resume_gateway_url"].as_str().unwrap_or(url);
                        session = Some((data["session_id"].as_str().unwrap_or_default().into(), resume.into()));
                        report(GatewayEvent::Ready {
                            user: id(&data["user"]["id"]).unwrap_or(0),
                            application: id(&data["application"]["id"]).unwrap_or(0),
                            guilds: data["guilds"].as_array().map_or(0, Vec::len),
                        });
                        if let Some(call) = call { // a new session isn't in any call yet
                            send_join(&mut socket, call);
                        }
                    } else if INTERESTING.contains(&kind) {
                        report(GatewayEvent::Dispatch(kind.to_owned(), data));
                    }
                }
                _ => {}
            }
        };
        match code {
            4004 => return report(GatewayEvent::Fatal(TOKEN_REJECTED.into())),
            4010..=4014 => return report(GatewayEvent::Fatal(format!("Discord refused the bot: {reason}"))),
            4007 | 4009 => session = None,
            _ => {}
        }
        failures += 1;
        if failures > 1 {
            report(GatewayEvent::Log(format!("Discord connection interrupted ({code} {reason}), reconnecting")));
        }
        thread::sleep(Duration::from_secs(u64::from(failures.min(10)) - 1));
    }
}
