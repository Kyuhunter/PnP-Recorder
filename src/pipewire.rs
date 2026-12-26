//! Follows the PipeWire graph and keeps our capture nodes linked to their
//! sources. Linking is done here, not by the session manager, because apps such
//! as Discord create and destroy streams as you join and leave calls: a source
//! is a rule ("anything Discord plays"), not one particular stream.
//!
//! PipeWire's own small command-line tools do the talking. They cost about 2 MB
//! each and are restarted if PipeWire restarts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::BufReader;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

pub const NODE_PREFIX: &str = "dndrec-";
pub const DISCORD_KEY: &str = "app:discord";
const DISCORD_CLIENTS: [&str; 5] = ["discord", "vesktop", "webcord", "legcord", "armcord"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    App,
    Mic,
    Out,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub key: String,
    pub kind: Kind,
    pub name: String,
}

impl Source {
    pub fn discord() -> Self {
        Self { key: DISCORD_KEY.into(), kind: Kind::App, name: "Discord".into() }
    }

    /// Rebuild a remembered source from its key.
    pub fn from_key(key: &str, name: &str) -> Self {
        let kind = match key.split(':').next() {
            Some("mic") => Kind::Mic,
            Some("out") => Kind::Out,
            _ => Kind::App,
        };
        Self { key: key.into(), kind, name: name.into() }
    }
}

// -- What we read from pw-dump. Unlisted fields are skipped without storing them.

#[derive(Deserialize)]
struct RawObject {
    id: u32,
    #[serde(rename = "type", default)]
    kind: String,
    info: Option<RawInfo>,
    props: Option<RawProps>,
    metadata: Option<Vec<RawMetadata>>,
}

#[derive(Deserialize)]
struct RawInfo {
    direction: Option<String>,
    #[serde(rename = "output-port-id")]
    output: Option<u32>,
    #[serde(rename = "input-port-id")]
    input: Option<u32>,
    props: Option<RawProps>,
}

#[derive(Deserialize)]
struct RawMetadata {
    key: Option<String>,
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize, Default)]
struct RawProps {
    #[serde(rename = "metadata.name", default)]
    metadata_name: Value,
    #[serde(rename = "media.class", default)]
    class: Value,
    #[serde(rename = "node.name", default)]
    node_name: Value,
    #[serde(rename = "node.description", default)]
    description: Value,
    #[serde(rename = "node.nick", default)]
    nick: Value,
    #[serde(rename = "client.id", default)]
    client: Value,
    #[serde(rename = "node.id", default)]
    node: Value,
    #[serde(rename = "audio.channel", default)]
    channel: Value,
    #[serde(rename = "application.process.binary", default)]
    binary: Value,
    #[serde(rename = "application.name", default)]
    app: Value,
    #[serde(rename = "application.id", default)]
    app_id: Value,
    #[serde(rename = "pipewire.access.portal.app_id", default)]
    portal_id: Value,
}

