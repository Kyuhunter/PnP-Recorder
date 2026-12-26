//! The bot in a call on a made-up Discord server, with real encryption: friends
//! join, leave and rejoin, keys break, and connections drop.

use std::collections::BTreeMap;
use std::ffi::{CStr, c_int, c_void};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use davey::{DaveSession, ProposalsOperationType};
use openmls::prelude::tls_codec::{DeserializeBytes, Serialize, VLBytes};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use pnp_bot::dave::SILENCE;
use pnp_bot::opus::symbol;
use pnp_bot::speaker::Speaker;
use pnp_bot::voice::Packet;
use pnp_bot::{Bot, Config, record, serve};
use pnp_recorder::bot::{Order, Report, clock};
use pnp_recorder::vault::{self, Key};
use pnp_recorder::capture::TrackWriter;
use pnp_recorder::session::Session;
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

const BOT: u64 = 99;
const ANA: u64 = 11;
const BEN: u64 = 12;
const CLEO: u64 = 13;
const GUILD: u64 = 500;
const CALL: u64 = 600;
const KEY: [u8; 32] = [7; 32];

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("pnpbot-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A continuous tone, as Opus packets of 20 ms in the mode used for speech.
struct Tone {
    encoder: *mut c_void,
    frequency: f32,
    position: usize,
}

fn opus<F: Copy>(name: &CStr) -> F {
    let address = symbol(name).unwrap();
    unsafe { std::mem::transmute_copy(&address) }
}

impl Tone {
    fn new(frequency: f32) -> Self {
        let mut error = 0;
        let create: unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void = opus(c"opus_encoder_create");
        let control: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int = opus(c"opus_encoder_ctl");
        let encoder = unsafe { create(48000, 2, 2048, &mut error) };
        assert_eq!(error, 0);
        // Speech mode, 32 kbit/s, with spare copies for lost packets.
        for (setting, value) in [(11002, 1000), (4002, 32000), (4012, 1), (4014, 10)] {
            assert_eq!(unsafe { control(encoder, setting, value as c_int) }, 0);
        }
        Self { encoder, frequency, position: 0 }
    }

    fn packet(&mut self) -> Vec<u8> {
        let encode: unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32 = opus(c"opus_encode");
        let pcm: Vec<i16> = (0..960).flat_map(|i| {
            let t = (self.position + i) as f32 / 48000.0;
            [((t * self.frequency * std::f32::consts::TAU).sin() * 10000.0) as i16; 2]
        }).collect();
        self.position += 960;
        let mut out = vec![0; 4000];
        let length = unsafe { encode(self.encoder, pcm.as_ptr(), 960, out.as_mut_ptr(), 4000) };
        assert!(length > 0);
        out.truncate(length as usize);
        out
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        let destroy: unsafe extern "C" fn(*mut c_void) = opus(c"opus_encoder_destroy");
        unsafe { destroy(self.encoder) };
    }
}

/// The loudest sample. The tones are at 0.3, and Opus overshoots a little after a gap.
fn loudest(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |loudest, s| loudest.max(s.abs()))
}

/// The recording as mono samples, decoded by ffmpeg.
fn decode(path: &Path) -> Vec<f32> {
    let output = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path)
        .args(["-af", "pan=mono|c0=c0", "-f", "f32le", "-"]).output().unwrap();
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    output.stdout.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
}

/// Where sound starts and ends, in seconds, ignoring gaps under 150 ms.
fn bursts(samples: &[f32]) -> Vec<(f64, f64)> {
    let mut found: Vec<(f64, f64)> = Vec::new();
    for (i, chunk) in samples.chunks(480).enumerate() {
        let time = i as f64 / 100.0;
        if chunk.iter().any(|s| s.abs() > 0.07) {
            match found.last_mut() {
                Some(last) if time - last.1 < 0.15 => last.1 = time + 0.01,
                _ => found.push((time, time + 0.01)),
            }
        }
    }
    found
}

/// How much of the sound is this frequency, from 0 to 1.
fn share(samples: &[f32], frequency: f32) -> f32 {
    let (mut of_tone, mut total) = (0.0, 0.0);
    for chunk in samples.chunks_exact(4800) { // whole periods, so other tones cancel out
        let (mut re, mut im) = (0.0, 0.0);
        for (i, sample) in chunk.iter().enumerate() {
            let angle = i as f32 / 48000.0 * frequency * std::f32::consts::TAU;
            re += sample * angle.cos();
            im += sample * angle.sin();
            total += sample * sample;
        }
        of_tone += (re * re + im * im) * 2.0 / 4800.0;
    }
    of_tone / total
}

/// Sends one person's packets straight to a track.
struct Line {
    speaker: Speaker,
    tone: Tone,
    sequence: u16,
    path: PathBuf,
}

impl Line {
    fn new(folder: &Folder) -> Self {
        let path = folder.0.join("a.flac");
        let writer = TrackWriter::create(&path, &folder.0.join("a.peaks"), Instant::now()).unwrap();
        Self { speaker: Speaker::new(writer).unwrap(), tone: Tone::new(440.0), sequence: 65500, path }
    }

