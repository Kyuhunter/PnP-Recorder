//! One connection to a Discord voice server, receiving everyone's audio.

use std::collections::{HashMap, HashSet};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use serde_json::{Value, json};

use crate::dave::{Dave, Decrypted, Outgoing};
use crate::socket::{Received, Socket};

const OPUS: u8 = 120;
const KEEP_ALIVE: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// Audio can arrive before we're told whose it is. Hold up to this many packets.
const MAX_UNCLAIMED: usize = 300;

#[derive(Clone, Debug)]
pub struct VoiceServer {
    pub url: String,
    pub guild: u64,
    pub channel: u64,
    pub user: u64,
    pub session: String,
    pub token: String,
}

/// One packet of someone's audio.
#[derive(Clone, Debug)]
pub struct Packet {
    /// Changes when the person rejoins.
    pub stream: u32,
    pub sequence: u16,
    /// In samples, by the sender's clock.
    pub timestamp: u32,
    pub at: Instant,
    /// Opus data, empty for filler that only tests the connection, or why it couldn't be decrypted.
    pub data: Result<Vec<u8>, String>,
}

#[derive(Debug)]
pub enum VoiceEvent {
    Ready,
    Audio(u64, Packet),
    /// Someone has stayed undecryptable; joining the call again may help.
    Undecryptable,
    Log(String),
    /// The connection is over and the call must be joined again.
    Lost(String),
}

enum Cipher {
    Aes(Box<Aes256Gcm>),
    XChaCha(XChaCha20Poly1305),
}

impl Cipher {
    fn new(mode: &str, key: &[u8]) -> Option<Self> {
        match mode {
            "aead_aes256_gcm_rtpsize" => Aes256Gcm::new_from_slice(key).ok().map(|c| Self::Aes(Box::new(c))),
            "aead_xchacha20_poly1305_rtpsize" => XChaCha20Poly1305::new_from_slice(key).ok().map(Self::XChaCha),
            _ => None,
        }
    }

    /// Decrypt one RTP packet down to its payload.
    fn open(&self, rtp: &[u8]) -> Option<Vec<u8>> {
        let extended = rtp[0] & 0x10 != 0;
        let fixed = 12 + 4 * usize::from(rtp[0] & 0x0F);
        let header = fixed + if extended { 4 } else { 0 };
        let end = rtp.len().checked_sub(4)?;
        let payload = Payload { msg: rtp.get(header..end)?, aad: &rtp[..header] };
        let mut nonce = [0; 24];
        nonce[..4].copy_from_slice(&rtp[end..]);
        let mut data = match self {
            Self::Aes(cipher) => cipher.decrypt(nonce[..12].into(), payload),
            Self::XChaCha(cipher) => cipher.decrypt(nonce[..].into(), payload),
        }.ok()?;
        if rtp[0] & 0x20 != 0 {
            let padding = usize::from(*data.last()?);
            data.truncate(data.len().checked_sub(padding)?);
        }
        if extended {
            let words = u16::from_be_bytes([rtp[fixed + 2], rtp[fixed + 3]]);
            let extension = 4 * usize::from(words);
            if extension > data.len() {
                return None;
            }
            data.drain(..extension);
        }
        Some(data)
    }
}

#[derive(Default)]
struct State {
    speakers: HashMap<u32, u64>, // ssrc -> user
    unclaimed: HashMap<u32, Vec<Packet>>,
    connected: HashSet<u64>,
    dave: Option<Dave>,
    outgoing: Vec<Outgoing>,
}

type Report = Arc<dyn Fn(VoiceEvent) + Send + Sync>;

