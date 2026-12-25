//! Captures one source, meters it, and optionally writes it to a FLAC file.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::flac::{BLOCK, BLOCKS_PER_SEC, CHANNELS, Encoder};
use crate::pipewire::{Graph, NODE_PREFIX, Running, Source, command};

pub const SAMPLES: usize = BLOCK * CHANNELS;
pub type Block = Box<[i16; SAMPLES]>;

/// Half-precision floats keep waveform files small. Only 0..=1 is needed, and in
/// that range they sort like integers, so peaks can be compared undecoded.
pub fn to_half(value: f32) -> u16 {
    if value < 2f32.powi(-14) {
        return (value * 2f32.powi(24)).round() as u16;
    }
    let exponent = value.log2().floor();
    let mantissa = ((value / exponent.exp2() - 1.0) * 1024.0).round();
    (((exponent as i32 + 15) << 10) + mantissa as i32) as u16
}

pub fn from_half(half: u16) -> f32 {
    let mantissa = f32::from(half & 0x3FF);
    match i32::from(half >> 10 & 0x1F) {
        0 => mantissa * 2f32.powi(-24),
        exponent => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15),
    }
}

/// Keeps a track in step with the session clock.
///
/// Sources may stall, restart, or run on slightly different clocks. For each
/// block that arrives this decides how many to write: 1 normally, 0 to drop it,
/// or more to insert silence first. Small drift is only corrected while the
/// source is quiet, so words aren't clipped.
#[derive(Default)]
pub struct Aligner {
    pub written: u64,
    lags: VecDeque<f64>,
}

impl Aligner {
    const QUIET: f32 = 0.01;
    const JUMP: f64 = 12.0; // blocks (600 ms) behind: a real gap, fill it at once
    const DRIFT: f64 = 1.5;
    const HISTORY: usize = 100;

    pub fn push(&mut self, elapsed: f64, peak: f32) -> u64 {
        let lag = elapsed * BLOCKS_PER_SEC as f64 - (self.written + 1) as f64;
        if self.lags.len() == Self::HISTORY {
            self.lags.pop_front();
        }
        self.lags.push_back(lag);
        let mut count = 1;
        if lag > Self::JUMP {
            count += lag as u64;
        } else if self.lags.len() == Self::HISTORY {
            // Blocks arrive late, never early, so the minimum is the true lag.
            let true_lag = self.lags.iter().copied().fold(f64::INFINITY, f64::min);
            let quiet = peak < Self::QUIET;
            if true_lag > Self::DRIFT && quiet {
                count = 2;
            } else if true_lag < -Self::DRIFT && (quiet || true_lag < -Self::JUMP) {
                count = 0;
            }
        }
        if count != 1 {
            self.lags.clear();
        }
        self.written += count;
        count
    }
}

enum Message {
    Silence(u64),
    Audio(Block, f32),
}

/// Encodes on its own thread, so a slow disk can't make us lose audio.
pub struct TrackWriter {
    started: Instant,
    paused: bool,
    aligner: Aligner,
    sender: Sender<Message>,
    thread: JoinHandle<()>,
    error: Arc<Mutex<String>>,
}

impl TrackWriter {
    pub fn create(audio: &Path, peaks: &Path, started: Instant) -> std::io::Result<Self> {
        let (encoder, peaks) = (Encoder::create(audio)?, File::create(peaks)?);
        let (sender, receiver) = channel();
        let error = Arc::new(Mutex::new(String::new()));
        let report = error.clone();
        let thread = thread::spawn(move || {
            if let Err(error) = write_track(encoder, peaks, &receiver) {
                *report.lock().unwrap() = format!("writing failed: {error}");
                receiver.iter().for_each(drop); // drain, so memory stays bounded
            }
        });
        Ok(Self { started, paused: false, aligner: Aligner::default(), sender, thread, error })
    }

    fn push(&mut self, block: Block, peak: f32) {
        if self.paused {
            return;
        }
        let count = self.aligner.push(self.started.elapsed().as_secs_f64(), peak);
        if count > 1 {
            let _ = self.sender.send(Message::Silence(count - 1));
        }
        if count > 0 {
            let _ = self.sender.send(Message::Audio(block, peak));
        }
    }

