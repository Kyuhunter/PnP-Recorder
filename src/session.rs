//! Sessions on disk: a folder with session.json, FLAC tracks and waveform data.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::capture::Capture;
use crate::steps::Todo;
use crate::flac::BLOCKS_PER_SEC;
use crate::notes;
use crate::pipewire::{Kind, Source};
use crate::summary;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    /// What Discord or the system calls it.
    pub name: String,
    /// The name given to it by hand, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
    /// Whom this person plays, if anyone.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub character: String,
    /// Whether this is the game master, whose character doesn't count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gm: bool,
    /// Recognises a person or a device in other sessions.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub identity: String,
    pub file: String,
    #[serde(default = "full_volume")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    /// Whether this is a microphone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mic: bool,
}

/// Marks the track of the person whose microphone is recorded too.
pub const OWN: &str = " (Discord)";

fn full_volume() -> f32 {
    1.0
}

/// The identity of someone on Discord.
pub fn discord_identity(user: u64) -> String {
    format!("discord:{user}")
}

impl Track {
    pub fn new(name: &str, file: String, identity: String) -> Self {
        Self { name: name.into(), renamed: None, character: String::new(), gm: false, identity, file, volume: 1.0, muted: false, mic: false }
    }

    pub fn shown_name(&self) -> &str {
        self.renamed.as_deref().unwrap_or(&self.name)
    }

    pub fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Marker {
    pub time: f64,
    #[serde(default)]
    pub text: String,
}

/// The campaign a session belongs to, and which session of it this is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Campaign {
    pub name: String,
    pub number: u32,
}

impl Campaign {
    pub fn default_title(&self) -> String {
        format!("{} #{} - {}", self.name, self.number, local_time("%Y-%m-%d"))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Session {
    #[serde(skip)]
    pub folder: PathBuf,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub campaign: Option<Campaign>,
    #[serde(default)]
    pub created: String,
    /// What the person who recorded it calls themselves in the settings.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recorder: String,
    /// Whether automatic deletion must leave this session alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_audio: bool,
    /// Whether a note was written about it. If that is gone, it was deleted on purpose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub noted: bool,
    /// A checksum of the summary that was approved, and of the one that was posted in Discord.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approved: String,
    /// The same for the notes, which players can ask about.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approved_notes: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub posted: String,
    /// Whether the approved summary still has to be posted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub to_post: bool,
    /// Missing while recording, and after a crash.
    pub duration: Option<f64>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Notes from players that nobody has approved yet. Nothing else uses them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<Offer>,
    /// Steps of the checklist that aren't wanted here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Todo>,
    /// Whether someone has decided on the suggestions for pages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pages_done: bool,
}

/// A note that a player sent in Discord.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Offer {
    pub user: u64,
    pub from: String,
    pub text: String,
    /// When, if it was during the recording.
    pub time: Option<f64>,
}

/// How many notes of one player can wait.
const OFFERS: usize = 10;

impl Session {
    pub fn create(library: &Path, title: &str, campaign: Option<Campaign>) -> io::Result<Self> {
        fs::create_dir_all(library)?;
        let stamp = local_time("%Y-%m-%d %H-%M-%S");
        let mut folder = library.join(&stamp);
        let mut attempt = 1;
        while let Err(error) = fs::create_dir(&folder) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            attempt += 1;
            folder = library.join(format!("{stamp} ({attempt})"));
        }
        let title = match &campaign {
            _ if !title.is_empty() => title.into(),
            Some(campaign) => campaign.default_title(),
            None => local_time("Session %d %b %Y"),
        };
        let session = Self { folder, title, campaign, created: days_ago(0), recorder: String::new(), approved: String::new(), approved_notes: String::new(), posted: String::new(), to_post: false,
            keep_audio: false, noted: false, duration: None, notes: String::new(), tracks: Vec::new(), markers: Vec::new(), offers: Vec::new(), skipped: Vec::new(), pages_done: false };
        session.save()?;
        Ok(session)
    }

    pub fn load(folder: &Path) -> io::Result<Self> {
        let mut session: Self = serde_json::from_slice(&fs::read(folder.join("session.json"))?)?;
        session.folder = folder.into();
        if session.title.is_empty() {
            session.title = folder.file_name().unwrap_or_default().to_string_lossy().into();
        }
        if session.duration.is_none() { // the app was killed: measure what was saved
            let blocks = session.tracks.iter()
                .filter_map(|t| fs::metadata(session.peaks_path(t)).ok())
                .map(|m| m.len() / 2).max().unwrap_or(0);
            session.duration = Some(blocks as f64 / BLOCKS_PER_SEC as f64);
        }
        Ok(session)
    }

