//! Plays a session's tracks together with live volume, and exports mixes.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::flac::{CHANNELS, RATE, Reader};
use crate::pipewire::{Running, command};
use crate::session::Session;

const CHUNK: usize = 2400;
const OUTPUT_DELAY: f64 = 0.15; // roughly what's buffered between us and the speakers

/// Changes speed without changing pitch, by overlapping similar-looking pieces
/// of the input (WSOLA).
pub struct Stretcher {
    speed: f64,
    input: Vec<f32>, // interleaved stereo
    next: f64,       // where the next piece should ideally start, in frames
    natural: usize,  // where the previous piece would have continued
    tail: Vec<f32>,
    window: Vec<f32>,
}

impl Stretcher {
    const HOP: usize = 720; // 15 ms
    const SEARCH: usize = 480; // 10 ms each way

    pub fn new(speed: f64) -> Self {
        let size = 2 * Self::HOP;
        let window = (0..size)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 0.5) / size as f32).cos())
            .collect();
        Self { speed, input: Vec::new(), next: 0.0, natural: 0, window,
            tail: vec![0.0; Self::HOP * CHANNELS] }
    }

    fn similarity(&self, a: usize, b: usize) -> f32 {
        let mono = |i: usize| self.input[2 * i] + self.input[2 * i + 1];
        (0..Self::HOP).step_by(4).map(|i| mono(a + i) * mono(b + i)).sum()
    }

    /// Produce one hop of output, calling `read` to append input as needed.
    pub fn next(&mut self, mut read: impl FnMut(&mut Vec<f32>)) -> Vec<f32> {
        let ideal = self.next as usize;
        let needed = (ideal + Self::SEARCH).max(self.natural) + 2 * Self::HOP;
        while self.input.len() < needed * CHANNELS {
            read(&mut self.input);
        }
        let candidates = ideal.saturating_sub(Self::SEARCH)..=ideal + Self::SEARCH;
        let start = candidates.step_by(2)
            .max_by(|a, b| self.similarity(*a, self.natural).total_cmp(&self.similarity(*b, self.natural)))
            .unwrap_or(ideal);
        let half = Self::HOP * CHANNELS;
        let piece: Vec<f32> = self.input[start * CHANNELS..][..2 * half].iter().enumerate()
            .map(|(i, s)| s * self.window[i / CHANNELS]).collect();
        let out = self.tail.iter().zip(&piece).map(|(a, b)| a + b).collect();
        self.tail.copy_from_slice(&piece[half..]);
        self.natural = start + Self::HOP;
        self.next += Self::HOP as f64 * self.speed;

        let unused = self.natural.min((self.next as usize).saturating_sub(Self::SEARCH));
        self.input.drain(..unused * CHANNELS);
        self.natural -= unused;
        self.next -= unused as f64;
        out
    }
}

/// One stretch of playback, from a seek until pause or the end.
struct Run {
    start: f64,
    speed: f64,
    played: Arc<AtomicU64>, // output frames
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<(), String>>,
}

impl Run {
    fn position(&self) -> f64 {
        let heard = self.played.load(Relaxed) as f64 / RATE as f64 - OUTPUT_DELAY;
        self.start + heard.max(0.0) * self.speed
    }
}

type Gains = Arc<Vec<AtomicU32>>;

