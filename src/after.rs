//! What to do with a recording by itself, once it has stopped.

use serde::{Deserialize, Serialize};

use crate::session::Session;
use crate::transcript::Transcript;
use crate::{pages, summary};

/// Each step needs the ones before it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct After {
    pub transcribe: bool,
    pub summarize: bool,
    pub pages: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Transcribe,
    Summarize,
    Pages,
}

impl After {
    pub const ALL: Self = Self { transcribe: true, summarize: true, pages: true };

    /// What is left to do. The files of a session tell what is done, so this also
    /// works after the app was closed in between.
    pub fn next(&self, session: &Session, has_notes: bool) -> Option<Step> {
        if !self.transcribe {
            return None;
        }
        let Some(transcript) = Transcript::load(&session.folder) else { return Some(Step::Transcribe) };
        if !self.summarize || transcript.lines.is_empty() {
            return None;
        }
        if summary::load(&session.folder).trim().is_empty() {
            return Some(Step::Summarize);
        }
        let possible = self.pages && has_notes && session.campaign.is_some();
        (possible && !session.pages_done && pages::load(&session.folder).is_none()).then_some(Step::Pages)
    }
}
