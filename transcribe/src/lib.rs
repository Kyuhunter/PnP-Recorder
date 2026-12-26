//! Turns a recorded session into a transcript, one track at a time, so that it's
//! always clear who said what.

pub mod chat;
pub mod client;
pub mod local;
pub mod models;
pub mod speech;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::thread;

use pnp_recorder::capture::from_half;
use pnp_recorder::session::Session;
use pnp_recorder::transcript::{Engine, Line, Span, Transcript, replace_word};
use pnp_recorder::flac::BLOCKS_PER_SEC;
use serde::{Deserialize, Serialize};

use client::Client;
use speech::{Said, Turn, assign, find_turns, is_sound, pack, seconds, wav};

const PARTIAL: &str = "transcript.partial";
/// How many requests an online service gets at once.
const PARALLEL: usize = 4;

/// Work that is already done, so that an interruption costs nothing.
struct Partial {
    file: File,
    done: HashMap<String, Vec<Said>>,
}

#[derive(Serialize, Deserialize)]
struct Done {
    request: String,
    texts: Vec<Said>,
}

impl Partial {
    /// `kind` describes the model and settings. Results of others are discarded.
    fn open(folder: &Path, kind: &str) -> std::io::Result<Self> {
        let path = folder.join(PARTIAL);
        let mut done = HashMap::new();
        let mut lines = File::open(&path).ok().into_iter().flat_map(|f| BufReader::new(f).lines().map_while(Result::ok));
        if lines.next().as_deref() == Some(kind) {
            done.extend(lines.filter_map(|line| serde_json::from_str::<Done>(&line).ok()).map(|d| (d.request, d.texts)));
        }
        // Written anew, because the last line may be incomplete.
        let mut partial = Self { file: File::create(&path)?, done: HashMap::new() };
        writeln!(partial.file, "{kind}")?;
        partial.file = OpenOptions::new().append(true).open(&path)?;
        for (request, texts) in done {
            partial.add(request, texts)?;
        }
        Ok(partial)
    }

    fn add(&mut self, request: String, texts: Vec<Said>) -> std::io::Result<()> {
        let done = Done { request, texts };
        writeln!(self.file, "{}", serde_json::to_string(&done)?)?;
        self.done.insert(done.request, done.texts);
        Ok(())
    }
}

