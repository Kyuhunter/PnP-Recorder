//! What players get to see in Discord: approved summaries, and answers made from
//! what is approved or shared.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::bot::Link;
use crate::cleanup::{Mode, Rule};
use crate::discord::{Order, Report, TextChannel, message};
use crate::privacy::{Level, place};
use crate::session::{OWN, Session, discord_identity, format_time};
use crate::settings::Settings;
use crate::summary;
use crate::transcript::{self, Engine, Job, allowed_host};

/// How many questions may wait.
pub const QUEUE: usize = 5;

/// How many of a day's questions one person may ask.
pub fn share(limit: u32) -> u32 {
    limit.div_ceil(3)
}

/// A question from Discord.
pub struct Asked {
    pub id: String,
    pub campaign: String,
    pub text: String,
    /// What the reply is about, as it is shown above it.
    pub title: String,
}

/// The part of the bot that takes commands, as far as the window is concerned.
#[derive(Default)]
pub struct Chat {
    pub link: Option<Link<Order, Report>>,
    pub status: String,
    pub channels: Vec<TextChannel>,
    /// When to start again after a failure.
    pub retry: Option<Instant>,
    pub questions: VecDeque<Asked>,
    /// The question that is being answered.
    pub asking: Option<(Asked, Job)>,
    /// Sessions whose summary waits to be posted.
    pub posts: Vec<PathBuf>,
    /// How many questions each person asked on a day.
    pub askers: (String, HashMap<u64, u32>),
}

impl Chat {
    pub fn start(&mut self) {
        self.retry = None;
        match Link::chat() {
            Ok(link) => (self.link, self.status) = (Some(link), "connecting…".into()),
            Err(error) => self.failed(&format!("can't start the bot: {error}")),
        }
    }

    pub fn stop(&mut self) {
        *self = Self { posts: std::mem::take(&mut self.posts), askers: std::mem::take(&mut self.askers), ..Self::default() };
    }

    pub fn failed(&mut self, text: &str) {
        self.stop();
        self.status = text.into();
        self.retry = Some(Instant::now() + Duration::from_secs(300));
    }

    pub fn send(&mut self, order: &Order) {
        if let Some(link) = &mut self.link {
            link.send(order);
        }
    }

    pub fn answer(&mut self, id: String, text: &str) {
        let text = message(text);
        self.send(&Order::Answer { id, text: if text.is_empty() { "There is nothing to show.".into() } else { text } });
    }
}

/// The campaign that uses a channel. If there are several, the current one comes first.
pub fn campaign_of<'a>(channels: &'a BTreeMap<String, u64>, channel: u64, current: Option<&str>) -> Option<&'a str> {
    let mut found = channels.iter().filter(|(_, id)| **id == channel).map(|(name, _)| name.as_str()).collect::<Vec<_>>();
    found.sort_by_key(|name| Some(*name) != current);
    found.first().copied()
}

/// What someone on Discord and their character are called, as far as the app knows.
/// Of what was entered about the campaign, this only gives away their own names.
pub fn names_of(sessions: &[Session], campaign: &str, about: &summary::About, user: u64, name: &str) -> Vec<String> {
    let identity = discord_identity(user);
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| if !name.trim().is_empty() && !names.iter().any(|n| n.to_lowercase() == name.trim().to_lowercase()) {
        names.push(name.trim().into());
    };
    let known = sessions.iter().filter(|s| s.campaign.as_ref().is_some_and(|c| c.name == campaign))
        .find_map(|s| s.tracks.iter().find(|track| track.identity == identity).map(|track| (s, track)));
    if let Some((session, track)) = known {
        add(session.speaker(track));
        add(track.name.trim_end_matches(OWN));
    }
    add(name);
    if let Some((character, false)) = known.map(|(session, track)| session.role(track)) && !character.is_empty() {
        add(character);
        return names;
    }
    // Such as "Ben plays Thorin". Whatever else is said there may be a secret, and anyone
    // can call themselves anything in Discord.
    for part in about.characters.split(['\n', ',', ';', '.']) {
        if !part.split_whitespace().any(|word| ["plays", "spielt"].contains(&word)) {
            continue;
        }
        let pair = summary::About { characters: part.into(), ..Default::default() }.names();
        if pair.len() == 2 && pair.iter().any(|one| names.iter().any(|name| name.to_lowercase() == one.to_lowercase())) {
            pair.into_iter().filter(|one| !names.contains(one)).collect::<Vec<_>>().into_iter().for_each(|one| names.push(one));
            break;
        }
    }
    names
}

/// What a session's notes call someone on Discord: their character, or whatever they are known as.
pub fn known_as(sessions: &[Session], campaign: &str, user: u64, name: &str) -> String {
    let identity = discord_identity(user);
    let known = sessions.iter().filter(|s| s.campaign.as_ref().is_some_and(|c| c.name == campaign))
        .find_map(|s| s.tracks.iter().find(|track| track.identity == identity).map(|track| s.in_game_name(track).to_owned()));
    let name = clean_note(&known.unwrap_or(name.into())).replace([':', '#', '[', ']'], "");
    if name.trim().is_empty() { "A player".into() } else { name.trim().chars().take(40).collect() }
}

