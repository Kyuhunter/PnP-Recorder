//! Started by the recorder. Takes a request on its input and reports progress.

use std::io::Write;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pnp_recorder::pipewire::command;
use pnp_recorder::settings::Settings;
use pnp_recorder::vault::{self, Key};
use pnp_recorder::transcript::{Engine, Report, Request, allowed_host};
use pnp_recorder::summary;
use pnp_transcribe::client::Client;
use pnp_transcribe::{chat, local, run};

fn report(report: &Report) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", serde_json::to_string(report).unwrap()).and_then(|()| out.flush());
}

/// Report progress, but not more often than anyone can see.
fn progress(text: &str) -> impl Fn(f32) {
    let last: Mutex<Option<Instant>> = Mutex::new(None);
    move |done| {
        let mut last = last.lock().unwrap();
        if last.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) || done >= 1.0 {
            *last = Some(Instant::now());
            report(&Report::Progress { text: text.into(), done });
        }
    }
}

/// Where the key for a service is kept in the password store.
fn secret(host: &str) -> [&str; 6] {
    ["service", "pnp-recorder", "kind", "transcription-key", "host", host]
}

fn save_key(host: &str, key: &str) -> Result<(), String> {
    let mut child = command("secret-tool").arg("store").arg(format!("--label=PnP Recorder key for {host}"))
        .args(secret(host)).stdin(Stdio::piped()).spawn().map_err(|e| format!("Can't run secret-tool: {e}"))?;
    let written = child.stdin.take().unwrap().write_all(key.as_bytes());
    match child.wait() {
        Ok(status) if status.success() && written.is_ok() => Ok(()),
        _ => Err("The API key could not be saved in your password store.".into()),
    }
}

fn load_key(host: &str) -> Option<String> {
    let output = command("secret-tool").arg("lookup").args(secret(host)).stdout(Stdio::piped()).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()).filter(|key| !key.is_empty())
}

fn transcribe() -> Result<(), String> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
    let request: Request = serde_json::from_str(&line).map_err(|_| "This program is started by PnP Recorder.")?;
    vault::prefer(Settings::load().encryption.store);
    request.audio_keys.iter().filter_map(|key| Key::from_recovery(key)).for_each(|key| vault::remember(&key));
    let language = request.language.trim();
    match &request.engine {
        Engine::Local { model } => {
            let file = local::model_file(model, &progress("Downloading the model"))?;
            report(&Report::Progress { text: "Loading the model".into(), done: 0.0 });
            let server = local::Server::start(&file)?;
            let client = Client::new(&server.url, model, if language.is_empty() { "auto" } else { language }, None)
                .expect(&request.names);
            run(&request.session, &client, &request.engine, language, &progress("Transcribing"))
        }
        Engine::Online { url, model } => {
            let host = allowed_host(url).ok_or("The address must start with https://.")?;
            if model.is_empty() {
                return Err("Please enter a model.".into());
            }
            let key = match request.key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
                Some(key) => { save_key(host, key)?; Some(key.to_owned()) }
                None => load_key(host),
            };
            if key.is_none() && url.starts_with("https") {
                return Err(format!("There is no API key for {host} yet. Please enter one."));
            }
            if let Some(prompt) = &request.summary {
                report(&Report::Progress { text: "Summarising".into(), done: -1.0 });
                let text = chat::ask(url, model, key.as_deref(), prompt)?;
                return summary::save(&request.session, &text).map_err(|e| format!("Can't save the summary: {e}"));
            }
            let client = Client::new(url, model, language, key).expect(&request.names);
            run(&request.session, &client, &request.engine, language, &progress("Transcribing"))
        }
    }
}

fn main() {
    // SAFETY: called before any other thread exists. One heap instead of one per
    // thread keeps memory use down.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    report(&match transcribe() {
        Ok(()) => Report::Finished,
        Err(text) => Report::Failed { text },
    });
}
