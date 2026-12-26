//! Runs whisper.cpp's server on this computer, for as long as it's needed.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pnp_recorder::pipewire::{Running, command};
use pnp_recorder::settings::home;
use pnp_recorder::transcript::{LOCAL_MODELS, LocalModel};
use pnp_recorder::vault::Key;
use sha2::{Digest, Sha256};

use crate::client::agent;

fn data_folder() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/share")).join("pnp-recorder")
}

/// Copy a download to `path`, but only if it's exactly what was expected.
pub fn save_checked(mut from: impl Read, path: &Path, bytes: u64, sha256: &str, progress: &dyn Fn(f32))
    -> Result<(), String> {
    let partial = path.with_extension("part");
    let mut copy = || -> std::io::Result<String> {
        let (mut file, mut hash) = (File::create(&partial)?, Sha256::new());
        let (mut buffer, mut done) = (vec![0; 1 << 16], 0);
        loop {
            let count = from.read(&mut buffer)?;
            if count == 0 { break }
            file.write_all(&buffer[..count])?;
            hash.update(&buffer[..count]);
            done += count as u64;
            progress((done as f32 / bytes as f32).min(1.0));
        }
        file.sync_all()?;
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    };
    let result = match copy() {
        Ok(hash) if hash == sha256 => fs::rename(&partial, path).map_err(|e| e.to_string()),
        Ok(_) => Err("The downloaded model is damaged. Please try again.".into()),
        Err(error) => Err(format!("The model could not be downloaded: {error}")),
    };
    if result.is_err() {
        let _ = fs::remove_file(partial);
    }
    result
}

/// The model's file, downloaded if necessary.
pub fn model_file(name: &str, progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
    let model: &LocalModel = LOCAL_MODELS.iter().find(|m| m.name == name).ok_or("Unknown model.")?;
    let folder = data_folder().join("models");
    let path = folder.join(format!("ggml-{name}.bin"));
    if fs::metadata(&path).is_ok_and(|m| m.len() == model.bytes) {
        return Ok(path);
    }
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    #[allow(deprecated)] // only about post-quantum key exchange
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut answer = ureq::get(format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin"))
        .header("User-Agent", "pnp-transcribe").call().map_err(|e| format!("The model could not be downloaded: {e}"))?;
    save_checked(answer.body_mut().with_config().limit(u64::MAX).reader(), &path, model.bytes, model.sha256, progress)?;
    Ok(path)
}

pub struct Server {
    pub url: String,
    _child: Running,
}

impl Server {
    pub fn start(model: &Path) -> Result<Self, String> {
        let program = std::env::var_os("PNP_WHISPER").map_or_else(|| data_folder().join("whisper-server"), PathBuf::from);
        if !program.exists() {
            return Err("Local transcription isn't installed yet. In the PnP-Recorder folder, run: \
                ./install-local-transcription.sh".into());
        }
        // Whoever doesn't know this, such as a website in a browser, can't use the server.
        let secret = format!("/{}", Key::generate().id());
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() * 2 / 3).clamp(2, 8));
        // Low priority, so that everything else stays responsive.
        let child = command("nice").args(["-n", "15"]).arg(program).arg("-m").arg(model)
            // Without the last one, it would listen a second time, only to report the language.
            .args(["--request-path", &secret, "--host", "127.0.0.1", "--port", &port.to_string(), "-t", &threads.to_string(),
                "--inference-path", "/v1/audio/transcriptions", "--suppress-nst", "--split-on-word", "--language", "auto", "--no-language-probabilities"])
            .spawn().map_err(|e| format!("Can't start the local model: {e}"))?;
        let mut child = Running(child);
        let deadline = Instant::now() + Duration::from_secs(120);
        // Another program could have taken the port, but it wouldn't know the way.
        let agent = agent(Duration::from_secs(5));
        while agent.get(format!("http://127.0.0.1:{port}{secret}/health")).call().map_or(true, |a| a.status() != 200) {
            if !matches!(child.0.try_wait(), Ok(None)) || Instant::now() > deadline {
                return Err("The local model could not be loaded. There may not be enough free memory.".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(Self { url: format!("http://127.0.0.1:{port}{secret}/v1"), _child: child })
    }
}
