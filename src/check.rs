//! The sound check before a session: listens to the level meters, and records nothing.

use std::time::Duration;

use crate::pipewire::Kind;
use crate::watch::SILENCE;

pub const LENGTH: Duration = Duration::from_secs(10);
/// Someone who talks into a microphone normally is louder than this (-26 dB).
const QUIET: f32 = 0.05;
const TOO_LOUD: f32 = 0.98;

/// What was heard of a source.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heard {
    peak: f32,
    /// How often it was too loud.
    clipped: u32,
}

impl Heard {
    pub fn add(&mut self, peak: f32) {
        self.peak = self.peak.max(peak);
        self.clipped += u32::from(peak > TOO_LOUD);
    }

    /// Whether the source is fine, and what to tell about it. `problem` is why it can't be recorded.
    pub fn verdict(&self, name: &str, kind: Kind, problem: &str) -> (bool, String) {
        let mic = kind == Kind::Mic;
        let (fine, text) = if !problem.is_empty() {
            // Applications come and go with their sound.
            (kind == Kind::App, problem)
        } else if self.peak <= SILENCE {
            match mic {
                true => (false, "silent. Is it muted, or the wrong microphone?"),
                false => (true, "silent. That's normal if nothing was playing and nobody was talking."),
            }
        } else if self.clipped > 1 {
            (false, "distorted, because it's too loud. Turn it down.")
        } else if mic && self.peak < QUIET {
            (false, "very quiet. If you were talking, move closer, turn it up, or check that it's the right microphone.")
        } else {
            (true, "sounds good.")
        };
        (fine, format!("{name}: {text}"))
    }
}
