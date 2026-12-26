//! A Discord bot that receives every speaker in a voice channel separately.

pub mod chat;
pub mod dave;
pub mod gateway;
pub mod opus;
pub mod record;
pub mod serve;
pub mod setup;
pub mod socket;
pub mod speaker;
pub mod voice;

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use gateway::{Command, GatewayEvent, id};
use voice::{Packet, Voice, VoiceEvent, VoiceServer};

#[derive(Clone)]
pub struct Config {
    pub token: String,
    pub gateway: String,
    /// "wss", or "ws" for tests.
    pub voice_scheme: &'static str,
}

impl Config {
    pub fn new(token: String) -> Self {
        Self { token, gateway: "wss://gateway.discord.gg".into(), voice_scheme: "wss" }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Person {
    pub name: String,
    pub bot: bool,
}

pub struct Channel {
    pub guild: u64,
    pub name: String,
}

#[derive(Debug)]
pub enum BotEvent {
    Connected,
    Audio(u64, Packet),
    Joined(u64),
    Left(u64),
    Log(String),
    /// The bot is out of the call for good.
    Ended(String),
    /// The bot can't stay connected to Discord.
    Fatal(String),
}

enum Event {
    Gateway(GatewayEvent),
    Voice(u32, VoiceEvent),
}

/// The call we want to be in.
struct Call {
    guild: u64,
    channel: u64,
    voice: Option<Voice>,
    server: Option<(String, String)>, // endpoint and token
    connected: Option<Instant>,
    attempts: u32,
    key_rejoins: u32,
    /// When to join again after leaving because of a problem.
    rejoin: Option<Instant>,
    deadline: Instant,
}

pub struct Bot {
    config: Config,
    commands: Sender<Command>,
    sender: Sender<Event>,
    events: Receiver<Event>,
    pub user: u64,
    pub application: u64,
    pub guilds: BTreeMap<u64, String>,
    pub channels: BTreeMap<u64, Channel>,
    pub people: HashMap<u64, Person>,
    whereabouts: HashMap<u64, u64>, // user -> voice channel
    session: String,
    nickname: Option<String>,
    call: Option<Call>,
    generation: u32,
}

const REJOIN_DELAY: Duration = Duration::from_millis(1500);
const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u32 = 5;
/// Rejoining interrupts everyone, so do it only this often for one person's sake.
const MAX_KEY_REJOINS: u32 = 3;

impl Bot {
    /// Log in and wait until the bot's servers are known.
    pub fn connect(config: Config) -> Result<Self, String> {
        install_crypto();
        let (commands, receiver) = channel();
        let (sender, events) = channel();
        let (url, token, report) = (config.gateway.clone(), config.token.clone(), sender.clone());
        thread::spawn(move || gateway::run(&url, &token, &receiver, &|event| {
            let _ = report.send(Event::Gateway(event));
        }));
        let mut bot = Self { config, commands, sender, events, user: 0, application: 0,
            guilds: BTreeMap::new(), channels: BTreeMap::new(), people: HashMap::new(),
            whereabouts: HashMap::new(), session: String::new(), nickname: None, call: None, generation: 0 };
        let mut expected = usize::MAX;
        let mut deadline = Instant::now() + Duration::from_secs(60);
        while bot.guilds.len() < expected && Instant::now() < deadline {
            match bot.events.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Gateway(GatewayEvent::Ready { user, application, guilds })) => {
                    (bot.user, bot.application, expected) = (user, application, guilds);
                    deadline = Instant::now() + Duration::from_secs(5);
                }
                Ok(Event::Gateway(GatewayEvent::Fatal(error))) => return Err(error),
                Ok(Event::Gateway(GatewayEvent::Dispatch(kind, data))) => { bot.dispatch(&kind, &data); }
                _ => {}
            }
        }
        if bot.user == 0 { Err("Discord didn't answer in time.".into()) } else { Ok(bot) }
    }

    /// Everyone but bots who is in a voice channel.
    pub fn people_in(&self, channel: u64) -> impl Iterator<Item = (u64, &Person)> {
        self.whereabouts.iter().filter(move |(_, c)| **c == channel)
            .filter_map(|(user, _)| Some((*user, self.people.get(user)?))).filter(|(_, p)| !p.bot)
    }

    /// The bot's own nickname on the server it last joined a call in.
    pub fn nickname(&self) -> Option<&str> {
        self.nickname.as_deref()
    }

