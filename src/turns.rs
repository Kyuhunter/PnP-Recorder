//! Finds out when someone speaks.

use crate::flac::BLOCKS_PER_SEC;

/// Whisper hears 30 seconds at a time.
pub const MAX_BLOCKS: usize = 28 * BLOCKS_PER_SEC;
/// Pauses shorter than this don't end a turn.
const PAUSE: usize = BLOCKS_PER_SEC * 7 / 10;
const PADDING: usize = BLOCKS_PER_SEC / 5;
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