fn text(value: Value) -> String {
    match value {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn number(value: &Value) -> Option<u32> {
    value.as_u64().map(|n| n as u32).or_else(|| value.as_str()?.parse().ok())
}

#[derive(Clone, Default)]
pub struct AppProps {
    pub binary: String,
    pub app: String,
    pub app_id: String,
    pub portal_id: String,
}

#[derive(Default)]
pub struct Node {
    pub class: String,
    pub name: String,
    pub label: String,
    pub client: Option<u32>,
    pub app: AppProps,
}

enum Object {
    Node(Node),
    Port { node: u32, channel: String, output: bool },
    Link(u32, u32),
    Client(AppProps),
    Defaults { mic: Option<String> },
}

impl Object {
    fn parse(raw: RawObject) -> Option<Self> {
        let kind = raw.kind.rsplit(':').next().unwrap_or_default().to_owned();
        if kind == "Metadata" {
            if text(raw.props?.metadata_name) != "default" {
                return None;
            }
            let mic = raw.metadata?.into_iter()
                .find(|item| item.key.as_deref() == Some("default.audio.source"))
                .and_then(|item| Some(item.value.get("name")?.as_str()?.to_owned()));
            return Some(Self::Defaults { mic });
        }
        let info = raw.info?;
        let props = info.props.unwrap_or_default();
        let app = AppProps {
            binary: text(props.binary),
            app: text(props.app),
            app_id: text(props.app_id),
            portal_id: text(props.portal_id),
        };
        Some(match kind.as_str() {
            "Node" => {
                let name = text(props.node_name);
                let label = [text(props.description), text(props.nick), name.clone()]
                    .into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                Self::Node(Node { class: text(props.class), name, label,
                    client: number(&props.client), app })
            }
            "Client" => Self::Client(app),
            "Port" => {
                let channel = Some(text(props.channel)).filter(|c| !c.is_empty());
                Self::Port { node: number(&props.node)?, output: info.direction? == "output",
                    channel: channel.unwrap_or_else(|| "MONO".into()) }
            }
            "Link" => Self::Link(info.output?, info.input?),
            _ => return None,
        })
    }
}

/// Which source a node belongs to, or None if it isn't something to record.
pub fn classify(node: &Node, client: Option<&AppProps>) -> Option<Source> {
    if node.name.starts_with(NODE_PREFIX) {
        return None;
    }
    let source = |prefix: &str, kind, id: &str, name: &str| {
        Some(Source { key: format!("{prefix}:{id}"), kind, name: name.into() })
    };
    if node.class.starts_with("Audio/Source") || node.class == "Audio/Duplex" {
        return source("mic", Kind::Mic, &node.name, &node.label);
    }
    if node.class == "Audio/Sink" {
        return source("out", Kind::Out, &node.name, &node.label);
    }
    if node.class != "Stream/Output/Audio" {
        return None;
    }
    let empty = AppProps::default();
    let client = client.unwrap_or(&empty);
    let either = |a: &'_ str, b: &'_ str| if a.is_empty() { b.to_owned() } else { a.to_owned() };
    let binary = either(&node.app.binary, &client.binary);
    let app = either(&node.app.app, &client.app);
    let all = [&binary, &app, &node.name, &either(&node.app.app_id, &client.app_id),
        &either(&node.app.portal_id, &client.portal_id)]
        .map(|s| s.to_lowercase()).join(" ");
    if DISCORD_CLIENTS.iter().any(|name| all.contains(name))
        || (app == "WEBRTC VoiceEngine" && binary.is_empty()) {
        return Some(Source::discord());
    }
    if all.contains("speech-dispatcher") {
        return None;
    }
    let name = either(&app, &either(&binary, &node.name));
    if name.is_empty() { None } else { source("app", Kind::App, &either(&binary, &name), &name) }
}

/// Pair output ports with input ports, both given as (port id, channel).
pub fn plan_links(outputs: &[(u32, &str)], inputs: &[(u32, &str)]) -> Vec<(u32, u32)> {
    let find = |channel: &str| inputs.iter().find(|(_, c)| *c == channel).map(|(id, _)| *id);
    let mut pairs = Vec::new();
    for (port, channel) in outputs {
        let shared = matches!(*channel, "FC" | "LFE" | "MONO") || channel.starts_with("AUX");
        if outputs.len() == 1 || (shared && find(channel).is_none()) {
            pairs.extend(inputs.iter().map(|(input, _)| (*port, *input)));
        } else {
            let side = if channel.ends_with('L') { "FL" }
                else if channel.ends_with('R') { "FR" } else { "" };
            pairs.extend(find(channel).or_else(|| find(side)).map(|input| (*port, input)));
        }
    }
    pairs
}

#[derive(Default)]
struct State {
    objects: HashMap<u32, Object>,
    wanted: HashMap<String, String>, // capture node name -> source key
    error: String,
    dirty: bool,
}

impl State {
    fn sources(&self) -> impl Iterator<Item = (u32, Source)> {
        self.objects.iter().filter_map(|(id, object)| {
            let Object::Node(node) = object else { return None };
            let client = match node.client.and_then(|c| self.objects.get(&c)) {
                Some(Object::Client(props)) => Some(props),
                _ => None,
            };
            Some((*id, classify(node, client)?))
        })
    }

    fn missing_links(&self) -> Vec<(u32, u32)> {
        if self.wanted.is_empty() {
            return Vec::new();
        }
        let mut outputs: HashMap<u32, Vec<(u32, &str)>> = HashMap::new();
        let mut inputs = outputs.clone();
        let mut existing = HashSet::new();
        for (id, object) in &self.objects {
            match object {
                Object::Port { node, channel, output } => {
                    let map = if *output { &mut outputs } else { &mut inputs };
                    map.entry(*node).or_default().push((*id, channel));
                }
                Object::Link(output, input) => { existing.insert((*output, *input)); }
                _ => {}
            }
        }
        let sources: Vec<_> = self.sources().collect();
        let mut missing = Vec::new();
        for (id, object) in &self.objects {
            let Object::Node(node) = object else { continue };
            let Some(key) = self.wanted.get(&node.name) else { continue };
            let Some(inputs) = inputs.get(id) else { continue };
            for (source_id, _) in sources.iter().filter(|(_, s)| s.key == *key) {
                if let Some(outputs) = outputs.get(source_id) {
                    missing.extend(plan_links(outputs, inputs));
                }
            }
        }
        missing.retain(|pair| !existing.contains(pair));
        missing
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    closed: AtomicBool,
}

/// A live view of PipeWire. Cheap to clone.
#[derive(Clone)]
pub struct Graph(Arc<Shared>);

impl Graph {
    pub fn start() -> Self {
        let graph = Self(Arc::default());
        let (watcher, linker) = (graph.clone(), graph.clone());
        thread::spawn(move || watcher.watch());
        thread::spawn(move || linker.link());
        graph
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap()
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        state.dirty = true;
        self.0.changed.notify_all();
    }

    /// Keep the capture node `node` linked to everything matching `key`.
    pub fn want(&self, node: &str, key: &str) {
        self.update(|state| { state.wanted.insert(node.into(), key.into()); });
    }

    pub fn unwant(&self, node: &str) {
        self.update(|state| { state.wanted.remove(node); });
    }

    /// Sources that exist right now, by key.
    pub fn sources(&self) -> BTreeMap<String, Source> {
        self.state().sources().map(|(_, s)| (s.key.clone(), s)).collect()
    }

    pub fn default_mic(&self) -> Option<String> {
        self.state().objects.values().find_map(|object| match object {
            Object::Defaults { mic: Some(name) } => Some(format!("mic:{name}")),
            _ => None,
        })
    }

    pub fn error(&self) -> String {
        self.state().error.clone()
    }

    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Relaxed);
        self.0.changed.notify_all();
    }

    fn closed(&self) -> bool {
        self.0.closed.load(Ordering::Relaxed)
    }

    fn watch(&self) {
        while !self.closed() {
            match command("pw-dump").arg("--monitor").stdout(Stdio::piped()).spawn() {
                Ok(child) => {
                    let mut child = Running(child);
                    let output = BufReader::new(child.0.stdout.take().unwrap());
                    let updates = serde_json::Deserializer::from_reader(output);
                    for update in updates.into_iter::<Vec<RawObject>>() {
                        let Ok(objects) = update else { break };
                        if self.closed() {
                            return;
                        }
                        self.update(|state| {
                            state.error.clear();
                            for raw in objects {
                                let id = raw.id;
                                match Object::parse(raw) {
                                    Some(object) => { state.objects.insert(id, object); }
                                    None => { state.objects.remove(&id); }
                                }
                            }
                        });
                    }
                    self.update(|state| {
                        state.objects.clear();
                        state.error = "Lost the connection to PipeWire, retrying…".into();
                    });
                }
                Err(error) => self.update(|state| state.error = format!("Can't run pw-dump: {error}")),
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    fn link(&self) {
        while !self.closed() {
            let missing = {
                let mut state = self.state();
                if !state.dirty {
                    // The timeout retries links that failed the first time.
                    state = self.0.changed.wait_timeout(state, Duration::from_secs(2)).unwrap().0;
                }
                state.dirty = false;
                state.missing_links()
            };
            for (output, input) in &missing {
                let _ = command("pw-link").args([output.to_string(), input.to_string()]).status();
            }
            if !missing.is_empty() {
                thread::sleep(Duration::from_millis(100)); // let the graph settle
            }
        }
    }
}

/// A quiet child process that ends when we do, and that ignores our Ctrl+C.
pub fn command(program: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    let umask = crate::guard::original_umask();
    // SAFETY: prctl and umask are async-signal-safe and touch no memory of ours.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if let Some(umask) = umask {
                libc::umask(umask);
            }
            Ok(())
        });
    }
    command
}

/// Kills and reaps the child when dropped.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
