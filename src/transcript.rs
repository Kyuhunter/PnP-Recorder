//! Transcripts, and the separate program that makes them (see transcribe/).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use serde::{Deserialize, Serialize};

use crate::privacy::Level;
use crate::pipewire::{Running, command};
use crate::npcs;
use crate::session::{Session, format_time};
use crate::ask::{Question, words};
use crate::summary::Prompt;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub speaker: String,
    /// The file of the track it was said in.
    #[serde(default)]
    pub track: String,
    pub text: String,
    /// Whom the game master speaks as.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub npc: String,
    /// Words that the model wasn't sure about, and how sure it was, from 0 to 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsure: Vec<(String, f32)>,
    /// Someone has corrected or confirmed the text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    /// What a better model heard, if it was asked and disagrees. Empty: no words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

/// Where a line was. What was said there is forgotten.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Span {
    pub track: String,
    pub start: f64,
    pub end: f64,
}

impl Line {
    pub fn span(&self) -> Span {
        Span { track: self.track.clone(), start: self.start, end: self.end }
    }
}

impl Span {
    /// Whether a line is about the same moment. A new transcript can divide speech a bit differently.
    fn is(&self, line: &Line) -> bool {
        // Encrypting a track changes only its extension.
        Path::new(&self.track).file_stem() == Path::new(&line.track).file_stem()
            && self.end.min(line.end) - self.start.max(line.start) > 0.5 * (self.end - self.start).max(line.end - line.start)
    }
}

/// How many passages of a session people are asked to check at most.
const CHECKS: usize = 40;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    /// What made it, for people to read.
    pub model: String,
    pub lines: Vec<Line>,
    /// Whether a model has looked for those whom the game master speaks as.
    #[serde(default)]
    pub npcs: bool,
    /// Lines that people have removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Span>,
    /// What people have replaced in the whole session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<(String, String)>,
}

impl Transcript {
    pub fn load(folder: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(folder.join("transcript.json")).ok()?).ok()
    }

    /// Load a session's transcript, with the names its tracks have now.
    pub fn load_for(session: &Session) -> std::io::Result<Option<Self>> {
        let Some(mut transcript) = Self::load(&session.folder) else { return Ok(None) };
        let before = transcript.clone();
        for line in &mut transcript.lines {
            let track = session.tracks.iter().find(|track| match &*line.track {
                "" => session.speaker(track) == line.speaker, // made by an older version
                // Encrypting a track changes only its extension.
                file => Path::new(&track.file).file_stem() == Path::new(file).file_stem(),
            });
            if let Some(track) = track {
                line.track.clone_from(&track.file);
                line.speaker = session.in_game_name(track).into();
                if session.role(track).1 && !line.npc.is_empty() {
                    line.speaker += &format!(" as {}", line.npc);
                }
            }
        }
        if transcript != before {
            transcript.save(&session.folder)?;
        }
        Ok(Some(transcript))
    }

    /// Replace a word everywhere, and return how often it was there.
    pub fn replace(&mut self, from: &str, to: &str) -> usize {
        self.lines.iter_mut().map(|line| {
            let (text, count) = replace_word(&line.text, from, to);
            line.text = text;
            line.npc = replace_word(&line.npc, from, to).0;
            line.other = line.other.take().map(|other| replace_word(&other, from, to).0);
            line.unsure.retain(|(word, _)| count == 0 || word != from);
            count
        }).sum()
    }

    /// Replace a word, also if this session is transcribed again.
    pub fn replace_for_good(&mut self, from: &str, to: &str) {
        self.replace(from, to);
        self.replaced.push((from.into(), to.into()));
    }

    /// Change what was said in a line, or remove the line if that's nothing.
    pub fn correct(&mut self, index: usize, text: &str) {
        let Some(line) = self.lines.get_mut(index) else { return };
        if text.is_empty() {
            self.removed.push(line.span());
            self.lines.remove(index);
            return;
        }
        line.fixed |= line.text != text || !line.unsure.is_empty();
        line.text = text.into();
        line.unsure.clear(); // someone has looked at it
        line.other = None;
    }

    /// Take over what people have done to an earlier transcript of the same session. `tracks` were transcribed now.
    pub fn keep(&mut self, old: &Self, tracks: &[&str]) {
        for (from, to) in &old.replaced {
            self.replace(from, to);
        }
        (self.replaced, self.removed) = (old.replaced.clone(), old.removed.clone());
        self.lines.retain(|line| !old.removed.iter().any(|span| span.is(line)));
        for fixed in old.lines.iter().filter(|line| line.fixed) {
            let span = fixed.span();
            if let Some(line) = self.lines.iter_mut().find(|line| span.is(line)) {
                *line = Line { speaker: line.speaker.clone(), track: line.track.clone(), ..fixed.clone() };
            } else if tracks.iter().any(|track| Path::new(track).file_stem() == Path::new(&fixed.track).file_stem()) {
                self.lines.push(fixed.clone());
            }
        }
        let mut complete = true;
        for line in self.lines.iter_mut().filter(|line| npcs::by_gm(line)) {
            match old.lines.iter().find(|before| npcs::by_gm(before) && before.span().is(line)) {
                Some(before) => line.npc.clone_from(&before.npc),
                None => complete = false,
            }
        }
        self.npcs = old.npcs && complete;
        self.lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    }

    /// Doubtful lines that no better model was asked about.
    pub fn wants_opinion(&self) -> bool {
        !is_accurate(&self.model) && self.lines.iter().any(|line| !line.unsure.is_empty() && line.other.is_none())
    }

    /// Note what a better model heard in a doubtful line. If it's the same, there is nothing to check.
    pub fn compare(&mut self, span: &Span, heard: &str) {
        let Some(line) = self.lines.iter_mut().find(|line| line.span() == *span && !line.unsure.is_empty()) else { return };
        if words(heard).eq(words(&line.text)) {
            line.unsure.clear();
        } else {
            line.other = Some(heard.into());
        }
    }

    /// The lines that need a check, those with the greatest doubts first.
    pub fn doubtful(&self) -> Vec<usize> {
        let least = |i: &usize| self.lines[*i].unsure.iter().map(|(_, sure)| *sure).fold(1.0, f32::min);
        let mut lines: Vec<_> = (0..self.lines.len()).filter(|i| !self.lines[*i].unsure.is_empty()).collect();
        lines.sort_by(|a, b| least(a).total_cmp(&least(b)));
        lines
    }

    /// Forget all but the greatest doubts. Nobody would check hundreds of lines.
    pub fn limit_doubts(&mut self) {
        for i in self.doubtful().into_iter().skip(CHECKS) {
            self.lines[i].unsure.clear();
        }
    }

    /// Save for the app, and as text for people.
    pub fn save(&self, folder: &Path) -> std::io::Result<()> {
        let temporary = folder.join("transcript.tmp");
        let text: String = self.lines.iter()
            .map(|line| format!("[{}] {}: {}\n", format_time(line.start), line.speaker, line.text)).collect();
        fs::write(&temporary, text)?;
        fs::rename(&temporary, folder.join("transcript.txt"))?;
        fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temporary, folder.join("transcript.json"))
    }
}

