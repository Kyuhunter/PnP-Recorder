//! Takes commands in text channels and posts summaries, for the recorder.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use pnp_recorder::discord::{Order, Report, TextChannel, parts};
use serde_json::{Value, json};

use crate::gateway::{self, GatewayEvent, id};
use crate::{Config, USER_AGENT, install_crypto};

/// How long Discord takes replies to a command.
const PATIENCE: Duration = Duration::from_secs(14 * 60);
const NO_EMBEDS: u64 = 1 << 2;
const ONLY_FOR_YOU: u64 = 1 << 6;

/// Send something to Discord, waiting when it says so.
fn send(method: &str, url: &str, token: Option<&str>, body: &Value) -> Result<(), String> {
    let mut patience = 4;
    loop {
        let mut request = ureq::http::Request::builder().method(method).uri(url)
            .header("Content-Type", "application/json").header("User-Agent", USER_AGENT);
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bot {token}"));
        }
        let request = request.body(body.to_string()).map_err(|e| e.to_string())?;
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15))).build().into();
        // Without the address, which can contain a secret.
        let mut answer = agent.run(request).map_err(|_| "Can't reach Discord.".to_owned())?;
        let status = answer.status().as_u16();
        if status < 300 {
            return Ok(());
        }
        let answer: Value = answer.body_mut().read_to_string().ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        if status == 429 && patience > 0 {
            patience -= 1;
            thread::sleep(Duration::from_secs_f64(answer["retry_after"].as_f64().unwrap_or(1.0).clamp(0.1, 30.0)));
            continue;
        }
        return Err(match answer["code"].as_u64() {
            Some(50001) => "The bot can't see this channel. Give it “View Channel” there.".into(),
            Some(50013) => "The bot may not write in this channel. Give it “Send Messages” there.".into(),
            _ => format!("Discord refused: {} ({status})", answer["message"].as_str().unwrap_or("no reason given")),
        });
    }
}

fn message(text: &str, private: bool) -> Value {
    json!({"content": text, "allowed_mentions": {"parse": []}, "flags": if private { NO_EMBEDS | ONLY_FOR_YOU } else { NO_EMBEDS }})
}

fn commands() -> Value {
    json!([
        {"name": "ask", "type": 1, "contexts": [0], "integration_types": [0],
            "description": "Ask something about the campaign",
            "description_localizations": {"de": "Etwas über die Kampagne fragen"},
            "options": [{"type": 3, "name": "question", "required": true, "max_length": 500,
                "description": "What do you want to know?",
                "description_localizations": {"de": "Was möchtest du wissen?"}}]},
        {"name": "recap", "type": 1, "contexts": [0], "integration_types": [0],
            "description": "What your character did and promised so far. Only you see it",
            "description_localizations": {"de": "Was dein Charakter bisher getan und versprochen hat. Nur du siehst es"},
            "options": [{"type": 3, "name": "character", "max_length": 60,
                "description": "A character's name, or nothing for your own",
                "description_localizations": {"de": "Der Name eines Charakters, oder nichts für deinen eigenen"}}]},
        {"name": "summary", "type": 1, "contexts": [0], "integration_types": [0],
            "description": "Show the summary of a session",
            "description_localizations": {"de": "Die Zusammenfassung einer Sitzung zeigen"},
            "options": [{"type": 4, "name": "session", "min_value": 1,
                "description": "Its number, or nothing for the latest one",
                "description_localizations": {"de": "Ihre Nummer, oder nichts für die neueste"}}]},
        {"name": "note", "type": 1, "contexts": [0], "integration_types": [0],
            "description": "Send a note for the session. Whoever records decides whether it is added",
            "description_localizations": {"de": "Eine Notiz zur Sitzung schicken. Wer aufnimmt, entscheidet, ob sie dazukommt"},
            "options": [{"type": 3, "name": "text", "required": true, "max_length": 500,
                "description": "What should be written down?",
                "description_localizations": {"de": "Was soll notiert werden?"}}]},
        {"name": "privacy", "type": 1, "contexts": [0], "integration_types": [0],
            "description": "Where recordings, transcripts and summaries go right now. Only you see it",
            "description_localizations": {"de": "Wohin Aufnahmen, Transkripte und Zusammenfassungen gerade gehen. Nur du siehst es"}},
    ])
}

