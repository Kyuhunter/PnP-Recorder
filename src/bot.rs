//! The Discord bot, which runs as a separate program (see bot/) while it's wanted.
//! They talk in lines of JSON: orders go to the bot, reports come back.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::pipewire::{Running, command};
use crate::session::{Session, slug};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "order", rename_all = "snake_case")]
pub enum Order {
    /// Join a channel and write each player's track into a session that has been
    /// running for `elapsed` seconds.
    Record { channel: u64, folder: PathBuf, elapsed: f64 },
    /// Leave, and pad all tracks to this length.
    Stop { duration: f64 },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VoiceChannel {
    pub id: u64,
    pub name: String,
    /// How many people are in it.
    pub people: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum Report {
    /// Sent once the bot has logged in, and after every change.
    Channels { channels: Vec<VoiceChannel> },
    /// The bot is in the call.
    Connected,
    /// Someone spoke for the first time. `own` is the bot owner's voice.
    Track { name: String, file: String, own: bool },
    /// Peaks since the last report, in the order of the tracks.
    Levels { levels: Vec<f32> },
    Marker { time: f64, text: String },
    /// Something is wrong, but recording goes on.
    Problem { text: String },
    /// The bot is out of the call and won't be back.
    Lost { text: String },
    /// The answer to Stop: all files are complete.
    Finished { errors: Vec<String> },
    /// The bot can't run. Nothing follows.
    Failed { text: String },
}

const PREFIX: &str = "bot-";

/// A free file name for a player's track. It can't clash with the recorder's own.
pub fn track_file(folder: &Path, name: &str) -> String {
    (1..).map(|number| format!("{PREFIX}{number:02}-{}.flac", slug(name)))
        .find(|file| !folder.join(file).exists() && !taken(folder, file)).unwrap()
}

/// Numbers are unique too, so that files sort in order of appearance.
fn taken(folder: &Path, file: &str) -> bool {
    let number = &file[..PREFIX.len() + 3];
    std::fs::read_dir(folder).into_iter().flatten().flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(number))
}

/// Mute whichever of the mixed Discord track and the players' tracks is only a
/// backup, so that nobody is heard twice.
pub fn mute_backup(session: &mut Session, mixed: &str, own: &[String], failed: bool) {
    let is_player = |file: &str| file.starts_with(PREFIX) && !own.iter().any(|f| f == file);
    let has_players = session.tracks.iter().any(|t| is_player(&t.file));
    let has_mixed = session.tracks.iter().any(|t| t.name == mixed && !t.file.starts_with(PREFIX));
    if !has_players || !has_mixed {
        return;
    }
    for track in &mut session.tracks {
        if is_player(&track.file) {
            track.muted = failed;
        } else if track.name == mixed && !track.file.starts_with(PREFIX) {
            track.muted = !failed;
        }
    }
}

/// The running bot. Dropping it ends the program, after it has saved its work.
pub struct Link {
    child: Option<Running>,
    orders: Option<ChildStdin>,
    reports: Receiver<Report>,
}

impl Link {
    pub fn start() -> std::io::Result<Self> {
        let beside = std::env::current_exe().ok().map(|path| path.with_file_name("pnp-bot"));
        let program = std::env::var_os("PNP_BOT").map(PathBuf::from)
            .or_else(|| beside.filter(|path| path.exists())).unwrap_or("pnp-bot".into());
        let mut child = command(&program.to_string_lossy()).arg("serve")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (orders, output) = (child.stdin.take(), child.stdout.take().unwrap());
        let (sender, reports) = channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(report) = serde_json::from_str(&line) {
                    let _ = sender.send(report);
                }
            }
            let _ = sender.send(Report::Failed { text: "The bot stopped unexpectedly.".into() });
        });
        Ok(Self { child: Some(Running(child)), orders, reports })
    }

    /// If the bot is gone, a report says so.
    pub fn send(&mut self, order: &Order) {
        if let Some(orders) = &mut self.orders {
            let _ = writeln!(orders, "{}", serde_json::to_string(order).unwrap());
        }
    }

    pub fn next(&self, timeout: Duration) -> Option<Report> {
        self.reports.recv_timeout(timeout).ok()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.orders = None; // which asks it to finish
        let Some(mut child) = self.child.take() else { return };
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline && matches!(child.0.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(100));
            }
        }); // and is killed when `child` goes away
    }
}