fn play(files: &[PathBuf], gains: &Gains, start: f64, length: f64, speed: f64,
    played: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
    let first = (start * RATE as f64) as u64;
    let mut readers = Vec::new();
    for (index, file) in files.iter().enumerate() {
        if file.exists() {
            readers.push((index, Reader::open(file, first)?));
        }
    }
    let mut sink = Running(command("pw-play")
        .args(["--raw", "--format", "s16", "--rate", "48000", "--channels", "2",
            "--latency", "50ms", "-P",
            r#"{"node.name": "dndrec-playback", "application.name": "PnP Recorder"}"#, "-"])
        .stdin(Stdio::piped()).spawn().map_err(|e| format!("Can't run pw-play: {e}"))?);
    let mut speaker = sink.0.stdin.take().unwrap();
    // A small pipe keeps volume changes and the playhead responsive.
    // SAFETY: plain fcntl on a descriptor we own.
    unsafe { libc::fcntl(speaker.as_raw_fd(), libc::F_SETPIPE_SZ, 16384) };

    let mut mix = |out: &mut Vec<f32>| {
        let from = out.len();
        out.resize(from + CHUNK * CHANNELS, 0.0);
        for (index, reader) in &mut readers {
            reader.mix_into(&mut out[from..], f32::from_bits(gains[*index].load(Relaxed)));
        }
    };
    let mut stretcher = (speed != 1.0).then(|| Stretcher::new(speed));
    let total = ((length - start) / speed * RATE as f64) as u64;
    let mut samples = Vec::new();
    let mut bytes = Vec::new();
    while played.load(Relaxed) < total && !stop.load(Relaxed) {
        samples.clear();
        match &mut stretcher {
            Some(stretcher) => samples = stretcher.next(&mut mix),
            None => mix(&mut samples),
        }
        bytes.clear();
        bytes.extend(samples.iter().flat_map(|s| ((s * 32768.0) as i16).to_le_bytes()));
        if speaker.write_all(&bytes).is_err() {
            return Err("Playback stopped: the audio output went away.".into());
        }
        played.fetch_add((samples.len() / CHANNELS) as u64, Relaxed);
    }
    if !stop.load(Relaxed) {
        drop(speaker);
        let _ = sink.0.wait(); // let the last bit play out
    }
    Ok(())
}

#[derive(Default)]
pub struct Player {
    files: Vec<PathBuf>,
    gains: Gains,
    length: f64,
    position: f64,
    speed: f64,
    run: Option<Run>,
    error: String,
}

impl Player {
    pub fn new() -> Self {
        Self { speed: 1.0, ..Self::default() }
    }

    pub fn load(&mut self, session: Option<&Session>) {
        self.pause();
        self.position = 0.0;
        self.length = session.map_or(0.0, Session::length);
        self.files = session.map_or(Vec::new(), |s| s.tracks.iter().map(|t| s.audio_path(t)).collect());
        self.gains = Arc::new(session.map_or(Vec::new(),
            |s| s.tracks.iter().map(|t| AtomicU32::new(t.gain().to_bits())).collect()));
    }

    pub fn set_gain(&self, track: usize, gain: f32) {
        if let Some(slot) = self.gains.get(track) {
            slot.store(gain.to_bits(), Relaxed);
        }
    }

    pub fn playing(&mut self) -> bool {
        if let Some(run) = self.run.take_if(|run| run.thread.is_finished()) {
            self.position = run.position();
            match run.thread.join() {
                Ok(Ok(())) => self.position = self.length,
                Ok(Err(error)) => self.error = error,
                Err(_) => self.error = "Playback failed unexpectedly.".into(),
            }
        }
        self.run.is_some()
    }

    pub fn position(&mut self) -> f64 {
        self.playing();
        self.run.as_ref().map_or(self.position, Run::position).min(self.length)
    }

    pub fn take_error(&mut self) -> String {
        std::mem::take(&mut self.error)
    }

    pub fn play(&mut self) {
        if self.playing() || self.files.is_empty() {
            return;
        }
        if self.position >= self.length - 0.1 {
            self.position = 0.0;
        }
        let (start, length, speed) = (self.position, self.length, self.speed);
        let (files, gains) = (self.files.clone(), self.gains.clone());
        let played = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (counter, stopped) = (played.clone(), stop.clone());
        let thread = thread::spawn(move || play(&files, &gains, start, length, speed, &counter, &stopped));
        self.run = Some(Run { start, speed, played, stop, thread });
    }

    pub fn pause(&mut self) {
        self.position = self.position();
        if let Some(run) = self.run.take() {
            run.stop.store(true, Relaxed);
            let _ = run.thread.join();
        }
    }

    pub fn seek(&mut self, seconds: f64) {
        let resume = self.playing();
        self.pause();
        self.position = seconds.clamp(0.0, self.length);
        if resume && self.position < self.length {
            self.play();
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        let resume = self.playing();
        self.pause();
        self.speed = speed;
        if resume {
            self.play();
        }
    }
}

/// Mixes the audible tracks to one file in the background. This is the one job
/// still given to ffmpeg, which only runs while exporting.
pub struct Export {
    progress: Arc<AtomicU32>, // f32 bits
    cancelled: Arc<AtomicBool>,
    result: Arc<Mutex<Option<String>>>,
}

pub fn codec(path: &Path) -> Option<&'static [&'static str]> {
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "mp3" => Some(&["-c:a", "libmp3lame", "-q:a", "4"]),
        "ogg" | "opus" => Some(&["-c:a", "libopus", "-b:a", "96k"]),
        "flac" => Some(&["-c:a", "flac"]),
        _ => None,
    }
}

impl Export {
    pub fn start(session: &Session, target: &Path) -> Result<Self, String> {
        let codec = codec(target).ok_or("Choose a name ending in .mp3, .ogg or .flac.")?;
        let tracks: Vec<_> = session.tracks.iter()
            .filter(|t| t.gain() > 0.0 && session.audio_path(t).exists()).collect();
        if tracks.is_empty() {
            return Err("Every track is muted, so there is nothing to export.".into());
        }
        // Mixed here, because ffmpeg can't read encrypted tracks.
        let mut readers = Vec::new();
        for track in tracks {
            readers.push((Reader::open(&session.audio_path(track), 0)?, track.gain()));
        }
        let mut ffmpeg = command("ffmpeg");
        ffmpeg.args(["-loglevel", "error", "-y", "-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0",
            "-af", "alimiter=limit=0.95:level=0", "-ar", "48000", "-metadata"])
            .arg(format!("title={}", session.title)).args(codec).arg(target)
            .stdin(Stdio::piped()).stderr(Stdio::piped());

        let export = Self { progress: Arc::default(), cancelled: Arc::default(), result: Arc::default() };
        let (progress, cancelled, result) =
            (export.progress.clone(), export.cancelled.clone(), export.result.clone());
        let (total, target) = ((session.length() * RATE as f64) as usize, target.to_owned());
        // Spawned on the thread that waits for it, since children end with their thread.
        thread::spawn(move || {
            let outcome = ffmpeg.spawn().map_err(|e| format!("Can't run ffmpeg: {e}")).and_then(|child| {
                let mut child = Running(child);
                let mut input = child.0.stdin.take().unwrap();
                let (mut samples, mut bytes, mut done) = (Vec::new(), Vec::new(), 0);
                while done < total && !cancelled.load(Relaxed) {
                    let frames = (total - done).min(RATE / 2);
                    samples.clear();
                    samples.resize(frames * CHANNELS, 0.0);
                    readers.iter_mut().for_each(|(reader, gain)| reader.mix_into(&mut samples, *gain));
                    bytes.clear();
                    bytes.extend(samples.iter().flat_map(|s: &f32| s.to_le_bytes()));
                    if input.write_all(&bytes).is_err() {
                        break; // ffmpeg says why
                    }
                    done += frames;
                    progress.store((done as f32 / total as f32).to_bits(), Relaxed);
                }
                drop(input);
                if cancelled.load(Relaxed) {
                    drop(child);
                    let _ = std::fs::remove_file(&target);
                    return Ok(());
                }
                let mut message = String::new();
                let _ = child.0.stderr.take().unwrap().read_to_string(&mut message);
                match child.0.wait() {
                    Ok(status) if status.success() => Ok(()),
                    _ => {
                        let _ = std::fs::remove_file(&target);
                        Err(if message.is_empty() { "ffmpeg failed".into() } else { message })
                    }
                }
            });
            *result.lock().unwrap() = Some(outcome.err().unwrap_or_default());
        });
        Ok(export)
    }

    pub fn progress(&self) -> f32 {
        f32::from_bits(self.progress.load(Relaxed))
    }

    /// None while running, then an error message or an empty string.
    pub fn result(&self) -> Option<String> {
        self.result.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }
}