/// Someone's command that waits for a reply.
struct Command {
    token: String,
    since: Instant,
    /// Whether only the one who used it sees the reply.
    private: bool,
}

/// Runs until `stop` is set or no more orders can come.
pub fn run(config: &Config, api: &str, orders: &Receiver<Order>, reports: &Sender<Report>, stop: &AtomicBool) -> Result<(), String> {
    install_crypto();
    let (_hangs_up, receiver) = channel(); // the connection ends when this goes away
    let (sender, events) = channel();
    let (url, token) = (config.gateway.clone(), config.token.clone());
    thread::spawn(move || gateway::run(&url, &token, &receiver, &|event| {
        let _ = sender.send(event);
    }));
    let mut application = 0;
    let mut guilds: BTreeMap<u64, String> = BTreeMap::new();
    let mut channels: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    let mut listening: Vec<u64> = Vec::new();
    let mut waiting: HashMap<String, Command> = HashMap::new();
    let mut known = None;
    let mut posts: Option<(Sender<Order>, thread::JoinHandle<()>)> = None;
    // Send what is waiting. The last thing the recorder says is often that a recording has stopped.
    let finish = |posts: Option<(Sender<Order>, thread::JoinHandle<()>)>| if let Some((queue, worker)) = posts {
        drop(queue);
        let _ = worker.join();
    };
    loop {
        match orders.try_recv() {
            Ok(Order::Listen { channels }) => listening = channels,
            Ok(Order::Answer { id, text }) => if let Some(command) = waiting.remove(&id) {
                let (hook, reports) = (format!("{api}/webhooks/{application}/{}", command.token), reports.clone());
                thread::spawn(move || {
                    for (i, part) in parts(&text).iter().enumerate() {
                        let sent = if i == 0 {
                            send("PATCH", &format!("{hook}/messages/@original"), None, &message(part, command.private))
                        } else {
                            send("POST", &hook, None, &message(part, command.private))
                        };
                        if let Err(text) = sent {
                            let _ = reports.send(Report::Problem { text });
                            break;
                        }
                    }
                });
            },
            Ok(post @ (Order::Post { .. } | Order::Announce { .. })) => {
                // One after another, so that messages don't mix.
                let (queue, _) = posts.get_or_insert_with(|| {
                    let (queue, work) = channel();
                    let (api, token, reports) = (api.to_owned(), config.token.clone(), reports.clone());
                    let worker = thread::spawn(move || for order in work {
                        let (session, channel, text) = match order {
                            Order::Post { session, channel, text } => (Some(session), channel, text),
                            Order::Announce { channel, text } => (None, channel, text),
                            _ => continue,
                        };
                        let error = parts(&text).iter().try_for_each(|part| {
                            send("POST", &format!("{api}/channels/{channel}/messages"), Some(&token), &message(part, false))
                        }).err().unwrap_or_default();
                        match session {
                            Some(session) => { let _ = reports.send(Report::Posted { session, error }); }
                            None if !error.is_empty() => { let _ = reports.send(Report::Unannounced { text: error }); }
                            None => {}
                        }
                    });
                    (queue, worker)
                });
                let _ = queue.send(post);
            }
            Err(TryRecvError::Empty) if !stop.load(Relaxed) => {}
            Err(_) => return Ok(finish(posts)),
        }
        waiting.retain(|_, command| command.since.elapsed() < PATIENCE);
        let Ok(event) = events.recv_timeout(Duration::from_millis(50)) else { continue };
        let (kind, data) = match event {
            GatewayEvent::Fatal(error) => return Err(error),
            GatewayEvent::Ready { application: id, .. } => {
                if application == 0 {
                    application = id;
                    let (url, token, reports) = (format!("{api}/applications/{id}/commands"), config.token.clone(), reports.clone());
                    thread::spawn(move || if let Err(error) = send("PUT", &url, Some(&token), &commands()) {
                        let _ = reports.send(Report::Problem { text: format!("The commands could not be set up. {error}") });
                    });
                }
                continue;
            }
            GatewayEvent::Log(_) => continue,
            GatewayEvent::Dispatch(kind, data) => (kind, data),
        };
        let mut add = |channel: &Value, guild| if let Some(id) = id(&channel["id"]) {
            if matches!(channel["type"].as_u64(), Some(0 | 5)) { // text, and announcements
                channels.insert(id, (guild, channel["name"].as_str().unwrap_or("?").into()));
            }
        };
        match (kind.as_str(), id(&data["guild_id"])) {
            ("GUILD_CREATE", _) => if let Some(guild) = id(&data["id"]) {
                guilds.insert(guild, data["name"].as_str().unwrap_or("?").into());
                data["channels"].as_array().into_iter().flatten().for_each(|channel| add(channel, guild));
            },
            ("CHANNEL_CREATE" | "CHANNEL_UPDATE", Some(guild)) => add(&data, guild),
            ("CHANNEL_DELETE", _) => { id(&data["id"]).map(|id| channels.remove(&id)); }
            ("INTERACTION_CREATE", _) if data["type"] == 2 => {
                let (Some(key), Some(token)) = (data["id"].as_str(), data["token"].as_str()) else { continue };
                let url = format!("{api}/interactions/{key}/{token}/callback");
                let channel = id(&data["channel_id"]).unwrap_or(0);
                let option = &data["data"]["options"][0]["value"];
                let member = &data["member"];
                let user = id(&member["user"]["id"]).unwrap_or(0);
                let name = [&member["nick"], &member["user"]["global_name"], &member["user"]["username"]].iter().find_map(|n| n.as_str()).unwrap_or("");
                let private = matches!(data["data"]["name"].as_str(), Some("recap" | "privacy" | "note"));
                let report = match data["data"]["name"].as_str() {
                    Some("recap") => Report::Recap { id: key.into(), user, name: name.into(), channel, character: option.as_str().unwrap_or_default().into() },
                    Some("note") => Report::Note { id: key.into(), user, name: name.into(), channel, text: option.as_str().unwrap_or_default().into() },
                    Some("privacy") => Report::Privacy { id: key.into(), channel },
                    Some("ask") => Report::Question { id: key.into(), user, channel, text: option.as_str().unwrap_or_default().into() },
                    Some("summary") => Report::Summary { id: key.into(), channel, number: option.as_u64().and_then(|n| n.try_into().ok()) },
                    _ => continue,
                };
                if !listening.contains(&channel) {
                    let _ = send("POST", &url, None, &json!({"type": 4, "data": {"flags": ONLY_FOR_YOU,
                        "content": "No campaign uses this channel. Please ask in the channel where its summaries are posted."}}));
                    continue;
                }
                // Discord wants to hear something within three seconds. This shows that the bot is thinking.
                match send("POST", &url, None, &if private { json!({"type": 5, "data": {"flags": ONLY_FOR_YOU}}) } else { json!({"type": 5}) }) {
                    Ok(()) => {
                        waiting.insert(key.into(), Command { token: token.into(), since: Instant::now(), private });
                        let _ = reports.send(report);
                    }
                    Err(text) => { let _ = reports.send(Report::Problem { text }); }
                }
            }
            _ => {}
        }
        let mut current: Vec<_> = channels.iter().map(|(id, (guild, name))| {
            let guild = guilds.get(guild).filter(|_| guilds.len() > 1);
            TextChannel { id: *id, name: guild.map_or(format!("#{name}"), |guild| format!("{guild} / #{name}")) }
        }).collect();
        current.sort_by(|a, b| a.name.cmp(&b.name));
        if !guilds.is_empty() && known.as_ref() != Some(&current) {
            let _ = reports.send(Report::Channels { channels: current.clone() });
            known = Some(current);
        }
    }
}