    pub fn join(&mut self, channel: u64) -> Result<(), String> {
        let guild = self.channels.get(&channel).ok_or("No such voice channel.")?.guild;
        self.session.clear(); // the next call gets a new one
        self.call = Some(Call { guild, channel, voice: None, server: None, connected: None, attempts: 0, key_rejoins: 0,
            rejoin: None, deadline: Instant::now() + JOIN_TIMEOUT });
        let _ = self.commands.send(Command::Join { guild, channel });
        Ok(())
    }

    pub fn leave(&mut self) {
        if let Some(call) = self.call.take() {
            let _ = self.commands.send(Command::Leave { guild: call.guild });
        }
    }

    /// Handle what happens next, waiting up to `timeout`.
    pub fn next(&mut self, timeout: Duration) -> Option<BotEvent> {
        if let Some(event) = self.check_call() {
            return Some(event);
        }
        match self.events.recv_timeout(timeout).ok()? {
            Event::Gateway(GatewayEvent::Dispatch(kind, data)) => self.dispatch(&kind, &data),
            Event::Gateway(GatewayEvent::Ready { user, .. }) => { self.user = user; None }
            Event::Gateway(GatewayEvent::Log(text)) => Some(BotEvent::Log(text)),
            Event::Gateway(GatewayEvent::Fatal(error)) => Some(BotEvent::Fatal(error)),
            Event::Voice(generation, _) if generation != self.generation => None, // already replaced
            Event::Voice(_, VoiceEvent::Audio(user, packet)) => Some(BotEvent::Audio(user, packet)),
            Event::Voice(_, VoiceEvent::Log(text)) => Some(BotEvent::Log(text)),
            Event::Voice(_, VoiceEvent::Ready) => {
                self.call.as_mut()?.connected = Some(Instant::now());
                Some(BotEvent::Connected)
            }
            Event::Voice(_, VoiceEvent::Undecryptable) => {
                let call = self.call.as_mut()?;
                if call.key_rejoins >= MAX_KEY_REJOINS {
                    return None;
                }
                call.key_rejoins += 1;
                self.retry("someone's audio could not be decrypted")
            }
            Event::Voice(_, VoiceEvent::Lost(reason)) => self.retry(&reason),
        }
    }

    fn check_call(&mut self) -> Option<BotEvent> {
        let now = Instant::now();
        let call = self.call.as_mut()?;
        if call.rejoin.is_some_and(|at| now >= at) {
            (call.rejoin, call.deadline) = (None, now + JOIN_TIMEOUT);
            let _ = self.commands.send(Command::Join { guild: call.guild, channel: call.channel });
        }
        if call.connected.is_none() && call.rejoin.is_none() && now >= call.deadline {
            return self.retry("Discord didn't let the bot into the call");
        }
        None
    }

    /// Leave and join again, unless that has failed too often.
    fn retry(&mut self, reason: &str) -> Option<BotEvent> {
        let call = self.call.as_mut()?;
        if call.connected.take().is_some_and(|since| since.elapsed() > Duration::from_secs(60)) {
            call.attempts = 0;
        }
        call.attempts += 1;
        call.voice = None;
        call.server = None;
        self.generation += 1;
        if call.attempts > MAX_ATTEMPTS {
            return Some(BotEvent::Ended(format!("Gave up reconnecting: {reason}")));
        }
        call.rejoin = Some(Instant::now() + REJOIN_DELAY);
        let _ = self.commands.send(Command::Leave { guild: call.guild });
        Some(BotEvent::Log(format!("{reason}; rejoining the call")))
    }

    fn dispatch(&mut self, kind: &str, data: &Value) -> Option<BotEvent> {
        match kind {
            "GUILD_CREATE" => {
                let guild = id(&data["id"])?;
                self.guilds.insert(guild, data["name"].as_str().unwrap_or("?").into());
                let list = |key: &str| data[key].as_array().into_iter().flatten();
                list("channels").for_each(|channel| self.add_channel(channel, guild));
                list("members").for_each(|member| self.add_person(member));
                for state in list("voice_states") {
                    self.add_person(&state["member"]);
                    if let (Some(user), Some(channel)) = (id(&state["user_id"]), id(&state["channel_id"])) {
                        self.whereabouts.insert(user, channel);
                    }
                }
                None
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                let guild = id(&data["guild_id"])?;
                self.add_channel(data, guild);
                None
            }
            "VOICE_STATE_UPDATE" => {
                let (user, channel) = (id(&data["user_id"])?, id(&data["channel_id"]));
                self.add_person(&data["member"]);
                let before = match channel {
                    Some(channel) => self.whereabouts.insert(user, channel),
                    None => self.whereabouts.remove(&user),
                };
                if user == self.user {
                    return self.moved(channel, data);
                }
                let here = self.call.as_ref()?.channel;
                if before == channel || self.people.get(&user).is_some_and(|p| p.bot) {
                    None
                } else if channel == Some(here) {
                    Some(BotEvent::Joined(user))
                } else {
                    (before == Some(here)).then_some(BotEvent::Left(user))
                }
            }
            "VOICE_SERVER_UPDATE" => {
                let call = self.call.as_mut().filter(|call| id(&data["guild_id"]) == Some(call.guild))?;
                // Without an address the server is being replaced; another update follows.
                let endpoint = data["endpoint"].as_str()?;
                call.server = Some((endpoint.into(), data["token"].as_str()?.into()));
                self.start_voice();
                None
            }
            _ => None,
        }
    }