    /// The next packet, spoken at `time` and arriving `delay` later.
    fn send(&mut self, data: Result<Vec<u8>, String>, time: f64, delay: f64) {
        self.sequence = self.sequence.wrapping_add(1);
        let packet = Packet { stream: 1, sequence: self.sequence, timestamp: (time * 48000.0).round() as u32,
            at: Instant::now(), data };
        self.speaker.push(&packet, time + 0.02 + delay);
    }

    fn stop_talking(&mut self, time: f64) {
        for i in 0..5 {
            self.send(Ok(SILENCE.to_vec()), time + f64::from(i) * 0.02, 0.0);
        }
    }
}

#[test]
fn a_speaker_lines_up_after_pauses() {
    let folder = Folder::new("speaker");
    let mut line = Line::new(&folder);
    for start in [2.0, 5.013, 605.0] {
        for i in 0..50 {
            let audio = line.tone.packet();
            line.send(Ok(audio), start + f64::from(i) * 0.02, f64::from(i * 7 % 5) * 0.01);
        }
        line.stop_talking(start + 1.0);
    }
    line.send(Err("bad".into()), 606.2, 0.0);
    line.send(Ok(vec![0xFF]), 606.22, 0.0);
    line.send(Ok(Vec::new()), 606.24, 0.0); // filler, which is not a loss
    let stats = &line.speaker.stats;
    assert_eq!((stats.packets, stats.undecryptable, stats.undecodable, stats.missing), (165, 1, 1, 0));
    assert_eq!((stats.longest_dropout, stats.failures.len()), (2, 2));
    assert_eq!(line.speaker.finish(610.0), "");
    let samples = decode(&line.path);
    assert!((samples.len() as f64 / 48000.0 - 610.0).abs() < 0.06);
    let bursts = bursts(&samples);
    assert_eq!(bursts.len(), 3, "{bursts:?}");
    for (burst, start) in bursts.iter().zip([2.0, 5.013, 605.0]) {
        assert!((burst.0 - start).abs() < 0.05 && (burst.1 - burst.0 - 1.0).abs() < 0.05, "{bursts:?}");
    }
    assert!(loudest(&samples) < 0.5, "pop at {}", loudest(&samples));
}

#[test]
fn a_bad_network_leaves_no_holes_or_pops() {
    let folder = Folder::new("network");
    let mut line = Line::new(&folder);
    for i in 0..150 {
        let audio = line.tone.packet();
        let time = 1.0 + f64::from(i) * 0.02;
        match i {
            30 | 31 | 60 => line.sequence = line.sequence.wrapping_add(1), // lost on the way
            45 => line.send(Err("bad".into()), time, 0.0),
            80 => {
                line.send(Ok(audio.clone()), time, 0.0);
                line.sequence = line.sequence.wrapping_sub(1);
                line.send(Ok(audio), time, 0.0); // arrives twice
            }
            100..110 => line.send(Ok(audio), time, 0.02 * f64::from(110 - i)), // all held back, then at once
            _ => line.send(Ok(audio), time, 0.0),
        }
    }
    line.stop_talking(4.0);
    let stats = &line.speaker.stats;
    assert_eq!((stats.missing, stats.undecryptable, stats.late), (3, 1, 1));
    assert!(stats.stalls > 0);
    assert_eq!(line.speaker.finish(5.0), "");
    let samples = decode(&line.path);
    let bursts = bursts(&samples);
    assert_eq!(bursts.len(), 1, "{bursts:?}");
    assert!((bursts[0].0 - 1.0).abs() < 0.05 && (bursts[0].1 - 4.0).abs() < 0.05, "{bursts:?}");
    assert!(loudest(&samples) < 0.5, "pop at {}", loudest(&samples));
    // No packet's worth in the middle is quiet, and no step is larger than the tone's own.
    let middle = &samples[52800..187200];
    let quiet: Vec<_> = middle.chunks(960).enumerate().filter(|(_, c)| loudest(c) < 0.07)
        .map(|(i, c)| (1.1 + i as f64 * 0.02, loudest(c))).collect();
    assert!(quiet.is_empty(), "quiet at {quiet:?}");
    let step = middle.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.06, "click of {step}");
}

#[test]
fn a_pause_after_unreadable_audio_is_kept() {
    let folder = Folder::new("unreadable");
    let mut line = Line::new(&folder);
    // The sender's clock stands still in the pause, and the end of speech couldn't be read.
    for i in 0..42 {
        let audio = line.tone.packet();
        let data = if i == 20 || i == 21 { Err("bad".into()) } else { Ok(audio) };
        line.send(data, 1.0 + f64::from(i) * 0.02, if i > 21 { 0.4 } else { 0.0 });
    }
    line.stop_talking(2.24);
    assert_eq!(line.speaker.finish(3.0), "");
    let bursts = bursts(&decode(&line.path));
    assert_eq!(bursts.len(), 2, "{bursts:?}");
    assert!((bursts[1].0 - 1.84).abs() < 0.05, "{bursts:?}");
}