impl State {
    fn audio(&mut self, user: u64, mut packet: Packet, report: &Report) {
        packet.data = packet.data.and_then(|data| {
            if data.is_empty() { // never encrypted, so it says nothing about our keys
                return Ok(data);
            }
            let size = data.len();
            let data = match &mut self.dave {
                None => data,
                Some(dave) => match dave.decrypt(user, data, &mut self.outgoing) {
                    Decrypted::Packet(data) => data,
                    Decrypted::Failed(reason) => return Err(format!("{size} bytes: {reason}")),
                    Decrypted::Hopeless(reason) => {
                        report(VoiceEvent::Undecryptable);
                        return Err(format!("{size} bytes: {reason}"));
                    }
                },
            };
            // Frames that are still encrypted end in this marker.
            if data.ends_with(&[0xFA, 0xFA]) { Err(format!("{size} bytes: no keys yet")) } else { Ok(data) }
        });
        report(VoiceEvent::Audio(user, packet));
    }

    fn identify_speaker(&mut self, ssrc: u32, user: u64, report: &Report) {
        // Someone who rejoins gets a new number, and old ones are reused.
        self.speakers.retain(|s, u| *u != user || *s == ssrc);
        self.speakers.insert(ssrc, user);
        for packet in self.unclaimed.remove(&ssrc).unwrap_or_default() {
            self.audio(user, packet, report);
        }
    }
}

fn receive_audio(socket: &UdpSocket, cipher: &Cipher, state: &Mutex<State>, stop: &AtomicBool, report: &Report) {
    let mut buffer = [0; 2048];
    let mut last_keep_alive: Option<Instant> = None;
    let mut counter = 0u64;
    while !stop.load(Relaxed) {
        if last_keep_alive.is_none_or(|t| t.elapsed() >= KEEP_ALIVE) {
            let _ = socket.send(&counter.to_le_bytes());
            counter += 1;
            last_keep_alive = Some(Instant::now());
        }
        let Ok(length) = socket.recv(&mut buffer) else { continue }; // a timeout, mostly
        let rtp = &buffer[..length];
        if length < 16 || rtp[0] >> 6 != 2 || rtp[1] & 0x7F != OPUS {
            continue;
        }
        let Some(data) = cipher.open(rtp) else { continue };
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);
        let packet = Packet { stream: ssrc, sequence: u16::from_be_bytes([rtp[2], rtp[3]]),
            timestamp: u32::from_be_bytes([rtp[4], rtp[5], rtp[6], rtp[7]]), at: Instant::now(), data: Ok(data) };
        let mut state = state.lock().unwrap();
        match state.speakers.get(&ssrc).copied() {
            Some(user) => state.audio(user, packet, report),
            None if state.unclaimed.values().map(Vec::len).sum::<usize>() < MAX_UNCLAIMED => {
                state.unclaimed.entry(ssrc).or_default().push(packet);
            }
            None => state.unclaimed.clear(),
        }
    }
}

/// Ask the voice server which address our packets come from.
fn discover(ip: &str, port: u16, ssrc: u32) -> Result<(UdpSocket, String, u16), String> {
    let error = |e: std::io::Error| format!("voice connection failed: {e}");
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(error)?;
    socket.connect((ip, port)).map_err(error)?;
    socket.set_read_timeout(Some(Duration::from_millis(500))).map_err(error)?;
    let mut request = [0; 74];
    request[..4].copy_from_slice(&[0, 1, 0, 70]);
    request[4..8].copy_from_slice(&ssrc.to_be_bytes());
    for _ in 0..10 {
        socket.send(&request).map_err(error)?;
        let mut answer = [0; 74];
        if matches!(socket.recv(&mut answer), Ok(74)) && answer[..2] == [0, 2] {
            let address = answer[8..72].split(|b| *b == 0).next().unwrap_or_default();
            let port = u16::from_be_bytes([answer[72], answer[73]]);
            socket.set_read_timeout(Some(Duration::from_millis(100))).map_err(error)?;
            return Ok((socket, String::from_utf8_lossy(address).into(), port));
        }
    }
    Err("the voice server doesn't answer over UDP; a firewall may be blocking it".into())
}

fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

/// Runs until dropped, or until it reports `Lost`.
pub struct Voice(Arc<AtomicBool>);