    pub fn list(library: &Path) -> Vec<Self> {
        let mut sessions: Vec<_> = fs::read_dir(library).into_iter().flatten().flatten()
            .filter_map(|entry| Self::load(&entry.path()).ok()).collect();
        sessions.sort_by(|a, b| b.created.cmp(&a.created));
        sessions
    }

    pub fn save(&self) -> io::Result<()> {
        let temporary = self.folder.join("session.json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temporary, self.folder.join("session.json"))
    }

    /// Put it into another campaign, or into none. A title that was made by the app follows.
    pub fn move_to(&mut self, campaign: Option<Campaign>) {
        let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
        let is_date = |text: &str| text.len() == 10 && text.split('-').all(digits);
        let by_app = match &self.campaign {
            Some(old) => self.title.strip_prefix(&format!("{} #{} - ", old.name, old.number)).is_some_and(is_date),
            None if self.title.strip_prefix("Session ").is_some_and(is_date) => true,
            None => {
                let words: Vec<_> = self.title.split(' ').collect();
                words.len() == 4 && words[0] == "Session" && digits(words[1]) && digits(words[3])
            }
        };
        if by_app && let Some(date) = self.created.get(..10) {
            self.title = match &campaign {
                Some(new) => format!("{} #{} - {date}", new.name, new.number),
                None => format!("Session {date}"),
            };
        }
        self.campaign = campaign;
    }

    pub fn length(&self) -> f64 {
        self.duration.unwrap_or(0.0)
    }

    /// Who is heard in a track. The bot knows the name of whoever uses the
    /// microphone, because it records them too.
    pub fn speaker<'a>(&'a self, track: &'a Track) -> &'a str {
        let own = |t: &&Track| t.name.ends_with(OWN);
        // With several microphones, nobody knows which one is whose.
        let mic = track.mic && track.renamed.is_none() && self.tracks.iter().filter(|t| t.mic).count() == 1;
        let person = mic || own(&track);
        let track = if mic { self.tracks.iter().find(own).unwrap_or(track) } else { track };
        track.renamed.as_deref().or((person && !self.recorder.is_empty()).then_some(&self.recorder))
            .unwrap_or(track.name.strip_suffix(OWN).unwrap_or(&track.name))
    }

    /// The character of whoever is heard in a track, and whether they are the game master.
    /// The same person can have several tracks.
    pub fn role<'a>(&'a self, track: &'a Track) -> (&'a str, bool) {
        let name = self.speaker(track);
        std::iter::once(track).chain(self.tracks.iter().filter(|t| self.speaker(t) == name))
            .find(|t| t.gm || !t.character.is_empty()).map_or(("", false), |t| if t.gm { ("", true) } else { (&t.character, false) })
    }

    /// Who is heard, with their role, like "Ben (Thorin)" or "Dana (GM)".
    pub fn label(&self, track: &Track) -> String {
        let name = self.speaker(track);
        match self.role(track) {
            (_, true) => format!("{name} (GM)"),
            (character, _) if character.is_empty() || character == name => name.into(),
            (character, _) => format!("{name} ({character})"),
        }
    }

    /// What transcripts call whoever is heard: their character, "GM", or their own name if there is neither.
    pub fn in_game_name<'a>(&'a self, track: &'a Track) -> &'a str {
        match self.role(track) {
            (_, true) => "GM",
            ("", _) => self.speaker(track),
            (character, _) => character,
        }
    }

    /// Who plays whom, like "Ben plays Thorin, Dana is the game master".
    pub fn cast(&self) -> String {
        self.roles().into_iter().map(|role| match role {
            (name, _, true) => format!("{name} is the game master"),
            (name, character, _) if character.is_empty() || character == name => name.into(),
            (name, character, _) => format!("{name} plays {character}"),
        }).collect::<Vec<_>>().join(", ")
    }

    /// Whether any character or game master is known.
    pub fn has_roles(&self) -> bool {
        self.roles().iter().any(|(_, character, gm)| *gm || !character.is_empty())
    }

    /// Set the role of whoever is heard in a track, in all of their tracks. Returns which these are.
    pub fn set_role(&mut self, index: usize, character: &str, gm: bool) -> Vec<usize> {
        let Some(name) = self.tracks.get(index).map(|track| self.speaker(track)) else { return Vec::new() };
        let same: Vec<_> = (0..self.tracks.len()).filter(|i| self.speaker(&self.tracks[*i]) == name).collect();
        for i in &same {
            (self.tracks[*i].character, self.tracks[*i].gm) = (character.trim().into(), gm);
        }
        same
    }

