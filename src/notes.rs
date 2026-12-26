//! Tags in notes: what a line is about, and whether it's only for the one who wrote it.
//!
//! Notes stay plain text, so tags also work when they are typed, and in Obsidian.

/// What a note can be about, and its tag.
pub const CATEGORIES: [(&str, &str); 9] = [("No category", ""), ("Character", "character"), ("Place", "place"),
    ("Faction", "faction"), ("Item", "item"), ("Quest", "quest"), ("Lore", "lore"), ("Quote", "quote"), (SECRET, "secret")];
/// The category that is always private.
pub const SECRET: &str = "Secret";

fn has_tag(line: &str, tag: &str) -> bool {
    let line = line.to_lowercase();
    line.match_indices(&format!("#{tag}")).any(|(at, found)| {
        !line[..at].ends_with(|c: char| c.is_alphanumeric())
            && !line[at + found.len()..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_'))
    })
}

/// Whether this line may only be in the app and in Obsidian.
pub fn is_private(line: &str) -> bool {
    has_tag(line, "private") || has_tag(line, "secret")
}

/// A note with the tags for its category, which counts from 0, and its visibility.
pub fn tagged(text: &str, category: usize, private: bool) -> String {
    let mut text = text.trim().to_owned();
    let tag = CATEGORIES.get(category).map_or("", |(_, tag)| tag);
    if !tag.is_empty() && !has_tag(&text, tag) {
        text += &format!(" #{tag}");
    }
    if private && !is_private(&text) {
        text += " #private";
    }
    text.trim().into()
}

fn heading(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    (level > 0 && line[level..].starts_with(' ')).then_some(level)
}

/// What others may see, such as language models and players. Leaves out private lines
/// with everything indented below them, and private headings with their section.
pub fn shared(text: &str) -> String {
    let (mut below, mut section) = (None, None);
    text.lines().filter(|line| {
        if let Some(level) = heading(line) {
            section.take_if(|hidden| level <= *hidden);
        }
        if section.is_some() || line.trim().is_empty() {
            return section.is_none();
        }
        let indent: usize = line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum();
        if below.is_some_and(|hidden| indent > hidden) {
            return false;
        }
        let private = is_private(line);
        below = private.then_some(indent);
        if private {
            section = heading(line);
        }
        !private
    }).collect::<Vec<_>>().join("\n")
}