type Server = WebSocket<TcpStream>;

fn accept(listener: &TcpListener) -> Server {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("the bot did not connect: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    let socket = tungstenite::accept(stream).unwrap();
    socket.get_ref().set_read_timeout(Some(Duration::from_millis(1))).unwrap();
    socket
}

fn person(id: u64, name: &str, bot: bool) -> Value {
    json!({"user": {"id": id.to_string(), "username": name, "bot": bot}})
}

fn voice_state(user: u64, name: &str, channel: Option<u64>) -> Value {
    json!({"guild_id": GUILD.to_string(), "user_id": user.to_string(), "session_id": "voice-session",
        "channel_id": channel.map(|c| c.to_string()), "member": person(user, name, user == BOT)})
}

/// The main connection. Sends `events`, and answers requests to join a call.
fn run_gateway(listener: &TcpListener, voice: SocketAddr, events: &Receiver<(&'static str, Value)>) {
    let mut socket = accept(listener);
    let mut sequence = 0;
    let mut send = |socket: &mut Server, kind: &str, data: Value| {
        sequence += 1;
        socket.send(Message::text(json!({"op": 0, "t": kind, "s": sequence, "d": data}).to_string())).unwrap();
    };
    socket.send(Message::text(json!({"op": 10, "d": {"heartbeat_interval": 300}}).to_string())).unwrap();
    loop {
        for (kind, data) in events.try_iter() {
            send(&mut socket, kind, data);
        }
        let message = match socket.read() {
            Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text).unwrap(),
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Ok(_) => continue,
            Err(_) => return,
        };
        match message["op"].as_u64().unwrap() {
            1 => socket.send(Message::text(json!({"op": 11}).to_string())).unwrap(),
            2 => {
                assert_eq!(message["d"]["token"], "secret");
                send(&mut socket, "READY", json!({"user": {"id": BOT.to_string()}, "session_id": "s",
                    "application": {"id": "98"}, "guilds": [{"id": GUILD.to_string()}]}));
                send(&mut socket, "GUILD_CREATE", json!({"id": GUILD.to_string(), "name": "Table",
                    "channels": [{"id": CALL.to_string(), "type": 2, "name": "Tavern"},
                        {"id": "601", "type": 0, "name": "text"}],
                    "members": [person(BOT, "Scribe", true)], "voice_states": [voice_state(ANA, "Ana", Some(CALL))]}));
            }
            4 => {
                let channel = message["d"]["channel_id"].as_str().map(|c| c.parse().unwrap());
                assert_eq!(message["d"]["self_deaf"], false);
                send(&mut socket, "VOICE_STATE_UPDATE", voice_state(BOT, "Scribe", channel));
                if channel.is_some() {
                    send(&mut socket, "VOICE_SERVER_UPDATE", json!({"guild_id": GUILD.to_string(),
                        "token": "voice-token", "endpoint": voice.to_string()}));
                }
            }
            op => panic!("unexpected gateway message {op}"),
        }
    }
}

struct Friend {
    dave: DaveSession,
    tone: Tone,
    ssrc: u32,
    sequence: u16,
}

/// The voice server, and everyone in the call but the bot.
struct Call {
    listener: TcpListener,
    socket: Server,
    udp: UdpSocket,
    bot: SocketAddr,
    bot_keys: Vec<u8>,
    signer: SignatureKeyPair,
    sender: Vec<u8>,
    provider: OpenMlsRustCrypto,
    friends: BTreeMap<u64, Friend>,
    sequence: u16,
    packets: u32,
    start: Instant,
    transition: u16,
    inbox: Vec<(u64, Value, Vec<u8>)>,
}

fn json_message(op: u64, data: Value) -> Message {
    Message::text(json!({"op": op, "d": data}).to_string())
}

impl Call {
    /// Let the bot into the voice server, up to it sending its keys.
    fn open(listener: TcpListener, signer: SignatureKeyPair, friends: BTreeMap<u64, Friend>) -> Self {
        let sender = ExternalSender::new(signer.public().into(), BasicCredential::new(vec![1]).into())
            .tls_serialize_detached().unwrap();
        let socket = accept(&listener);
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut call = Self { listener, socket, bot: udp.local_addr().unwrap(), udp, bot_keys: Vec::new(), signer,
            sender, provider: OpenMlsRustCrypto::default(), friends, sequence: 0, packets: 0, start: Instant::now(), transition: 0,
            inbox: Vec::new() };
        call.send(8, json!({"heartbeat_interval": 400.5}));
        let hello = call.wait(0).0;
        assert_eq!((&hello["token"], &hello["max_dave_protocol_version"]), (&json!("voice-token"), &json!(1)));
        let port = call.udp.local_addr().unwrap().port();
        call.send(2, json!({"ssrc": 1, "ip": "127.0.0.1", "port": port,
            "modes": ["aead_xchacha20_poly1305_rtpsize", "aead_aes256_gcm_rtpsize"]}));
        let mut request = [0; 100];
        let (length, bot) = call.udp.recv_from(&mut request).unwrap();
        assert_eq!((length, &request[..4]), (74, &[0, 1, 0, 70][..]));
        call.bot = bot;
        let mut answer = [0; 74];
        answer[..4].copy_from_slice(&[0, 2, 0, 70]);
        answer[8..17].copy_from_slice(b"127.0.0.1");
        answer[72..].copy_from_slice(&bot.port().to_be_bytes());
        call.udp.send_to(&answer, bot).unwrap();
        let choice = call.wait(1).0;
        assert_eq!((&choice["data"]["mode"], &choice["data"]["port"]), (&json!("aead_aes256_gcm_rtpsize"), &json!(bot.port())));
        call.send(4, json!({"mode": "aead_aes256_gcm_rtpsize", "secret_key": KEY, "dave_protocol_version": 1}));
        let people: Vec<_> = call.friends.keys().map(u64::to_string).collect();
        call.send(11, json!({"user_ids": people}));
        call.send_binary(25, &call.sender.clone());
        call.bot_keys = call.wait(26).1;
        for (id, friend) in &call.friends {
            call.socket.send(json_message(5, json!({"user_id": id.to_string(), "ssrc": friend.ssrc, "speaking": 1}))).unwrap();
        }
        call
    }

    fn send(&mut self, op: u64, data: Value) {
        self.socket.send(json_message(op, data)).unwrap();
    }

    fn send_binary(&mut self, op: u8, payload: &[u8]) {
        self.sequence += 1;
        let message = [&self.sequence.to_be_bytes(), &[op][..], payload].concat();
        self.socket.send(Message::binary(message)).unwrap();
    }

    /// Collect what the bot sent, and answer its heartbeats.
    fn pump(&mut self) {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    let mut message: Value = serde_json::from_str(&text).unwrap();
                    match message["op"].as_u64().unwrap() {
                        3 => {
                            assert_eq!(message["d"]["seq_ack"].as_i64().unwrap().max(0), i64::from(self.sequence));
                            self.send(6, json!({}));
                        }
                        op => self.inbox.push((op, message["d"].take(), Vec::new())),
                    }
                }
                Ok(Message::Binary(data)) => self.inbox.push((data[0].into(), Value::Null, data[1..].to_vec())),
                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                Ok(_) => {}
                Err(e) => panic!("the bot hung up: {e}"),
            }
        }
    }

    fn wait(&mut self, op: u64) -> (Value, Vec<u8>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if let Some(index) = self.inbox.iter().position(|(o, ..)| *o == op) {
                let (_, json, binary) = self.inbox.remove(index);
                return (json, binary);
            }
            assert!(Instant::now() < deadline, "the bot did not send {op}; it sent {:?}", self.inbox);
        }
    }

    fn new_friend(&self, id: u64, frequency: f32, ssrc: u32) -> Friend {
        let mut dave = DaveSession::new(1.try_into().unwrap(), id, CALL, None).unwrap();
        dave.set_external_sender(&self.sender).unwrap();
        Friend { dave, tone: Tone::new(frequency), ssrc, sequence: 65530 }
    }

    /// Change who has keys. Ana's client makes the change; the others follow.
    fn change(&mut self, remove: &[u64], add: Vec<(u64, Option<Friend>)>) {
        let ana = &self.friends[&ANA].dave;
        let (group, epoch) = (ana.group().unwrap().group_id().clone(), ana.epoch().unwrap());
        let sender = SenderExtensionIndex::new(0);
        let mut proposals = Vec::new();
        for user in remove {
            let leaf = ana.group().unwrap().members()
                .find(|m| m.credential.serialized_content() == user.to_be_bytes()).unwrap().index;
            let proposal = ExternalProposal::new_remove::<OpenMlsRustCrypto>(leaf, group.clone(), epoch, &self.signer, sender);
            proposals.extend(proposal.unwrap().tls_serialize_detached().unwrap());
        }
        let (mut newcomers, mut welcome_bot) = (Vec::new(), false);
        for (id, friend) in add {
            let keys = match friend {
                Some(mut friend) => {
                    let keys = friend.dave.create_key_package().unwrap();
                    newcomers.push((id, friend));
                    keys
                }
                None => { welcome_bot = true; self.bot_keys.clone() }
            };
            let keys = KeyPackageIn::tls_deserialize_exact_bytes(&keys).unwrap()
                .validate(self.provider.crypto(), ProtocolVersion::Mls10).unwrap();
            let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(keys, group.clone(), epoch, &self.signer, sender);
            proposals.extend(proposal.unwrap().tls_serialize_detached().unwrap());
        }
        for user in remove {
            self.friends.remove(user);
        }
        let proposals = VLBytes::from(proposals).tls_serialize_detached().unwrap();
        let mut commit = None;
        for (id, friend) in &mut self.friends {
            let own = friend.dave.process_proposals(ProposalsOperationType::APPEND, &proposals, None).unwrap();
            if *id == ANA {
                commit = own;
            }
        }
        let commit = commit.unwrap();
        for friend in self.friends.values_mut() {
            assert!(friend.dave.process_commit(&commit.commit).unwrap());
            friend.dave.prepare_transition(0, 1).unwrap();
        }
        for (id, mut friend) in newcomers {
            friend.dave.process_welcome(commit.welcome.as_ref().unwrap(), None).unwrap();
            friend.dave.prepare_transition(0, 1).unwrap();
            self.friends.insert(id, friend);
        }
        self.transition += 1;
        let transition = self.transition.to_be_bytes();
        if welcome_bot {
            self.send_binary(30, &[&transition, &commit.welcome.unwrap()[..]].concat());
        } else {
            self.send_binary(27, &[&[0], &proposals[..]].concat());
            self.wait(28); // the bot's own suggestion, which loses
            self.send_binary(29, &[&transition, &commit.commit[..]].concat());
        }
        assert_eq!(self.wait(23).0["transition_id"], self.transition);
        self.send(22, json!({"transition_id": self.transition}));
    }

    fn say(&mut self, user: u64, damage: bool) {
        let friend = self.friends.get_mut(&user).unwrap();
        let audio = friend.dave.encrypt_opus(&friend.tone.packet()).unwrap().into_owned();
        assert!(audio.ends_with(&[0xFA, 0xFA]));
        self.transmit(user, audio, damage);
    }

    fn transmit(&mut self, user: u64, mut audio: Vec<u8>, damage: bool) {
        let time = self.start.elapsed().as_millis() as u32 / 20 * 960;
        let friend = self.friends.get_mut(&user).unwrap();
        friend.sequence = friend.sequence.wrapping_add(1);
        if damage {
            audio[5] ^= 0x55;
        }
        self.packets += 1;
        // An extended header, and sometimes padding, as clients send.
        let padded = self.packets.is_multiple_of(5);
        let mut header = vec![if padded { 0xB0 } else { 0x90 }, 120];
        header.extend(friend.sequence.to_be_bytes());
        header.extend(time.to_be_bytes());
        header.extend(friend.ssrc.to_be_bytes());
        header.extend([0xBE, 0xDE, 0, 1]);
        let mut payload = vec![0x10, 0xFF, 0, 0];
        payload.extend(audio);
        if padded {
            payload.extend([0, 0, 3]);
        }
        let counter = self.packets.to_be_bytes();
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&counter);
        let sealed = Aes256Gcm::new_from_slice(&KEY).unwrap()
            .encrypt((&nonce).into(), Payload { msg: &payload, aad: &header }).unwrap();
        self.udp.send_to(&[&header, &sealed[..], &counter].concat(), self.bot).unwrap();
    }

    /// Everyone named talks at once, in real time.
    fn talk(&mut self, users: &[u64], seconds: f64) {
        self.speak(users, seconds);
        for _ in 0..5 {
            for user in users {
                self.transmit(*user, SILENCE.to_vec(), false);
            }
        }
    }

    fn speak(&mut self, users: &[u64], seconds: f64) {
        let start = Instant::now();
        for i in 1..=(seconds * 50.0) as u32 {
            for user in users {
                self.say(*user, false);
            }
            self.pump();
            thread::sleep((start + i * Duration::from_millis(20)).saturating_duration_since(Instant::now()));
        }
    }

    fn pause(&mut self, seconds: f64) {
        self.talk(&[], seconds);
    }
}

