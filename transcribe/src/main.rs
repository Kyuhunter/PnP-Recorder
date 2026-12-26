//! Started by the recorder. Takes a request on its input and reports progress.

use std::cell::Cell;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pnp_recorder::{ask, npcs, pages};
use pnp_recorder::costs::{self, Usage};
use pnp_recorder::service_key;
use pnp_recorder::settings::Settings;
use pnp_recorder::vault::{self, Key};
use pnp_recorder::transcript::{ACCURATE, Engine, Opinion, Report, Request, Transcript, allowed_host};
use pnp_recorder::summary::{self, Prompt};
use pnp_transcribe::client::Client;
use pnp_transcribe::{chat, local, models, run, second_opinion};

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

fn work() -> Result<(), String> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
    let request: Request = serde_json::from_str(&line).map_err(|_| "This program is started by PnP Recorder.")?;
    vault::prefer(Settings::load().encryption.store);
    request.audio_keys.iter().filter_map(|key| Key::from_recovery(key)).for_each(|key| vault::remember(&key));
    if request.opinion == Opinion::Only {
        return ask_accurate(&request);
    }
    transcribe(&request)?;
    if request.opinion == Opinion::After && let Err(text) = ask_accurate(&request) {
        report(&Report::Note { text }); // there is a transcript anyway
    }
    Ok(())
}

/// Ask the accurate model on this computer about what the transcript isn't sure of.
fn ask_accurate(request: &Request) -> Result<(), String> {
    if !Transcript::load(&request.session).is_some_and(|transcript| transcript.wants_opinion()) {
        return Ok(());
    }
    let file = local::model_file(ACCURATE, &progress("Downloading the accurate model"))?;
    report(&Report::Progress { text: "Loading the accurate model".into(), done: 0.0 });
    let server = local::Server::start(&file)?;
    let language = request.language.trim();
    let client = Client::new(&server.url, ACCURATE, if language.is_empty() { "auto" } else { language }, None).expect(&request.names);
    second_opinion(&request.session, &client, &request.corrections, &progress("Getting a second opinion"))
}

fn transcribe(request: &Request) -> Result<(), String> {
    let language = request.language.trim();
    let run = |client: &Client, progress: &dyn Fn(f32)| run(&request.session, client, &request.engine, language, &request.corrections, progress);
    match &request.engine {
        Engine::Local { model } => {
            let file = local::model_file(model, &progress("Downloading the model"))?;
            report(&Report::Progress { text: "Loading the model".into(), done: 0.0 });
            let server = local::Server::start(&file)?;
            let client = Client::new(&server.url, model, if language.is_empty() { "auto" } else { language }, None)
                .expect(&request.names);
            run(&client, &progress("Transcribing"))
        }
        Engine::Online { url, model } => {
            let host = allowed_host(url).ok_or("The address must start with https://.")?;
            request.privacy.check(url, model)?; // the app has checked it too
            if model.is_empty() {
                return Err("Please enter a model.".into());
            }
            let key = service_key::load(host);
            if key.is_none() && url.starts_with("https") {
                return Err(format!("There is no API key for {host} yet. Please enter one in the settings."));
            }
            let log_costs = |what: &str, usage: Usage| {
                let _ = costs::log(what, url, model, usage); // not worth failing for
            };
            let ask_model = |what: &str, prompt: &Prompt| chat::ask(url, model, key.as_deref(), prompt,
                &|sent, received| log_costs(what, Usage { sent, received, seconds: 0.0 }));
            if let Some(question) = &request.question {
                report(&Report::Progress { text: "Searching".into(), done: -1.0 });
                let (text, found) = ask::answer(question, &|prompt| ask_model("questions", prompt))?;
                report(&Report::Answer { text, found });
                return Ok(());
            }
            if let (Some(prompt), Some(what)) = (&request.summary, &request.reply) {
                let text = ask_model(what, prompt)?;
                report(&Report::Answer { text, found: String::new() });
                return Ok(());
            }
            if let Some(prompt) = &request.npcs {
                report(&Report::Progress { text: "Looking for whom the game master speaks as".into(), done: -1.0 });
                if let Err(text) = npcs::note(&request.session, prompt, &|prompt| ask_model("NPCs in transcripts", prompt)) {
                    report(&Report::Note { text }); // the summary matters more
                }
            }
            if let Some(prompt) = &request.summary {
                report(&Report::Progress { text: if request.pages { "Looking for news about your pages" } else { "Summarising" }.into(), done: -1.0 });
                let text = ask_model(if request.pages { "page updates" } else { "summaries" }, prompt)?;
                if request.pages {
                    let suggestions = pages::parse(&text, &request.names)?;
                    return pages::save(&request.session, &suggestions).map_err(|e| format!("Can't save the suggestions: {e}"));
                }
                return summary::save(&request.session, &text).map_err(|e| format!("Can't save the summary: {e}"));
            }
            let client = Client::new(url, model, language, key.clone()).expect(&request.names);
            // The app may stop this program at any time, so note costs along the way.
            let (show, heard) = (progress("Transcribing"), Cell::new(0.0));
            let note = |least: f64| {
                heard.set(heard.get() + client.take_heard());
                if heard.get() > least {
                    log_costs("transcripts", Usage { seconds: heard.take(), ..Usage::default() });
                }
            };
            let result = run(&client, &|done| { note(60.0); show(done) });
            note(0.0);
            result
        }
    }
}

/// Print the models of a service as JSON: `models speech <url>` or `models text <url>`.
fn list_models(kind: &str, url: &str) {
    let models = allowed_host(url).ok_or("The address must start with https://.".to_owned())
        .and_then(|host| models::list(url, service_key::load(host).as_deref(), kind == "speech"));
    println!("{}", serde_json::to_string(&models).unwrap());
}

fn main() {
    pnp_recorder::guard::start();
    pnp_recorder::guard::hide_memory(); // it will hold keys
    // SAFETY: called before any other thread exists. One heap instead of one per
    // thread keeps memory use down.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    if let [command, kind, url] = &arguments[..] && command == "models" {
        return list_models(kind, url);
    }
    report(&match work() {
        Ok(()) => Report::Finished,
        Err(text) => Report::Failed { text },
    });
}