/// Transcribe all tracks that aren't muted. `corrections` are replaced in what is new.
pub fn run(folder: &Path, client: &Client, engine: &Engine, language: &str, corrections: &[(String, String)], progress: &dyn Fn(f32))
    -> Result<(), String> {
    let session = Session::load(folder).map_err(|e| format!("Can't read the session: {e}"))?;
    let mut turns: Vec<Turn> = Vec::new();
    for (index, track) in session.tracks.iter().enumerate().filter(|(_, t)| !t.muted) {
        let peaks: Vec<f32> = session.peaks(track).into_iter().map(from_half).collect();
        turns.extend(find_turns(index, &peaks));
    }
    if turns.is_empty() {
        return Err("There is no speech in the tracks that aren't muted.".into());
    }
    let requests = pack(turns, client.has_times());
    let key = |request: &[Turn]| {
        let spans: Vec<_> = request.iter().map(|t| format!("{}-{}", t.start, t.end)).collect();
        format!("{} {}", session.tracks[request[0].track].file, spans.join(" "))
    };
    let length = |request: &[Turn]| request.iter().map(Turn::blocks).sum::<usize>();
    let total: usize = requests.iter().map(|r| length(r)).sum();
    let kind = serde_json::to_string(&(engine, language)).map_err(|e| e.to_string())?;
    let problem = |e: std::io::Error| format!("Can't save the transcript: {e}");
    let mut partial = Partial::open(folder, &kind).map_err(problem)?;

    let open: Vec<&Vec<Turn>> = requests.iter().filter(|r| !partial.done.contains_key(&key(r))).collect();
    let mut finished = total - open.iter().map(|r| length(r)).sum::<usize>();
    progress(finished as f32 / total as f32);
    let next = AtomicUsize::new(0);
    let (sender, results) = channel();
    let workers = if matches!(engine, Engine::Online { .. }) { PARALLEL } else { 1 };
    thread::scope(|scope| {
        for _ in 0..workers {
            let (sender, next, open, session) = (sender.clone(), &next, &open, &session);
            scope.spawn(move || {
                while let Some(request) = open.get(next.fetch_add(1, Relaxed)) {
                    let path = session.audio_path(&session.tracks[request[0].track]);
                    let result = wav(&path, request).and_then(|wav| client.transcribe(&wav))
                        .map(|pieces| assign(request, &pieces));
                    let failed = result.is_err();
                    if sender.send((*request, result)).is_err() || failed {
                        next.store(open.len(), Relaxed); // the others needn't go on
                        return;
                    }
                }
            });
        }
        drop(sender);
        let mut outcome = Ok(());
        for (request, result) in results {
            match result {
                Ok(texts) => {
                    partial.add(key(request), texts).map_err(problem)?;
                    finished += length(request);
                    progress(finished as f32 / total as f32);
                }
                Err(error) => outcome = outcome.and(Err(error)),
            }
        }
        outcome
    })?;

    let mut lines: Vec<Line> = Vec::new();
    for request in &requests {
        for (turn, said) in request.iter().zip(&partial.done[&key(request)]) {
            if !is_sound(&said.text) {
                lines.push(Line { npc: String::new(), start: seconds(turn.start), end: seconds(turn.end),
                    speaker: session.in_game_name(&session.tracks[turn.track]).into(), text: said.text.clone(), unsure: said.unsure.clone(), fixed: false, other: None,
                    track: session.tracks[turn.track].file.clone() });
            }
        }
    }
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    let model = match engine {
        Engine::Local { model } => format!("{model} on this computer"),
        Engine::Online { url, model } => format!("{model} at {}",
            pnp_recorder::transcript::allowed_host(url).unwrap_or(url)),
    };
    let mut transcript = Transcript { model, lines, ..Transcript::default() };
    for (from, to) in corrections {
        transcript.replace(from, to);
    }
    if let Some(old) = Transcript::load(folder) {
        let tracks: Vec<&str> = session.tracks.iter().filter(|t| !t.muted).map(|t| t.file.as_str()).collect();
        transcript.keep(&old, &tracks);
    }
    transcript.limit_doubts();
    transcript.save(folder).map_err(problem)?;
    let _ = fs::remove_file(folder.join(PARTIAL));
    Ok(())
}

/// Let a better model listen to the passages that the first one wasn't sure about.
pub fn second_opinion(folder: &Path, client: &Client, corrections: &[(String, String)], progress: &dyn Fn(f32)) -> Result<(), String> {
    let session = Session::load(folder).map_err(|e| format!("Can't read the session: {e}"))?;
    let transcript = Transcript::load(folder).ok_or("There is no transcript.")?;
    let blocks = |time: f64| (time * BLOCKS_PER_SEC as f64).round() as usize;
    let mut open: Vec<(Turn, Span)> = transcript.lines.iter().filter(|l| !l.unsure.is_empty() && l.other.is_none()).filter_map(|line| {
        let track = session.tracks.iter().position(|t| Path::new(&t.file).file_stem() == Path::new(&line.track).file_stem())?;
        Some((Turn { track, start: blocks(line.start), end: blocks(line.end) }, line.span()))
    }).collect();
    open.sort_by_key(|(turn, _)| (turn.track, turn.start));
    let total = open.len().max(1);
    let mut spans = open.iter().map(|(_, span)| span);
    let mut done = 0;
    progress(0.0);
    // One by one, because at the edges of several passages, words can end up in the wrong one.
    for request in pack(open.iter().map(|(turn, _)| *turn).collect(), false) {
        let path = session.audio_path(&session.tracks[request[0].track]);
        let said = wav(&path, &request).and_then(|wav| client.transcribe(&wav)).map(|pieces| assign(&request, &pieces))?;
        // Saved every time, so that nothing is lost if this is cancelled.
        let mut transcript = Transcript::load(folder).ok_or("There is no transcript.")?;
        for (said, span) in said.iter().zip(&mut spans) {
            let mut text = if is_sound(&said.text) { String::new() } else { said.text.clone() };
            for (from, to) in corrections.iter().chain(&transcript.replaced) {
                text = replace_word(&text, from, to).0;
            }
            transcript.compare(span, &text);
        }
        transcript.save(folder).map_err(|e| format!("Can't save the transcript: {e}"))?;
        done += request.len();
        progress(done as f32 / total as f32);
    }
    Ok(())
}
