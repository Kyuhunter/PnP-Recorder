//! Writes sessions into a folder of Markdown notes, made for Obsidian.
//!
//! The app only looks after blocks between two markers. The first one holds a
//! checksum of the block: once people have changed it, it is theirs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::notes;
use crate::session::{Session, format_time};

pub(crate) const MARK: &str = "%% PnP Recorder";
const END: &str = "%% PnP Recorder end %%";
/// The block with links to all sessions, on the campaign's own page.
const SESSIONS: &str = "sessions";

/// How far to go when a note isn't as the app left it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// Leave notes alone that were changed or deleted.
    Update,
    /// Also write notes that are missing.
    Create,
    /// Also add the text to notes that were changed, below what is there.
    Add,
}

#[derive(PartialEq, Debug)]
pub enum Outcome {
    Written,
    /// People have changed the text or deleted the note, so nothing was done.
    Left,
}

/// A name for a file that Obsidian can link to.
pub fn file_name(text: &str) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !"#^[]|\\/:*?\"<>%".contains(*c)).take(100).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches('.').trim();
    if clean.is_empty() { "Untitled".into() } else { clean.into() }
}

fn checksum(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" "); // formatters may change the rest
    Sha256::digest(words).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn block(id: &str, content: &str) -> String {
    let content = content.replace(MARK, "PnP Recorder");
    let content = content.trim();
    format!("{MARK} {id} {} – kept up to date by the app until you change it %%\n\n{content}\n\n{END}\n", checksum(content))
}

fn start(id: &str) -> String {
    format!("{MARK} {id} ")
}

/// Put new content into a note's block. None if that isn't up to the app.
fn replace(text: &str, id: &str, content: &str, mode: Mode) -> Option<String> {
    let from = text.find(&start(id))?;
    let line = text[from..].find('\n').map_or(text.len(), |n| from + n + 1);
    let end = text[line..].find(END).map(|n| line + n);
    let sum = text[from + start(id).len()..line].split(' ').next().unwrap_or("");
    if let Some(end) = end && checksum(&text[line..end]) == sum {
        let after = text[end + END.len()..].strip_prefix('\n').unwrap_or(&text[end + END.len()..]);
        return Some(format!("{}{}{after}", &text[..from], block(id, content)));
    }
    if mode != Mode::Add {
        return None;
    }
    // The old text stays, but without markers.
    let old = end.map_or(text[line..].to_owned(), |end| {
        format!("{}{}", &text[line..end], text[end + END.len()..].trim_start_matches('\n'))
    });
    Some(format!("{}{}\n\n{}", &text[..from], old.trim(), block(id, content)))
}

/// Whether this is the note of a session. Other blocks have names that don't begin with a date.
pub(crate) fn is_session(text: &str) -> bool {
    text.match_indices(MARK).any(|(at, _)| text[at + MARK.len()..].trim_start().starts_with(|c: char| c.is_ascii_digit()))
}

/// A note without what the app wrote about a session, unless people have changed that.
pub(crate) fn without_sessions(text: &str) -> String {
    let (mut result, mut rest) = (String::new(), text);
    while let Some(from) = rest.find(MARK) {
        let line = rest[from..].find('\n').map_or(rest.len(), |n| from + n + 1);
        let mut header = rest[from + MARK.len()..line].split_whitespace();
        let (id, sum) = (header.next().unwrap_or(""), header.next().unwrap_or(""));
        let end = rest[line..].find(END).map(|n| line + n)
            .filter(|end| id.starts_with(|c: char| c.is_ascii_digit()) && checksum(&rest[line..*end]) == sum);
        result += &rest[..if end.is_some() { from } else { line }];
        rest = &rest[end.map_or(line, |end| end + END.len())..];
    }
    result + rest
}

/// All notes in a folder and below, but nothing hidden.
pub(crate) fn notes(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            found.extend(notes(&path));
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
    found.sort();
    found
}

pub(crate) fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into()
}

pub(crate) fn write(path: &Path, text: &str) -> io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let temporary = path.with_extension("md.tmp");
    fs::write(&temporary, text)?;
    fs::rename(temporary, path)
}

fn session_id(session: &Session) -> String {
    session.folder.file_name().unwrap_or_default().to_string_lossy().replace(' ', "_")
}

pub(crate) fn campaign_folder(root: &Path, campaign: &str) -> PathBuf {
    root.join(file_name(campaign))
}