    /// Append exactly this, for sources that do their own timing.
    pub fn append(&mut self, block: Block) {
        let loudest = block.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        self.aligner.written += 1;
        let _ = self.sender.send(Message::Audio(block, f32::from(loudest) / 32768.0));
    }

    pub fn append_silence(&mut self, blocks: u64) {
        self.aligner.written += blocks;
        let _ = self.sender.send(Message::Silence(blocks));
    }

    pub fn error(&self) -> String {
        self.error.lock().unwrap().clone()
    }

    /// Pad to the session's length and close. Returns an error message, or "".
    pub fn finish(self, duration: f64) -> String {
        let total = (duration * BLOCKS_PER_SEC as f64).round() as u64;
        let missing = total.saturating_sub(self.aligner.written);
        if missing > 0 {
            let _ = self.sender.send(Message::Silence(missing));
        }
        drop(self.sender);
        let _ = self.thread.join();
        std::mem::take(&mut self.error.lock().unwrap())
    }
}

fn write_track(mut encoder: Encoder, mut peaks: File, messages: &Receiver<Message>)
    -> std::io::Result<()> {
    let silence = [0; SAMPLES];
    for message in messages {
        match message {
            Message::Silence(count) => {
                for _ in 0..count {
                    encoder.write(&silence)?;
                }
                std::io::copy(&mut std::io::repeat(0).take(count * 2), &mut peaks)?;
            }
            Message::Audio(block, peak) => {
                encoder.write(&block[..])?;
                peaks.write_all(&to_half(peak).to_le_bytes())?;
            }
        }
    }
    encoder.finish()
}

struct Shared {
    node: String,
    name: String,
    level: AtomicU32, // f32 bits; positive floats sort like integers
    epoch: Instant,
    last_block: AtomicU64, // ms since epoch
    writer: Mutex<Option<TrackWriter>>,
    error: Mutex<String>,
    closed: AtomicBool,
    pid: AtomicI32,
}

/// Runs pw-record for one source for as long as it's selected.
pub struct Capture {
    pub source: Source,
    graph: Graph,
    shared: Arc<Shared>,
}

