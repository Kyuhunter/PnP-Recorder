//! Asks a service which models it has.

use std::time::Duration;

use serde_json::Value;

use crate::client::{agent, get};

/// The names of models that can write down speech, or else of those that can write texts, newest first.
pub fn list(url: &str, key: Option<&str>, speech: bool) -> Result<Vec<String>, String> {
    let bearer = format!("Bearer {}", key.unwrap_or(""));
    let mut headers = Vec::new();
    if key.is_some() {
        headers.push(("Authorization", &*bearer));
    }
    let claude = url.starts_with("https://api.anthropic.com/") || url.ends_with("/anthropic/v1");
    if claude {
        headers.push(("anthropic-version", "2026-10-21"));
    }
    let address = format!("{url}/models{}", if claude { "?limit=1000" } else { "" });
    let answer = get(&agent(Duration::from_secs(30)), &address, &headers)?;
    let models = answer["data"].as_array().ok_or("The service doesn't say which models it has.")?;
    Ok(names(models, speech))
}

fn names(models: &[Value], speech: bool) -> Vec<String> {
    let mut models: Vec<_> = models.iter().filter(|m| m["active"] != false && !m["deprecation"].is_string()).collect();
    models.sort_by_key(|m| std::cmp::Reverse(m["created"].as_i64())); // stays as it is without dates
    let name = |m: &&Value| m["id"].as_str().map(str::to_owned);
    let mut fitting: Vec<_> = models.iter().filter(|m| fits(m, speech)).filter_map(name).collect();
    if fitting.is_empty() {
        fitting = models.iter().filter_map(name).collect(); // better than nothing
    }
    let mut seen = std::collections::HashSet::new();
    fitting.retain(|name| seen.insert(name.clone()));
    fitting
}

fn fits(model: &Value, speech: bool) -> bool {
    let able = &model["capabilities"][if speech { "audio_transcription" } else { "completion_chat" }];
    if let Some(able) = able.as_bool() {
        return able; // only Mistral says so
    }
    let id = model["id"].as_str().unwrap_or("").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| id.contains(word));
    if speech {
        has(&["whisper", "transcribe", "voxtral"]) && !has(&["realtime"])
    } else {
        !has(&["whisper", "transcribe", "tts", "embed", "image", "dall-e", "sora", "moderation", "realtime", "audio",
            "speech", "guard", "rerank", "flux", "ocr"])
    }
}
