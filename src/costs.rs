//! What online services cost: a price list, estimates, and a log of what was used.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::session::days_ago;
use crate::settings;
use crate::transcript::allowed_host;

/// When the prices below were looked up.
pub const CHECKED: &str = "December 2026";
/// Models rarely answer with more than this, including their thoughts.
const ANSWER: u64 = 4000;

/// In US dollars, without tax.
enum Price {
    /// Per million tokens, sent and received.
    Tokens(f64, f64),
    /// The same, and what it is for requests with more tokens than this.
    Long(f64, f64, u64, f64, f64),
    /// Per minute of audio, with a minimum per request in seconds.
    Minute(f64, f64),
}
use Price::{Long, Minute, Tokens};

const CLAUDE: &str = "api.anthropic.com";
const OPENAI: &str = "api.openai.com";
const GROQ: &str = "api.groq.com";
const MISTRAL: &str = "api.mistral.ai";
const IONOS: &str = "openai.inference.de-txl.ionos.com";

const PRICES: &[(&str, &[&str], Price)] = &[
    (CLAUDE, &["claude-fable-5-2"], Tokens(8.0, 40.0)),
    (CLAUDE, &["claude-fable-5-1", "claude-fable-5"], Tokens(10.0, 50.0)),
    (CLAUDE, &["claude-opus-5-6", "claude-opus-5-5"], Tokens(4.0, 20.0)),
    (CLAUDE, &["claude-opus-5", "claude-opus-4-8", "claude-opus-4-7", "claude-opus-4-6", "claude-opus-4-5"], Tokens(5.0, 25.0)),
    (CLAUDE, &["claude-sonnet-5-6", "claude-sonnet-5-5", "claude-sonnet-5"], Tokens(2.0, 10.0)),
    (CLAUDE, &["claude-sonnet-4-6"], Tokens(3.0, 15.0)),
    (CLAUDE, &["claude-haiku-5-5"], Long(0.1, 0.5, 100_000, 0.5, 2.5)),
    (CLAUDE, &["claude-haiku-4-5"], Tokens(1.0, 5.0)),
    (OPENAI, &["gpt-6.3-astra", "gpt-6.2-astra"], Long(8.0, 40.0, 272_000, 16.0, 60.0)),
    (OPENAI, &["gpt-6-astra"], Long(10.0, 50.0, 272_000, 20.0, 75.0)),
    (OPENAI, &["gpt-6.2-sol", "gpt-6.1-sol", "gpt-6-sol"], Long(2.0, 10.0, 272_000, 4.0, 15.0)),
    (OPENAI, &["gpt-6.1-terra"], Long(1.0, 5.0, 272_000, 2.0, 7.5)),
    (OPENAI, &["gpt-6-luna"], Long(0.1, 0.5, 272_000, 0.2, 0.75)),
    (OPENAI, &["gpt-5.6-sol"], Long(5.0, 30.0, 272_000, 10.0, 45.0)),
    (OPENAI, &["gpt-5.6-terra"], Long(2.0, 12.0, 272_000, 4.0, 18.0)),
    (OPENAI, &["gpt-5.6-luna"], Long(0.2, 1.2, 272_000, 0.4, 1.8)),
    (OPENAI, &["gpt-transcribe"], Minute(0.0045, 0.0)),
    (OPENAI, &["gpt-4o-transcribe", "gpt-4o-transcribe-diarize"], Minute(0.006, 0.0)),
    (OPENAI, &["gpt-4o-mini-transcribe"], Minute(0.003, 0.0)),
    (GROQ, &["openai/gpt-oss-120b"], Tokens(0.33, 0.71)),
    (GROQ, &["openai/gpt-oss-20b"], Tokens(0.17, 0.36)),
    (GROQ, &["qwen/qwen3.8-27b"], Tokens(0.8, 4.0)),
    (GROQ, &["whisper-large-v3"], Minute(0.111 / 60.0, 10.0)),
    (GROQ, &["whisper-large-v3-turbo"], Minute(0.04 / 60.0, 10.0)),
    (MISTRAL, &["mistral-large-4", "mistral-large-4-0", "mistral-large", "mistral-large-latest"], Tokens(0.7, 2.1)),
    (MISTRAL, &["mistral-5-flash", "mistral-5-0-flash"], Tokens(0.21, 0.6)),
    (MISTRAL, &["mistral-5-nano", "mistral-5-0-nano"], Tokens(0.105, 0.3)),
    (MISTRAL, &["mistral-small-4-0-26-03", "mistral-small-2603", "mistral-small-latest"], Tokens(0.15, 0.6)),
    (MISTRAL, &["voxtral-small-transcribe-3-1"], Minute(0.004, 0.0)),
    (MISTRAL, &["voxtral-mini-transcribe-3-1"], Minute(0.0035, 0.0)),
    (IONOS, &["openai/gpt-oss-120b"], Tokens(0.17, 0.71)),
    (IONOS, &["Qwen/Qwen3.8-27B"], Tokens(0.45, 2.7)),
    (IONOS, &["Qwen/Qwen3.5-397B-A17B"], Tokens(0.67, 4.0)),
    (IONOS, &["Qwen/Qwen3.5-9B"], Tokens(0.11, 0.17)),
    (IONOS, &["mistralai/Mistral-Small-24B-Instruct"], Tokens(0.11, 0.33)),
    (IONOS, &["meta-llama/Llama-3.3-70B-Instruct"], Tokens(0.71, 0.71)),
    (IONOS, &["openai/whisper-large-v3"], Minute(0.0028, 0.0)),
];

