//! Looks after the bot's token and tells which servers it's on, for the recorder.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use pnp_recorder::bot::Setup;
use serde_json::Value;

use crate::{USER_AGENT, install_crypto};

pub const API: &str = "https://discord.com/api/v10";
/// The recorder's former name; changing this would lose saved tokens.
const SECRET: [&str; 4] = ["service", "dnd-recorder", "kind", "discord-bot-token"];
/// View channels, send messages, connect, and change its own nickname.
const PERMISSIONS: u64 = 1 << 10 | 1 << 11 | 1 << 20 | 1 << 26;

fn save_token(token: &str) -> Result<(), String> {
    let mut child = Command::new("secret-tool").args(["store", "--label=PnP Recorder Discord bot"]).args(SECRET)
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        .map_err(|e| format!("Can't run secret-tool: {e}"))?;
    let _ = child.stdin.take().unwrap().write_all(token.as_bytes());
    let _ = child.wait();
    if read_token()?.as_deref() == Some(token) { Ok(()) } else {
        Err("The token is right, but it could not be saved in your password store.".into())
    }
}

/// The saved token. None if there is none, or the password store stays locked.
pub fn read_token() -> Result<Option<String>, String> {
    let output = Command::new("secret-tool").arg("lookup").args(SECRET).stderr(Stdio::null()).output()
        .map_err(|e| format!("Can't run secret-tool: {e}"))?;
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok(Some(token).filter(|token| !token.is_empty()))
}

enum Problem {
    Rejected,
    Other(String),
}

fn get(api: &str, path: &str, token: &str) -> Result<Value, Problem> {
    let other = |e: &dyn std::fmt::Display| Problem::Other(format!("Can't ask Discord: {e}"));
    let mut answer = ureq::get(format!("{api}{path}")).header("Authorization", format!("Bot {token}"))
        .header("User-Agent", USER_AGENT)
        .config().timeout_global(Some(Duration::from_secs(15))).build().call()
        .map_err(|e| if matches!(e, ureq::Error::StatusCode(401)) { Problem::Rejected } else { other(&e) })?;
    let text = answer.body_mut().read_to_string().map_err(|e| other(&e))?;
    serde_json::from_str(&text).map_err(|e| other(&e))
}

fn inquire(api: &str, token: &str) -> Result<Setup, Problem> {
    let application = get(api, "/applications/@me", token)?;
    let servers = get(api, "/users/@me/guilds", token)?;
    let id = application["id"].as_str().filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(Problem::Other("Discord's answer makes no sense.".into()))?;
    Ok(Setup {
        saved: true,
        public: application["bot_public"].as_bool().unwrap_or(false),
        name: application["name"].as_str().unwrap_or("Your bot").into(),
        invite: format!("https://discord.com/oauth2/authorize?client_id={id}&scope=bot&permissions={PERMISSIONS}"),
        servers: servers.as_array().into_iter().flatten().filter_map(|s| s["name"].as_str()).map(Into::into).collect(),
        error: String::new(),
    })
}

/// Check a new token and save it if it works, or check the saved one if `new` is empty.
pub fn run(api: &str, new: &str) -> Setup {
    install_crypto();
    let failed = |saved, error: &str| Setup { saved, error: error.into(), ..Setup::default() };
    let new = new.trim();
    let new = new.strip_prefix("Bot ").unwrap_or(new).trim();
    if !new.bytes().all(|b| b.is_ascii_graphic()) {
        return failed(false, "That is not a bot token.");
    }
    let token = if new.is_empty() {
        match read_token() {
            Ok(Some(token)) => token,
            Ok(None) => return failed(false, ""),
            Err(error) => return failed(false, &error),
        }
    } else {
        new.to_owned()
    };
    match inquire(api, &token) {
        Ok(setup) => match if new.is_empty() { Ok(()) } else { save_token(new) } {
            Ok(()) => setup,
            Err(error) => failed(false, &error),
        },
        Err(Problem::Rejected) => failed(false, if new.is_empty() {
            "Discord no longer accepts the saved token. Reset it and paste the new one."
        } else {
            "Discord doesn't accept this token. Make sure that you copied all of it, or reset it again."
        }),
        Err(Problem::Other(error)) => failed(new.is_empty(), &error),
    }
}
