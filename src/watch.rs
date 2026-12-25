//! Notices when a source goes silent or away during a recording.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Quieter than this counts as silence, as a fraction of full volume (-60 dB).
/// Even a quiet room is louder with most microphones.
pub const SILENCE: f32 = 0.001;
/// Devices may go away for a moment without a warning.
const GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Heard,
    Quiet,
    /// Unplugged, or can't be recorded.
    Gone,
}

struct Entry {
    quiet_since: Instant,
    gone_since: Option<Instant>,
    /// What there was a warning about.
    warned: Option<State>,
}

/// Follows all sources of a recording. Make a new one for each recording.
#[derive(Default)]
pub struct Watch(BTreeMap<String, Entry>);

impl Watch {
    /// What is wrong now, and what of it is new. Sources are a unique key, a name and a state.
    pub fn update(&mut self, now: Instant, limit: Duration, sources: &[(String, String, State)]) -> (Vec<String>, Vec<String>) {
        self.0.retain(|key, _| sources.iter().any(|source| source.0 == *key));
        let (mut wrong, mut new) = (Vec::new(), Vec::new());
        for (key, name, state) in sources {
            let entry = self.0.entry(key.clone()).or_insert(Entry { quiet_since: now, gone_since: None, warned: None });
            if *state == State::Heard || (*state == State::Quiet && entry.gone_since.is_some()) {
                entry.quiet_since = now;
            }
            entry.gone_since = (*state == State::Gone).then(|| entry.gone_since.unwrap_or(now));
            let problem = match entry.gone_since {
                Some(since) if now - since >= GRACE => Some(State::Gone),
                None if now - entry.quiet_since >= limit => Some(State::Quiet),
                _ => None,
            };
            if let Some(problem) = problem {
                let text = match problem {
                    State::Gone => format!("{name} is not being recorded. Is it connected?"),
                    _ => format!("{name} has been silent for {}.", duration(limit)),
                };
                if entry.warned != Some(problem) {
                    new.push(text.clone());
                }
                wrong.push(text);
            }
            entry.warned = problem;
        }
        (wrong, new)
    }
}

fn duration(limit: Duration) -> String {
    match limit.as_secs() {
        1 => "1 second".into(),
        seconds @ ..60 => format!("{seconds} seconds"),
        60..120 => "1 minute".into(),
        seconds => format!("{} minutes", seconds / 60),
    }
}