/// What was used of a model.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Usage {
    pub sent: u64, // tokens
    pub received: u64,
    /// Of audio.
    pub seconds: f64,
}

fn price(host: &str, model: &str) -> Option<&'static Price> {
    // Names may end with a date, such as 20261225 or 2026-12-25.
    let dated = |name: &str| model.strip_prefix(name).and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|rest| rest.starts_with("20") && rest.replace('-', "").len() == 8 && rest.chars().all(|c| c.is_ascii_digit() || c == '-'));
    PRICES.iter().find(|(at, names, _)| *at == host && names.iter().any(|name| *name == model || dated(name))).map(|(.., price)| price)
}

/// The price in dollars, if it is known.
pub fn dollars(host: &str, model: &str, usage: Usage) -> Option<f64> {
    let tokens = |sent: f64, received: f64| (usage.sent as f64 * sent + usage.received as f64 * received) / 1e6;
    match *price(host, model)? {
        Long(.., limit, sent, received) if usage.sent > limit => Some(tokens(sent, received)),
        Tokens(sent, received) | Long(sent, received, ..) => Some(tokens(sent, received)),
        Minute(minute, _) => Some(usage.seconds / 60.0 * minute),
    }
}

/// The least that is charged for a request with audio, in seconds.
pub fn minimum(host: &str, model: &str) -> f64 {
    if let Some(Minute(_, seconds)) = price(host, model) { *seconds } else { 0.0 }
}

pub fn show(dollars: f64) -> String {
    if dollars > 0.0 && dollars < 0.01 { "less than $0.01".into() } else { format!("${dollars:.2}") }
}

/// A sentence about what a request will cost. Empty for models on this computer.
fn estimate(url: &str, model: &str, usage: Usage) -> String {
    let Some(host) = allowed_host(url).filter(|_| url.starts_with("https")) else { return String::new() };
    match dollars(host, model, usage) {
        Some(dollars) if dollars < 0.01 => " Costs less than $0.01.".into(),
        Some(dollars) => format!(" Costs about {}.", show(dollars)),
        None => " The app doesn't know its price.".into(),
    }
}

/// For a text of this many bytes.
pub fn estimate_text(url: &str, model: &str, bytes: usize) -> String {
    estimate(url, model, Usage { sent: bytes as u64 / 3, received: ANSWER, seconds: 0.0 })
}

pub fn estimate_speech(url: &str, model: &str, seconds: f64) -> String {
    estimate(url, model, Usage { seconds, ..Usage::default() })
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Entry {
    pub time: String,
    /// "transcripts", "summaries", "page updates", "recaps", "preparations", "imports" or "questions".
    pub what: String,
    pub host: String,
    pub model: String,
    #[serde(flatten)]
    pub usage: Usage,
    /// Missing if the price isn't known.
    pub dollars: Option<f64>,
}

fn path() -> PathBuf {
    settings::folder().join("costs.jsonl")
}

/// Note what was used, unless it was a model on this computer.
pub fn log(what: &str, url: &str, model: &str, usage: Usage) -> io::Result<()> {
    let Some(host) = allowed_host(url).filter(|_| url.starts_with("https")) else { return Ok(()) };
    let entry = Entry { time: days_ago(0), what: what.into(), host: host.into(), model: model.into(), usage,
        dollars: dollars(host, model, usage) };
    fs::create_dir_all(settings::folder())?;
    // In one piece, because several programs may do this at the same time.
    let line = serde_json::to_string(&entry)? + "\n";
    OpenOptions::new().create(true).append(true).open(path())?.write_all(line.as_bytes())
}

pub fn load() -> Vec<Entry> {
    fs::read_to_string(path()).unwrap_or_default().lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// What was spent this month, last month and in total. `now` begins with the year and month.
pub fn overview(entries: &[Entry], now: &str) -> String {
    let month = now.get(..7).unwrap_or("");
    let before = match (now.get(..4).and_then(|y| y.parse::<u32>().ok()), now.get(5..7).and_then(|m| m.parse::<u32>().ok())) {
        (Some(year), Some(1)) => format!("{}-12", year - 1),
        (Some(year), Some(month)) => format!("{year}-{:02}", month - 1),
        _ => String::new(),
    };
    let sum = |start: &str| {
        let mut parts: BTreeMap<&str, f64> = BTreeMap::new();
        for entry in entries.iter().filter(|entry| entry.time.starts_with(start)) {
            *parts.entry(&entry.what).or_default() += entry.dollars.unwrap_or(0.0);
        }
        let total = show(parts.values().fold(0.0, |sum, dollars| sum + dollars));
        parts.retain(|_, dollars| *dollars > 0.0);
        let parts: Vec<_> = parts.iter().map(|(what, dollars)| format!("{what} {}", show(*dollars))).collect();
        if parts.len() < 2 { total } else { format!("{total} ({})", parts.join(", ")) }
    };
    if entries.is_empty() {
        return "Nothing so far".into();
    }
    let mut text = format!("This month: {}\nLast month: {}\nIn total: {}", sum(month), sum(&before), sum(""));
    let unknown = entries.iter().filter(|entry| entry.dollars.is_none()).count();
    if unknown > 0 {
        text += &format!("\nNot included: {unknown} request{} to models whose price the app doesn't know", if unknown == 1 { "" } else { "s" });
    }
    text
}
