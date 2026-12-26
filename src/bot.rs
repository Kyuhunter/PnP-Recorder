//! The Discord bot, which runs as a separate program (see bot/) while it's wanted.
//! They talk in lines of JSON: orders go to the bot, reports come back.

use std::marker::PhantomData;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::discord;
use crate::pipewire::{Running, command};
use crate::session::{extension, slug};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "order", rename_all = "snake_case")]
pub enum Order {
    /// Join a channel and write each player's track into a session that began at
    /// `started`, by the `clock` below.
    /// With a key, as text, the tracks are encrypted.
    /// `own` is the account of whoever uses the recorder, or None for the bot's owner.
    Record { channel: u64, folder: PathBuf, started: f64, key: Option<String>, #[serde(default)] own: Option<u64> },
    /// Ignore what is said from now on. The session is this many seconds long so far.
    Pause { elapsed: f64 },
    /// Go on, as if the session had begun at this time.
    Resume { started: f64 },
    /// Leave, and pad all tracks to this length.
    Stop { duration: f64 },
}

/// Seconds on a clock that all programs share. Unlike the time since something
/// happened, a time on it doesn't go stale while an order is on its way.
pub fn clock() -> f64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is valid for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as f64 + now.tv_nsec as f64 / 1e9
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VoiceChannel {
    pub id: u64,
    pub name: String,
    /// How many people are in it.
    pub people: usize,
    /// Their accounts and names.
    #[serde(default)]
    pub members: Vec<(u64, String)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum Report {
    /// Sent once the bot has logged in, and after every change.
    Channels { channels: Vec<VoiceChannel> },
    /// The bot is in the call.
    Connected,
    /// Someone spoke for the first time. `own` is the voice of whoever uses the recorder.
    Track { user: u64, name: String, file: String, own: bool },
    /// Peaks since the last report, in the order of the tracks.
    Levels { levels: Vec<f32> },
    /// Someone "joined" or "left".
    Moved { time: f64, user: u64, name: String, what: String },
    /// Something is wrong, but recording goes on.
    Problem { text: String },
    /// The bot is out of the call and won't be back.
    Lost { text: String },
    /// The answer to Stop: all files are complete.
    Finished { errors: Vec<String> },
    /// The bot can't run. Nothing follows. `setup` is whether setting it up can help.
    Failed { text: String, #[serde(default)] setup: bool },
}

/// What is known about the bot's account.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Setup {
    /// Whether anyone can add the bot to their server.
    #[serde(default)]
    pub public: bool,
    /// Whether there is a token that Discord hasn't turned down.
    pub saved: bool,
    pub name: String,
    /// The link that adds the bot to a server.
    pub invite: String,
    pub servers: Vec<String>,
    pub error: String,
}

/// Which channel to join: the wanted one or none, because the others could be
/// strangers' calls. Only if none was ever chosen, suggest the one with the most people.
pub fn pick_channel(channels: &[VoiceChannel], wanted: Option<u64>) -> Option<usize> {
    match wanted {
        Some(id) => channels.iter().position(|channel| channel.id == id),
        None => (0..channels.len()).rev().max_by_key(|i| channels[*i].people),
    }
}

const PREFIX: &str = "bot-";

/// A free file name for a player's track. It can't clash with the recorder's own.
pub fn track_file(folder: &Path, name: &str, encrypted: bool) -> String {
    (1..).map(|number| format!("{PREFIX}{number:02}-{}.{}", slug(name), extension(encrypted)))
        .find(|file| !folder.join(file).exists() && !taken(folder, file)).unwrap()
}

/// Numbers are unique too, so that files sort in order of appearance.
fn taken(folder: &Path, file: &str) -> bool {
    let number = &file[..PREFIX.len() + 3];
    std::fs::read_dir(folder).into_iter().flatten().flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(number))
}

fn program() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|path| path.with_file_name("pnp-bot"));
    std::env::var_os("PNP_BOT").map(PathBuf::from)
        .or_else(|| beside.filter(|path| path.exists())).unwrap_or("pnp-bot".into())
}

/// Check and save a new token, or check the saved one if it's empty. Takes a while.
pub fn set_up(token: &str) -> Setup {
    let run = || {
        // Not as an argument, which other programs could see.
        let mut child = command(&program().to_string_lossy()).arg("setup")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        writeln!(child.stdin.take().unwrap(), "{}", token.replace(['\n', '\r'], " "))?;
        Ok(serde_json::from_slice(&child.wait_with_output()?.stdout)?)
    };
    run().unwrap_or_else(|e: std::io::Error| Setup { error: format!("Can't check the bot: {e}"), saved: token.is_empty(),
        ..Setup::default() })
}

/// The running bot. Dropping it ends the program, after it has saved its work.
pub struct Link<O, R> {
    child: Option<Running>,
    orders: Option<ChildStdin>,
    reports: Receiver<R>,
    order: PhantomData<O>,
}

impl Link<Order, Report> {
    /// The bot that records.
    pub fn record() -> std::io::Result<Self> {
        Self::start("serve", Report::Failed { text: "The bot stopped unexpectedly.".into(), setup: false })
    }
}

impl Link<discord::Order, discord::Report> {
    /// The bot that takes commands and posts summaries.
    pub fn chat() -> std::io::Result<Self> {
        Self::start("chat", discord::Report::Failed { text: "The bot stopped unexpectedly.".into() })
    }
}

impl<O: Serialize, R: DeserializeOwned + Send + 'static> Link<O, R> {
    /// `gone` is reported when the program ends.
    fn start(task: &str, gone: R) -> std::io::Result<Self> {
        let mut child = command(&program().to_string_lossy()).arg(task)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (orders, output) = (child.stdin.take(), child.stdout.take().unwrap());
        let (sender, reports) = channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(report) = serde_json::from_str(&line) {
                    let _ = sender.send(report);
                }
            }
            let _ = sender.send(gone);
        });
        Ok(Self { child: Some(Running(child)), orders, reports, order: PhantomData })
    }

    /// If the bot is gone, a report says so.
    pub fn send(&mut self, order: &O) {
        if let Some(orders) = &mut self.orders {
            let _ = writeln!(orders, "{}", serde_json::to_string(order).unwrap());
        }
    }

    pub fn next(&self, timeout: Duration) -> Option<R> {
        self.reports.recv_timeout(timeout).ok()
    }
}

impl<O, R> Drop for Link<O, R> {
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
