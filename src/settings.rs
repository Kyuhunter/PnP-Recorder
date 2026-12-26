//! What the app remembers between runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::privacy::Level;
use crate::after::After;
use crate::cleanup::Rule;
use crate::notes::{CATEGORIES, SECRET};
use crate::pipewire::command;
use crate::summary;
use crate::transcript::Choices;
use crate::vault::Encryption;

#[derive(Serialize, Deserialize, Default)]
pub struct Settings {
    pub library: Option<PathBuf>,
    /// The name of the person who records, if they entered one.
    #[serde(default)]
    pub recorder: String,
    /// Their account on Discord and its name, unless they own the bot.
    pub account: Option<(u64, String)>,
    /// Campaigns added by hand, which may not have any sessions yet.
    #[serde(default)]
    pub campaigns: Vec<String>,
    /// The campaign new sessions go to.
    pub campaign: Option<String>,
    /// Whether the Discord bot records too.
    #[serde(default)]
    pub bot: bool,
    /// The voice channel it joined last, and the one of each campaign.
    pub bot_channel: Option<u64>,
    #[serde(default)]
    pub campaign_channels: BTreeMap<String, u64>,
    /// Whether the bot takes commands and posts summaries, and in which channel for each campaign.
    #[serde(default)]
    pub chat: bool,
    /// Don't tell players in that channel when a recording starts and stops.
    #[serde(default)]
    pub unannounced: bool,
    #[serde(default)]
    pub campaign_posts: BTreeMap<String, u64>,
    /// How many questions from Discord to answer in a day, and how many it were on the last day.
    pub chat_limit: Option<u32>,
    #[serde(default)]
    pub chat_asked: (String, u32),
    /// The tags of categories whose notes are private unless told otherwise.
    #[serde(default)]
    pub private_categories: Vec<String>,
    /// Which services may be used.
    #[serde(default)]
    pub privacy: Level,
    #[serde(default)]
    pub transcribe: Choices,
    #[serde(default)]
    pub summary: summary::Choices,
    /// What was said about each campaign. "" is for sessions without one.
    #[serde(default)]
    pub campaign_about: BTreeMap<String, summary::About>,
    /// Only the settings of campaigns, from before there was more to say.
    #[serde(default, skip_serializing)]
    campaign_texts: BTreeMap<String, String>,
    /// The folder for notes, if they are wanted.
    pub notes: Option<PathBuf>,
    /// The folder that gets a copy of all text, if wanted.
    pub backup: Option<PathBuf>,
    #[serde(default)]
    pub encryption: Encryption,
    /// When to delete old audio.
    #[serde(default)]
    pub cleanup: Rule,
    /// How recaps should sound.
    #[serde(default)]
    pub recap_wishes: String,
    /// What preparations should look at.
    #[serde(default)]
    pub preparation_wishes: String,
    /// How the story so far should be told.
    #[serde(default)]
    pub story_wishes: String,
    /// Warn when a source is silent for this many seconds, or never if 0. None is the default.
    pub silence: Option<u32>,
    /// What to do after a recording, and the sessions where that isn't finished.
    #[serde(default)]
    pub after: After,
    #[serde(default)]
    pub unfinished: Vec<PathBuf>,
    /// Those of them where all steps are wanted, whatever `after` says.
    #[serde(default)]
    pub auto: Vec<PathBuf>,
    /// Selected sources as (key, name). None until the first choice is made.
    pub sources: Option<Vec<(String, String)>>,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Where settings are kept.
pub fn folder() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config")).join("pnp-recorder")
}

fn settings_path() -> PathBuf {
    folder().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        fs::read(settings_path()).ok().and_then(|data| Self::read(&data)).unwrap_or_default()
    }

    pub fn read(data: &[u8]) -> Option<Self> {
        let mut settings: Self = serde_json::from_slice(data).ok()?;
        for (campaign, setting) in std::mem::take(&mut settings.campaign_texts) {
            settings.campaign_about.entry(campaign).or_default().setting = setting;
        }
        Some(settings)
    }

    /// How long a source may be silent, if there should be a warning.
    pub fn silence(&self) -> Option<Duration> {
        let seconds = self.silence.unwrap_or(300);
        (seconds > 0).then(|| Duration::from_secs(seconds.into()))
    }

    /// Whether notes in this category, counted from 0, are only for the one who writes them.
    pub fn is_private(&self, category: usize) -> bool {
        CATEGORIES.get(category).is_some_and(|(name, tag)| *name == SECRET || self.private_categories.iter().any(|t| t == tag))
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = settings_path();
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, serde_json::to_vec_pretty(self)?)
    }
}

pub fn default_library() -> PathBuf {
    let music = command("xdg-user-dir").arg("MUSIC").stdout(Stdio::piped()).output().ok()
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
        .filter(|path| path.is_absolute()).unwrap_or_else(|| home().join("Music"));
    music.join("PnP Sessions")
}