    /// Everyone whose name is known, with their character and whether they are the game master.
    pub fn roles(&self) -> Vec<(&str, &str, bool)> {
        let mut roles: Vec<(&str, &str, bool)> = Vec::new();
        for track in &self.tracks {
            let (name, (character, gm)) = (self.speaker(track), self.role(track));
            let known = self.is_known(track) || gm || !character.is_empty();
            if known && !roles.iter().any(|role| role.0 == name) {
                roles.push((name, character, gm));
            }
        }
        roles
    }

    /// Tracks can also be named after devices or apps.
    fn is_known(&self, track: &Track) -> bool {
        track.file.starts_with("bot-") || track.renamed.is_some() || self.speaker(track) != track.name
    }

    /// Everyone whose name is known.
    pub fn people(&self) -> Vec<&str> {
        self.roles().into_iter().map(|role| role.0).collect()
    }

    /// The name given to someone the last time they took part, preferably in the
    /// same campaign, where they may play someone else.
    pub fn usual_name(&self, identity: &str, name: &str) -> Option<String> {
        self.others().iter().find_map(|session| session.track_of(identity, name)).and_then(|track| track.renamed.clone())
    }

    /// A new track with the usual name, and the role from the last session of the same campaign.
    pub fn with_usual(&self, mut track: Track) -> Track {
        let others = self.others();
        let find = |session: &&Self| session.track_of(&track.identity, &track.name).is_some();
        let renamed = others.iter().find(find).and_then(|s| s.track_of(&track.identity, &track.name)?.renamed.clone());
        let campaign = |session: &Self| session.campaign.as_ref().map(|c| c.name.clone());
        let last = others.iter().filter(|s| campaign(s).is_some() && campaign(s) == campaign(self)).find(find);
        if let Some((character, gm)) = last.and_then(|s| Some(s.role(s.track_of(&track.identity, &track.name)?))) {
            (track.character, track.gm) = (character.into(), gm);
        }
        track.renamed = renamed;
        track
    }

    /// The track of someone or something. Older sessions only have names.
    fn track_of(&self, identity: &str, name: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| if t.identity.is_empty() { t.name == name } else { t.identity == identity })
    }

    /// All other sessions, those of the same campaign first, and then the latest first.
    fn others(&self) -> Vec<Self> {
        let mut others = Self::list(self.folder.parent().unwrap_or(Path::new("")));
        others.retain(|session| session.folder != self.folder);
        let campaign = |session: &Self| session.campaign.as_ref().map(|c| c.name.clone());
        others.sort_by_key(|session| campaign(session) != campaign(self)); // keeps the order otherwise
        others
    }

    /// Give a track another name. An empty one brings back the default.
    pub fn rename_track(&mut self, index: usize, name: &str) {
        let Some(track) = self.tracks.get_mut(index) else { return };
        let name = name.trim();
        track.renamed = (!name.is_empty() && name != track.name).then(|| name.into());
    }

    /// Let markers like "Ben joined" follow a new name.
    pub fn rename_in_markers(&mut self, old: &str, new: &str) {
        for marker in &mut self.markers {
            if let Some(what @ (" joined" | " left")) = marker.text.strip_prefix(old) {
                marker.text = format!("{new}{what}");
            }
        }
    }

    pub fn audio_path(&self, track: &Track) -> PathBuf {
        self.folder.join(&track.file)
    }

    fn peaks_path(&self, track: &Track) -> PathBuf {
        self.audio_path(track).with_extension("peaks")
    }

    /// Waveform peaks as half-precision floats.
    pub fn peaks(&self, track: &Track) -> Vec<u16> {
        let bytes = fs::read(self.peaks_path(track)).unwrap_or_default();
        bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect()
    }

    /// Whether there is nothing in the notes that players may not ask about yet. Private lines don't count.
    pub fn are_notes_approved(&self) -> bool {
        let notes = notes::shared(&self.notes);
        notes.trim().is_empty() || self.approved_notes == summary::checksum(&notes)
    }

    /// Whether the summary is approved the way it is now. Any change needs a new look.
    pub fn is_approved(&self) -> bool {
        let text = summary::load(&self.folder);
        !text.trim().is_empty() && self.approved == summary::checksum(&text)
    }

    /// Add a line to the notes, with its time.
    /// Let a player's note wait for approval. False if too many of theirs do.
    pub fn offer(&mut self, offer: Offer) -> bool {
        let free = self.offers.iter().filter(|o| o.user == offer.user).count() < OFFERS;
        if free {
            self.offers.push(offer);
        }
        free
    }

    /// Put a player's note among the others, or drop it.
    pub fn decide(&mut self, index: usize, accept: bool) {
        if index >= self.offers.len() {
            return;
        }
        let Offer { from, text, time, .. } = self.offers.remove(index);
        match time {
            _ if !accept => {}
            Some(time) => self.add_note(time, &format!("{from}: {text}")),
            None => {
                if !self.notes.is_empty() && !self.notes.ends_with('\n') {
                    self.notes.push('\n');
                }
                self.notes += &format!("- {from}: {text}\n");
            }
        }
    }

    pub fn add_note(&mut self, time: f64, text: &str) {
        if !self.notes.is_empty() && !self.notes.ends_with('\n') {
            self.notes.push('\n');
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        self.notes += &format!("- {} {text}\n", format_time(time));
    }

    /// Add a marker and return its position in the list.
    pub fn add_marker(&mut self, time: f64, text: &str) -> usize {
        let time = (time * 100.0).round() / 100.0;
        let index = self.markers.partition_point(|m| m.time <= time);
        self.markers.insert(index, Marker { time, text: text.into() });
        index
    }

    fn add_track(&mut self, source: &Source, extension: &str) -> Track {
        let file = format!("{:02}-{}.{extension}", self.tracks.len() + 1, slug(&source.name));
        let track = Track { mic: source.kind == Kind::Mic, ..self.with_usual(Track::new(&source.name, file, source.key.clone())) };
        self.tracks.push(track.clone());
        track
    }
}

