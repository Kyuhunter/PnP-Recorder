//! What players get to see in Discord: approved summaries, and answers made from
//! what is approved or shared.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::bot::Link;
use crate::discord::{Order, Report, TextChannel, message};
use crate::session::Session;
use crate::summary;
use crate::transcript::Job;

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

/// A summary with its title, as it's posted.
pub fn post(session: &Session) -> String {
    message(&format!("## {}\n\n{}", session.title, summary::load(&session.folder)))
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
