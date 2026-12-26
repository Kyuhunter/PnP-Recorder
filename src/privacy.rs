//! How far what was said may travel: which services may be used for speech and texts.

use serde::{Deserialize, Serialize};

use crate::transcript::{Engine, allowed_host};

/// From the least to the most private.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    World,
    Eu,
    Germany,
    Local,
}

/// Where services process data, according to their documentation in December 2026.
/// Everything else may be anywhere.
const PLACES: [(&str, Level); 4] = [
    ("api.mistral.ai", Level::Eu),
    ("eu.api.openai.com", Level::Eu), // only for projects that OpenAI has approved for this
    ("api.openai-compat.model-serving.eu01.onstackit.cloud", Level::Eu), // in Germany and Austria
    ("openai.inference.de-txl.ionos.com", Level::Germany),
];

/// Where a model runs.
pub fn place(url: &str, model: &str) -> Level {
    let Some(host) = allowed_host(url) else { return Level::World };
    let name = if host.starts_with('[') { host.split_inclusive(']').next() } else { host.split(':').next() }.unwrap_or(host);
    if ["localhost", "127.0.0.1", "[::1]"].contains(&name) {
        // Ollama passes these on to its own servers.
        return if model.trim().to_lowercase().ends_with("cloud") { Level::World } else { Level::Local };
    }
    PLACES.iter().find(|place| place.0 == name).map_or(Level::World, |place| place.1)
}

impl Level {
    pub const ALL: [Self; 4] = [Self::World, Self::Eu, Self::Germany, Self::Local];

    pub fn name(self) -> &'static str {
        ["Worldwide", "EU only", "Germany only", "This computer only"][self as usize]
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::World => "Every service can be used. Many of them process data outside the EU.",
            Self::Eu => "Only services that process data in the EU, such as Mistral, STACKIT and IONOS. Mistral says that some \
                features may still transfer data to other countries for a time.",
            Self::Germany => "Only services that run in German data centres. The app knows one: IONOS, for speech and texts.",
            Self::Local => "Transcripts, summaries and answers are made on this computer. Texts need Ollama, which has to be \
                installed separately.",
        }
    }

    pub fn allows(self, url: &str, model: &str) -> bool {
        place(url, model) >= self
    }

    /// Why a model must not be used, if that's the case.
    pub fn check(self, url: &str, model: &str) -> Result<(), String> {
        if self.allows(url, model) {
            return Ok(());
        }
        let host = allowed_host(url).unwrap_or(url);
        let reason = match place(url, model) {
            Level::World if allowed_host(url).is_some_and(|h| h.starts_with("localhost") || h.starts_with("127.") || h.starts_with('[')) =>
                format!("{model} runs on Ollama's servers, not on this computer"),
            Level::World => format!("{host} may process data anywhere in the world, as far as the app knows"),
            Level::Eu => format!("{host} processes data in the EU, but not only in Germany"),
            _ => format!("{host} is an online service"),
        };
        Err(format!("{reason}. Your privacy setting is “{}”, so nothing is sent there. Choose another service in the settings, \
            or change the privacy setting.", self.name()))
    }

    pub fn check_engine(self, engine: &Engine) -> Result<(), String> {
        match engine {
            Engine::Local { .. } => Ok(()),
            Engine::Online { url, model } => self.check(url, model),
        }
    }
}
