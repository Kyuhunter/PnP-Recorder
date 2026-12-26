//! Finds every place that contains certain words. All of it happens on this computer.

use std::fs;
use std::path::{Path, PathBuf};

use crate::notebook;
use crate::session::{Session, format_time};
use crate::summary;
use crate::transcript::Transcript;

/// How many places to show.
const MOST: usize = 300;
/// How many letters to show around what was found.
const BEFORE: usize = 45;
const AFTER: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Marker(f64),
    Notes,
    Summary,
    /// The line of the transcript that starts then.
    Line(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Session(PathBuf, Place),
    Page(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub heading: String,
    pub place: String,
    pub before: String,
    pub hit: String,
    pub after: String,
    pub target: Target,
}

pub struct Query {
    pub library: PathBuf,
    pub notes: Option<PathBuf>,
    /// The campaigns whose pages to look at.
    pub campaigns: Vec<String>,
    /// Only sessions of this campaign. None: all sessions.
    pub campaign: Option<String>,
    pub text: String,
    pub whole_words: bool,
}

#[derive(Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub total: usize,
}

/// Where the words are in a text, whether capitalised or not. `wanted` is in small letters.
fn position(text: &str, wanted: &[char], whole_words: bool) -> Option<(usize, usize)> {
    let (first, mut inside) = (*wanted.first()?, false);
    for (at, c) in text.char_indices() {
        if c.to_lowercase().next() == Some(first) && !(whole_words && inside) {
            let mut rest = text[at..].char_indices().flat_map(|(i, c)| c.to_lowercase().map(move |small| (at + i + c.len_utf8(), small)));
            let mut end = at;
            let fits = wanted.iter().all(|w| rest.next().is_some_and(|(next, c)| { end = next; c == *w }));
            if fits && !(whole_words && text[end..].starts_with(char::is_alphanumeric)) {
                return Some((at, end));
            }
        }
        inside = c.is_alphanumeric();
    }
    None
}

impl Found {
    fn look(&mut self, query: &(Vec<char>, bool), heading: &str, place: &str, text: &str, target: impl FnOnce() -> Target) {
        let text = text.replace("[[", "").replace("]]", "").replace("**", "");
        let Some((start, end)) = position(&text, &query.0, query.1) else { return };
        self.total += 1;
        if self.hits.len() >= MOST {
            return;
        }
        let from = text[..start].char_indices().rev().nth(BEFORE - 1).map_or(0, |(i, _)| i);
        self.hits.push(Hit { heading: heading.into(), place: place.into(), target: target(), hit: text[start..end].into(),
            before: format!("{}{}", if from > 0 { "…" } else { "" }, text[from..start].trim_start()),
            after: text[end..].chars().take(AFTER).collect() });
    }
}

/// Pages first, and then the sessions, latest first.
pub fn find(query: &Query) -> Found {
    let words = query.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = (words.chars().flat_map(char::to_lowercase).collect::<Vec<_>>(), query.whole_words);
    let mut found = Found::default();
    if wanted.0.is_empty() {
        return found;
    }
    for (root, campaign) in query.notes.iter().flat_map(|root| query.campaigns.iter().map(move |campaign| (root, campaign))) {
        find_in_pages(root, campaign, &wanted, &mut found);
    }
    for session in Session::list(&query.library) {
        if query.campaign.is_some() && session.campaign.as_ref().map(|c| &c.name) != query.campaign.as_ref() {
            continue;
        }
        let at = |place: Place| || Target::Session(session.folder.clone(), place);
        for marker in &session.markers {
            found.look(&wanted, &session.title, &format!("Marker, {}", format_time(marker.time)), &marker.text, at(Place::Marker(marker.time)));
        }
        for line in session.notes.lines() {
            found.look(&wanted, &session.title, "Notes", line.trim(), at(Place::Notes));
        }
        for line in summary::load(&session.folder).lines() {
            found.look(&wanted, &session.title, "Summary", line.trim(), at(Place::Summary));
        }
        for line in Transcript::load(&session.folder).unwrap_or_default().lines {
            found.look(&wanted, &session.title, &format!("{}, {}", line.speaker, format_time(line.start)), &line.text, at(Place::Line(line.start)));
        }
    }
    found
}

fn find_in_pages(root: &Path, campaign: &str, wanted: &(Vec<char>, bool), found: &mut Found) {
    let mut paths = notebook::notes(&notebook::campaign_folder(root, campaign));
    paths.sort();
    for path in paths {
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let name = notebook::stem(&path);
        let place = if notebook::is_private(&text) { "Private page" } else { "Page" };
        // What the app copied from a session is found there.
        let text = notebook::without_sessions(&text);
        if !notebook::is_session(&fs::read_to_string(&path).unwrap_or_default()) {
            found.look(wanted, &name, place, &name, || Target::Page(path.clone()));
        }
        for line in notebook::body(&text).lines().filter(|line| !line.starts_with("%%")) {
            found.look(wanted, &name, place, line.trim(), || Target::Page(path.clone()));
        }
    }
}
