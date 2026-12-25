//! Quests, promises and questions that are still open: a checklist among a campaign's notes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::notebook::{campaign_folder, find, is_private, notes, stem, without_comments, write};
use crate::session::Session;

pub const NAME: &str = "Open threads";
const PROPERTY: &str = "type: open threads";

pub(crate) fn is_page(text: &str) -> bool {
    text.strip_prefix("---\n").is_some_and(|rest| rest.lines().take_while(|line| *line != "---").any(|line| line.trim() == PROPERTY))
}

/// The page, wherever people have put it and whatever they call it.
pub fn page(root: &Path, campaign: &str) -> Option<PathBuf> {
    notes(&campaign_folder(root, campaign)).into_iter().find(|path| fs::read_to_string(path).is_ok_and(|text| is_page(&text)))
}

/// What a line of the list says, if it isn't ticked.
fn open_item(line: &str) -> Option<String> {
    let text = without_comments(line);
    let rest = text.strip_prefix("- [ ] ").or(text.strip_prefix("* [ ] "))?.trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Everything that is open, for a language model. Nothing if the page is private.
pub fn open(root: &Path, campaign: &str) -> Vec<String> {
    let text = page(root, campaign).and_then(|path| fs::read_to_string(path).ok()).unwrap_or_default();
    if is_private(&text) { Vec::new() } else { without_comments(&text).lines().filter_map(open_item).collect() }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn source(root: &Path, session: &Session) -> String {
    find(root, session).map_or_else(|| session.title.clone(), |path| format!("[[{}]]", stem(&path)))
}

fn new_page(root: &Path, campaign: &str) -> PathBuf {
    let folder = campaign_folder(root, campaign);
    (1..).map(|n| folder.join(if n == 1 { format!("{NAME}.md") } else { format!("{NAME} {n}.md") }))
        .find(|path| !path.exists()).unwrap()
}

fn empty_page() -> String {
    format!("---\n{PROPERTY}\n---\n\n")
}

/// Make an empty list, unless there is one.
pub fn create(root: &Path, campaign: &str) -> io::Result<bool> {
    if page(root, campaign).is_some() {
        return Ok(false);
    }
    write(&new_page(root, campaign), &empty_page()).map(|()| true)
}

/// Add something that is open now. False if it's there already.
pub fn add(root: &Path, session: &Session, kind: &str, text: &str) -> io::Result<bool> {
    let (Some(campaign), text) = (&session.campaign, one_line(text)) else { return Ok(false) };
    if text.is_empty() {
        return Ok(false);
    }
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let (path, old) = match page(root, &campaign.name) {
        Some(path) => { let old = fs::read_to_string(&path)?; (path, old) }
        None => (new_page(root, &campaign.name), empty_page()),
    };
    if old.contains(&format!("] {text} (")) {
        return Ok(false);
    }
    let kind: String = kind.chars().filter(|c| c.is_alphanumeric()).take(30).collect();
    let kind = if kind.is_empty() { String::new() } else { format!("{kind}, ") };
    let gap = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
    write(&path, &format!("{old}{gap}- [ ] {text} ({kind}{})\n", source(root, session))).map(|()| true)
}

/// Tick something off and say how it ended. False if it isn't open any more.
pub fn close(root: &Path, session: &Session, thread: &str, how: &str) -> io::Result<bool> {
    let Some(path) = session.campaign.as_ref().and_then(|campaign| page(root, &campaign.name)) else { return Ok(false) };
    let (old, how) = (fs::read_to_string(&path)?, one_line(how));
    let mut found = false;
    let new: String = old.split_inclusive('\n').map(|line| {
        if found || open_item(line).as_deref() != Some(thread) {
            return line.to_owned();
        }
        found = true;
        let how = if how.is_empty() { String::new() } else { format!(": {how}") };
        format!("{} – done in {}{how}{}", line.trim_end().replacen("[ ]", "[x]", 1), source(root, session),
            if line.ends_with('\n') { "\n" } else { "" })
    }).collect();
    write(&path, &new).map(|()| found)
}
