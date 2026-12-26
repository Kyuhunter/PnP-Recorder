//! Commands and posts in Discord's text channels. The bot does this in a process of
//! its own (`pnp-bot chat`), so that it can't get in the way of a recording.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::notes;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "order", rename_all = "snake_case")]
pub enum Order {
    /// Take commands in these channels, and nowhere else.
    Listen { channels: Vec<u64> },
    /// Reply to a command.
    Answer { id: String, text: String },
    /// Post a session's summary.
    Post { session: PathBuf, channel: u64, text: String },
    /// Tell players about a recording.
    Announce { channel: u64, text: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TextChannel {
    pub id: u64,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum Report {
    /// Sent once the bot has logged in, and after every change.
    Channels { channels: Vec<TextChannel> },
    /// Someone used /ask.
    Question { id: String, user: u64, channel: u64, text: String },
    /// Someone used /recap, maybe for a certain character. `name` is what Discord calls them.
    Recap { id: String, user: u64, name: String, channel: u64, character: String },
    /// Someone used /summary, maybe for a certain session.
    Summary { id: String, channel: u64, number: Option<u32> },
    /// Someone used /note. `name` is what Discord calls them.
    Note { id: String, user: u64, name: String, channel: u64, text: String },
    /// Someone used /privacy.
    Privacy { id: String, channel: u64 },
    /// What became of a post. No error means that it's there.
    Posted { session: PathBuf, error: String },
    /// Players could not be told about a recording.
    Unannounced { text: String },
    /// Something went wrong, but the bot goes on.
    Problem { text: String },
    /// The bot can't run. Nothing follows.
    Failed { text: String },
}

/// The most that fits into one message, in characters. Discord allows 2000.
const LIMIT: usize = 1900;

/// A text the way Discord shows it best, without anything private.
pub fn message(text: &str) -> String {
    let text = notes::shared(&text.split("%%").step_by(2).collect::<String>());
    let mut result = String::new();
    let mut rest = text.as_str();
    while let Some((before, after)) = rest.split_once("[[") {
        let Some((link, after)) = after.split_once("]]") else { break };
        result += before;
        result += link.rsplit('|').next().unwrap_or(link);
        rest = after;
    }
    result += rest;
    result.lines().map(|line| match line.trim_start_matches('#') {
        // Discord only knows three levels of headings.
        title if line.len() - title.len() > 3 && title.starts_with(' ') => format!("**{}**", title.trim()),
        _ => line.to_owned(),
    }).collect::<Vec<_>>().join("\n").trim().into()
}

/// Cut a text into messages, at the ends of lines or words if possible.
pub fn parts(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while let Some((end, _)) = rest.char_indices().nth(LIMIT) {
        let cut = ["\n\n", "\n", " "].iter().find_map(|gap| rest[..end].rfind(gap).filter(|at| *at > end / 2)).unwrap_or(end);
        parts.push(rest[..cut].trim_end().to_owned());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.into());
    }
    parts
}