/// The note of a session, wherever in its campaign's folder it is now.
pub fn find(root: &Path, session: &Session) -> Option<PathBuf> {
    let folder = campaign_folder(root, &session.campaign.as_ref()?.name);
    let start = start(&session_id(session));
    notes(&folder).into_iter().find(|path| fs::read_to_string(path).is_ok_and(|text| text.contains(&start)))
}

fn content(session: &Session, summary: &str) -> String {
    let mut parts = Vec::new();
    let people: Vec<_> = session.roles().into_iter().map(|role| match role {
        (name, _, true) => format!("{name} (GM)"),
        (name, character, _) if character.is_empty() || character == name => name.into(),
        (name, character, _) if character.contains(['[', ']', '|', '#', '^']) => format!("{name} ({character})"),
        (name, character, _) => format!("{name} ([[{character}]])"),
    }).collect();
    if !people.is_empty() {
        parts.push(format!("**Players:** {}", people.join(", ")));
    }
    for (heading, text) in [("Summary", summary), ("Notes", &session.notes)] {
        if !text.trim().is_empty() {
            parts.push(format!("## {heading}\n\n{}", text.trim()));
        }
    }
    let markers: Vec<_> = session.markers.iter()
        .filter(|m| !m.text.trim().is_empty() && !m.text.ends_with(" joined") && !m.text.ends_with(" left"))
        .map(|m| format!("- {} {}", format_time(m.time), m.text.trim())).collect();
    if !markers.is_empty() {
        parts.push(format!("## Markers\n\n{}", markers.join("\n")));
    }
    parts.join("\n\n")
}

/// Write a session's note, and link it on the page of its campaign.
pub fn write_session(root: &Path, session: &Session, summary: &str, mode: Mode) -> io::Result<Outcome> {
    let Some(campaign) = &session.campaign else { return Ok(Outcome::Left) };
    if !root.is_dir() { // such as a drive that isn't there
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let (id, content) = (session_id(session), content(session, summary));
    if let Some(path) = find(root, session) {
        let Some(text) = replace(&fs::read_to_string(&path)?, &id, &content, mode) else { return Ok(Outcome::Left) };
        write(&path, &text)?;
    } else if session.noted && mode == Mode::Update {
        return Ok(Outcome::Left);
    } else {
        let folder = campaign_folder(root, &campaign.name).join("Sessions");
        let name = file_name(&session.title);
        let path = (1..).map(|n| folder.join(if n == 1 { format!("{name}.md") } else { format!("{name} ({n}).md") }))
            .find(|path| !path.exists()).unwrap();
        let date = session.created.get(..10).unwrap_or("");
        write(&path, &format!("---\ncampaign: \"[[{}]]\"\nsession: {}\ndate: {date}\n---\n\n{}",
            file_name(&campaign.name), campaign.number, block(&id, &content)))?;
    }
    link_sessions(root, &campaign.name)?;
    Ok(Outcome::Written)
}

fn link_sessions(root: &Path, campaign: &str) -> io::Result<()> {
    let folder = campaign_folder(root, campaign);
    let page = folder.join(format!("{}.md", file_name(campaign)));
    // The IDs begin with the date and time.
    let mut sessions: Vec<_> = notes(&folder).into_iter().filter(|path| *path != page).filter_map(|path| {
        let text = fs::read_to_string(&path).ok()?;
        let id = text.split_once(&format!("{MARK} "))?.1.split(' ').next()?.to_owned();
        // Other blocks aren't sessions, whose IDs begin with a date.
        id.starts_with(|c: char| c.is_ascii_digit()).then(|| (id, stem(&path)))
    }).collect();
    sessions.sort();
    let links: String = sessions.iter().map(|(_, name)| format!("- [[{name}]]\n")).collect();
    let text = match fs::read_to_string(&page) {
        Ok(text) => match replace(&text, SESSIONS, &links, Mode::Update) {
            Some(text) => text,
            None => return Ok(()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => format!("## Sessions\n\n{}", block(SESSIONS, &links)),
        Err(error) => return Err(error),
    };
    write(&page, &text)
}

/// The page that holds a block of the app, wherever it is in the campaign's folder.
pub fn own_page(root: &Path, campaign: &str, id: &str) -> Option<PathBuf> {
    let start = start(id);
    notes(&campaign_folder(root, campaign)).into_iter().find(|path| fs::read_to_string(path).is_ok_and(|text| text.contains(&start)))
}

/// Write a page that the app looks after, until people change what it wrote.
pub fn write_own(root: &Path, campaign: &str, id: &str, name: &str, content: &str) -> io::Result<Outcome> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    if let Some(path) = own_page(root, campaign, id) {
        let Some(text) = replace(&fs::read_to_string(&path)?, id, content, Mode::Update) else { return Ok(Outcome::Left) };
        return write(&path, &text).map(|()| Outcome::Written);
    }
    let folder = campaign_folder(root, campaign);
    let path = (1..).map(|n| folder.join(if n == 1 { format!("{name}.md") } else { format!("{name} {n}.md") }))
        .find(|path| !path.exists()).unwrap();
    write(&path, &block(id, content)).map(|()| Outcome::Written)
}

fn campaign_property(name: &str) -> String {
    format!("\ncampaign: \"[[{}]]\"\n", file_name(name))
}

/// Let a campaign's folder, its page and the links to that follow a new name.
pub fn rename_campaign(root: &Path, old: &str, new: &str) -> io::Result<()> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let (from, to) = (campaign_folder(root, old), campaign_folder(root, new));
    if from == to || !from.is_dir() {
        return Ok(());
    }
    if to.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("There already is {} in your notes.", to.display())));
    }
    fs::rename(&from, &to)?;
    let (old_name, new_name) = (file_name(old), file_name(new));
    let (page, new_page) = (to.join(format!("{old_name}.md")), to.join(format!("{new_name}.md")));
    if page.exists() && !new_page.exists() {
        fs::rename(page, new_page)?;
    }
    for path in notes(&to) {
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let changed = if text.contains(MARK) { // what is in blocks stays, or they would look edited
            text.replacen(&campaign_property(old), &campaign_property(new), 1)
        } else {
            ["]]", "|", "#"].iter().fold(text.clone(), |text, end| {
                text.replace(&format!("[[{old_name}{end}"), &format!("[[{new_name}{end}"))
            })
        };
        if changed != text {
            write(&path, &changed)?;
        }
    }
    Ok(())
}

