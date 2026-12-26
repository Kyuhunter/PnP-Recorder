//! Talks to speech models over the interface that OpenAI introduced. Many online
//! services and whisper.cpp's server offer it too.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use pnp_recorder::costs;
use pnp_recorder::transcript::allowed_host;

use crate::speech::{MODEL_RATE, Piece};

pub struct Client {
    agent: ureq::Agent,
    url: String,
    model: String,
    language: String,
    key: Option<String>,
    names: Vec<String>,
    attempts: u32,
    /// The least that is charged for a request, in seconds.
    minimum: f64,
    /// Milliseconds of audio that were transcribed.
    heard: AtomicU64,
}

/// How much of the hints models take into account, in bytes. Whisper reads 224 tokens.
const HINTS: usize = 400;

pub fn agent(timeout: Duration) -> ureq::Agent {
    #[allow(deprecated)] // only about post-quantum key exchange
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder().http_status_as_error(false)
        .max_redirects(0) // a key must not go anywhere else
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(timeout)).build().into()
}

impl Client {
    pub fn new(url: &str, model: &str, language: &str, key: Option<String>) -> Self {
        let agent = agent(Duration::from_secs(900));
        Self { agent, url: format!("{url}/audio/transcriptions"), model: model.into(), language: language.into(),
            key, names: Vec::new(), attempts: 6,
            minimum: allowed_host(url).map_or(0.0, |host| costs::minimum(host, model)), heard: AtomicU64::new(0) }
    }

    /// Names that are likely to be heard, most important first.
    pub fn expect(mut self, names: &[String]) -> Self {
        let mut length = 0;
        self.names = names.iter().map(|name| name.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|name| !name.is_empty() && !name.contains(['<', '>'])).take_while(|name| {
                length += name.len() + 2;
                length <= HINTS
            }).collect();
        self
    }

    /// How many seconds of audio were transcribed since the last call.
    pub fn take_heard(&self) -> f64 {
        self.heard.swap(0, Relaxed) as f64 / 1000.0
    }

    /// Whether the model says when something was said.
    pub fn has_times(&self) -> bool {
        !self.model.starts_with("gpt-")
    }

    /// Mistral's models take some settings in a different way.
    fn is_voxtral(&self) -> bool {
        self.model.starts_with("voxtral")
    }

