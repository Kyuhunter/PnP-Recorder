//! Keys for online services, kept in the password store by the service's host.

use std::io::Write;
use std::process::Stdio;

use crate::pipewire::command;

fn attributes(host: &str) -> [&str; 6] {
    ["service", "pnp-recorder", "kind", "transcription-key", "host", host]
}

pub fn load(host: &str) -> Option<String> {
    let output = command("secret-tool").arg("lookup").args(attributes(host)).stdout(Stdio::piped()).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()).filter(|key| !key.is_empty())
}

/// Save a key and make sure that it's really there.
pub fn save(host: &str, key: &str) -> Result<(), String> {
    let mut child = command("secret-tool").arg("store").arg(format!("--label=PnP Recorder key for {host}"))
        .args(attributes(host)).stdin(Stdio::piped()).spawn().map_err(|e| format!("Can't run secret-tool: {e}"))?;
    let _ = child.stdin.take().unwrap().write_all(key.as_bytes());
    let _ = child.wait();
    if load(host).as_deref() == Some(key) { Ok(()) } else {
        Err("The API key could not be saved in your password store.".into())
    }
}
