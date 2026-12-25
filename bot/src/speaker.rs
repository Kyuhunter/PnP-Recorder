//! Turns one person's Opus packets into a track that lines up with the others.

use pnp_recorder::capture::{SAMPLES, TrackWriter};
use pnp_recorder::flac::{BLOCK, CHANNELS, RATE};
use serde::Serialize;

use crate::dave::SILENCE;
use crate::opus::{Decoder, MAX_FRAME, Pcm};
use crate::voice::Packet;

/// Anything shorter is network jitter rather than a pause.
const PAUSE: i64 = RATE as i64 / 10;
/// The same, if the sender's numbering says that nothing was left out.
const STALL: i64 = RATE as i64 / 2;
/// Opus fades out when guessing at lost packets, and is silent by about here.
const MAX_CONCEALED: u32 = 5;
const MAX_LISTED: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct Failure {
    pub time: f64,
    pub sequence: u16,
    pub reason: String,
}

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub packets: u64,
    pub undecryptable: u64,
    pub undecodable: u64,
    /// Never arrived.
    pub missing: u64,
    /// Arrived twice, or too late to use. Not counted as lost.
    pub late: u64,
    /// Times the network held packets back, without losing any.
    pub stalls: u64,
    pub longest_dropout: u64, // packets
    pub speech: f64,          // seconds
    pub peak: u16,
    pub failures: Vec<Failure>,
    dropout: u64,
}

impl Stats {
    /// Packets lost since the last good one.
    pub fn dropout(&self) -> u64 {
        self.dropout
    }

    pub fn lost_percent(&self) -> f64 {
        let lost = self.undecryptable + self.undecodable + self.missing;
        if lost == 0 { 0.0 } else { 100.0 * lost as f64 / (lost + self.packets) as f64 }
    }

    fn lose(&mut self, count: u64) {
        self.dropout += count;
        self.longest_dropout = self.longest_dropout.max(self.dropout);
    }
}

/// The packet before.
struct Last {
    stream: u32,
    sequence: u16,
    timestamp: u32,
    frames: usize,
    silent: bool,
}

pub struct Speaker {
    pub stats: Stats,
    /// The loudest sample since this was last reset.
    pub level: u16,
    writer: TrackWriter,
    decoder: Decoder,
    pending: Vec<i16>, // less than one block
    frames: i64,       // written or pending
    last: Option<Last>,
    concealed: u32, // in a row
}

impl Speaker {
    pub fn new(writer: TrackWriter) -> Result<Self, String> {
        Ok(Self { stats: Stats::default(), level: 0, writer, decoder: Decoder::new()?, pending: Vec::new(), frames: 0,
            last: None, concealed: 0 })
    }