/// Replace whole words, also with an "s" at the end as in "Strahds Schloss".
pub fn replace_word(text: &str, from: &str, to: &str) -> (String, usize) {
    let (mut result, mut count, mut done) = (String::new(), 0, 0);
    if from.is_empty() {
        return (text.into(), 0);
    }
    for (at, _) in text.match_indices(from) {
        let rest = &text[at + from.len()..];
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        if !text[..at].ends_with(char::is_alphanumeric) && !rest.starts_with(char::is_alphanumeric) {
            result += &text[done..at];
            result += to;
            done = at + from.len();
            count += 1;
        }
    }
    (result + &text[done..], count)
}

/// The local model that is asked for a second opinion.
pub const ACCURATE: &str = "large-v3-turbo-q5_0";

/// Whether a model is at least as good as the one for second opinions.
pub fn is_accurate(model: &str) -> bool {
    model.contains("large-v3")
}

/// Models that run on this computer, best suited first.
pub struct LocalModel {
    pub name: &'static str,
    pub label: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

pub const LOCAL_MODELS: [LocalModel; 3] = [
    LocalModel { name: "small-q5_1", label: "Fast – good quality (190 MB)", bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb" },
    LocalModel { name: "large-v3-turbo-q5_0", label: "Accurate – many times slower (574 MB)", bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2" },
    LocalModel { name: "base-q5_1", label: "Rough – very fast (60 MB)", bytes: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898" },
];

/// Online services that are set up for you: name, address and model.
pub const SERVICES: [(&str, &str, &str); 4] = [
    ("OpenAI", "https://api.openai.com/v1", "gpt-transcribe"),
    ("Groq", "https://api.groq.com/openai/v1", "whisper-large-v3-turbo"),
    ("Mistral", "https://api.mistral.ai/v1", "voxtral-small-transcribe-3-1"),
    ("IONOS", "https://openai.inference.de-txl.ionos.com/v1", "openai/whisper-large-v3"),
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Local { model: String },
    /// Any service with an OpenAI-compatible interface.
    Online { url: String, model: String },
}

/// The last choices made, to offer them again.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Choices {
    pub online: bool,
    pub local_model: String,
    pub url: String,
    pub online_model: String,
    /// A code such as "de". Empty: detect it.
    pub language: String,
    /// Ask the accurate model about uncertain passages afterwards.
    pub opinion: bool,
}

impl Default for Choices {
    fn default() -> Self {
        let (_, url, model) = SERVICES[0];
        Self { online: false, local_model: LOCAL_MODELS[0].name.into(), url: url.into(),
            online_model: model.into(), language: "de".into(), opinion: false }
    }
}

impl Choices {
    pub fn engine(&self) -> Engine {
        if self.online {
            Engine::Online { url: self.url.trim().trim_end_matches('/').into(), model: self.online_model.trim().into() }
        } else {
            Engine::Local { model: self.local_model.clone() }
        }
    }
}

/// The host of an address that voices and keys may be sent to: encrypted, or on
/// this computer.
pub fn allowed_host(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty() && !h.contains('@'))?;
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    (scheme == "https" || (scheme == "http" && ["localhost", "127.0.0.1", "[::1]"].contains(&name))).then_some(host)
}

/// Whether to ask the accurate model about uncertain passages.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Opinion {
    #[default]
    None,
    /// After the transcription.
    After,
    /// Instead of a transcription.
    Only,
}

/// Sent to the program on its input, so that a key is never visible to others.
#[derive(Serialize, Deserialize)]
pub struct Request {
    /// What the engine has to comply with. Has no default, so that it can't be forgotten.
    pub privacy: Level,
    pub session: PathBuf,
    pub engine: Engine,
    pub language: String,
    /// Keys for encrypted audio.
    #[serde(default)]
    pub audio_keys: Vec<String>,
    /// Names that are likely to be heard.
    #[serde(default)]
    pub names: Vec<String>,
    /// Get an answer to this and save it as the summary, instead of transcribing.
    #[serde(default)]
    pub summary: Option<Prompt>,
    /// Save the answer as suggestions for pages instead.
    #[serde(default)]
    pub pages: bool,
    /// Report the answer to `summary` instead of saving it, and note its cost under this name.
    #[serde(default)]
    pub reply: Option<String>,
    /// Before the summary, note whom the game master speaks as.
    #[serde(default)]
    pub npcs: Option<Prompt>,
    /// What to replace in the finished transcript.
    #[serde(default)]
    pub corrections: Vec<(String, String)>,
    /// Answer this instead. `session` doesn't matter then.
    #[serde(default)]
    pub question: Option<Question>,
    #[serde(default)]
    pub opinion: Opinion,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum Report {
    /// What is happening, and how much of it is done, from 0 to 1. Below 0 if unknown.
    Progress { text: String, done: f32 },
    /// The transcript or summary has been saved.
    Finished,
    /// The answer to a question, and what was looked at for it.
    Answer { text: String, found: String },
    Failed { text: String },
    /// Something that is less important didn't work. The work goes on.
    Note { text: String },
}

/// A transcription or summary in progress. Dropping it cancels it; what has been
/// transcribed is kept for the next attempt.
pub struct Job {
    pub session: PathBuf,
    pub summary: bool,
    pub pages: bool,
    pub opinion: bool,
    _child: Running,
    reports: Receiver<Report>,
}

fn helper() -> Command {
    let beside = std::env::current_exe().ok().map(|path| path.with_file_name("pnp-transcribe"));
    let program = std::env::var_os("PNP_TRANSCRIBE").map(PathBuf::from)
        .or_else(|| beside.filter(|path| path.exists())).unwrap_or("pnp-transcribe".into());
    command(&program.to_string_lossy())
}

/// Ask a service which models it has, for speech or for texts. This takes a moment.
pub fn list_models(url: &str, speech: bool) -> Result<Vec<String>, String> {
    let output = helper().args(["models", if speech { "speech" } else { "text" }, url]).stdout(Stdio::piped()).output()
        .map_err(|e| format!("pnp-transcribe could not be started: {e}"))?;
    serde_json::from_slice(&output.stdout).unwrap_or(Err("The program stopped unexpectedly.".into()))
}

impl Job {
    pub fn start(request: &Request) -> std::io::Result<Self> {
        let mut child = helper().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (mut input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let child = Running(child);
        writeln!(input, "{}", serde_json::to_string(request)?)?;
        let (sender, reports) = channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(report) = serde_json::from_str(&line) {
                    let _ = sender.send(report);
                }
            }
            let _ = sender.send(Report::Failed { text: "The program stopped unexpectedly.".into() });
        });
        Ok(Self { session: request.session.clone(), summary: request.summary.is_some(), pages: request.pages, opinion: request.opinion == Opinion::Only, _child: child, reports })
    }

    pub fn next(&self) -> Option<Report> {
        self.reports.try_recv().ok()
    }
}
