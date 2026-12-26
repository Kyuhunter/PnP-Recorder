//! What there is to do after a session, for the checklist on the Review tab.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Todo {
    Characters,
    Transcribe,
    Check,
    Offers,
    Summarize,
    Approve,
    Pages,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pages {
    /// Without a campaign or a folder for notes, there are no pages.
    #[default]
    None,
    Open,
    /// There are this many suggestions to decide on.
    Waiting(usize),
    Done,
}

/// How far a session is.
#[derive(Default)]
pub struct State<'a> {
    pub has_roles: bool,
    pub audio_gone: bool,
    pub has_transcript: bool,
    /// Whether anything was said in it.
    pub has_lines: bool,
    /// What should be checked, such as "2 names". Empty: nothing.
    pub check: &'a str,
    pub offers: usize,
    pub has_summary: bool,
    pub approved: bool,
    /// Whether approving the summary posts it.
    pub posts: bool,
    pub pages: Pages,
    pub skipped: &'a [Todo],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Is {
    Open,
    Done,
    Skipped,
    /// Something else has to happen first, or it can't be done any more.
    Blocked,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub todo: Todo,
    pub title: &'static str,
    pub details: String,
    pub is: Is,
    /// What the button says. Empty: there is none.
    pub action: &'static str,
    pub can_skip: bool,
}

pub fn list(state: &State) -> Vec<Item> {
    use {Is::*, Todo::*};
    let mut items = Vec::new();
    let mut add = |todo, title, is, details: &str, action, can_skip| {
        let skipped = can_skip && matches!(is, Open | Blocked) && state.skipped.contains(&todo);
        let is = if skipped { Skipped } else { is };
        items.push(Item { todo, title, details: if skipped { "Skipped".into() } else { details.into() }, is,
            action: if is == Open { action } else { "" }, can_skip: can_skip && matches!(is, Open | Skipped) });
    };
    add(Characters, "Enter who played whom", if state.has_roles { Done } else { Open },
        if state.has_roles { "" } else { "Next to the tracks above: the characters, and who was the GM" }, "", true);
    match state {
        State { has_transcript: true, .. } => add(Transcribe, "Transcribe", Done, "", "", false),
        State { audio_gone: true, .. } => add(Transcribe, "Transcribe", Blocked, "The audio was deleted", "", false),
        _ => add(Transcribe, "Transcribe", Open, "", "Transcribe…", false),
    }
    match (state.has_transcript, state.check) {
        (false, _) => add(Check, "Check the transcript", Blocked, "Needs a transcript", "", true),
        (true, "") => add(Check, "Check the transcript", Done, "", "", true),
        (true, check) => add(Check, "Check the transcript", Open, check, "Check…", true),
    }
    if state.offers > 0 {
        let details = if state.offers == 1 { "1 note is waiting".into() } else { format!("{} notes are waiting", state.offers) };
        add(Offers, "Decide about notes from players", Open, &details, "Show", false);
    }
    match state {
        State { has_summary: true, .. } => add(Summarize, "Summarise", Done, "", "", false),
        State { has_transcript: false, .. } => add(Summarize, "Summarise", Blocked, "Needs a transcript", "", false),
        State { has_lines: false, .. } => add(Summarize, "Summarise", Blocked, "The transcript is empty", "", false),
        _ => add(Summarize, "Summarise", Open, "", "Summarise…", false),
    }
    let approve = if state.posts { "Read it first. It is then posted in Discord" } else { "Read it first. Players can only see it in Discord then" };
    match state {
        State { has_summary: false, .. } => add(Approve, "Approve the summary and notes", Blocked, "Needs a summary", "", true),
        State { approved: true, .. } => add(Approve, "Approve the summary and notes", Done, "", "", true),
        _ => add(Approve, "Approve the summary and notes", Open, approve, "Show", true),
    }
    match state.pages {
        self::Pages::None => {}
        self::Pages::Done => add(Todo::Pages, "Update your pages", Done, "", "", true),
        self::Pages::Waiting(n) => add(Todo::Pages, "Update your pages", Open,
            &if n == 1 { "1 suggestion is waiting".into() } else { format!("{n} suggestions are waiting") }, "Decide…", true),
        self::Pages::Open if !state.has_summary => add(Todo::Pages, "Update your pages", Blocked, "Needs a summary", "", true),
        self::Pages::Open => add(Todo::Pages, "Update your pages", Open, "", "Update pages…", true),
    }
    items
}