#[test]
fn a_whole_call() {
    let folder = Folder::new("call");
    let gateway = TcpListener::bind("127.0.0.1:0").unwrap();
    let voice = TcpListener::bind("127.0.0.1:0").unwrap();
    let (gateway_address, voice_address) = (gateway.local_addr().unwrap(), voice.local_addr().unwrap());
    let (events, receiver): (Sender<(&'static str, Value)>, _) = channel();
    thread::spawn(move || run_gateway(&gateway, voice_address, &receiver));
    let stop = Arc::new(AtomicBool::new(false));
    let names = Arc::new(Mutex::new(Vec::new()));
    let recorder = {
        let (stop, names, library) = (stop.clone(), names.clone(), folder.0.clone());
        thread::spawn(move || {
            let config = Config { token: "secret".into(), gateway: format!("ws://{gateway_address}"), voice_scheme: "ws" };
            let mut bot = Bot::connect(config)?;
            assert_eq!(bot.people_in(CALL).map(|(id, p)| (id, p.name.clone())).collect::<Vec<_>>(), [(ANA, "Ana".into())]);
            assert_eq!(bot.channels.len(), 1);
            let rename = |guild: u64, name: Option<&str>| {
                assert_eq!(guild, GUILD);
                names.lock().unwrap().push(name.map(str::to_owned));
                Ok(())
            };
            record::run(&mut bot, CALL, &library, false, None, &rename, &stop)
        })
    };

    // Ana is in the call when the bot arrives.
    let signer = SignatureKeyPair::new(SignatureScheme::ECDSA_SECP256R1_SHA256).unwrap();
    let mut call = Call::open(voice, signer, BTreeMap::new());
    let ana = call.new_friend(ANA, 440.0, 101);
    call.friends.insert(ANA, ana);
    call.send(11, json!({"user_ids": [ANA.to_string()]}));
    call.send(5, json!({"user_id": ANA.to_string(), "ssrc": 101, "speaking": 1}));
    // Her group starts empty, so the bot is the first to be added to it.
    call.change(&[], vec![(BOT, None)]);
    call.pause(0.3);
    let zero = Instant::now();
    let mut expected: BTreeMap<u64, Vec<(f64, f64)>> = BTreeMap::new();
    let mut talk = |call: &mut Call, users: &[u64], seconds: f64| {
        let start = zero.elapsed().as_secs_f64();
        call.talk(users, seconds);
        for user in users {
            expected.entry(*user).or_default().push((start, seconds));
        }
        call.pause(0.4);
    };
    talk(&mut call, &[ANA], 0.6);
    for _ in 0..60 {
        call.transmit(ANA, Vec::new(), false); // filler, which says nothing about keys
    }
    talk(&mut call, &[ANA], 0.6);
    assert!(!call.inbox.iter().any(|(op, ..)| *op == 31));

    // Ben joins, and is heard before the server says which stream is his.
    events.send(("VOICE_STATE_UPDATE", voice_state(BEN, "Ben", Some(CALL)))).unwrap();
    call.send(11, json!({"user_ids": [BEN.to_string()]}));
    let ben = call.new_friend(BEN, 880.0, 102);
    call.change(&[], vec![(BEN, Some(ben))]);
    call.pause(0.1);
    let start = zero.elapsed().as_secs_f64();
    call.speak(&[ANA, BEN], 0.2);
    call.send(5, json!({"user_id": BEN.to_string(), "ssrc": 102, "speaking": 1}));
    call.talk(&[ANA, BEN], 0.4);
    call.pause(0.4);

    // Ben leaves. Cleo joins and gets his old stream number; then he is back.
    events.send(("VOICE_STATE_UPDATE", voice_state(BEN, "Ben", None))).unwrap();
    call.send(13, json!({"user_id": BEN.to_string()}));
    call.change(&[BEN], vec![]);
    talk(&mut call, &[ANA], 0.4);
    events.send(("VOICE_STATE_UPDATE", voice_state(CLEO, "Cleo", Some(CALL)))).unwrap();
    events.send(("VOICE_STATE_UPDATE", voice_state(BEN, "Ben", Some(CALL)))).unwrap();
    call.send(11, json!({"user_ids": [BEN.to_string(), CLEO.to_string()]}));
    let (cleo, ben) = (call.new_friend(CLEO, 1760.0, 102), call.new_friend(BEN, 880.0, 103));
    call.change(&[], vec![(CLEO, Some(cleo)), (BEN, Some(ben))]);
    call.send(5, json!({"user_id": CLEO.to_string(), "ssrc": 102, "speaking": 1}));
    call.send(5, json!({"user_id": BEN.to_string(), "ssrc": 103, "speaking": 1}));
    talk(&mut call, &[ANA, BEN, CLEO], 0.6);

    // A short interruption of the voice connection.
    call.socket.close(Some(tungstenite::protocol::CloseFrame { code: 4015.into(), reason: "".into() })).unwrap();
    call.socket = accept(&call.listener);
    call.send(8, json!({"heartbeat_interval": 400}));
    let resume = call.wait(7).0;
    assert_eq!((&resume["session_id"], &resume["seq_ack"]), (&json!("voice-session"), &json!(call.sequence)));
    call.send(9, Value::Null);
    talk(&mut call, &[BEN], 0.4);

    // Damaged audio: one bad packet is only counted, many make the bot ask for new keys.
    call.say(ANA, true);
    talk(&mut call, &[ANA], 0.4);
    for _ in 0..40 {
        call.say(ANA, true);
        thread::sleep(Duration::from_millis(2));
    }
    call.wait(31);
    call.bot_keys = call.wait(26).1;
    call.change(&[BOT], vec![(BOT, None)]);
    talk(&mut call, &[ANA, CLEO], 0.4);

    // The voice server goes away, so the bot has to join the call again.
    call.socket.close(Some(tungstenite::protocol::CloseFrame { code: 4006.into(), reason: "gone".into() })).unwrap();
    let Call { listener, signer, friends, transition, .. } = call;
    let mut call = Call::open(listener, signer, friends);
    call.transition = transition;
    call.change(&[BOT], vec![(BOT, None)]);
    talk(&mut call, &[ANA, BEN, CLEO], 0.6);

    for user in [ANA, BEN] {
        expected.get_mut(&user).unwrap().push((start, 0.6));
    }
    expected.values_mut().for_each(|e| e.sort_by(|a, b| a.0.total_cmp(&b.0)));
    stop.store(true, Relaxed);
    let saved = recorder.join().unwrap().unwrap().unwrap();
    assert_eq!(*names.lock().unwrap(), [Some("[REC] Scribe".to_owned()), None]);

    let session = Session::load(&saved).unwrap();
    assert_eq!(session.title, "Bot test – Tavern");
    let markers: Vec<_> = session.markers.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(markers, ["Ben joined", "Ben left", "Cleo joined", "Ben joined"]);
    let mut tracks: Vec<_> = session.tracks.iter().map(|t| t.name.as_str()).collect();
    tracks.sort_unstable();
    assert_eq!(tracks, ["Ana", "Ben", "Cleo"]);
    let mut offset = None;
    for (user, name, frequency) in [(ANA, "Ana", 440.0), (BEN, "Ben", 880.0), (CLEO, "Cleo", 1760.0)] {
        let track = session.tracks.iter().find(|t| t.name == name).unwrap();
        let samples = decode(&session.audio_path(track));
        assert!((samples.len() as f64 / 48000.0 - session.duration.unwrap()).abs() < 0.06);
        let (found, expected) = (bursts(&samples), &expected[&user]);
        assert_eq!(found.len(), expected.len(), "{name}: {found:?} for {expected:?}");
        let offset = *offset.get_or_insert(found[0].0 - expected[0].0);
        for ((start, end), (when, length)) in found.iter().zip(expected) {
            assert!((start - when - offset).abs() < 0.12, "{name}: {found:?} for {expected:?}, off by {offset}");
            assert!((end - start - length).abs() < 0.1, "{name}: {found:?} for {expected:?}");
        }
        assert!(loudest(&samples) < 0.5, "{name} has a pop of {}", loudest(&samples));
        for other in [440.0, 880.0, 1760.0] {
            let share = share(&samples, other); // starts and ends of speech aren't pure tones
            assert!(if other == frequency { share > 0.8 } else { share < 0.02 }, "{name}: {share} is {other} Hz");
        }
    }
    let report: Value = serde_json::from_slice(&std::fs::read(saved.join("report.json")).unwrap()).unwrap();
    assert!(report["speakers"].as_array().unwrap().iter().all(|s| s["missing"] == 0 && s["undecodable"] == 0));
    let lost: BTreeMap<_, _> = report["speakers"].as_array().unwrap().iter()
        .map(|s| (s["name"].as_str().unwrap(), s["undecryptable"].as_u64().unwrap())).collect();
    assert_eq!(lost, [("Ana", 41), ("Ben", 0), ("Cleo", 0)].into());
}

/// The recorder's side of a conversation with the bot.
struct Recorder {
    orders: Sender<Order>,
    reports: Receiver<Report>,
    seen: Vec<Report>,
}

impl Recorder {
    fn wait(&mut self, wanted: impl Fn(&Report) -> bool) {
        loop {
            let report = self.reports.recv_timeout(Duration::from_secs(5)).expect("no answer from the bot");
            let done = wanted(&report);
            self.seen.push(report);
            if done { return }
        }
    }
}

#[test]
fn it_works_for_the_recorder() {
    let folder = Folder::new("serve");
    let gateway = TcpListener::bind("127.0.0.1:0").unwrap();
    let voice = TcpListener::bind("127.0.0.1:0").unwrap();
    let (gateway_address, voice_address) = (gateway.local_addr().unwrap(), voice.local_addr().unwrap());
    let (events, receiver): (Sender<(&'static str, Value)>, _) = channel();
    thread::spawn(move || run_gateway(&gateway, voice_address, &receiver));
    let ((orders, inbox), (outbox, reports)) = (channel(), channel());
    let names = Arc::new(Mutex::new(Vec::new()));
    let noted = names.clone();
    let service = thread::spawn(move || {
        let config = Config { token: "secret".into(), gateway: format!("ws://{gateway_address}"), voice_scheme: "ws" };
        let mut bot = Bot::connect(config)?;
        serve::run(&mut bot, Some(ANA), &|_, name| noted.lock().unwrap().push(name), &inbox,
            &|report| { let _ = outbox.send(report); }, &AtomicBool::new(false))
    });
    let mut recorder = Recorder { orders, reports, seen: Vec::new() };
    recorder.wait(|r| matches!(r, Report::Channels { channels } if channels.len() == 1
        && channels[0].name == "Tavern" && channels[0].id == CALL && channels[0].people == 1 && channels[0].members == [(ANA, "Ana".into())]));
    events.send(("VOICE_STATE_UPDATE", voice_state(BEN, "Ben", Some(CALL)))).unwrap();
    recorder.wait(|r| matches!(r, Report::Channels { channels } if channels[0].people == 2));

    // Two recordings with the same running bot. The first is already 10 s old.
    let mut server = Some((voice, SignatureKeyPair::new(SignatureScheme::ECDSA_SECP256R1_SHA256).unwrap(), BTreeMap::new(), 0));
    for (round, elapsed) in [10.0, 0.0].into_iter().enumerate() {
        let session = folder.0.join(format!("session {round}"));
        std::fs::create_dir(&session).unwrap();
        recorder.seen.clear();
        // The second one is encrypted.
        let key = (round == 1).then(|| Key::generate().recovery());
        let files = ["bot-01-ben", "bot-02-ana"].map(|name| format!("{name}.{}", if round == 1 { "pnpa" } else { "flac" }));
        let begin = Instant::now();
        recorder.orders.send(Order::Record { channel: CALL, folder: session.clone(), started: clock() - elapsed, key: key.clone(),
            own: (round == 1).then_some(BEN) }).unwrap();
        let (listener, signer, friends, transition) = server.take().unwrap();
        let mut call = Call::open(listener, signer, friends);
        call.transition = transition;
        if round == 0 {
            let ana = call.new_friend(ANA, 440.0, 101);
            call.friends.insert(ANA, ana);
            let ben = call.new_friend(BEN, 880.0, 102);
            call.send(11, json!({"user_ids": [ANA.to_string(), BEN.to_string()]}));
            call.send(5, json!({"user_id": ANA.to_string(), "ssrc": 101, "speaking": 1}));
            call.send(5, json!({"user_id": BEN.to_string(), "ssrc": 102, "speaking": 1}));
            call.change(&[], vec![(BOT, None), (BEN, Some(ben))]);
        } else {
            call.change(&[BOT], vec![(BOT, None)]);
        }
        call.pause(0.2);
        let spoke = elapsed + begin.elapsed().as_secs_f64();
        call.talk(&[BEN], 0.5);
        call.talk(&[ANA], 0.5);
        if round == 1 {
            events.send(("VOICE_STATE_UPDATE", voice_state(BEN, "Ben", None))).unwrap();
        }
        call.pause(0.3);
        let (mut left_out, mut again) = (0.0, None);
        if round == 0 {
            let (paused, length) = (Instant::now(), elapsed + begin.elapsed().as_secs_f64());
            recorder.orders.send(Order::Pause { elapsed: length }).unwrap();
            call.pause(0.1);
            call.talk(&[ANA, BEN], 0.8);
            recorder.orders.send(Order::Resume { started: clock() - length }).unwrap();
            left_out = paused.elapsed().as_secs_f64();
            call.pause(0.3);
            again = Some(elapsed + begin.elapsed().as_secs_f64() - left_out);
            call.talk(&[ANA, BEN], 0.4);
            call.pause(0.2);
        }
        let duration = elapsed + begin.elapsed().as_secs_f64() - left_out;
        recorder.orders.send(Order::Stop { duration }).unwrap();
        recorder.wait(|r| matches!(r, Report::Finished { .. }));
        assert_eq!(recorder.seen.last(), Some(&Report::Finished { errors: Vec::new() }));
        assert!(recorder.seen.contains(&Report::Connected));
        let tracks: Vec<_> = recorder.seen.iter().filter(|r| matches!(r, Report::Track { .. })).cloned().collect();
        assert_eq!(tracks, [Report::Track { user: BEN, name: "Ben".into(), file: files[0].clone(), own: round == 1 },
            Report::Track { user: ANA, name: "Ana".into(), file: files[1].clone(), own: round == 0 }]);
        let loud = |i: usize| recorder.seen.iter().any(|r|
            matches!(r, Report::Levels { levels } if levels.get(i).is_some_and(|l| (0.2..0.5).contains(l))));
        assert!(loud(0) && loud(1));
        let markers = recorder.seen.iter().filter(|r| matches!(r, Report::Moved { name, what, .. } if name == "Ben" && what == "left")).count();
        assert_eq!(markers, round);
        for (file, frequency, when) in [(&files[0], 880.0, spoke), (&files[1], 440.0, spoke + 0.5)] {
            let mut path = session.join(file);
            if key.is_some() {
                assert!(std::fs::read(&path).unwrap().starts_with(b"PNPAUD01"));
                vault::convert(&path, &path.with_extension("flac")).unwrap();
                path.set_extension("flac");
            }
            let samples = decode(&path);
            assert!((samples.len() as f64 / 48000.0 - duration).abs() < 0.06);
            let found = bursts(&samples);
            let expected: Vec<_> = [Some(when), again].into_iter().flatten().collect();
            assert!(found.len() == expected.len() && found.iter().zip(&expected).all(|(f, when)| (f.0 - when).abs() < 0.06),
                "{file}: {found:?}, not at {expected:?}");
            assert!(share(&samples, frequency) > 0.8);
            let peaks = std::fs::metadata(session.join(file).with_extension("peaks")).unwrap().len() / 2;
            assert!((peaks as f64 / 20.0 - duration).abs() < 0.06);
        }
        let report: Value = serde_json::from_slice(&std::fs::read(session.join("report.json")).unwrap()).unwrap();
        assert!(report["speakers"].as_array().unwrap().iter().all(|s| s["lostPercent"] == 0.0), "{report}"); // left out, not lost
        let Call { listener, signer, friends, transition, .. } = call;
        server = Some((listener, signer, friends, transition));
    }
    drop(recorder.orders); // the recorder quits
    assert_eq!(service.join().unwrap(), Ok(()));
    let rec = Some("[REC] Scribe".to_owned());
    assert_eq!(*names.lock().unwrap(), [rec.clone(), None, rec, None]);
}
