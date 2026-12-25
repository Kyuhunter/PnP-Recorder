//! Records a call, one track per person.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use pnp_recorder::bot::track_file;
use pnp_recorder::capture::TrackWriter;
use pnp_recorder::session::{Recording, Track, discord_identity, format_time};
use serde_json::json;

use crate::speaker::Speaker;
use crate::voice::Packet;
use crate::{Bot, BotEvent};

const REC: &str = "[REC] ";
/// This many packets (2 seconds) lost in a row are worth a warning.
const DROPOUT: u64 = 100;

struct Player {
    name: String,
    speaker: Speaker,
    warned: bool,
}

/// Everyone's tracks in one session folder.
pub struct Players {
    started: Instant,
    /// The length of the session so far, while it is paused.
    paused: Option<f64>,
    resumed: Option<Instant>,
    folder: PathBuf,
    encrypted: bool,
    players: BTreeMap<u64, Player>,
    order: Vec<u64>,
    broken: BTreeSet<u64>, // whose files have failed
    events: Vec<String>,
}

impl Players {
    pub fn new(folder: &Path, started: Instant, encrypted: bool) -> Self {
        Self { started, paused: None, resumed: None, folder: folder.into(), encrypted, players: BTreeMap::new(), order: Vec::new(),
            broken: BTreeSet::new(), events: Vec::new() }
    }

    /// The length of the session so far, without pauses.
    pub fn elapsed(&self) -> f64 {
        self.paused.unwrap_or_else(|| self.started.elapsed().as_secs_f64())
    }

    /// Drop everything that is said until `resume`.
    pub fn pause(&mut self, elapsed: f64) {
        self.paused = Some(elapsed);
        self.log("paused");
    }

    pub fn resume(&mut self, started: Instant) {
        (self.started, self.paused, self.resumed) = (started, None, Some(Instant::now()));
        self.players.values_mut().for_each(|player| player.speaker.interrupt());
        self.log("resumed");
    }

    /// Note something for the report. Returns the line.
    pub fn log(&mut self, text: &str) -> &str {
        self.events.push(format!("{}  {text}", format_time(self.elapsed())));
        self.events.last().unwrap()
    }

    /// Add a packet. Returns the name and file of a track that this started.
    pub fn audio(&mut self, bot: &Bot, user: u64, packet: &Packet) -> Result<Option<(String, String)>, String> {
        if bot.people.get(&user).is_some_and(|p| p.bot) {
            return Ok(None);
        }
        if self.paused.is_some() || self.resumed.is_some_and(|resumed| packet.at < resumed) {
            return Ok(None);
        }
        let Some(elapsed) = packet.at.checked_duration_since(self.started) else { return Ok(None) };
        let mut new = None;
        if !self.players.contains_key(&user) {
            if packet.data.as_ref().is_ok_and(Vec::is_empty) {
                return Ok(None);
            }
            let name = person_name(bot, user);
            let file = track_file(&self.folder, &name, self.encrypted);
            let audio = self.folder.join(&file);
            let writer = TrackWriter::create(&audio, &audio.with_extension("peaks"), self.started)
                .map_err(|e| format!("Can't save audio: {e}"))?;
            self.players.insert(user, Player { name: name.clone(), speaker: Speaker::new(writer)?, warned: false });
            self.order.push(user);
            self.log(&format!("new track: {name}"));
            new = Some((name, file));
        }
        self.players.get_mut(&user).unwrap().speaker.push(packet, elapsed.as_secs_f64());
        Ok(new)
    }

    /// Peaks since the last call, from 0 to 1, in the order the tracks started.
    pub fn take_levels(&mut self) -> Vec<f32> {
        self.order.iter().map(|user| {
            f32::from(std::mem::take(&mut self.players.get_mut(user).unwrap().speaker.level)) / 32768.0
        }).collect()
    }

    /// Problems that weren't there before.
    pub fn new_problems(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        for (user, player) in &mut self.players {
            let error = player.speaker.error();
            if !error.is_empty() && self.broken.insert(*user) {
                problems.push(format!("{}: {error}", player.name));
            }
            let lost = player.speaker.stats.dropout() >= DROPOUT;
            if lost && !player.warned {
                problems.push(format!("{}'s voice can't be read at the moment.", player.name));
            }
            player.warned = lost;
        }
        for problem in &problems {
            self.log(problem);
        }
        problems
    }

    pub fn status(&self) -> String {
        let status: Vec<_> = self.players.values().map(|p| format!("{} {:.0}s/{:.1}% lost", p.name,
            p.speaker.stats.speech, p.speaker.stats.lost_percent())).collect();
        if status.is_empty() { "nobody has spoken yet".into() } else { status.join(", ") }
    }

