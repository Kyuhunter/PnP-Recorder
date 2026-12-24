//! Command line for the bot.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::thread;

use pnp_bot::{Bot, Config, owner, record, serve, set_nickname};
use pnp_recorder::bot::Report;
use pnp_recorder::settings::{Settings, default_library};

const HELP: &str = "Usage:
  pnp-bot token             save the bot token in your password store
  pnp-bot invite            show the link that adds the bot to a server
  pnp-bot [--minutes N]     join a voice channel and record each speaker
      --channel ID   skip the channel question
      --out FOLDER   where to save (default: the recorder's folder)";
/// The recorder's former name; changing this would lose saved tokens.
const SECRET: [&str; 4] = ["service", "dnd-recorder", "kind", "discord-bot-token"];
/// View channels, connect, and change its own nickname.
const PERMISSIONS: u64 = 1 << 10 | 1 << 20 | 1 << 26;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_signal: libc::c_int) {
    INTERRUPTED.store(true, Relaxed);
}

#[derive(Default)]
struct Options {
    command: String,
    minutes: Option<f64>,
    channel: Option<u64>,
    out: Option<PathBuf>,
}

fn parse() -> Result<Options, String> {
    let mut options = Options::default();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value.\n\n{HELP}"));
        match argument.as_str() {
            "--minutes" => options.minutes = Some(value()?.parse().ok().filter(|m| *m > 0.0)
                .ok_or("--minutes must be a positive number.")?),
            "--channel" => options.channel = Some(value()?.parse().map_err(|_| "--channel must be a channel ID.")?),
            "--out" => options.out = Some(value()?.into()),
            "token" | "invite" | "serve" if options.command.is_empty() => options.command = argument,
            "-h" | "--help" => { println!("{HELP}"); std::process::exit(0) }
            _ => return Err(format!("Unknown option {argument}.\n\n{HELP}")),
        }
    }
    Ok(options)
}

fn save_token() -> Result<(), String> {
    println!("Paste the bot token and press Enter. It stays invisible while you paste.");
    let status = Command::new("secret-tool").args(["store", "--label=PnP Recorder Discord bot"])
        .args(SECRET).status().map_err(|e| format!("Can't run secret-tool: {e}"))?;
    if !status.success() {
        return Err("The token was not saved.".into());
    }
    println!("Saved in your password store.");
    Ok(())
}

fn read_token() -> Result<String, String> {
    let output = Command::new("secret-tool").arg("lookup").args(SECRET).stderr(Stdio::null()).output()
        .map_err(|e| format!("Can't run secret-tool: {e}"))?;
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if token.is_empty() { Err("No bot token saved yet. Run: pnp-bot token".into()) } else { Ok(token) }
}

fn pick_channel(bot: &Bot) -> Result<u64, String> {
    let mut channels: Vec<_> = bot.channels.iter().map(|(id, channel)| {
        let names: Vec<_> = bot.people_in(*id).map(|(_, person)| person.name.as_str()).collect();
        (*id, channel, names)
    }).collect();
    channels.sort_by_key(|(.., names)| std::cmp::Reverse(names.len()));
    for (index, (_, channel, names)) in channels.iter().enumerate() {
        let guild = bot.guilds.get(&channel.guild).map_or("?", String::as_str);
        let names = if names.is_empty() { String::new() } else { format!("  ({})", names.join(", ")) };
        println!("{:3}  {guild} / {}{names}", index + 1, channel.name);
    }
    print!("Which channel? [1] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).map_err(|e| e.to_string())?;
    let number = if answer.trim().is_empty() { Some(1) } else { answer.trim().parse::<usize>().ok() };
    number.and_then(|n| channels.get(n.checked_sub(1)?)).map(|(id, ..)| *id)
        .ok_or("No such channel.".into())
}

fn handle_signals() {
    // SAFETY: the handler only stores a flag.
    unsafe {
        let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

/// Work for the recorder: orders come in on stdin, reports go out on stdout.
fn serve_recorder() {
    static CONNECTED: AtomicBool = AtomicBool::new(false);
    handle_signals();
    let report = |report: Report| {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", serde_json::to_string(&report).unwrap()).and_then(|()| out.flush());
    };
    let (sender, orders) = channel();
    thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if let Ok(order) = serde_json::from_str(&line) {
                let _ = sender.send(order);
            }
        }
        if !CONNECTED.load(Relaxed) {
            std::process::exit(0); // nothing to finish
        }
    });
    let run = || {
        let token = read_token()?;
        let mut bot = Bot::connect(Config::new(token.clone()))?;
        CONNECTED.store(true, Relaxed);
        if bot.guilds.is_empty() {
            return Err("The bot isn't in any server yet. Run: pnp-bot invite".into());
        }
        let own = owner(&token);
        // Renaming can take a while, and audio shouldn't have to wait for it.
        let (renames, names) = channel::<(u64, Option<String>)>();
        let worker = thread::spawn(move || {
            for (guild, name) in names {
                let _ = set_nickname(&token, guild, name.as_deref());
            }
        });
        let rename = |guild, name| { let _ = renames.send((guild, name)); };
        let result = serve::run(&mut bot, own, &rename, &orders, &report, &INTERRUPTED);
        drop(renames);
        let _ = worker.join();
        result
    };
    if let Err(text) = run() {
        report(Report::Failed { text });
    }
}

fn record(options: Options) -> Result<(), String> {
    let token = read_token()?;
    let mut bot = Bot::connect(Config::new(token.clone()))?;
    let invite = format!("https://discord.com/oauth2/authorize?client_id={}&scope=bot&permissions={PERMISSIONS}",
        bot.application);
    if options.command == "invite" {
        println!("Open this link and choose your server:\n{invite}");
        return Ok(());
    }
    if bot.guilds.is_empty() {
        return Err(format!("The bot isn't in any server yet. Open this link to add it:\n{invite}"));
    }
    let channel = match options.channel { Some(channel) => channel, None => pick_channel(&bot)? };
    handle_signals();
    let library = options.out.or_else(|| Settings::load().library).unwrap_or_else(default_library);
    let rename = |guild: u64, name: Option<&str>| set_nickname(&token, guild, name);
    record::run(&mut bot, channel, &library, options.minutes, &rename, &INTERRUPTED).map(drop)
}

fn main() -> ExitCode {
    // SAFETY: called before any other thread exists. One heap instead of one per
    // thread keeps memory use down.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    let result = parse().and_then(|options| match options.command.as_str() {
        "token" => save_token(),
        "serve" => { serve_recorder(); Ok(()) }
        _ => record(options),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}