/// Let a session's note follow it from `old` to where the session is now.
pub fn move_session(root: &Path, old: &Session, new: &Session) -> io::Result<()> {
    let Some(campaign) = &new.campaign else { return Ok(()) };
    let start = start(&session_id(new));
    let Some(path) = notes(root).into_iter().find(|path| fs::read_to_string(path).is_ok_and(|text| text.contains(&start)))
        else { return Ok(()) };
    let text = fs::read_to_string(&path)?;
    let mut changed = text.clone();
    if let Some(old) = &old.campaign {
        changed = changed.replacen(&format!("{}session: {}\n", campaign_property(&old.name), old.number),
            &format!("{}session: {}\n", campaign_property(&campaign.name), campaign.number), 1);
    }
    write(&path, &changed)?;
    let folder = campaign_folder(root, &campaign.name);
    if !path.starts_with(&folder) {
        let (folder, name) = (folder.join("Sessions"), stem(&path));
        fs::create_dir_all(&folder)?;
        let target = (1..).map(|n| folder.join(if n == 1 { format!("{name}.md") } else { format!("{name} ({n}).md") }))
            .find(|path| !path.exists()).unwrap();
        fs::rename(&path, target)?; // keeps its name, so that links to it still work
    }
    match &old.campaign {
        Some(old) if campaign_folder(root, &old.name).is_dir() => link_sessions(root, &old.name),
        _ => Ok(()),
    }
}

/// The folder for what the game master prepares.
pub const PREPARATION: &str = "Preparation";

/// Folders for pages, by their kind.
pub(crate) const FOLDERS: [(&str, &str); 5] = [("character", "Characters"), ("place", "Places"), ("faction", "Factions"),
    ("item", "Items"), ("lore", "Lore")];

/// Set up a campaign's folder. Returns what was missing; nothing that exists is changed.
pub fn create_structure(root: &Path, campaign: &str) -> io::Result<Vec<String>> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let folder = campaign_folder(root, campaign);
    let mut created = Vec::new();
    for name in FOLDERS.iter().map(|(_, name)| *name).chain(["Sessions"]) {
        if !folder.join(name).exists() {
            fs::create_dir_all(folder.join(name))?;
            created.push(name.to_owned());
        }
    }
    if !folder.join(format!("{}.md", file_name(campaign))).exists() {
        link_sessions(root, campaign)?;
        created.push(file_name(campaign));
    }
    if crate::threads::create(root, campaign)? {
        created.push(crate::threads::NAME.into());
    }
    Ok(created)
}