    /// Our own voice state changed.
    fn moved(&mut self, channel: Option<u64>, data: &Value) -> Option<BotEvent> {
        self.nickname = data["member"]["nick"].as_str().map(Into::into);
        let call = self.call.as_mut().filter(|call| id(&data["guild_id"]) == Some(call.guild))?;
        let Some(channel) = channel else {
            // Our own leaving, on the way to rejoining, is expected.
            return (call.rejoin.is_none() && call.connected.is_some())
                .then(|| BotEvent::Ended("The bot was removed from the call.".into()));
        };
        let session = data["session_id"].as_str().unwrap_or_default();
        let changed = call.channel != channel || self.session != session;
        let moved = call.channel != channel;
        call.channel = channel;
        self.session = session.into();
        if changed || call.voice.is_none() {
            self.start_voice();
        }
        moved.then(|| BotEvent::Log("the bot was moved to another channel".into()))
    }

    /// Connect once both halves of the invitation have arrived.
    fn start_voice(&mut self) {
        let Some(call) = &mut self.call else { return };
        let (Some((endpoint, token)), false) = (&call.server, self.session.is_empty()) else { return };
        let server = VoiceServer { url: format!("{}://{endpoint}/?v=8", self.config.voice_scheme),
            guild: call.guild, channel: call.channel, user: self.user, session: self.session.clone(),
            token: token.clone() };
        self.generation += 1;
        let (generation, sender) = (self.generation, self.sender.clone());
        call.connected = None;
        call.deadline = Instant::now() + JOIN_TIMEOUT;
        call.voice = Some(Voice::start(server, move |event| {
            let _ = sender.send(Event::Voice(generation, event));
        }));
    }

    fn add_channel(&mut self, channel: &Value, guild: u64) {
        if let (Some(id), Some(2)) = (id(&channel["id"]), channel["type"].as_u64()) {
            let name = channel["name"].as_str().unwrap_or("?").into();
            self.channels.insert(id, Channel { guild, name });
        }
    }

    fn add_person(&mut self, member: &Value) {
        let user = &member["user"];
        let Some(id) = id(&user["id"]) else { return };
        let name = [&member["nick"], &user["global_name"], &user["username"]].into_iter()
            .find_map(Value::as_str).unwrap_or("Player");
        self.people.insert(id, Person { name: name.into(), bot: user["bot"] == true });
    }
}

impl Drop for Bot {
    fn drop(&mut self) {
        self.leave();
        thread::sleep(Duration::from_millis(200)); // let the goodbye go out
    }
}

const USER_AGENT: &str = "DiscordBot (pnp-bot, 0.1)";

fn install_crypto() {
    #[allow(deprecated)] // only about post-quantum key exchange
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Who owns the bot, and so most likely runs the recorder.
pub fn owner(token: &str) -> Option<u64> {
    let mut answer = ureq::get("https://discord.com/api/v10/applications/@me")
        .header("Authorization", format!("Bot {token}"))
        .header("User-Agent", USER_AGENT)
        .config().timeout_global(Some(Duration::from_secs(10))).build().call().ok()?;
    let answer: Value = serde_json::from_str(&answer.body_mut().read_to_string().ok()?).ok()?;
    id(&answer["team"]["owner_user_id"]).or_else(|| id(&answer["owner"]["id"]))
}

/// Change the bot's nickname on a server; None removes it.
pub fn set_nickname(token: &str, guild: u64, nickname: Option<&str>) -> Result<(), String> {
    ureq::patch(format!("https://discord.com/api/v10/guilds/{guild}/members/@me"))
        .header("Authorization", format!("Bot {token}"))
        .header("Content-Type", "application/json")
        .header("User-Agent", USER_AGENT)
        .config().timeout_global(Some(Duration::from_secs(10))).build()
        .send(serde_json::json!({ "nick": nickname }).to_string())
        .map(drop).map_err(|e| e.to_string())
}