/// A name that is safe in a file name.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(40);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "track".into() } else { slug.into() }
}

/// The extension of new audio files.
pub fn extension(encrypted: bool) -> &'static str {
    if encrypted { crate::vault::EXTENSION } else { "flac" }
}

/// A session in progress. Sources can be added while it runs.
pub struct Recording {
    pub session: Session,
    /// When it would have begun without any pauses.
    pub started: Instant,
    /// Since when it is paused.
    pub paused: Option<Instant>,
    /// Whether new tracks are encrypted. The key has to be ready.
    pub encrypted: bool,
}

impl Recording {
    pub fn start(library: &Path, title: &str, campaign: Option<Campaign>) -> io::Result<Self> {
        let session = Session::create(library, title, campaign)?;
        Ok(Self { session, started: Instant::now(), paused: None, encrypted: false })
    }

    /// The length so far, without pauses.
    pub fn elapsed(&self) -> f64 {
        (self.paused.unwrap_or_else(Instant::now) - self.started).as_secs_f64()
    }

    pub fn pause<'a>(&mut self, captures: impl Iterator<Item = &'a Capture>) {
        captures.for_each(Capture::pause);
        self.paused.get_or_insert_with(Instant::now);
    }

    pub fn resume<'a>(&mut self, captures: impl Iterator<Item = &'a Capture>) {
        let Some(paused) = self.paused.take() else { return };
        self.started += paused.elapsed();
        captures.for_each(|capture| capture.resume(self.started));
    }

    pub fn add(&mut self, capture: &Capture) -> io::Result<()> {
        let track = self.session.add_track(&capture.source, extension(self.encrypted));
        let (audio, peaks) = (self.session.audio_path(&track), self.session.peaks_path(&track));
        capture.start_writing(&audio, &peaks, self.started, self.paused.is_some())?;
        self.session.save()
    }

    /// Stop all tracks. Returns the session and any problems.
    pub fn stop<'a>(mut self, captures: impl Iterator<Item = &'a Capture>) -> (Session, Vec<String>) {
        let duration = self.elapsed();
        let mut errors: Vec<_> = captures
            .map(|c| (c, c.stop_writing(duration)))
            .filter(|(_, error)| !error.is_empty())
            .map(|(c, error)| format!("{}: {error}", c.source.name))
            .collect();
        errors.extend(self.close(duration));
        (self.session, errors)
    }

    /// Mark the session as complete, after its tracks are. Returns any problem.
    pub fn close(&mut self, duration: f64) -> Option<String> {
        self.session.duration = Some(duration);
        self.session.save().err().map(|error| format!("Saving the session failed: {error}"))
    }
}

pub fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A time in the format of `Session::created`, which sorts by age.
pub fn days_ago(days: u32) -> String {
    time_ago("%Y-%m-%dT%H:%M:%S", i64::from(days) * 86400)
}

pub fn local_time(format: &str) -> String {
    time_ago(format, 0)
}

fn time_ago(format: &str, seconds: i64) -> String {
    let format = std::ffi::CString::new(format).unwrap();
    let mut buffer = [0u8; 64];
    // SAFETY: all pointers are valid for the calls, and strftime is given the
    // buffer's true size.
    let length = unsafe {
        let now = libc::time(std::ptr::null_mut()) - seconds;
        let mut parts = std::mem::zeroed();
        libc::localtime_r(&now, &mut parts);
        libc::strftime(buffer.as_mut_ptr().cast(), buffer.len(), format.as_ptr(), &parts)
    };
    String::from_utf8_lossy(&buffer[..length]).into()
}