    /// Add a packet that arrived `elapsed` seconds into the session.
    pub fn push(&mut self, packet: &Packet, elapsed: f64) {
        let last = self.last.take().filter(|last| last.stream == packet.stream);
        let step = last.as_ref().map_or(1, |last| packet.sequence.wrapping_sub(last.sequence) as i16);
        if step <= 0 {
            self.stats.late += 1;
            self.last = last;
            return;
        }
        let usual = last.as_ref().map_or(RATE as usize / 50, |last| last.frames);
        let data = packet.data.as_deref().ok();
        let missing = step as u32 - 1;
        if missing > 0 {
            self.stats.missing += u64::from(missing);
            self.stats.lose(u64::from(missing));
            for left in (0..missing.min(MAX_CONCEALED)).rev() {
                // The next packet may carry a rough copy of the one before it.
                self.conceal(data.filter(|_| left == 0), usual);
            }
        }
        if data.is_some_and(<[u8]>::is_empty) {
            // Filler. It takes up a number, but no time.
            self.last = last.map(|last| Last { sequence: packet.sequence, ..last });
            return;
        }
        let mut pcm: Pcm = [0; MAX_FRAME * CHANNELS];
        let frames = match data.map(|data| self.decoder.decode(data, &mut pcm)) {
            Some(Some(samples)) => {
                let frames = samples.len() / CHANNELS;
                self.stats.dropout = 0;
                self.stats.packets += 1;
                self.stats.speech += frames as f64 / RATE as f64;
                let loudest = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
                self.level = self.level.max(loudest);
                self.stats.peak = self.stats.peak.max(loudest);
                self.concealed = 0;
                // Discord sends nothing during pauses, so restore them from arrival times.
                let gap = (elapsed * RATE as f64) as i64 - frames as i64 - self.frames;
                let continuous = missing == 0 && last.as_ref().is_some_and(|last|
                    !last.silent && packet.timestamp.wrapping_sub(last.timestamp) as usize == last.frames);
                if gap > if continuous { STALL } else { PAUSE } {
                    self.add_silence(gap as usize);
                } else if gap > PAUSE {
                    self.stats.stalls += 1;
                }
                self.add(samples);
                frames
            }
            failed => {
                let reason = if failed.is_none() {
                    self.stats.undecryptable += 1;
                    packet.data.clone().err().unwrap_or_default()
                } else {
                    self.stats.undecodable += 1;
                    "not valid Opus".into()
                };
                self.stats.lose(1);
                if self.stats.failures.len() < MAX_LISTED {
                    self.stats.failures.push(Failure { time: elapsed, sequence: packet.sequence, reason });
                }
                self.conceal(None, usual);
                usual
            }
        };
        self.last = Some(Last { stream: packet.stream, sequence: packet.sequence, timestamp: packet.timestamp, frames,
            // Without knowing what was in it, only arrival times tell whether this was the end.
            silent: data.is_none_or(|data| *data == SILENCE) });
    }

    /// Forget what came before, because packets were left out on purpose.
    pub fn interrupt(&mut self) {
        self.last = None;
        if let Ok(decoder) = Decoder::new() {
            self.decoder = decoder;
        }
    }

    fn conceal(&mut self, next: Option<&[u8]>, frames: usize) {
        self.concealed += 1;
        // Before the first packet there is nothing to continue.
        if self.concealed > MAX_CONCEALED || self.stats.packets == 0 {
            return;
        }
        let mut pcm: Pcm = [0; MAX_FRAME * CHANNELS];
        if let Some(samples) = self.decoder.conceal(next, frames, &mut pcm) {
            self.add(samples);
        }
    }

    fn add(&mut self, samples: &[i16]) {
        self.frames += (samples.len() / CHANNELS) as i64;
        self.pending.extend_from_slice(samples);
        self.flush();
    }

    fn add_silence(&mut self, frames: usize) {
        self.frames += frames as i64;
        let filled = self.pending.len() / CHANNELS;
        let first = if filled == 0 { 0 } else { (BLOCK - filled).min(frames) };
        self.pending.resize(self.pending.len() + first * CHANNELS, 0);
        self.flush();
        let blocks = (frames - first) / BLOCK;
        if blocks > 0 {
            self.writer.append_silence(blocks as u64); // without building it in memory
        }
        let rest = (frames - first) % BLOCK;
        self.pending.resize(self.pending.len() + rest * CHANNELS, 0);
    }

    fn flush(&mut self) {
        while self.pending.len() >= SAMPLES {
            let mut block = Box::new([0; SAMPLES]);
            block.copy_from_slice(&self.pending[..SAMPLES]);
            self.pending.drain(..SAMPLES);
            self.writer.append(block);
        }
    }

    pub fn error(&self) -> String {
        self.writer.error()
    }

    /// Pad to the session's length and close. Returns an error message, or "".
    pub fn finish(mut self, duration: f64) -> String {
        if !self.pending.is_empty() {
            self.pending.resize(SAMPLES, 0);
            self.flush();
        }
        self.writer.finish(duration)
    }
}