    /// Complete all files and write a report. Returns any errors.
    pub fn finish(self, duration: f64, folder: &Path) -> Vec<String> {
        let (mut errors, mut speakers) = (Vec::new(), Vec::new());
        for Player { name, speaker, .. } in self.players.into_values() {
            let stats = speaker.stats.clone();
            let error = speaker.finish(duration);
            speakers.push(json!({"name": name, "speechSeconds": stats.speech, "packets": stats.packets,
                "undecryptable": stats.undecryptable, "undecodable": stats.undecodable, "missing": stats.missing,
                "lateOrRepeated": stats.late, "stalls": stats.stalls, "lostPercent": stats.lost_percent(),
                "longestDropoutSeconds": stats.longest_dropout as f64 * 0.02, "silent": stats.peak < 330,
                "failures": stats.failures, "error": error}));
            if !error.is_empty() {
                errors.push(format!("{name}: {error}"));
            }
        }
        let report = json!({"duration": duration, "speakers": speakers, "events": self.events});
        let _ = std::fs::write(folder.join("report.json"), format!("{report:#}"));
        errors
    }
}

/// The bot's own nickname to go back to, and the one to have while recording.
pub fn nicknames(bot: &Bot) -> (Option<String>, String) {
    // A crash may have left the mark in place.
    let before = bot.nickname().map(|name| name.trim_start_matches(REC).to_owned());
    let own = bot.people.get(&bot.user).map(|p| p.name.trim_start_matches(REC));
    let name = before.as_deref().or(own).unwrap_or("PnP Recorder");
    let recording = format!("{REC}{name}").chars().take(32).collect();
    (before, recording)
}

pub fn person_name(bot: &Bot, user: u64) -> String {
    bot.people.get(&user).map_or_else(|| format!("Player {}", user % 10_000), |p| p.name.clone())
}

/// Record `channel` as a session of its own until told to stop. Returns the
/// session's folder, or None if stopped before the recording began. `rename` sets
/// the bot's nickname.
pub fn run(bot: &mut Bot, channel: u64, library: &Path, encrypted: bool, minutes: Option<f64>,
    rename: &dyn Fn(u64, Option<&str>) -> Result<(), String>, stop: &AtomicBool) -> Result<Option<PathBuf>, String> {
    bot.join(channel)?;
    loop {
        match bot.next(Duration::from_millis(100)) {
            Some(BotEvent::Connected) => break,
            Some(BotEvent::Ended(reason) | BotEvent::Fatal(reason)) => return Err(reason),
            Some(BotEvent::Log(text)) => println!("{text}"),
            _ if stop.load(Relaxed) => return Ok(None),
            _ => {}
        }
    }

    let (guild, name) = (bot.channels[&channel].guild, bot.channels[&channel].name.clone());
    let mut recording = Recording::start(library, &format!("Bot test – {name}"), None).map_err(|e| e.to_string())?;
    let folder = recording.session.folder.clone();
    let mut players = Players::new(&folder, recording.started, encrypted);
    println!("{}", players.log(&format!("recording {} / {name}. Press Ctrl+C to stop.", bot.guilds[&guild])));
    let (nickname, recording_name) = nicknames(bot);
    let renamed = rename(guild, Some(&recording_name));
    if let Err(error) = &renamed {
        println!("{}", players.log(&format!("could not add [REC] to the bot's name: {error}")));
    }

    let mut next_status = 60.0;
    while !stop.load(Relaxed) && minutes.is_none_or(|m| recording.elapsed() < m * 60.0) {
        if recording.elapsed() >= next_status {
            next_status += 60.0;
            println!("{}  {}", format_time(recording.elapsed()), players.status());
        }
        let Some(event) = bot.next(Duration::from_millis(100)) else { continue };
        match event {
            BotEvent::Audio(user, packet) => if let Some((name, file)) = players.audio(bot, user, &packet)? {
                println!("{}  new track: {name}", format_time(recording.elapsed()));
                let identity = discord_identity(user);
                let renamed = recording.session.usual_name(&identity, &name);
                recording.session.tracks.push(Track { renamed, ..Track::new(&name, file, identity) });
                let _ = recording.session.save();
            },
            BotEvent::Joined(user) | BotEvent::Left(user) => {
                let what = if matches!(event, BotEvent::Joined(_)) { "joined" } else { "left" };
                let text = format!("{} {what}", person_name(bot, user));
                println!("{}", players.log(&text));
                let time = recording.elapsed();
                recording.session.add_marker(time, &text);
                let _ = recording.session.save();
            }
            BotEvent::Log(text) => println!("{}", players.log(&text)),
            BotEvent::Connected => println!("{}", players.log("connected again")),
            BotEvent::Ended(reason) | BotEvent::Fatal(reason) => { println!("{}", players.log(&reason)); break }
        }
    }

    println!("Saving…");
    let duration = recording.elapsed();
    bot.leave();
    println!("\nRecorded {}: {}", format_time(duration), players.status());
    let mut errors = players.finish(duration, &folder);
    errors.extend(recording.close(duration));
    if renamed.is_ok() {
        let _ = rename(guild, nickname.as_deref());
    }
    println!("Saved to {}\nOpen PnP Recorder → Review to listen.", folder.display());
    if errors.is_empty() { Ok(Some(folder)) } else { Err(errors.join("\n")) }
}
