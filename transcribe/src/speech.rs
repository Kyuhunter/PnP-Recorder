//! Finds speech in tracks and prepares it for a model.

use std::path::Path;

use serde::{Deserialize, Serialize};

use pnp_recorder::flac::{BLOCK, BLOCKS_PER_SEC, CHANNELS, RATE, Reader};
pub use pnp_recorder::turns::{MAX_BLOCKS, Turn, find_turns, seconds};

/// What speech models listen to: 16 kHz, mono.
pub const MODEL_RATE: usize = 16_000;
const STEP: usize = RATE / MODEL_RATE;

/// Silence between turns that share a request.
const SPACE: usize = BLOCKS_PER_SEC * 8 / 10;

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
    /// Words that the model wasn't sure about, and how sure it was.
    pub unsure: Vec<(String, f32)>,
}

/// What was said in a turn.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub text: String,
    pub unsure: Vec<(String, f32)>,
}

/// Work out which turn each piece belongs to. Returns what was said in every turn.
pub fn assign(request: &[Turn], pieces: &[Piece]) -> Vec<Said> {
    let offsets = offsets(request);
    let mut texts = vec![Said::default(); request.len()];
    for piece in pieces {
        let overlap = |i: usize| piece.span.map_or(0.0, |(start, end)| {
            let (from, to) = (offsets[i], offsets[i] + seconds(request[i].blocks()));
            end.min(to) - start.max(from)
        });
        let best = (0..request.len()).rev().max_by(|a, b| overlap(*a).total_cmp(&overlap(*b))).unwrap();
        let text = piece.text.trim();
        if !texts[best].text.is_empty() && !text.is_empty() {
            texts[best].text.push(' ');
        }
        texts[best].text.push_str(text);
        texts[best].unsure.extend_from_slice(&piece.unsure);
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