/// A player's note on one line, and without marks that would hide what follows.
pub fn clean_note(text: &str) -> String {
    text.replace("%%", " ").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect()
}

/// Asks for a recap for one character.
pub fn recap(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| name.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    format!("{}: what did this character experience, do, decide and promise so far? {}Tell it as a personal recap of at most \
        250 words, in order, and end with what is still open for them. Write it in the language of the records, not of this \
        question. If the records don't mention them, say only that.", names.join(" / "),
        if names.len() > 1 { "These names mean the same player and character. " } else { "" })
}

/// A summary with its title, as it's posted.
pub fn post(session: &Session) -> String {
    message(&format!("## {}\n\n{}", session.title, summary::load(&session.folder)))
}

/// Tells players that a recording has started, or that it has stopped after some seconds.
pub fn announcement(campaign: &str, length: Option<f64>) -> String {
    match length {
        None => message(&format!("🔴 **Recording has started** for {campaign}. What is said in the call is being recorded. \
            Type `/privacy` to see where it goes.")),
        Some(length) => message(&format!("⏹️ **Recording has stopped** for {campaign} after {}.", format_time(length))),
    }
}

/// The approved summary with this number, or the latest one.
pub fn summary(library: &Path, campaign: &str, number: Option<u32>) -> String {
    let mut sessions = Session::list(library); // latest first
    sessions.retain(|s| s.campaign.as_ref().is_some_and(|c| c.name == campaign && number.is_none_or(|n| c.number == n)));
    match (sessions.iter().find(|session| session.is_approved()), number) {
        (Some(session), _) => post(session),
        (None, Some(number)) => format!("There is no approved summary of session {number}."),
        (None, None) => "There is no approved summary yet.".into(),
    }
}

/// Who works with an engine, as players should know it. Addresses that people entered themselves may be
/// private, so they aren't told. None if it isn't set up or allowed, so that nothing is sent.
fn who(engine: &Engine, level: Level, computer: &str) -> Option<String> {
    let Engine::Online { url, model } = engine else { return Some(computer.into()) };
    if model.is_empty() || allowed_host(url).is_none() || !level.allows(url, model) {
        return None;
    }
    let name = transcript::SERVICES.iter().chain(&summary::SERVICES).find(|s| s.1 == url).map_or("another service", |s| s.0);
    Some(match place(url, model) {
        Level::Local => computer.into(),
        Level::Germany => format!("{name}, in Germany"),
        Level::Eu => format!("{name}, in the EU"),
        Level::World => format!("{name}, possibly outside the EU"),
    })
}

/// The reply to /privacy: where everything goes with the current settings. `paused` is None if nothing is recorded.
pub fn privacy(settings: &Settings, paused: Option<bool>) -> String {
    let level = settings.privacy;
    // Whoever records isn't always the game master.
    let recorder = settings.recorder.trim();
    let computer = if recorder.is_empty() { "the computer that records".to_owned() } else { format!("{recorder}'s computer") };
    let recording = match paused {
        None => "not running",
        Some(true) => "paused, nothing is being recorded",
        Some(false) => "**running**",
    };
    let models = match level {
        Level::World => "may run anywhere in the world".to_owned(),
        Level::Eu => "may only run in the EU".to_owned(),
        Level::Germany => "may only run in Germany".to_owned(),
        Level::Local => format!("may only run on {computer}"),
    };
    let nobody = || "nobody at the moment, because no allowed service is set up".to_owned();
    let speech = settings.transcribe.engine();
    let hears = matches!(&speech, Engine::Online { url, model } if place(url, model) != Level::Local);
    let transcripts = who(&speech, level, &computer).map_or_else(nobody, |who| if hears { format!("{who}. It gets everyone's voices") } else { who });
    let texts = who(&settings.summary.engine(), level, &computer).map_or_else(nobody, |who| who + ". Gets text, but no audio");
    let Rule { mode, days, sessions, wait } = settings.cleanup;
    let mut kept = match mode {
        Mode::Never => if recorder.is_empty() { "kept until someone deletes it".to_owned() } else { format!("kept until {recorder} deletes it") },
        Mode::Days => format!("moved to the trash after {}", if days <= 1 { "a day".into() } else { format!("{days} days") }),
        Mode::Sessions => format!("only kept for the latest {} of a campaign, then moved to the trash",
            if sessions <= 1 { "session".into() } else { format!("{sessions} sessions") }),
    };
    if mode != Mode::Never {
        kept += if wait { ", but not before there is a transcript. Single sessions can be exempt" } else { ". Single sessions can be exempt" };
    }
    let encrypted = format!("{} on {computer}", if settings.encryption.on { "encrypted" } else { "not encrypted" });
    format!("**Privacy level: {}**\nLanguage and speech models {models}.\n\n\
        - **Recording:** {recording}\n\
        - **Transcripts are made by:** {transcripts}\n\
        - **Summaries and answers are made by:** {texts}\n\
        - **New audio:** {encrypted}, {kept}\n\
        - **Discord:** calls, commands and posted summaries always go through Discord's servers\n\n\
        This is how the app is set up right now. Earlier sessions may have been handled differently, and services are placed by what \
        they say themselves.", level.name())
}