/// The names of a campaign's pages, latest first: people, places and so on.
pub fn names(root: &Path, campaign: &str) -> Vec<String> {
    let folder = campaign_folder(root, campaign);
    let mut pages: Vec<_> = notes(&folder).into_iter()
        .filter(|path| !["Sessions", PREPARATION].iter().any(|own| path.starts_with(folder.join(own)))) // not called like anyone
        .filter(|path| fs::read_to_string(path).is_ok_and(|text| !text.contains(MARK) && !crate::threads::is_page(&text)))
        .map(|path| (fs::metadata(&path).and_then(|m| m.modified()).ok(), stem(&path))).collect();
    pages.sort_by(|a, b| b.cmp(a));
    pages.into_iter().map(|(_, name)| name).filter(|name| (2..=40).contains(&name.chars().count())
        && !name.contains(['<', '>'])).collect()
}

/// Add the text of every page that `text` mentions as [[Page]].
pub fn with_pages(text: &str, root: Option<&Path>, campaign: &str) -> Result<String, String> {
    let Some(root) = root else { return Ok(text.into()) };
    let mut result = text.to_owned();
    let mut added = Vec::new();
    for link in text.split("[[").skip(1).filter_map(|rest| Some(rest.split_once("]]")?.0)) {
        let name = link.split(['|', '#']).next().unwrap_or("").trim();
        let wanted = name.to_lowercase();
        if wanted.is_empty() || added.contains(&wanted) {
            continue;
        }
        let page = notes(&campaign_folder(root, campaign)).into_iter().chain(notes(root))
            .find(|path| stem(path).to_lowercase() == wanted)
            .ok_or_else(|| format!("There is no page called “{name}” in your notes."))?;
        let page = fs::read_to_string(&page).map_err(|e| format!("Can't read the page “{name}”: {e}"))?;
        result += &format!("\n\n<page name=\"{name}\">\n{}\n</page>", notes::shared(&page).trim());
        added.push(wanted);
    }
    Ok(result)
}

/// A page that people keep, as far as a language model may see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub name: String,
    pub text: String,
}

/// Whether a page has the property `private: true`.
pub(crate) fn is_private(text: &str) -> bool {
    let (properties, body) = properties(text);
    // If in doubt, it's private.
    properties.iter().any(|(name, values)| match name.as_str() {
        "private" | "secret" => values.is_empty() || !values.iter().all(|v| matches!(v.as_str(), "false" | "no" | "off" | "0")),
        "tags" | "tag" => values.iter().flat_map(|v| v.split_whitespace()).any(|tag| {
            matches!(tag.trim_start_matches('#').split('/').next(), Some("private" | "secret"))
        }),
        _ => false,
    }) || body.lines().find(|line| !line.trim().is_empty()).is_some_and(|line| {
        // Nothing but tags at the top is about the whole page.
        line.split_whitespace().all(|word| word.starts_with('#') && !word.trim_start_matches('#').is_empty()) && notes::is_private(line)
    })
}

fn is_shared(text: &str) -> bool {
    properties(text).0.iter().any(|(name, values)| name == "shared" && values == &["true"])
}

/// Whether the app wrote this note, or a part of it.
pub(crate) fn is_ours(text: &str) -> bool {
    text.contains(MARK)
}

/// A page without its properties.
pub(crate) fn body(text: &str) -> &str {
    properties(text).1
}

/// The properties at the top of a page, in lower case, and the rest of it.
fn properties(text: &str) -> (Vec<(String, Vec<String>)>, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else { return (Vec::new(), text) };
    let (mut found, mut at): (Vec<(String, Vec<String>)>, _) = (Vec::new(), first.len());
    for line in lines {
        at += line.len();
        if line.trim_end() == "---" {
            break;
        }
        let line = line.trim().to_lowercase();
        let (name, values) = match (line.strip_prefix('-'), line.split_once(':')) {
            (Some(item), _) => (None, item),
            (None, Some((name, values))) => (Some(name), values),
            (None, None) => (None, line.as_str()),
        };
        if let Some(name) = name {
            found.push((name.trim_matches(['"', '\'', ' ']).to_owned(), Vec::new()));
        }
        if let Some((_, list)) = found.last_mut() {
            let values = values.split(" #").next().unwrap_or("");
            list.extend(values.split(',').map(|v| v.trim_matches(['"', '\'', '[', ']', ' ']).to_owned()).filter(|v| !v.is_empty()));
        }
    }
    (found, &text[at..])
}

