//! Asks a language model for a text.

use std::time::Duration;

use pnp_recorder::summary::Prompt;
use serde_json::{Value, json};

use crate::client::{agent, post};

/// Anthropic's models need a limit. This leaves room for thinking.
const LIMIT: u32 = 32_000;

/// `used` is told how many tokens were sent and received, even if the answer is of no use.
pub fn ask(url: &str, model: &str, key: Option<&str>, prompt: &Prompt, used: &dyn Fn(u64, u64)) -> Result<String, String> {
    // A model on this computer can take very long.
    let agent = agent(Duration::from_secs(4 * 3600));
    let bearer = format!("Bearer {}", key.unwrap_or(""));
    let mut headers = vec![("Content-Type", "application/json")];
    if key.is_some() {
        headers.push(("Authorization", &bearer));
    }
    let claude = url.starts_with("https://api.anthropic.com/") || url.ends_with("/anthropic/v1");
    let (path, body) = if claude {
        headers.push(("anthropic-version", "2026-10-21"));
        ("messages", json!({ "model": model, "max_tokens": LIMIT, "system": prompt.system,
            "messages": [{ "role": "user", "content": prompt.user }] }))
    } else {
        ("chat/completions", json!({ "model": model, "messages": [{ "role": "system", "content": prompt.system },
            { "role": "user", "content": prompt.user }] }))
    };
    let answer = post(&agent, &format!("{url}/{path}"), &headers, body.to_string().as_bytes(), 4)?;
    let count = |names: [&str; 2]| names.iter().find_map(|name| answer["usage"][*name].as_u64()).unwrap_or(0);
    used(count(["input_tokens", "prompt_tokens"]), count(["output_tokens", "completion_tokens"]));
    read(&answer, prompt)
}

fn read(answer: &Value, prompt: &Prompt) -> Result<String, String> {
    let choice = &answer["choices"][0];
    // Claude's and Mistral's models put their thoughts and the text into separate parts.
    let content = if choice.is_null() { &answer["content"] } else { &choice["message"]["content"] };
    let text = match content.as_array() {
        Some(parts) => parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect(),
        None => content.as_str().unwrap_or("").to_owned(),
    };
    match answer["stop_reason"].as_str().or(choice["finish_reason"].as_str()) {
        Some("max_tokens" | "length" | "model_context_window_exceeded") =>
            return Err("The model stopped before its text was complete. Ask for a shorter one, or use another model.".into()),
        Some("refusal" | "content_filter") => return Err("The model declined to work on this.".into()),
        _ => {}
    }
    // Some local servers silently drop what is too long for the model.
    let sent = prompt.system.len() + prompt.user.len();
    if answer["usage"]["prompt_tokens"].as_u64().is_some_and(|read| read > 0 && (read as usize) < sent / 8) {
        return Err("The model has only read a part of the material, because its context is too small. Give it a larger \
            context, or use another model.".into());
    }
    // Some models think aloud first.
    let text = text.trim();
    let text = text.strip_prefix("<think>").and_then(|t| t.split_once("</think>")).map_or(text, |(_, t)| t.trim());
    if text.is_empty() { Err("The model answered with nothing.".into()) } else { Ok(text.into()) }
}
