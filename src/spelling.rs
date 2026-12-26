//! Finds words in a transcript that look like misheard names.

use std::collections::BTreeMap;

use crate::transcript::{Line, replace_word};

#[derive(Clone, Debug, PartialEq)]
pub struct Suspect {
    pub from: String,
    pub to: String,
    /// Whether both sound the same, and not only similar.
    pub same: bool,
    pub count: usize,
    /// A line with it.
    pub example: String,
}

/// The fewest letters for a comparison to make sense.
const SHORTEST: usize = 4;
/// More would be tedious.
const MOST: usize = 20;

/// Roughly how a word sounds, in German or English.
fn sound(word: &str) -> String {
    let mut word = word.to_lowercase();
    for (from, to) in [("ph", "f"), ("ck", "k"), ("dt", "t"), ("ie", "i"), ("ß", "s"), ("c", "k"), ("q", "k"), ("y", "i"), ("w", "v")] {
        word = word.replace(from, to);
    }
    let mut result = String::new();
    for (i, c) in word.chars().enumerate() {
        if (c != 'h' || i == 0) && !result.ends_with(c) {
            result.push(c);
        }
    }
    result
}

/// How many letters have to be changed, added or removed.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

/// None if they have nothing to do with each other, or whether they sound the same.
fn compare(a: &str, b: &str) -> Option<bool> {
    if a == b {
        return Some(true);
    }
    let (short, long) = (a.chars().count().min(b.chars().count()), a.chars().count().max(b.chars().count()));
    let allowed = match short { 0..5 => 0, 5..8 => 1, _ => 2 };
    (long - short <= allowed && distance(a, b) <= allowed).then_some(false)
}

fn is_name(word: &str) -> bool {
    word.starts_with(char::is_uppercase) && word.chars().count() >= SHORTEST
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

/// What may be a misheard name, those that sound the same first. `right` was looked at before.
pub fn suspects(lines: &[Line], names: &[String], right: &[String]) -> Vec<Suspect> {
    let mut known: Vec<(&str, String)> = Vec::new();
    for word in names.iter().flat_map(|name| words(name)).filter(|word| is_name(word)) {
        if !known.iter().any(|(name, _)| *name == word) {
            known.push((word, sound(word)));
        }
    }
    if known.is_empty() {
        return Vec::new();
    }
    let is_known = |word: &str| known.iter().any(|(name, _)| name.eq_ignore_ascii_case(word)) || right.iter().any(|r| r == word);
    let mut heard: BTreeMap<String, usize> = BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        let all: Vec<_> = words(&line.text).collect();
        for word in all.iter().filter(|word| is_name(word)) {
            heard.entry((*word).into()).or_insert(i);
        }
        for pair in all.windows(2) { // a name can be heard as two words
            let both = pair.join(" ");
            if pair[0].starts_with(char::is_uppercase) && line.text.contains(&both) {
                heard.entry(both).or_insert(i);
            }
        }
    }
    let mut found: Vec<Suspect> = Vec::new();
    for (word, line) in heard {
        let is_pair = word.contains(' ');
        // "Strads Schloss" is about Strad.
        let base = word.strip_suffix('s').filter(|base| is_name(base) && !is_pair);
        if is_known(&word) || base.is_some_and(is_known) {
            continue;
        }
        let best = [base, Some(&*word)].into_iter().flatten().flat_map(|from| {
            let heard = sound(&from.replace(' ', ""));
            known.iter().filter_map(move |(name, wanted)| Some((compare(&heard, wanted)?, from.to_owned(), *name)))
        }).filter(|(same, ..)| *same || !is_pair).max_by_key(|(same, ..)| *same);
        let Some((same, from, to)) = best else { continue };
        if found.iter().any(|f| f.from == from) {
            continue;
        }
        let count = lines.iter().map(|line| replace_word(&line.text, &from, "").1).sum();
        if count > 0 {
            found.push(Suspect { from, to: to.into(), same, count, example: lines[line].text.clone() });
        }
    }
    found.sort_by_key(|f| (!f.same, std::cmp::Reverse(f.count)));
    found.truncate(MOST);
    found
}