impl Drop for Voice {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

impl Voice {
    pub fn start(server: VoiceServer, report: impl Fn(VoiceEvent) + Send + Sync + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let report: Report = Arc::new(report);
            let mut connection = Connection { server, stop: stopped, report: report.clone(),
                state: Arc::default(), sequence: -1, ready: false, udp: None };
            let result = connection.run();
            let was_stopped = connection.stop.swap(true, Relaxed); // also ends the UDP thread
            if let Err(reason) = result && !was_stopped {
                report(VoiceEvent::Lost(reason));
            }
        });
        Self(stop)
    }
}

struct Connection {
    server: VoiceServer,
    stop: Arc<AtomicBool>,
    report: Report,
    state: Arc<Mutex<State>>,
    sequence: i64,
    ready: bool,
    udp: Option<UdpSocket>,
}

impl Connection {
    fn log(&self, text: String) {
        (self.report)(VoiceEvent::Log(text));
    }

    fn run(&mut self) -> Result<(), String> {
        let mut resumes = 0;
        loop {
            let started = Instant::now();
            let resuming = self.ready;
            let mut socket = match Socket::connect(&self.server.url) {
                Ok(socket) => socket,
                Err(_) if resuming && resumes < 5 => {
                    resumes += 1;
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let server = &self.server;
            socket.send(&if resuming {
                json!({"op": 7, "d": {"server_id": server.guild.to_string(), "session_id": server.session,
                    "token": server.token, "seq_ack": self.sequence}})
            } else {
                json!({"op": 0, "d": {"server_id": server.guild.to_string(),
                    "user_id": server.user.to_string(), "session_id": server.session,
                    "token": server.token, "max_dave_protocol_version": davey::DAVE_PROTOCOL_VERSION}})
            });
            let Some((code, reason)) = self.converse(&mut socket)? else {
                socket.close();
                return Ok(());
            };
            if started.elapsed() > Duration::from_secs(60) {
                resumes = 0;
            }
            resumes += 1;
            if !self.ready || !(code < 4000 || code == 4015) || resumes > 5 {
                return Err(format!("the voice server closed the connection ({code} {reason})"));
            }
            self.log(format!("voice connection interrupted ({code}), resuming"));
            thread::sleep(Duration::from_millis(200));
        }
    }

    /// Talk until we should stop (None) or the connection closes.
    fn converse(&mut self, socket: &mut Socket) -> Result<Option<(u16, String)>, String> {
        let started = Instant::now();
        let mut heartbeat = Duration::from_secs(5);
        let mut last_heartbeat = Instant::now();
        let mut unanswered = 0;
        loop {
            if self.stop.load(Relaxed) {
                return Ok(None);
            }
            if last_heartbeat.elapsed() >= heartbeat {
                if unanswered >= 3 {
                    return Ok(Some((1006, "no answer to heartbeats".into())));
                }
                unanswered += 1;
                last_heartbeat = Instant::now();
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                socket.send(&json!({"op": 3, "d": {"t": now, "seq_ack": self.sequence}}));
            }
            if !self.ready && started.elapsed() > READY_TIMEOUT {
                return Err("the voice server didn't finish connecting in time".into());
            }
            match socket.receive() {
                Received::Nothing => {}
                Received::Closed(code, reason) => return Ok(Some((code, reason))),
                Received::Text(text) => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                    if let Some(sequence) = message["seq"].as_i64() {
                        self.sequence = sequence;
                    }
                    let data = &message["d"];
                    match message["op"].as_u64().unwrap_or(u64::MAX) {
                        6 => unanswered = 0,
                        8 => heartbeat = Duration::from_millis(
                            data["heartbeat_interval"].as_f64().unwrap_or(5000.0).max(100.0) as u64),
                        op => self.on_json(op, data, socket)?,
                    }
                }
                Received::Binary(data) if data.len() >= 3 => {
                    self.sequence = i64::from(u16::from_be_bytes([data[0], data[1]]));
                    let state = &mut *self.state.lock().unwrap();
                    if let Some(dave) = &mut state.dave
                        && let Err(error) = dave.on_binary(data[2], &data[3..], &state.connected, &mut state.outgoing) {
                        (self.report)(VoiceEvent::Log(format!("encryption message {}: {error}", data[2])));
                    }
                }
                Received::Binary(_) => {}
            }
            let outgoing = std::mem::take(&mut self.state.lock().unwrap().outgoing);
            for message in outgoing {
                match message {
                    Outgoing::Json(json) => socket.send(&json),
                    Outgoing::Binary(op, payload) => socket.send_binary(op, &payload),
                }
            }
        }
    }

    fn on_json(&mut self, op: u64, data: &Value, socket: &mut Socket) -> Result<(), String> {
        match op {
            2 => {
                let ip = data["ip"].as_str().ok_or("incomplete answer from the voice server")?;
                let port = data["port"].as_u64().unwrap_or(0) as u16;
                let ssrc = data["ssrc"].as_u64().unwrap_or(0) as u32;
                let offered: Vec<&str> = data["modes"].as_array().into_iter().flatten()
                    .filter_map(Value::as_str).collect();
                let mode = ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"].into_iter()
                    .find(|mode| offered.contains(mode)).ok_or("no shared encryption method")?;
                let (udp, address, port) = discover(ip, port, ssrc)?;
                self.udp = Some(udp);
                socket.send(&json!({"op": 1, "d": {"protocol": "udp",
                    "data": {"address": address, "port": port, "mode": mode}}}));
            }
            4 => {
                let key: Vec<u8> = data["secret_key"].as_array().into_iter().flatten()
                    .filter_map(|b| b.as_u64().map(|b| b as u8)).collect();
                let cipher = Cipher::new(data["mode"].as_str().unwrap_or_default(), &key)
                    .ok_or("unusable key from the voice server")?;
                let version = data["dave_protocol_version"].as_u64().unwrap_or(0) as u16;
                let (dave, outgoing, result) = Dave::new(version, self.server.user, self.server.channel);
                result?;
                {
                    let mut state = self.state.lock().unwrap();
                    state.dave = Some(dave);
                    state.outgoing.extend(outgoing);
                }
                let udp = self.udp.take().ok_or("unexpected answer from the voice server")?;
                let (state, stop, report) = (self.state.clone(), self.stop.clone(), self.report.clone());
                thread::spawn(move || receive_audio(&udp, &cipher, &state, &stop, &report));
                self.ready = true;
                (self.report)(VoiceEvent::Ready);
            }
            5 | 12 => {
                // Opcode 12 announces a camera, but also names the audio stream.
                let ssrc = data[if op == 5 { "ssrc" } else { "audio_ssrc" }].as_u64().unwrap_or(0) as u32;
                if let Some(user) = id(&data["user_id"]) && ssrc != 0 {
                    self.state.lock().unwrap().identify_speaker(ssrc, user, &self.report);
                }
            }
            9 => self.log("voice connection resumed".into()),
            11 => self.state.lock().unwrap().connected
                .extend(data["user_ids"].as_array().into_iter().flatten().filter_map(id)),
            13 => if let Some(user) = id(&data["user_id"]) {
                let mut state = self.state.lock().unwrap();
                state.connected.remove(&user);
                state.speakers.retain(|_, u| *u != user);
                if let Some(dave) = &mut state.dave {
                    dave.forget(user);
                }
            },
            21 | 22 | 24 => {
                let state = &mut *self.state.lock().unwrap();
                if let Some(dave) = &mut state.dave
                    && let Err(error) = dave.on_json(op, data, &mut state.outgoing) {
                    (self.report)(VoiceEvent::Log(format!("encryption message {op}: {error}")));
                }
            }
            _ => {}
        }
        Ok(())
    }
}
