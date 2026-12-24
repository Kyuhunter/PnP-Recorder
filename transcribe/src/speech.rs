//! Finds speech in tracks and prepares it for a model.

use std::path::Path;

use pnp_recorder::flac::{BLOCK, BLOCKS_PER_SEC, CHANNELS, RATE, Reader};

/// What speech models listen to: 16 kHz, mono.
pub const MODEL_RATE: usize = 16_000;
const STEP: usize = RATE / MODEL_RATE;

/// Whisper hears 30 seconds at a time.
pub const MAX_BLOCKS: usize = 28 * BLOCKS_PER_SEC;
/// Pauses shorter than this don't end a turn.
const PAUSE: usize = BLOCKS_PER_SEC * 7 / 10;
const PADDING: usize = BLOCKS_PER_SEC / 5;
/// Silence between turns that share a request.
const SPACE: usize = BLOCKS_PER_SEC * 8 / 10;
const SHORTEST: usize = 3;

/// A stretch of speech in one track, in blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub track: usize,
    pub start: usize,
    pub end: usize,
}

impl Turn {
    pub fn blocks(&self) -> usize {
        self.end - self.start
    }
}

pub fn seconds(blocks: usize) -> f64 {
    blocks as f64 / BLOCKS_PER_SEC as f64
}

/// Find the turns in a track from its peaks.
pub fn find_turns(track: usize, peaks: &[f32]) -> Vec<Turn> {
    // Microphones have a noise floor. Digital silence says nothing about it.
    let mut heard: Vec<f32> = peaks.iter().copied().filter(|p| *p > 0.0005).collect();
    if heard.is_empty() {
        return Vec::new();
    }
    let index = heard.len() / 5;
    let floor = *heard.select_nth_unstable_by(index, f32::total_cmp).1;
    let threshold = (floor * 3.0).clamp(0.01, 0.04);

    let mut raw: Vec<(usize, usize, usize)> = Vec::new(); // start, end, loud blocks
    for (i, _) in peaks.iter().enumerate().filter(|(_, p)| **p > threshold) {
        match raw.last_mut() {
            Some((_, end, loud)) if i - *end < PAUSE => { *end = i + 1; *loud += 1; }
            _ => raw.push((i, i + 1, 1)),
        }
    }
    raw.retain(|(.., loud)| *loud >= SHORTEST);

    let mut turns = Vec::new();
    for (start, end, _) in raw {
        let (mut start, end) = (start.saturating_sub(PADDING), (end + PADDING).min(peaks.len()));
        while end - start > MAX_BLOCKS {
            // Split long speeches where they're quietest, the later the better.
            let from = start + MAX_BLOCKS / 2;
            let quietest = (from..start + MAX_BLOCKS).rev()
                .min_by(|a, b| peaks[*a].total_cmp(&peaks[*b])).unwrap();
            turns.push(Turn { track, start, end: quietest });
            start = quietest;
        }
        turns.push(Turn { track, start, end });
    }
    turns
}

/// Fill requests with turns, up to what a model hears at once. For models that
/// don't say when something was said, every turn gets its own request.
pub fn pack(turns: Vec<Turn>, together: bool) -> Vec<Vec<Turn>> {
    let mut requests: Vec<Vec<Turn>> = Vec::new();
    let mut length = 0;
    for turn in turns {
        match requests.last_mut() {
            Some(last) if together && last[0].track == turn.track
                && length + SPACE + turn.blocks() <= MAX_BLOCKS => {
                length += SPACE + turn.blocks();
                last.push(turn);
            }
            _ => {
                length = turn.blocks();
                requests.push(vec![turn]);
            }
        }
    }
    requests
}

/// Where each turn begins within a request, in seconds.
pub fn offsets(request: &[Turn]) -> Vec<f64> {
    let mut position = 0;
    request.iter().map(|turn| {
        let offset = seconds(position);
        position += turn.blocks() + SPACE;
        offset
    }).collect()
}

/// A low-pass filter for reducing the sample rate.
fn filter() -> Vec<f32> {
    const HALF: i32 = 24;
    let mut taps: Vec<f32> = (-HALF..=HALF).map(|i| {
        let x = i as f32 / STEP as f32 * 0.92 * std::f32::consts::PI;
        let window = 0.5 + 0.5 * (i as f32 / (HALF + 1) as f32 * std::f32::consts::PI).cos();
        window * if i == 0 { 1.0 } else { x.sin() / x }
    }).collect();
    let sum: f32 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps
}

fn read_turn(path: &Path, turn: Turn, taps: &[f32]) -> Result<Vec<f32>, String> {
    let mut stereo = vec![0.0; turn.blocks() * BLOCK * CHANNELS];
    Reader::open(path, (turn.start * BLOCK) as u64)?.mix_into(&mut stereo, 1.0);
    let mono: Vec<f32> = stereo.as_chunks::<CHANNELS>().0.iter().map(|[l, r]| (l + r) / 2.0).collect();
    let half = taps.len() / 2;
    let mut out: Vec<f32> = (0..mono.len() / STEP).map(|i| {
        let center = i * STEP;
        taps.iter().enumerate().map(|(k, tap)| {
            tap * (center + k).checked_sub(half).and_then(|j| mono.get(j)).unwrap_or(&0.0)
        }).sum()
    }).collect();
    // Help quiet players to be heard.
    let peak = out.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let gain = (0.6 / peak.max(0.001)).clamp(1.0, 12.0);
    out.iter_mut().for_each(|s| *s *= gain);
    Ok(out)
}

/// The audio of a request as a WAV file.
pub fn wav(path: &Path, request: &[Turn]) -> Result<Vec<u8>, String> {
    let taps = filter();
    let mut samples: Vec<f32> = Vec::new();
    for (i, turn) in request.iter().enumerate() {
        if i > 0 {
            samples.resize(samples.len() + SPACE * BLOCK / STEP, 0.0);
        }
        samples.extend(read_turn(path, *turn, &taps)?);
    }
    // Models tend to miss or invent words in very short clips.
    samples.resize(samples.len().max(MODEL_RATE * 3 / 2), 0.0);
    let size = samples.len() as u32 * 2;
    let rate = MODEL_RATE as u32;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0"); // PCM, one channel
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend(size.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
    Ok(out)
}

/// A piece of text and when it was said within a request, if known.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub span: Option<(f64, f64)>,
    pub text: String,
}

/// Work out which turn each piece belongs to. Returns the text of every turn.
pub fn assign(request: &[Turn], pieces: &[Piece]) -> Vec<String> {
    let offsets = offsets(request);
    let mut texts = vec![String::new(); request.len()];
    for piece in pieces {
        let overlap = |i: usize| piece.span.map_or(0.0, |(start, end)| {
            let (from, to) = (offsets[i], offsets[i] + seconds(request[i].blocks()));
            end.min(to) - start.max(from)
        });
        let best = (0..request.len()).rev().max_by(|a, b| overlap(*a).total_cmp(&overlap(*b))).unwrap();
        let text = piece.text.trim();
        if !texts[best].is_empty() && !text.is_empty() {
            texts[best].push(' ');
        }
        texts[best].push_str(text);
    }
    texts
}

/// Whether a text only describes sounds, like "[Music]" or "(laughs)".
pub fn is_sound(text: &str) -> bool {
    let text = text.trim().trim_end_matches('.');
    [('[', ']'), ('(', ')'), ('*', '*')].iter().any(|(open, close)| {
        text.len() > 1 && text.starts_with(*open) && text.find(*close).is_some()
            && text[1..].find(*close) == Some(text.len() - 2)
    }) || !text.chars().any(char::is_alphanumeric)
}
