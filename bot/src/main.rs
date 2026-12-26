//! Command line for the bot.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::thread;

use pnp_bot::gateway::TOKEN_REJECTED;
use pnp_bot::{Bot, Config, chat, owner, record, serve, set_nickname, setup};
use pnp_recorder::bot::Report;
use pnp_recorder::discord;
use pnp_recorder::settings::{Settings, default_library};

const HELP: &str = "Usage:
  pnp-bot [--minutes N]     join a voice channel and record each speaker
      --channel ID   skip the channel question
      --out FOLDER   where to save (default: the recorder's folder)

To set the bot up, open the settings of PnP Recorder.";
const SET_UP: &str = "Set it up in the settings of PnP Recorder.";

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
            "setup" | "serve" | "chat" if options.command.is_empty() => options.command = argument,
            "-h" | "--help" => { println!("{HELP}"); std::process::exit(0) }
            _ => return Err(format!("Unknown option {argument}.\n\n{HELP}")),
        }
    }
    Ok(options)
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
        // Errors come with whether setting the bot up can help.
        let token = setup::read_token().map_err(|e| (e, false))?.ok_or(("not set up yet".to_owned(), true))?;
        let mut bot = Bot::connect(Config::new(token.clone())).map_err(|e| {
            let rejected = e == TOKEN_REJECTED;
            (e, rejected)
        })?;
        CONNECTED.store(true, Relaxed);
        if bot.guilds.is_empty() {
            return Err(("not on any server yet".into(), true));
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
        result.map_err(|e| (e, false))
    };
    if let Err((text, setup)) = run() {
        report(Report::Failed { text, setup });
    }
}

/// Commands and posts for the recorder, which also talks on stdin and stdout.
fn chat() {
    handle_signals();
    let (sender, orders) = channel();
    thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if let Ok(order) = serde_json::from_str(&line) {
                let _ = sender.send(order);
            }
        }
    });
    let (reports, receiver) = channel();
    let printer = thread::spawn(move || for report in receiver {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", serde_json::to_string(&report).unwrap()).and_then(|()| out.flush());
    });
    let token = setup::read_token().and_then(|token| token.ok_or("not set up yet".into()));
    let result = token.and_then(|token| chat::run(&Config::new(token), setup::API, &orders, &reports, &INTERRUPTED));
    let Err(text) = result else { return }; // whatever is still being sent isn't wanted any more
    let _ = reports.send(discord::Report::Failed { text });
    drop(reports);
    let _ = printer.join();
}

fn record(options: Options) -> Result<(), String> {
    let token = setup::read_token()?.ok_or_else(|| format!("No bot token saved yet. {SET_UP}"))?;
    let mut bot = Bot::connect(Config::new(token.clone()))?;
    if bot.guilds.is_empty() {
        return Err(format!("The bot isn't on any server yet. {SET_UP}"));
    }
    let channel = match options.channel { Some(channel) => channel, None => pick_channel(&bot)? };
    handle_signals();
    let settings = Settings::load();
    let encrypted = settings.encryption.prepare()?;
    let library = options.out.or(settings.library).unwrap_or_else(default_library);
    let rename = |guild: u64, name: Option<&str>| set_nickname(&token, guild, name);
    record::run(&mut bot, channel, &library, encrypted, options.minutes, &rename, &INTERRUPTED).map(drop)
}

fn main() -> ExitCode {
    pnp_recorder::guard::start();
    pnp_recorder::guard::hide_memory(); // it will hold keys
    // SAFETY: called before any other thread exists. One heap instead of one per
    // thread keeps memory use down.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    let result = parse().and_then(|options| match options.command.as_str() {
        "setup" => {
            let mut token = String::new();
            let _ = std::io::stdin().lock().read_line(&mut token);
            println!("{}", serde_json::to_string(&setup::run(setup::API, &token)).unwrap());
            Ok(())
        }
        "serve" => { serve_recorder(); Ok(()) }
        "chat" => { chat(); Ok(()) }
        _ => record(options),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}