/// Leave out what is private: tagged lines, and what is between `%%`, which Obsidian hides too.
pub(crate) fn without_comments(text: &str) -> String {
    notes::shared(&text.split("%%").step_by(2).collect::<String>()).trim().into()
}

/// The pages of a campaign whose name appears in a text. Private ones are left out.
pub fn mentioned(root: &Path, campaign: &str, text: &str) -> Vec<Page> {
    let text = text.to_lowercase();
    let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut pages = pages(root, campaign);
    pages.retain(|page| {
        let wanted = page.name.to_lowercase();
        wanted.chars().count() > 1 && text.match_indices(&wanted).any(|(at, _)| {
            !is_word(text[..at].chars().next_back()) && !text[at + wanted.len()..].starts_with(|c: char| {
                c.is_alphanumeric() && c != 's' // as in "Strahds Schloss"
            })
        })
    });
    pages
}

/// All pages of a campaign that a language model may see, by name.
pub fn pages(root: &Path, campaign: &str) -> Vec<Page> {
    let mut pages: Vec<_> = notes(&campaign_folder(root, campaign)).into_iter().filter_map(|path| {
        let content = fs::read_to_string(&path).ok()?;
        (!content.contains(MARK) && !is_private(&content)).then(|| Page { name: stem(&path), text: without_comments(&content) })
    }).collect();
    pages.sort_by(|a, b| a.name.cmp(&b.name));
    pages
}

/// The pages that players may ask about: only those with the property `shared: true`.
pub fn shared_pages(root: &Path, campaign: &str) -> Vec<Page> {
    let shared: Vec<_> = notes(&campaign_folder(root, campaign)).into_iter()
        .filter(|path| fs::read_to_string(path).is_ok_and(|text| is_shared(&text))).map(|path| stem(&path)).collect();
    let mut pages = pages(root, campaign);
    // Of several pages with the same name, one may not be shared.
    pages.retain(|page| shared.contains(&page.name));
    let names: Vec<_> = pages.iter().map(|page| page.name.clone()).collect();
    pages.retain(|page| names.iter().filter(|name| **name == page.name).count() == 1);
    pages
}

/// Where a page is, or None if there is none. Notes that the app writes are no pages.
pub fn page(root: &Path, campaign: &str, name: &str) -> Option<PathBuf> {
    let wanted = file_name(name).to_lowercase();
    notes(&campaign_folder(root, campaign)).into_iter().find(|path| stem(path).to_lowercase() == wanted)
}

/// Add a text at the end of a page, or make a new one. Returns whether anything was added.
pub fn add_to_page(root: &Path, session: &Session, name: &str, kind: &str, text: &str) -> io::Result<bool> {
    let Some(campaign) = &session.campaign else { return Ok(false) };
    let note = find(root, session).map_or_else(|| file_name(&session.title), |path| stem(&path));
    append(root, &campaign.name, &format!("[[{note}]]"), name, kind, text)
}

/// The same for any campaign, with a heading that tells where the text is from.
pub fn append(root: &Path, campaign: &str, heading: &str, name: &str, kind: &str, text: &str) -> io::Result<bool> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let text = text.trim();
    let addition = format!("## {heading}\n\n{text}\n");
    let Some(path) = page(root, campaign, name) else {
        let kind: String = kind.chars().filter(|c| c.is_alphanumeric() || *c == ' ').take(30).collect();
        let folder = campaign_folder(root, campaign);
        let wanted = kind.trim().to_lowercase();
        let place = FOLDERS.iter().find(|(kind, _)| *kind == wanted).map(|(_, name)| folder.join(name)).filter(|path| path.is_dir());
        let path = place.unwrap_or(folder).join(format!("{}.md", file_name(name)));
        return write(&path, &format!("---\ntype: {}\n---\n\n{addition}", kind.trim())).map(|()| true);
    };
    let old = fs::read_to_string(&path)?;
    if text.is_empty() || old.contains(MARK) || old.contains(text) {
        return Ok(false);
    }
    write(&path, &format!("{}{}{addition}", old, if old.is_empty() || old.ends_with("\n\n") { "" }
        else if old.ends_with('\n') { "\n" } else { "\n\n" })).map(|()| true)
}

/// The address that shows a note in Obsidian.
pub fn address(path: &Path) -> String {
    let path: String = path.to_string_lossy().bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
        _ => format!("%{b:02X}"),
    }).collect();
    format!("obsidian://open?path={path}")
}