    fn form(&self, wav: &[u8]) -> (String, Vec<u8>) {
        let boundary = "pnp-recorder-7d1f0c3b9a";
        let mut body = Vec::with_capacity(wav.len() + 1000);
        let mut field = |name: &str, value: &str| body.extend(format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
        field("model", &self.model);
        if self.is_voxtral() {
            field("timestamp_granularities", "segment");
        } else if self.has_times() {
            field("response_format", "verbose_json");
        }
        if !self.language.is_empty() {
            field(if self.model.starts_with("gpt-transcribe") { "languages[]" } else { "language" }, &self.language);
        }
        if self.model.starts_with("gpt-transcribe") {
            self.names.iter().for_each(|name| field("keywords[]", name));
        } else if self.is_voxtral() {
            self.names.iter().for_each(|name| field("context_bias", name));
        } else if !self.names.is_empty() {
            field("prompt", &format!("{}.", self.names.join(", ")));
        }
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
            filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n").bytes());
        body.extend(wav);
        body.extend(format!("\r\n--{boundary}--\r\n").bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    pub fn transcribe(&self, wav: &[u8]) -> Result<Vec<Piece>, String> {
        let (kind, body) = self.form(wav);
        let bearer = format!("Bearer {}", self.key.as_deref().unwrap_or(""));
        let mut headers = vec![("Content-Type", &*kind)];
        if self.key.is_some() {
            headers.push(("Authorization", &bearer));
        }
        let answer = post(&self.agent, &self.url, &headers, &body, self.attempts)?;
        let seconds = wav.len() as f64 / (2 * MODEL_RATE) as f64;
        self.heard.fetch_add((seconds.max(self.minimum) * 1000.0) as u64, Relaxed);
        pieces(&answer).ok_or("The service answered with something unexpected.".into())
    }
}

pub fn post(agent: &ureq::Agent, url: &str, headers: &[(&str, &str)], body: &[u8], attempts: u32) -> Result<Value, String> {
    request(headers, attempts, || agent.post(url), |request| request.send(body))
}

pub fn get(agent: &ureq::Agent, url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
    request(headers, 1, || agent.get(url), |request| request.call())
}

/// Send a request, again if necessary, and return the JSON that comes back.
fn request<B>(headers: &[(&str, &str)], attempts: u32, new: impl Fn() -> ureq::RequestBuilder<B>,
    send: impl Fn(ureq::RequestBuilder<B>) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut request = new().header("User-Agent", "pnp-transcribe");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let (error, wait) = match send(request) {
            Ok(mut answer) => {
                let status = answer.status().as_u16();
                let wait = answer.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
                let text = answer.body_mut().read_to_string().unwrap_or_default();
                let json: Value = serde_json::from_str(&text).unwrap_or_default();
                if status == 200 {
                    return Ok(json);
                }
                let detail = [&json["error"]["message"], &json["error"], &json["message"], &json["detail"]]
                    .into_iter().find_map(Value::as_str).unwrap_or("");
                let error = match status {
                    401 | 403 => format!("The service rejected the API key. {detail}"),
                    404 => format!("The service doesn't know this address or model. {detail}"),
                    _ => format!("The service reported a problem ({status}). {detail}"),
                };
                // Out of credit looks like a rate limit, but waiting doesn't help.
                let broke = json["error"]["code"] == "insufficient_quota";
                if !(status == 429 || status >= 500) || broke {
                    return Err(error.trim().into());
                }
                (error, wait)
            }
            Err(error) => (format!("Can't reach the service: {error}"), None),
        };
        if attempt >= attempts {
            return Err(error.trim().into());
        }
        let wait = wait.unwrap_or(f64::from(1 << attempt)).clamp(0.1, 90.0);
        thread::sleep(Duration::from_secs_f64(wait));
    }
}

/// Below this, about half of the words were wrong in a test with German speech.
const SURE: f64 = 0.5;

/// What the model wasn't sure about: words if it tells, or else the whole segment.
pub fn doubts(segment: &Value) -> Vec<(String, f32)> {
    let Some(parts) = segment["words"].as_array() else {
        let sure = segment["avg_logprob"].as_f64().map_or(1.0, f64::exp);
        let text = segment["text"].as_str().unwrap_or("").trim();
        return if sure < SURE && !text.is_empty() { vec![(text.into(), sure as f32)] } else { Vec::new() };
    };
    let mut words: Vec<(String, f64)> = Vec::new();
    for part in parts { // these can be parts of words, which begin with a space
        let (Some(text), sure) = (part["word"].as_str(), part["probability"].as_f64().unwrap_or(1.0)) else { continue };
        match words.last_mut() {
            Some((word, least)) if !text.starts_with(' ') => {
                word.push_str(text);
                // Commas and full stops are often a matter of taste.
                *least = if text.chars().any(char::is_alphanumeric) { least.min(sure) } else { *least };
            }
            _ => words.push((text.into(), sure)),
        }
    }
    words.into_iter().map(|(word, sure)| (word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned(), sure as f32))
        // Short words rarely matter.
        .filter(|(word, sure)| f64::from(*sure) < SURE && word.chars().count() > 3).collect()
}

fn pieces(json: &Value) -> Option<Vec<Piece>> {
    let Some(segments) = json["segments"].as_array().filter(|segments| !segments.is_empty()) else {
        return Some(vec![Piece { span: None, text: json["text"].as_str()?.into(), unsure: Vec::new() }]);
    };
    Some(segments.iter().filter(|segment| {
        // Models make things up when there is nothing to hear.
        !(segment["no_speech_prob"].as_f64().unwrap_or(0.0) > 0.6
            && segment["avg_logprob"].as_f64().unwrap_or(0.0) < -0.8)
    }).filter_map(|segment| Some(Piece {
        span: segment["start"].as_f64().zip(segment["end"].as_f64()),
        text: segment["text"].as_str()?.into(),
        unsure: doubts(segment),
    })).collect())
}
