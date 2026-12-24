//! Talks to speech models over the interface that OpenAI introduced. Many online
//! services and whisper.cpp's server offer it too.

use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::speech::Piece;

pub struct Client {
    agent: ureq::Agent,
    url: String,
    model: String,
    language: String,
    key: Option<String>,
    attempts: u32,
}

impl Client {
    pub fn new(url: &str, model: &str, language: &str, key: Option<String>) -> Self {
        #[allow(deprecated)] // only about post-quantum key exchange
        let _ = rustls::crypto::ring::default_provider().install_default();
        let agent = ureq::Agent::config_builder().http_status_as_error(false)
            .max_redirects(0) // a key must not go anywhere else
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(900))).build().into();
        Self { agent, url: format!("{url}/audio/transcriptions"), model: model.into(), language: language.into(),
            key, attempts: 6 }
    }

    /// Whether the model says when something was said.
    pub fn has_times(&self) -> bool {
        !self.model.starts_with("gpt-")
    }

    fn form(&self, wav: &[u8]) -> (String, Vec<u8>) {
        let boundary = "pnp-recorder-7d1f0c3b9a";
        let mut body = Vec::with_capacity(wav.len() + 1000);
        let mut field = |name: &str, value: &str| body.extend(format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
        field("model", &self.model);
        if self.has_times() {
            field("response_format", "verbose_json");
        }
        if !self.language.is_empty() {
            field(if self.model.starts_with("gpt-transcribe") { "languages[]" } else { "language" }, &self.language);
        }
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
            filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n").bytes());
        body.extend(wav);
        body.extend(format!("\r\n--{boundary}--\r\n").bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    pub fn transcribe(&self, wav: &[u8]) -> Result<Vec<Piece>, String> {
        let (kind, body) = self.form(wav);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut request = self.agent.post(&self.url).header("Content-Type", &kind)
                .header("User-Agent", "pnp-transcribe");
            if let Some(key) = &self.key {
                request = request.header("Authorization", format!("Bearer {key}"));
            }
            let (error, wait) = match request.send(&body[..]) {
                Ok(mut answer) => {
                    let status = answer.status().as_u16();
                    let wait = answer.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
                    let text = answer.body_mut().read_to_string().unwrap_or_default();
                    let json: Value = serde_json::from_str(&text).unwrap_or_default();
                    if status == 200 {
                        return pieces(&json).ok_or("The service answered with something unexpected.".into());
                    }
                    let detail = json["error"]["message"].as_str().or(json["error"].as_str()).unwrap_or("");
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
            if attempt >= self.attempts {
                return Err(error.trim().into());
            }
            let wait = wait.unwrap_or(f64::from(1 << attempt)).clamp(0.1, 90.0);
            thread::sleep(Duration::from_secs_f64(wait));
        }
    }
}

fn pieces(json: &Value) -> Option<Vec<Piece>> {
    let Some(segments) = json["segments"].as_array() else {
        return Some(vec![Piece { span: None, text: json["text"].as_str()?.into() }]);
    };
    Some(segments.iter().filter(|segment| {
        // Models make things up when there is nothing to hear.
        !(segment["no_speech_prob"].as_f64().unwrap_or(0.0) > 0.6
            && segment["avg_logprob"].as_f64().unwrap_or(0.0) < -0.8)
    }).filter_map(|segment| Some(Piece {
        span: segment["start"].as_f64().zip(segment["end"].as_f64()),
        text: segment["text"].as_str()?.into(),
    })).collect())
}
