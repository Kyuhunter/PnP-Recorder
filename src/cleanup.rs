//! Deletes old audio automatically, if wanted. Everything else about a session
//! stays: numbers, names and transcripts are still needed.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};

use crate::pipewire::command;
use crate::session::{Session, days_ago};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Never,
    /// After a number of days.
    Days,
    /// When a campaign has more than a number of sessions.
    Sessions,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Rule {
    pub mode: Mode,
    pub days: u32,
    pub sessions: u32,
    /// Keep audio until there is a transcript.
    pub wait: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self { mode: Mode::Never, days: 90, sessions: 10, wait: true }
    }
}

impl Rule {
    pub fn summary(&self) -> String {
        match self.mode {
            Mode::Never => "off".into(),
            Mode::Days => format!("after {} days", self.days.max(1)),
            Mode::Sessions => format!("all but the latest {} per campaign", self.sessions.max(1)),
        }
    }

    /// The sessions whose audio is due. Expects all sessions, latest first.
    pub fn due(&self, sessions: Vec<Session>) -> Vec<Session> {
        let limit = days_ago(self.days.max(1));
        let mut newer: HashMap<String, u32> = HashMap::new();
        sessions.into_iter().filter(|session| {
            let old = match (self.mode, &session.campaign) {
                (Mode::Never, _) | (Mode::Sessions, None) => false,
                // Without a proper date, nobody knows how old it is.
                (Mode::Days, _) => session.created.len() == limit.len() && session.created < limit,
                (Mode::Sessions, Some(campaign)) => {
                    let newer = newer.entry(campaign.name.clone()).or_default();
                    *newer += 1;
                    *newer > self.sessions.max(1)
                }
            };
            old && !(self.wait && !has_transcript(session)) && !session.keep_audio && !audio(session).is_empty()
        }).collect()
    }
}

pub fn has_transcript(session: &Session) -> bool {
    session.folder.join("transcript.json").exists()
}

/// The audio files of a session that exist. Never anything outside its folder.
pub fn audio(session: &Session) -> Vec<PathBuf> {
    session.tracks.iter().filter(|t| Path::new(&t.file).file_name() == Some(t.file.as_ref()))
        .map(|t| session.audio_path(t))
        .filter(|path| path.extension().is_some_and(|e| e == "flac" || e == crate::vault::EXTENSION) && path.is_file()).collect()
}

/// Whether a session once had audio, but doesn't any more.
pub fn is_gone(session: &Session) -> bool {
    !session.tracks.is_empty() && !session.tracks.iter().any(|t| session.audio_path(t).exists())
}

pub fn count(n: usize) -> String {
    if n == 1 { "1 session".into() } else { format!("{n} sessions") }
}

/// What a rule would do to these sessions, for people to read, and how many others wait for a transcript.
pub fn describe(due: &[Session], waiting: usize) -> String {
    let rest = if waiting == 0 { String::new() } else {
        format!(" {} would be due, but {} no transcript yet.", count(waiting), if waiting == 1 { "has" } else { "have" })
    };
    if due.is_empty() {
        return format!("Right now, nothing would be deleted.{rest}");
    }
    let bytes: u64 = due.iter().flat_map(audio).filter_map(|path| fs::metadata(path).ok()).map(|m| m.len()).sum();
    let size = if bytes < 1_000_000_000 { format!("{} MB", bytes.div_ceil(1_000_000)) }
        else { format!("{:.1} GB", bytes as f64 / 1e9) };
    let silent = due.iter().filter(|session| !has_transcript(session)).count();
    let mut text = format!("Saving this deletes the audio of {} now ({size}).", count(due.len()));
    if silent > 0 {
        text += &format!(" Not transcribed yet: {}.", count(silent));
    }
    text + &rest
}

/// Move files or folders to the trash.
pub fn trash(paths: &[PathBuf]) -> Result<(), String> {
    match command("gio").arg("trash").arg("--").args(paths).stderr(Stdio::piped()).output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(String::from_utf8_lossy(&output.stderr).into()),
        Err(error) => Err(error.to_string()),
    }
}
