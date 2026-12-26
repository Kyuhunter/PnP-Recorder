//! Finds a page of the campaign while playing. All of it happens on this computer.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ask::words;
use crate::notebook;

/// How many results to show.
const MOST: usize = 10;

pub struct Entry {
    pub name: String,
    pub text: String,
    pub private: bool,
    pub path: PathBuf,
    /// Both as they are compared.
    title: String,
    content: String,
}

fn plain(text: &str) -> String {
    words(text).collect::<Vec<_>>().join(" ")
}

/// Everything there is about a campaign, private pages too: only its owner sees this.
pub fn load(root: &Path, campaign: &str) -> Vec<Entry> {
    notebook::notes(&notebook::campaign_folder(root, campaign)).into_iter().filter_map(|path| {
        let text = fs::read_to_string(&path).ok()?;
        let shown = notebook::body(&text).lines().filter(|line| !line.starts_with(notebook::MARK)).collect::<Vec<_>>().join("\n");
        let (name, shown) = (notebook::stem(&path), shown.replace("[[", "").replace("]]", "").replace("**", ""));
        Some(Entry { title: plain(&name), content: format!(" {}", plain(&shown)), private: notebook::is_private(&text),
            text: shown.trim().into(), name, path })
    }).collect()
}

/// Which entries fit, best first.
pub fn find(entries: &[Entry], query: &str) -> Vec<usize> {
    let query = plain(query);
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = entries.iter().enumerate().filter_map(|(i, entry)| {
        let said = entry.content.matches(&format!(" {query}")).count();
        let rank = if entry.title == query { 0 }
            else if entry.title.starts_with(&query) { 1 }
            else if entry.title.contains(&format!(" {query}")) { 2 }
            else if entry.title.contains(&query) { 3 }
            else if said > 0 { 4 }
            else { return None };
        Some((rank, std::cmp::Reverse(said), &entry.title, i))
    }).collect();
    found.sort();
    found.into_iter().take(MOST).map(|(.., i)| i).collect()
}