impl Capture {
    pub fn start(graph: &Graph, source: Source) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(1);
        let node = format!("{NODE_PREFIX}{}-{}", std::process::id(), COUNTER.fetch_add(1, Relaxed));
        graph.want(&node, &source.key);
        let shared = Arc::new(Shared {
            node,
            name: source.name.clone(),
            level: AtomicU32::new(0),
            epoch: Instant::now(),
            last_block: AtomicU64::new(0),
            writer: Mutex::new(None),
            error: Mutex::default(),
            closed: AtomicBool::new(false),
            pid: AtomicI32::new(0),
        });
        let worker = shared.clone();
        thread::spawn(move || worker.run());
        Self { source, graph: graph.clone(), shared }
    }

    /// Peak level (0..=1) since the last call.
    pub fn take_level(&self) -> f32 {
        f32::from_bits(self.shared.level.swap(0, Relaxed))
    }

    /// Whether audio blocks (even silent ones) are arriving.
    pub fn running(&self) -> bool {
        let last = self.shared.last_block.load(Relaxed);
        last > 0 && self.shared.epoch.elapsed().as_millis() as u64 - last < 1500
    }

    pub fn error(&self) -> String {
        self.shared.error.lock().unwrap().clone()
    }

    pub fn write_error(&self) -> String {
        let writer = self.shared.writer.lock().unwrap();
        writer.as_ref().map(TrackWriter::error).unwrap_or_default()
    }

    pub fn start_writing(&self, audio: &Path, peaks: &Path, started: Instant, paused: bool) -> std::io::Result<()> {
        let writer = TrackWriter { paused, ..TrackWriter::create(audio, peaks, started)? };
        *self.shared.writer.lock().unwrap() = Some(writer);
        Ok(())
    }

    /// Leave out what comes from now on.
    pub fn pause(&self) {
        if let Some(writer) = self.shared.writer.lock().unwrap().as_mut() {
            writer.paused = true;
        }
    }

    /// Go on. `started` is later than before, by how long the pause was.
    pub fn resume(&self, started: Instant) {
        if let Some(writer) = self.shared.writer.lock().unwrap().as_mut() {
            (writer.paused, writer.started) = (false, started);
        }
    }

    /// Finish the file. Returns an error message, or an empty string.
    pub fn stop_writing(&self, duration: f64) -> String {
        let writer = self.shared.writer.lock().unwrap().take();
        writer.map(|w| w.finish(duration)).unwrap_or_default()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.closed.store(true, Relaxed);
        self.graph.unwant(&self.shared.node);
        let pid = self.shared.pid.load(Relaxed);
        if pid > 0 {
            // SAFETY: the worker clears `pid` before reaping, so it's still our child.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
}

impl Shared {
    fn run(&self) {
        let props = serde_json::json!({
            "node.name": self.node, "node.description": "PnP Recorder",
            "application.name": "PnP Recorder", "media.name": self.name,
            "node.always-process": true, // deliver silence even while unlinked
        }).to_string();
        while !self.closed.load(Relaxed) {
            let child = command("pw-record")
                .args(["--target", "0", "--raw", "--format", "s16", "--rate", "48000",
                    "--channels", "2", "--latency", "40ms", "-P", &props, "-"])
                .stdout(Stdio::piped()).spawn();
            match child {
                Ok(child) => {
                    let mut child = Running(child);
                    self.pid.store(child.0.id() as i32, Relaxed);
                    if !self.closed.load(Relaxed) {
                        self.read(child.0.stdout.take().unwrap());
                    }
                    self.pid.store(0, Relaxed);
                }
                Err(error) => *self.error.lock().unwrap() = format!("can't run pw-record: {error}"),
            }
            if !self.closed.load(Relaxed) {
                thread::sleep(Duration::from_secs(1)); // PipeWire restarted; try again
            }
        }
    }

    fn read(&self, mut audio: impl Read) {
        let mut bytes = [0; SAMPLES * 2];
        while audio.read_exact(&mut bytes).is_ok() {
            let sample = |i: usize| i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
            let loudest = (0..SAMPLES).map(|i| sample(i).unsigned_abs()).max().unwrap_or(0);
            let peak = f32::from(loudest) / 32768.0;
            self.level.fetch_max(peak.to_bits(), Relaxed);
            self.last_block.store((self.epoch.elapsed().as_millis() as u64).max(1), Relaxed);
            if let Some(writer) = self.writer.lock().unwrap().as_mut() {
                writer.push(Box::new(std::array::from_fn(sample)), peak);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aligned(times: impl Iterator<Item = f64>, peak: f32) -> u64 {
        let mut aligner = Aligner::default();
        times.for_each(|t| { aligner.push(t, peak); });
        aligner.written
    }

    fn block_times(count: u32, rate: f64) -> impl Iterator<Item = f64> {
        (1..=count).map(move |i| f64::from(i) / BLOCKS_PER_SEC as f64 * rate)
    }

    #[test]
    fn slow_and_fast_clocks_stay_aligned() {
        for rate in [0.999, 1.001] {
            let written = aligned(block_times(40_000, rate), 0.0) as f64;
            assert!((written - 40_000.0 * rate).abs() < 4.0);
        }
    }

    #[test]
    fn drift_is_left_alone_while_someone_speaks() {
        assert_eq!(aligned(block_times(5000, 1.001), 0.5), 5000);
    }

    #[test]
    fn a_late_start_is_filled_and_jitter_is_ignored() {
        assert!(aligned([100.0].into_iter(), 0.0).abs_diff(2000) <= 1);
        let jittery = block_times(2000, 1.0).enumerate().map(|(i, t)| t + if i % 3 > 0 { 0.15 } else { 0.0 });
        assert_eq!(aligned(jittery, 0.0), 2000);
    }

    #[test]
    fn half_floats_round_trip() {
        for value in [0.0, 1e-6, 1e-4, 0.01, 0.5, 0.7, 1.0] {
            assert!((from_half(to_half(value)) - value).abs() <= value * 0.001 + 1e-7);
        }
    }
}
