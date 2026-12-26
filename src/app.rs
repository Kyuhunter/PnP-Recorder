//! Connects the window to the recorder and the player.

use std::cell::RefCell;
use std::io::Write;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use slint::{Color, CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::bot::{self, Link, Order, Report, VoiceChannel, clock, Setup};
use crate::capture::{Capture, from_half};
use crate::cleanup::{self, Mode, Rule};
use crate::pipewire::{DISCORD_KEY, Graph, Kind, Running, Source, command};
use crate::players::{self, Asked, Chat};
use crate::player::{Export, Player, codec};
use crate::settings::{Settings, default_library, home};
use crate::session::{Campaign, OWN, Offer, Recording, Session, Track, days_ago, discord_identity, format_time, local_time};
use crate::search::{self, Place, Target};
use crate::transcript::{self, Choices, Engine, Job, LOCAL_MODELS, Opinion, Request, SERVICES, Transcript};
use crate::notebook::{self, Mode as NoteMode, Outcome};
use crate::pages::{self, Sorted};
use crate::privacy::Level;
use crate::recap::Kind as Look;
use crate::ask::{self, Exchange, Question};
use crate::remote::{Now, Reply, Server, Wish};
use crate::service_key;
use crate::after::{After, Step};
use crate::steps::{self, Todo};
use crate::pages::Thread;
use crate::{backup, check, costs, discord, guard, import, notes, npcs, recap, settings, spelling, statistics, threads, turns};
use crate::watch::{self, State, Watch};
use crate::summary;
use crate::vault::{self, Conversion, Encryption, Key, Store};
use crate::waveform::{COLORS, LANE_HEIGHT, View, loudness};

slint::include_modules!();

const SPEEDS: [f64; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];
/// Languages to choose from. Models know many more, but detect those themselves.
const LANGUAGES: [(&str, &str); 13] = [("", "Detect automatically"), ("en", "English"), ("de", "German"),
    ("fr", "French"), ("es", "Spanish"), ("it", "Italian"), ("pt", "Portuguese"), ("nl", "Dutch"),
    ("pl", "Polish"), ("sv", "Swedish"), ("cs", "Czech"), ("uk", "Ukrainian"), ("ja", "Japanese")];
/// How many questions from Discord to answer in a day, as offered in the settings.
const CHAT_LIMITS: [u32; 5] = [5, 10, 20, 50, 100];
const TICK: Duration = Duration::from_millis(50);
/// After how many seconds of silence to warn, as offered in the settings. 0 is never.
/// How often to remind that the recording is paused.
const REMIND: Duration = Duration::from_secs(15 * 60);
const SILENCES: [u32; 5] = [0, 60, 120, 300, 600];

struct Row {
    source: Source,
    capture: Option<Capture>,
    shown_level: f32,
    /// Whether it was more than silent since the last look.
    heard: bool,
    /// For the sound check.
    checked: check::Heard,
}

/// Someone the bot hears.
struct Voice {
    name: String,
    /// Whoever uses the recorder, whose voice the microphone records too.
    own: bool,
    peak: f32,
    shown_level: f32,
}

/// The Discord bot, as far as the window is concerned.
#[derive(Default)]
struct BotState {
    link: Option<Link<Order, Report>>,
    status: String,
    channels: Vec<VoiceChannel>,
    /// Whether it has told its channels.
    listed: bool,
    /// Whether it was told to take part in the current recording.
    asked: bool,
    /// Whether it is in the call.
    connected: bool,
    /// Whether it failed during the current recording.
    failed: bool,
    players: Vec<Voice>,
    /// Whether someone was heard since the last look.
    heard: bool,
    /// The answer about the bot's account, and whether a new token was given.
    checking: Option<(Receiver<Setup>, bool)>,
    /// Whether the bot was just chosen by hand, so that it's fine to ask for things.
    chosen: bool,
}

/// What to do when the current dialog is confirmed.
enum Dialog {
    Message,
    NewCampaign,
    /// Ask for suggestions for pages.
    Pages(Request),
    Sort(Sorting),
    Quit,
    Trash,
    Replace(PathBuf),
    /// Ask the accurate model about uncertain passages.
    Opinion,
    /// Do all steps for this session that need no decision.
    Auto(PathBuf),
    Export(Export),
    Convert(Conversion),
    /// Waiting for a key, and what to do then.
    Key(Receiver<Result<(), String>>, Then),
}

/// Marks the page with the story so far.
const STORY: &str = "story";
const FORBIDDEN: &str = "Not allowed by your privacy setting";

enum KeyNews {
    /// Whether there are keys for transcriptions and summaries, at these addresses.
    Found([String; 2], [bool; 2]),
    Saved(Result<(), String>),
    /// The models for transcriptions (0) or summaries (1) at an address.
    Models(usize, String, Result<Vec<String>, String>),
}

enum Then {
    Record,
    /// Use these settings, and convert existing recordings if wanted.
    Encrypt(Encryption, bool),
    ShowSaved,
    Added(Key),
}

/// Answers from the system's file dialogs, which run beside the app.
enum Picked {
    Library(PathBuf),
    Notes(PathBuf),
    Backup(PathBuf),
    Export(PathBuf),
    /// Old notes, one path per line.
    Import(PathBuf),
    Read(import::Files),
}

/// Old notes that a model turns into pages, one batch after another.
struct Sorting {
    about: String,
    batches: Vec<String>,
    done: usize,
    sorted: Sorted,
    job: Option<Job>,
}

/// Where suggestions for pages are from.
enum From {
    Session(PathBuf),
    /// Old notes, for this campaign.
    Old(String),
}

pub struct App {
    window: slint::Weak<AppWindow>,
    graph: Graph,
    settings: Settings,
    library: PathBuf,
    rows: Vec<Row>,
    shown_rows: Vec<String>,
    recording: Option<Recording>,
    reported: Vec<String>,
    bot: BotState,
    chat: Chat,
    /// The recovery key in the clipboard, and until when.
    copied: Option<(Running, Instant)>,
    /// Old notes as they were read, and the pages that are made of them.
    import: (Vec<import::Page>, Vec<import::Page>),
    info_due: Instant,

    /// All campaigns by name, with the highest session number so far.
    campaigns: BTreeMap<String, u32>,
    /// Which campaign's sessions Review shows. None shows all.
    filter: Option<String>,
    sessions: Vec<Session>, // those that pass the filter
    current: Option<usize>,
    peaks: Vec<Vec<u16>>,
    view: View,
    player: Player,
    save_due: Option<Instant>,
    /// Tracks renamed since the last save, with their speakers' names before.
    renamed: BTreeMap<usize, String>,
    /// When each line of the shown transcript starts.
    lines: Vec<f64>,
    job: Option<Job>,
    /// The summary as edited since the last save.
    summary: Option<String>,
    /// Suggestions being decided on, for the session in this folder, and whether they are chosen.
    pages: Option<(From, Vec<(pages::Suggestion, bool)>)>,
    /// The campaign that questions are about, and what was said about each one: the
    /// exchange and what was looked at. Not saved.
    asked_campaign: Option<String>,
    asked: BTreeMap<String, Vec<(Exchange, String)>>,
    /// The line of the transcript that is being corrected.
    correcting: Option<usize>,
    /// When to look again how far the session is.
    steps_due: Instant,
    steps: Vec<steps::Item>,
    /// When to search, so that not every letter counts, and where the results come from.
    search_due: Option<Instant>,
    searching: Option<Receiver<search::Found>>,
    hits: Vec<Target>,
    /// Where playback of a single passage ends.
    play_until: Option<f64>,
    /// Words that may be misheard names.
    suspects: Vec<spelling::Suspect>,
    /// Uncertain passages that were skipped, by when they start, and how many there were.
    skipped: Vec<f64>,
    to_check: usize,
    /// What was started last without being asked.
    last_step: Option<(PathBuf, Step)>,
    /// The session that the recap on the screen looks back from.
    recap: Option<PathBuf>,
    recap_kind: Look,
    /// Old notes that a model sorts.
    sorting: Option<Sorting>,
    /// How many sessions people were told about that wait for a transcript.
    reminded: usize,
    /// The recap that is being written.
    recapping: Option<(PathBuf, Look, Job)>,
    /// Wishes from global shortcuts.
    remote: Option<Server>,
    /// When to remind that the recording is paused.
    remind_due: Instant,
    /// When the sound check is over, if there is one.
    check_until: Option<Instant>,
    /// Where players were told about the current recording.
    announced: Option<u64>,
    /// The accounts to choose from in the settings, after the bot's owner.
    accounts: Vec<(u64, String)>,
    /// When to save notes taken while recording.
    notes_due: Option<Instant>,
    /// The next copy of all text, and the one being made.
    backup_due: Instant,
    backup: Option<Receiver<Result<usize, String>>>,
    backup_failed: bool,
    /// Looks for silent sources while recording.
    watch: Watch,
    /// The question that is being answered.
    asking: Option<(String, Job)>,
    /// The last problem with writing notes, to report it only once.
    notes_error: String,
    /// News about keys for services, and the hosts they are about.
    keys: (Sender<KeyNews>, Receiver<KeyNews>),
    /// The addresses whose models are shown or on their way, for transcriptions and summaries.
    listed: [Option<String>; 2],
    /// Positions of the services that can be chosen for speech and texts.
    offered: [Vec<usize>; 2],
    /// The key that is shown in the dialog about encryption.
    pending_key: Option<Key>,

    dialogs: std::collections::VecDeque<(String, String, String, Dialog)>,
    picked: (Sender<Picked>, Receiver<Picked>),
    picking: std::sync::Arc<()>,

    source_model: Rc<VecModel<SourceItem>>,
    player_model: Rc<VecModel<SourceItem>>,
    session_model: Rc<VecModel<SessionItem>>,
    track_model: Rc<VecModel<TrackItem>>,
    marker_model: Rc<VecModel<MarkerItem>>,
    line_model: Rc<VecModel<LineItem>>,
}

type Shared = Rc<RefCell<App>>;

impl App {
    /// Create the window and start following audio sources.
    pub fn start() -> Result<(AppWindow, Shared), slint::PlatformError> {
        let window = AppWindow::new()?;
        let settings = Settings::load();
        let library = settings.library.clone().unwrap_or_else(default_library);
        let mut app = Self {
            window: window.as_weak(),
            graph: Graph::start(),
            library,
            rows: Vec::new(),
            shown_rows: Vec::new(),
            recording: None,
            reported: Vec::new(),
            bot: BotState::default(),
            chat: Chat::default(),
            copied: None,
            import: Default::default(),
            info_due: Instant::now(),
            campaigns: BTreeMap::new(),
            filter: None,
            sessions: Vec::new(),
            current: None,
            peaks: Vec::new(),
            view: View::new(1.0),
            player: Player::new(),
            save_due: None,
            renamed: BTreeMap::new(),
            lines: Vec::new(),
            job: None,
            summary: None,
            pages: None,
            asked_campaign: None,
            asked: BTreeMap::new(),
            asking: None,
            last_step: None,
            recap: None,
            recap_kind: Look::default(),
            sorting: None,
            reminded: 0,
            remote: Server::start(),
            remind_due: Instant::now(),
            check_until: None,
            announced: None,
            accounts: Vec::new(),
            notes_due: None,
            backup_due: Instant::now(),
            backup: None,
            backup_failed: false,
            recapping: None,
            watch: Watch::default(),
            correcting: None,
            steps_due: Instant::now(),
            steps: Vec::new(),
            search_due: None,
            searching: None,
            hits: Vec::new(),
            play_until: None,
            suspects: Vec::new(),
            skipped: Vec::new(),
            to_check: 0,
            notes_error: String::new(),
            keys: channel(),
            listed: [None, None],
            offered: Default::default(),
            pending_key: None,
            dialogs: Default::default(),
            picked: channel(),
            picking: Default::default(),
            source_model: Default::default(),
            player_model: Default::default(),
            session_model: Default::default(),
            track_model: Default::default(),
            marker_model: Default::default(),
            line_model: Default::default(),
            settings,
        };
        window.set_sources(app.source_model.clone().into());
        window.set_players(app.player_model.clone().into());
        window.set_sessions(app.session_model.clone().into());
        window.set_tracks(app.track_model.clone().into());
        window.set_markers(app.marker_model.clone().into());
        window.set_transcript(app.line_model.clone().into());
        let list = |names: Vec<&str>| ModelRc::from(names.into_iter().map(SharedString::from).collect::<Vec<_>>().as_slice());
        window.set_local_models(list(LOCAL_MODELS.iter().map(|m| m.label).collect()));
        window.set_privacy_names(list(Level::ALL.iter().map(|level| level.name()).collect()));
        window.set_notes_suggestion(suggested_notes().display().to_string().into());
        window.set_languages(list(LANGUAGES.iter().map(|l| l.1).collect()));

        app.add_row(Source::discord());
        match app.settings.sources.clone() {
            Some(saved) => {
                for (key, name) in saved {
                    app.add_row(Source::from_key(&key, &name));
                    app.set_capturing(&key, true);
                }
            }
            None => app.set_capturing(DISCORD_KEY, true), // the default mic follows in tick()
        }
        if app.settings.bot {
            app.set_bot(true);
        }
        window.set_note_categories(list(notes::CATEGORIES.iter().map(|(name, _)| *name).collect()));
        app.show_private_categories();
        window.set_chat_on(app.settings.chat);
        window.set_announce(!app.settings.unannounced);
        app.show_accounts();
        let limit = app.settings.chat_limit.unwrap_or(CHAT_LIMITS[2]);
        window.set_chat_limit(CHAT_LIMITS.iter().position(|l| *l == limit).map_or(-1, |i| i as i32));
        guard::close_folder(&settings::folder());
        Session::list(&app.library).iter().for_each(|session| guard::close_folder(&session.folder));
        app.chat.posts = Session::list(&app.library).into_iter().filter(|s| s.to_post).map(|s| s.folder).collect();
        if app.settings.chat {
            app.chat.start();
        }
        app.show_rule();
        app.show_encryption();
        app.show_notes_folder();
        window.set_recorder(app.settings.recorder.as_str().into());
        app.show_services();
        app.show_prompt();
        let silence = app.settings.silence().map_or(0, |limit| limit.as_secs() as u32);
        window.set_silence(SILENCES.iter().position(|s| *s == silence).map_or(-1, |i| i as i32));
        window.set_after_transcribe(app.settings.after.transcribe);
        window.set_costs_checked(costs::CHECKED.into());
        app.show_backup("");
        window.set_after_summarize(app.settings.after.summarize);
        window.set_after_pages(app.settings.after.pages);
        let encryption = app.settings.encryption.clone();
        thread::spawn(move || encryption.prepare()); // may ask to unlock the password store
        app.show_sorting();
        app.clean_up();
        app.reload(None);
        app.tick();
        let app = Rc::new(RefCell::new(app));
        connect(&window, &app);
        Ok((window, app))
    }

    fn window(&self) -> AppWindow {
        self.window.upgrade().expect("the window outlives the app")
    }

    // -- sources ----------------------------------------------------------

    fn add_row(&mut self, source: Source) {
        if !self.rows.iter().any(|row| row.source.key == source.key) {
            let index = self.rows.partition_point(|row| row.source.kind <= source.kind);
            self.rows.insert(index, Row { source, capture: None, shown_level: 0.0, heard: false, checked: Default::default() });
        }
    }

    fn set_capturing(&mut self, key: &str, on: bool) {
        let Some(row) = self.rows.iter_mut().find(|row| row.source.key == key) else { return };
        if on == row.capture.is_some() || (!on && self.recording.is_some()) {
            return;
        }
        row.capture = on.then(|| Capture::start(&self.graph, row.source.clone()));
        row.shown_level = 0.0;
        if let (Some(recording), Some(capture)) = (&mut self.recording, &row.capture)
            && let Err(error) = recording.add(capture) {
            self.message("Can't record this source", &error.to_string());
        }
    }

    pub fn toggle_source(&mut self, index: usize, on: bool) {
        let Some(key) = self.shown_rows.get(index).cloned() else { return };
        self.set_capturing(&key, on);
        self.remember_sources();
        self.show_sources();
    }

    fn captures(&self, key: &str) -> bool {
        self.rows.iter().any(|row| row.source.key == key && row.capture.is_some())
    }

    fn remember_sources(&mut self) {
        self.settings.sources = Some(self.rows.iter().filter(|row| row.capture.is_some())
            .map(|row| (row.source.key.clone(), row.source.name.clone())).collect());
        self.save_settings();
    }

    fn save_settings(&mut self) {
        if let Err(error) = self.settings.save() {
            self.message("Can't save settings", &error.to_string());
        }
    }

    fn show_sources(&mut self) {
        let present = self.graph.sources();
        for source in present.values() {
            self.add_row(source.clone());
        }
        if self.settings.sources.is_none()
            && let Some(mic) = self.graph.default_mic() && present.contains_key(&mic) {
            self.set_capturing(&mic, true);
            self.remember_sources();
        }
        self.rows.retain(|row| row.capture.is_some() || row.source.key == DISCORD_KEY
            || present.contains_key(&row.source.key));
        // Discord has its own place in the window.
        let listed = |row: &&Row| row.source.key != DISCORD_KEY;
        if !self.rows.iter().filter(listed).map(|row| &row.source.key).eq(&self.shown_rows) {
            // Clicked checkboxes stop following the model, so make new ones.
            self.shown_rows = self.rows.iter().filter(listed).map(|row| row.source.key.clone()).collect();
            self.source_model.clear();
        }

        let mut previous = None;
        let mut index = 0;
        for row in &mut self.rows {
            let here = present.contains_key(&row.source.key);
            let kind = row.source.kind;
            let heading = match kind {
                _ if previous == Some(kind) => "",
                Kind::App => "Other applications",
                Kind::Mic => "Microphones",
                Kind::Out => "Everything playing through a device",
            };
            let is_discord = row.source.key == DISCORD_KEY;
            if !is_discord {
                previous = Some(kind);
            }
            let error = row.capture.as_ref().map(Capture::error).unwrap_or_default();
            let status = match &row.capture {
                None if here => "",
                None => "not running",
                Some(_) if !error.is_empty() => &error,
                Some(_) if !here && kind == Kind::App => "waiting for audio",
                Some(_) if !here => "not connected",
                Some(capture) if capture.running() => "",
                Some(_) => "starting…",
            };
            let peak = row.capture.as_ref().map_or(0.0, Capture::take_level);
            row.heard |= peak > watch::SILENCE;
            row.checked.add(peak);
            row.shown_level = loudness(peak).max(row.shown_level - 0.05);
            let item = SourceItem {
                heading: heading.into(),
                name: row.source.name.as_str().into(),
                status: status.into(),
                checked: row.capture.is_some(),
                locked: row.capture.is_some() && self.recording.is_some(),
                // Whole pixels only, so silence causes no redraws.
                level: if row.capture.is_some() { (row.shown_level * 150.0).round() / 150.0 } else { -1.0 },
                clipping: peak > 0.98,
            };
            if is_discord {
                self.window.unwrap().set_discord(item);
            } else {
                update_row(&self.source_model, index, item);
                index += 1;
            }
        }
        self.window().set_can_record(self.bot.link.is_some() || self.rows.iter().any(|row| row.capture.is_some()));
    }

    /// Names of the ticked sources.
    pub fn selected(&self) -> Vec<&str> {
        self.rows.iter().filter(|row| row.capture.is_some()).map(|row| &*row.source.name).collect()
    }

    /// The folder of the session that is shown.
    pub fn current_index(&self) -> usize {
        self.current.unwrap_or(0)
    }

    pub fn current_folder(&self) -> Option<PathBuf> {
        Some(self.sessions.get(self.current?)?.folder.clone())
    }

    pub fn recording_folder(&self) -> Option<PathBuf> {
        self.recording.as_ref().map(|recording| recording.session.folder.clone())
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    // -- Discord bot ------------------------------------------------------

    /// Whether the bot is recording the call, or going to.
    fn bot_active(&self) -> bool {
        self.bot.link.is_some() && !self.bot.failed
    }

    /// Start or end the bot. It can't be ended while it is recording. It replaces
    /// the Discord app as a source, because both would record the same voices.
    fn set_bot(&mut self, on: bool) {
        if on && self.bot.link.is_none() {
            match Link::record() {
                Ok(link) => {
                    (self.bot.link, self.bot.status) = (Some(link), "connecting…".into());
                    (self.bot.failed, self.bot.listed) = (false, false);
                    self.set_capturing(DISCORD_KEY, false);
                }
                Err(error) => self.bot.status = format!("can't start the bot: {error}"),
            }
        } else if !on && !self.bot.asked {
            self.bot.link = None;
            self.bot.status.clear();
            self.bot.channels.clear();
        }
        self.show_bot_channels();
        self.show_bot();
    }

    /// How Discord is recorded: 0 not at all, 1 as one track, 2 by the bot with a
    /// track per player.
    pub fn discord_mode(&self) -> i32 {
        if self.bot_active() { 2 } else { self.captures(DISCORD_KEY).into() }
    }

    pub fn choose_discord(&mut self, mode: i32) {
        // While recording, only something that isn't recorded yet can be added.
        if mode == 0 && self.settings.bot && self.recording.is_none() {
            self.settings.bot = false; // also if it couldn't be started
            self.save_settings();
        }
        if mode == self.discord_mode() || (self.recording.is_some() && self.discord_mode() != 0) {
            return;
        }
        self.set_bot(mode == 2);
        self.bot.chosen = mode == 2;
        if mode != 2 {
            self.set_capturing(DISCORD_KEY, mode == 1);
        }
        self.settings.bot = self.bot.link.is_some() && mode == 2;
        self.remember_sources();
        self.show_sources();
        self.show_bot();
    }

    pub fn open_bot(&mut self) {
        let window = self.window();
        if self.recording.is_some() || window.get_bot_asking() {
            return;
        }
        window.set_bot_token("".into());
        window.set_bot_error("".into());
        window.set_bot_step(0);
        window.set_bot_asking(true);
        self.check_bot();
    }

    /// Ask Discord about the token in the dialog, or about the saved one.
    pub fn check_bot(&mut self) {
        if self.bot.checking.is_some() {
            return;
        }
        let token = self.window().get_bot_token();
        let (sender, answer) = channel();
        self.bot.checking = Some((answer, !token.trim().is_empty()));
        self.window().set_bot_checking(true);
        thread::spawn(move || sender.send(bot::set_up(&token)));
    }

    fn follow_setup(&mut self) {
        let Some((answer, new)) = &self.bot.checking else { return };
        let (Ok(setup), new) = (answer.try_recv(), *new) else { return };
        self.bot.checking = None;
        let window = self.window();
        window.set_bot_checking(false);
        window.set_bot_error(setup.error.as_str().into());
        if new && !setup.saved {
            return; // the old one, if any, is still in use
        }
        window.set_bot_token("".into());
        window.set_bot_step(if !setup.saved { 1 } else if setup.name.is_empty() { 3 } else { 2 });
        window.set_bot_name(setup.name.as_str().into());
        window.set_bot_servers(setup.servers.join(", ").into());
        window.set_bot_invite(setup.invite.as_str().into());
        window.set_bot_public(setup.public);
        if self.settings.chat && setup.saved && (new || self.chat.retry.is_some()) {
            self.chat.stop();
            self.chat.start();
        }
        // Start the bot if it was only waiting for this.
        if self.recording.is_none() && self.settings.bot && setup.saved && (new || self.bot.link.is_none()) {
            self.set_bot(false);
            if !setup.servers.is_empty() {
                self.set_bot(true);
                self.show_sources();
            } else {
                self.bot.status = "not on any server yet".into();
                self.show_bot();
            }
        }
    }

    pub fn select_bot_channel(&mut self, index: i32) {
        if let Some(channel) = usize::try_from(index).ok().and_then(|index| self.bot.channels.get(index)) {
            self.remember_channel(channel.id);
            self.show_bot_channels();
            self.show_bot();
        }
    }

    fn remember_channel(&mut self, id: u64) {
        self.settings.bot_channel = Some(id);
        if let Some(name) = self.settings.campaign.clone() {
            self.settings.campaign_channels.insert(name, id);
        }
        self.save_settings();
    }

    /// The campaign's channel. A campaign without one starts with the last one used.
    fn bot_channel(&self) -> Option<usize> {
        let own = self.settings.campaign.as_ref().and_then(|name| self.settings.campaign_channels.get(name));
        bot::pick_channel(&self.bot.channels, own.copied().or(self.settings.bot_channel))
    }

    fn show_bot_channels(&mut self) {
        if self.bot.link.is_some() && self.bot.listed && self.recording.is_none() {
            self.bot.status = if self.bot.channels.is_empty() { "no voice channels found" }
                else if self.bot_channel().is_none() { "choose a voice channel" } else { "" }.into();
        }
        let window = self.window();
        let names: Vec<SharedString> = self.bot.channels.iter().map(|channel| match channel.people {
            0 => channel.name.as_str().into(),
            people => format!("{} ({people})", channel.name).into(),
        }).collect();
        window.set_bot_channels(ModelRc::new(VecModel::from(names)));
        window.set_bot_channel(self.bot_channel().map_or(-1, |index| index as i32));
    }

    fn show_bot(&mut self) {
        let window = self.window();
        window.set_discord_mode(self.discord_mode());
        window.set_discord_locked(self.recording.is_some() && self.discord_mode() != 0);
        // A bot that has failed but is still there has files to finish first.
        window.set_bot_locked(self.recording.is_some() && self.bot.link.is_some());
        window.set_bot_status(self.bot.status.as_str().into());
        let mic = self.rows.iter().any(|row| row.capture.is_some() && row.source.kind == Kind::Mic);
        for (index, player) in self.bot.players.iter_mut().enumerate() {
            let peak = std::mem::take(&mut player.peak);
            player.shown_level = loudness(peak).max(player.shown_level - 0.05);
            let item = SourceItem {
                heading: "".into(),
                name: player.name.as_str().into(),
                status: if player.own && mic { "backup of your mic" } else { "" }.into(),
                checked: true,
                locked: true,
                level: (player.shown_level * 150.0).round() / 150.0,
                clipping: peak > 0.98,
            };
            update_row(&self.player_model, index, item);
        }
        while self.player_model.row_count() > self.bot.players.len() {
            self.player_model.remove(self.player_model.row_count() - 1);
        }
    }

    fn follow_bot(&mut self) {
        while let Some(report) = self.bot.link.as_ref().and_then(|link| link.next(Duration::ZERO)) {
            self.bot_report(report);
        }
        let waiting = !self.bot.asked && !self.bot.failed;
        if let (Some(recording), Some(channel), true) = (&self.recording, self.bot_channel(), waiting)
            && let Some(link) = &mut self.bot.link {
            let id = self.bot.channels[channel].id;
            self.bot.asked = true;
            self.bot.status = "joining the call…".into();
            link.send(&Order::Record { channel: id,
                folder: recording.session.folder.clone(), started: clock() - recording.elapsed(),
                key: if recording.encrypted { vault::writing_recovery() } else { None },
                own: self.settings.account.as_ref().map(|account| account.0) });
            if recording.paused.is_some() {
                link.send(&Order::Pause { elapsed: recording.elapsed() });
            }
            self.remember_channel(id);
        }
        self.show_bot();
    }

    /// Returns whether this was the last report of a recording.
    fn bot_report(&mut self, report: Report) -> bool {
        match report {
            Report::Channels { channels } => {
                self.bot.chosen = false;
                (self.bot.channels, self.bot.listed) = (channels, true);
                self.show_bot_channels();
                self.show_accounts();
                if self.recording.is_some() && !self.bot.asked && self.bot_channel().is_none() {
                    self.bot_failed("The voice channel is not available.");
                }
            }
            Report::Connected => (self.bot.status, self.bot.connected) = ("in the call".into(), true),
            Report::Track { user, name, file, own } => {
                let mut shown = name.clone();
                let mic = self.rows.iter().any(|row| row.capture.is_some() && row.source.kind == Kind::Mic);
                if let Some(recording) = &mut self.recording {
                    let identity = discord_identity(user);
                    let default = if own { format!("{name}{OWN}") } else { name.clone() };
                    let track = recording.session.with_usual(Track::new(&default, file, identity));
                    shown = recording.session.label(&track);
                    recording.session.tracks.push(Track { muted: own && mic, ..track });
                    self.save_recording();
                }
                self.bot.players.push(Voice { name: shown, own, peak: 0.0, shown_level: 0.0 });
            }
            Report::Levels { levels } => {
                self.bot.heard |= levels.iter().any(|level| *level > watch::SILENCE);
                // After a restart of the bot, its new tracks are the last ones.
                let first = self.bot.players.len().saturating_sub(levels.len());
                for (player, level) in self.bot.players[first..].iter_mut().zip(levels) {
                    player.peak = player.peak.max(level);
                }
            }
            Report::Moved { time, user, name, what } => {
                if let Some(recording) = &mut self.recording {
                    let shown = recording.session.usual_name(&discord_identity(user), &name).unwrap_or(name);
                    recording.session.add_marker(time, &format!("{shown} {what}"));
                    self.save_recording();
                }
            }
            Report::Problem { text } => self.message("Problem with the Discord bot",
                &format!("{text} The other tracks are still being recorded.")),
            Report::Lost { text } => self.bot_failed(&text),
            Report::Finished { errors } => {
                if !errors.is_empty() {
                    self.bot.failed = true;
                    self.message("Some players' tracks have problems", &errors.join("\n"));
                }
                return true;
            }
            Report::Failed { text, setup } => {
                self.bot.link = None;
                self.bot.channels.clear();
                self.show_bot_channels();
                if self.recording.is_some() {
                    self.bot_failed(&text);
                    self.bot.asked = false; // so that it can be ticked again
                }
                self.bot.status = text;
                if std::mem::take(&mut self.bot.chosen) && setup && self.recording.is_none() {
                    self.open_bot();
                }
                return true;
            }
        }
        false
    }

    fn bot_failed(&mut self, text: &str) {
        self.bot.status = "not recording".into();
        self.bot.connected = false;
        if !self.bot.failed {
            self.bot.failed = true;
            self.warn("The Discord bot stopped recording", text);
            self.message("The Discord bot stopped recording", &format!("{text}\n\nTo keep recording the other players, \
                choose \"Everyone on one track\" under Discord. Everything recorded so far is kept."));
        }
    }

    fn save_recording(&mut self) {
        if let Some(Err(error)) = self.recording.as_ref().map(|r| r.session.save())
            && !self.reported.contains(&error.to_string()) {
            self.reported.push(error.to_string());
            self.message("Can't save the session", &error.to_string());
        }
    }

    /// Have the bot complete its files, while the session can still take reports.
    fn finish_bot(&mut self) {
        if !self.bot.asked {
            return;
        }
        let duration = self.recording.as_ref().map_or(0.0, Recording::elapsed);
        if let Some(link) = &mut self.bot.link {
            link.send(&Order::Stop { duration });
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut finished = false;
        while !finished && self.bot.link.is_some() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.bot.link.as_ref().and_then(|link| link.next(left)) {
                Some(report) => finished = self.bot_report(report),
                None => {
                    self.bot_failed("It didn't answer in time.");
                    self.bot.link = None;
                    break;
                }
            }
        }
    }

    // -- campaigns --------------------------------------------------------

    /// The campaign and number the next recording gets.
    fn next_session(&self) -> Option<Campaign> {
        let name = self.settings.campaign.clone()?;
        Some(Campaign { name, number: self.window().get_session_number().max(1) as u32 })
    }

    fn show_campaigns(&mut self) {
        let index = |name: &Option<String>| name.as_ref()
            .and_then(|name| self.campaigns.keys().position(|c| c == name)).map_or(0, |i| i as i32 + 1);
        let names = |first: &str| {
            let names = std::iter::once(first).chain(self.campaigns.keys().map(String::as_str));
            ModelRc::new(VecModel::from(names.map(SharedString::from).collect::<Vec<_>>()))
        };
        let window = self.window();
        window.set_campaigns(names("No campaign"));
        window.set_campaign(index(&self.settings.campaign));
        window.set_filters(names("All sessions"));
        window.set_search_campaigns(names("Everything"));
        self.show_asked();
        window.set_filter(index(&self.filter));
        let latest = self.settings.campaign.as_ref().and_then(|name| self.campaigns.get(name));
        let current = self.recording.as_ref().and_then(|r| r.session.campaign.as_ref()).map(|c| c.number as i32);
        window.set_session_number(current.unwrap_or_else(|| latest.map_or(1, |number| *number as i32 + 1)));
        window.set_campaign_unused(latest == Some(&0));
        self.show_default_title();
        self.show_bot_channels();
        self.show_bot();
    }

    pub fn show_default_title(&self) {
        let title = self.next_session().map(|campaign| campaign.default_title());
        self.window().set_default_title(title.as_deref().unwrap_or("Session title (optional)").into());
    }

    /// Lists start with an entry for "none", so campaigns count from 1.
    fn campaign_at(&self, index: i32) -> Option<String> {
        self.campaigns.keys().nth(usize::try_from(index - 1).ok()?).cloned()
    }

    pub fn select_campaign(&mut self, index: i32) {
        self.settings.campaign = self.campaign_at(index);
        self.save_settings();
        self.show_campaigns();
    }

    pub fn select_filter(&mut self, index: i32) {
        self.filter = self.campaign_at(index);
        self.reload(None);
    }

    pub fn add_campaign(&mut self, name: &str) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return;
        }
        let existing = self.campaigns.keys().find(|c| c.to_lowercase() == name.to_lowercase()).cloned();
        if existing.is_none() {
            self.settings.campaigns.push(name.clone());
            self.campaigns.insert(name.clone(), 0);
        }
        self.settings.campaign = existing.or(Some(name));
        self.save_settings();
        self.show_campaigns();
    }

    /// Ask what there is to know about the campaign that is recorded for.
    pub fn edit_campaign(&mut self) {
        if let Some(name) = self.settings.campaign.clone() {
            self.ask_about(&name);
        }
    }

    /// Ask about the campaign of the session that is shown.
    pub fn edit_session_campaign(&mut self) {
        if let Some(session) = self.current.and_then(|i| self.sessions.get(i)) {
            let name = Self::campaign_name(session).to_owned();
            self.ask_about(&name);
        }
    }

    fn ask_about(&self, campaign: &str) {
        let (about, window) = (self.settings.campaign_about.get(campaign).cloned().unwrap_or_default(), self.window());
        window.set_campaign_name(campaign.into());
        window.set_campaign_new_name(campaign.into());
        window.set_campaign_system(about.system.into());
        window.set_campaign_setting(about.setting.into());
        window.set_campaign_characters(about.characters.into());
        window.set_campaign_corrections(about.corrections.into());
        let mut channels: Vec<SharedString> = Vec::new();
        if self.settings.chat {
            channels.push("None".into());
            channels.extend(self.chat.channels.iter().map(|channel| SharedString::from(&channel.name)));
        }
        let chosen = self.settings.campaign_posts.get(campaign);
        let index = chosen.and_then(|id| self.chat.channels.iter().position(|channel| channel.id == *id));
        if self.settings.chat && chosen.is_some() && index.is_none() {
            channels.push("The one chosen before (not available now)".into());
        }
        window.set_campaign_post_channel(match (chosen, index) {
            (None, _) => 0,
            (_, Some(index)) => index as i32 + 1,
            _ => channels.len() as i32 - 1,
        });
        window.set_campaign_post_channels(channels.as_slice().into());
        window.set_campaign_asking(true);
    }

    pub fn campaign_closed(&mut self, confirmed: bool) {
        let window = self.window();
        if confirmed {
            let (old, new) = (window.get_campaign_name().to_string(), window.get_campaign_new_name());
            let new = new.split_whitespace().collect::<Vec<_>>().join(" ");
            if !old.is_empty() && !new.is_empty() && new != old {
                if let Err(error) = self.rename_campaign(&old, &new) {
                    return self.message("Can't rename this campaign", &error); // the dialog stays open
                }
                window.set_campaign_name(new.into());
            }
        }
        window.set_campaign_asking(false);
        if confirmed {
            let about = summary::About { system: window.get_campaign_system().trim().into(),
                setting: window.get_campaign_setting().trim().into(), characters: window.get_campaign_characters().trim().into(),
                corrections: window.get_campaign_corrections().trim().into(),
                right: self.settings.campaign_about.get(window.get_campaign_name().as_str()).map_or(Vec::new(), |about| about.right.clone()) };
            let name = window.get_campaign_name().to_string();
            if self.settings.chat && !name.is_empty() {
                let index = window.get_campaign_post_channel();
                if index == 0 {
                    self.settings.campaign_posts.remove(&name);
                } else if let Some(channel) = self.chat.channels.get((index - 1).max(0) as usize) {
                    self.settings.campaign_posts.insert(name.clone(), channel.id);
                }
            }
            self.settings.campaign_about.insert(name, about);
            self.save_settings();
            self.listen();
            self.show_approval();
            self.show_about();
        }
    }

    fn rename_campaign(&mut self, old: &str, new: &str) -> Result<(), String> {
        if self.recording.is_some() {
            return Err("Please stop the recording first.".into());
        }
        if self.campaigns.keys().any(|name| name != old && name.to_lowercase() == new.to_lowercase()) {
            return Err(format!("There already is a campaign called “{new}”. You can move sessions there on the Review tab."));
        }
        self.save_now();
        if let Some(root) = &self.settings.notes {
            notebook::rename_campaign(root, old, new).map_err(|e| format!("Your notes could not follow: {e}"))?;
        }
        let mut failed = None;
        for mut session in Session::list(&self.library) {
            if let Some(campaign) = session.campaign.clone().filter(|c| c.name == old) {
                session.move_to(Some(Campaign { name: new.into(), ..campaign }));
                failed = session.save().err().or(failed);
            }
        }
        let settings = &mut self.settings;
        settings.campaigns.retain(|name| name != old);
        settings.campaigns.push(new.into());
        if let Some(channel) = settings.campaign_channels.remove(old) {
            settings.campaign_channels.insert(new.into(), channel);
        }
        if let Some(channel) = settings.campaign_posts.remove(old) {
            settings.campaign_posts.insert(new.into(), channel);
        }
        if let Some(about) = settings.campaign_about.remove(old) {
            settings.campaign_about.insert(new.into(), about);
        }
        if let Some(asked) = self.asked.remove(old) {
            self.asked.insert(new.into(), asked);
        }
        for name in [&mut settings.campaign, &mut self.filter, &mut self.asked_campaign] {
            if name.as_deref() == Some(old) {
                *name = Some(new.into());
            }
        }
        self.save_settings();
        self.reload(None);
        if let Some(error) = failed {
            self.message("Not every session could be changed", &error.to_string());
        }
        Ok(())
    }

    /// Ask where the session that is shown belongs.
    pub fn open_move(&mut self) {
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        if self.job.as_ref().is_some_and(|job| job.session == session.folder) {
            return self.message("Already busy", "Please wait for this session's transcript or summary, or cancel it first.");
        }
        let name = Self::campaign_name(session);
        self.window().set_move_campaign(self.campaigns.keys().position(|c| c == name).map_or(0, |i| i as i32 + 1));
        self.move_selected();
        self.window().set_move_asking(true);
    }

    /// Suggest a number for the chosen campaign.
    pub fn move_selected(&mut self) {
        let window = self.window();
        let current = self.current.and_then(|i| self.sessions.get(i)).and_then(|s| s.campaign.as_ref());
        if let Some(name) = self.campaign_at(window.get_move_campaign()) {
            let number = current.filter(|c| c.name == name).map_or(self.campaigns[&name] + 1, |c| c.number);
            window.set_move_number(number as i32);
        }
        self.move_edited();
    }

    fn move_target(&self) -> Option<Campaign> {
        let window = self.window();
        self.campaign_at(window.get_move_campaign()).map(|name| Campaign { name, number: window.get_move_number().max(1) as u32 })
    }

    pub fn move_edited(&mut self) {
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let target = self.move_target();
        let mut effect = if target.is_some() {
            "The names, transcript and summary stay. If you use notes, this session's note moves too.".to_owned()
        } else {
            "Without a campaign, the session gets no note and can't be searched on the Ask tab. A note that exists stays where it is.".to_owned()
        };
        // Being in a campaign can make audio due that wasn't before.
        let now: Vec<_> = self.due(self.settings.cleanup).into_iter().map(|s| s.folder).collect();
        let mut sessions = Session::list(&self.library);
        sessions.iter_mut().filter(|s| s.folder == session.folder).for_each(|s| s.campaign.clone_from(&target));
        let recording = self.recording.as_ref().map(|r| &r.session.folder);
        let due: Vec<_> = self.settings.cleanup.due(sessions).into_iter()
            .filter(|s| !now.contains(&s.folder) && Some(&s.folder) != recording).map(|s| format!("“{}”", s.title)).collect();
        if !due.is_empty() {
            effect += &format!("\n\nCareful: automatic deletion ({}) will then delete the audio of {} soon. To prevent that, cancel \
                and tick “Keep audio” there first.", self.settings.cleanup.summary(), due.join(", "));
        }
        self.window().set_move_effect(effect.into());
    }

    pub fn move_closed(&mut self, confirmed: bool) {
        self.window().set_move_asking(false);
        let target = self.move_target();
        let Some(old) = self.current.and_then(|i| self.sessions.get(i)).filter(|s| confirmed && s.campaign != target).cloned()
            else { return };
        let mut session = old.clone();
        session.move_to(target.clone());
        if let Some(root) = &self.settings.notes && let Err(error) = notebook::move_session(root, &old, &session) {
            return self.message("Can't move this session's note", &error.to_string());
        }
        if let Err(error) = session.save() {
            return self.message("Can't move this session", &error.to_string());
        }
        // A campaign doesn't disappear with its last session.
        let name = Self::campaign_name(&old);
        if !name.is_empty() && !self.settings.campaigns.iter().any(|c| c == name) {
            self.settings.campaigns.push(name.into());
            self.save_settings();
        }
        if self.filter.is_some() {
            self.filter = target.map(|campaign| campaign.name);
        }
        self.reload(Some(&session.folder));
        self.update_note(&session.folder, if session.noted { NoteMode::Update } else { NoteMode::Create });
        self.update_npcs(&session.folder);
        if let Some(campaign) = old.campaign {
            self.update_npcs_of(campaign.name);
        }
    }

    /// Show in the summary dialog what is known about the campaign.
    fn show_about(&self) {
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let campaign = Self::campaign_name(session);
        let text = self.settings.campaign_about.get(campaign).map_or(String::new(), summary::About::text);
        self.window().set_summary_campaign(campaign.into());
        self.window().set_summary_about(text.split_whitespace().collect::<Vec<_>>().join(" ").into());
    }

    /// Remove the selected campaign, if it has no sessions.
    pub fn remove_campaign(&mut self) {
        if let Some(name) = self.settings.campaign.take_if(|name| self.campaigns.get(name) == Some(&0)) {
            self.settings.campaigns.retain(|c| *c != name);
            self.settings.campaign_channels.remove(&name);
            self.settings.campaign_about.remove(&name);
            self.settings.campaign_posts.remove(&name);
            self.save_settings();
            self.reload(None);
        }
    }

    // -- recording --------------------------------------------------------

    pub fn toggle_recording(&mut self) {
        if self.recording.is_some() { self.stop_recording() } else { self.start_recording() }
    }

    fn start_recording(&mut self) {
        if self.bot_active() && self.bot.listed && self.bot_channel().is_none() {
            return self.message("Which voice channel?", "The channel that was used before is not available. \
                Choose one under Discord, or record Discord differently.");
        }
        let title = self.window().get_new_title();
        let encryption = self.settings.encryption.clone();
        if encryption.on && !vault::is_ready(&encryption.key) {
            return self.wait_for_key(Then::Record, move || encryption.prepare().map(drop));
        }
        let encrypted = match encryption.prepare() {
            Ok(encrypted) => encrypted,
            Err(error) => return self.message("Can't record encrypted", &error),
        };
        let result = Recording::start(&self.library, title.trim(), self.next_session()).and_then(|mut recording| {
            recording.encrypted = encrypted;
            recording.session.recorder = self.settings.recorder.clone();
            for capture in self.rows.iter().filter_map(|row| row.capture.as_ref()) {
                if let Err(error) = recording.add(capture) {
                    let _ = recording.stop(self.rows.iter().filter_map(|row| row.capture.as_ref()));
                    return Err(error);
                }
            }
            Ok(recording)
        });
        match result {
            Ok(recording) => {
                self.recording = Some(recording);
                if self.job.as_ref().is_some_and(|job| !job.summary && self.is_unfinished(&job.session)) {
                    self.cancel_transcribe(); // goes on from there after this recording
                    self.last_step = None;
                }
                self.check_until = None;
                self.window().set_check_left(0);
                self.reported.clear();
                self.watch = Watch::default();
                self.bot.connected = false;
                (self.bot.asked, self.bot.failed) = (false, false);
                self.bot.players.clear();
                self.follow_bot();
                self.window().set_recording(true);
                self.show_sources();
            }
            Err(error) => self.message("Can't start recording", &error.to_string()),
        }
    }

    pub fn stop_recording(&mut self) {
        self.finish_bot();
        let Some(recording) = self.recording.take() else { return };
        let (session, mut errors) =
            recording.stop(self.rows.iter().filter_map(|row| row.capture.as_ref()));
        if let Some(channel) = self.announced.take() {
            let text = players::announcement(Self::campaign_name(&session), Some(session.length()));
            self.chat.send(&discord::Order::Announce { channel, text });
        }
        self.bot.players.clear();
        (self.bot.asked, self.bot.connected, self.bot.failed) = (false, false, false);
        if self.captures(DISCORD_KEY) { // it took over from the bot
            self.set_bot(false);
        }
        if self.bot.link.is_some() {
            self.bot.status.clear();
        }
        self.show_bot_channels();
        self.show_bot();
        errors.retain(|error| !self.reported.contains(error));
        if !errors.is_empty() {
            self.message("Some tracks have problems", &errors.join("\n"));
        }
        let window = self.window();
        window.set_recording(false);
        window.set_paused(false);
        window.set_live_notes("".into());
        self.notes_due = None; // saved by now
        window.set_new_title("".into());
        window.set_marker_text("".into());
        window.set_clock(format_time(0.0).into());
        window.set_tab(1);
        if self.filter.is_some() {
            self.filter = session.campaign.as_ref().map(|c| c.name.clone());
        }
        self.info_due = Instant::now();
        self.show_sources();
        if self.settings.after.transcribe && !session.tracks.is_empty() {
            self.settings.unfinished.push(session.folder.clone());
            self.save_settings();
        }
        self.clean_up();
        self.reload(Some(&session.folder));
        self.update_note(&session.folder, NoteMode::Update);
    }

    /// Tell players once Discord is being recorded, in the channel of the campaign.
    fn announce(&mut self) {
        let Some(recording) = self.recording.as_ref().filter(|_| self.announced.is_none() && !self.settings.unannounced) else { return };
        if !self.bot.connected && !self.captures(DISCORD_KEY) {
            return;
        }
        let Some(channel) = self.post_channel(&recording.session) else { return };
        let text = players::announcement(Self::campaign_name(&recording.session), None);
        self.announced = Some(channel);
        if self.chat.link.is_none() {
            return self.not_announced("The bot is not connected.");
        }
        self.chat.send(&discord::Order::Announce { channel, text });
    }

    fn not_announced(&mut self, text: &str) {
        self.message("Players were not told about the recording", &format!("{text}\n\nPlease tell them yourself."));
    }

    pub fn announce_toggled(&mut self, on: bool) {
        self.settings.unannounced = !on;
        self.save_settings();
    }

    // -- sound check --------------------------------------------------------

    /// Listen to all chosen sources for a while without recording them, or stop that.
    pub fn check_sound(&mut self, length: Duration) {
        if self.check_until.take().is_some() || self.recording.is_some() {
            return self.window().set_check_left(0);
        }
        self.rows.iter_mut().for_each(|row| row.checked = Default::default());
        self.check_until = Some(Instant::now() + length);
    }

    fn follow_check(&mut self) {
        let Some(until) = self.check_until else { return };
        let left = until.saturating_duration_since(Instant::now());
        self.window().set_check_left(left.as_secs_f32().ceil() as i32);
        if !left.is_zero() {
            return;
        }
        self.check_until = None;
        let present = self.graph.sources();
        let (mut fine, mut lines) = (true, Vec::new());
        for row in &self.rows {
            let Some(capture) = &row.capture else { continue };
            let error = capture.error();
            let problem = match present.contains_key(&row.source.key) {
                _ if !error.is_empty() => &error,
                false if row.source.kind == Kind::App => "not playing anything right now.",
                false => "not connected.",
                true if !capture.running() => "can't be recorded right now.",
                true => "",
            };
            let (good, line) = row.checked.verdict(&row.source.name, row.source.kind, problem);
            fine &= good;
            lines.push(line);
        }
        if self.bot_active() {
            lines.push("The players: not checked, because the bot only joins the call when you press Record.".into());
        }
        if lines.is_empty() {
            lines.push("Choose what to record first.".into());
        }
        self.message(if fine { "Sound check" } else { "Sound check: something needs a look" }, &lines.join("\n\n"));
    }

    // -- who uses the recorder ----------------------------------------------

    /// Offer the chosen account and everyone who is in a voice channel.
    fn show_accounts(&mut self) {
        let mut accounts: Vec<_> = self.settings.account.iter().cloned().collect();
        for member in self.bot.channels.iter().flat_map(|channel| &channel.members) {
            if !accounts.iter().any(|account| account.0 == member.0) {
                accounts.push(member.clone());
            }
        }
        self.accounts = accounts;
        let names: Vec<SharedString> = std::iter::once("The bot's owner").chain(self.accounts.iter().map(|account| account.1.as_str()))
            .map(SharedString::from).collect();
        let window = self.window();
        window.set_accounts(ModelRc::new(VecModel::from(names)));
        window.set_account(self.settings.account.is_some().into());
    }

    pub fn account_selected(&mut self, index: usize) {
        self.settings.account = index.checked_sub(1).and_then(|i| self.accounts.get(i)).cloned();
        self.save_settings();
        self.show_accounts();
    }

    /// Pause the recording, or go on.
    pub fn toggle_pause(&mut self) {
        let Some(recording) = &mut self.recording else { return };
        let captures = self.rows.iter().filter_map(|row| row.capture.as_ref());
        let order = if recording.paused.is_some() {
            recording.session.add_marker(recording.elapsed(), "Break");
            recording.resume(captures);
            self.watch = Watch::default();
            Order::Resume { started: clock() - recording.elapsed() }
        } else {
            recording.pause(captures);
            self.remind_due = Instant::now() + REMIND;
            Order::Pause { elapsed: recording.elapsed() }
        };
        let paused = recording.paused.is_some();
        if let Some(link) = self.bot.link.as_mut().filter(|_| self.bot.asked) {
            link.send(&order);
        }
        self.window().set_paused(paused);
        self.save_recording();
    }

    /// Write something down, with the time.
    pub fn add_note(&mut self, text: &str) {
        let Some(time) = self.recording.as_ref().map(Recording::elapsed) else { return };
        if !text.trim().is_empty() {
            let text = self.tagged(text);
            self.note_at(time, &text);
            self.window().set_marker_text("".into());
        }
    }

    /// With the tags for what is chosen, which is then reset.
    fn tagged(&self, text: &str) -> String {
        let window = self.window();
        let text = notes::tagged(text, window.get_note_category().max(0) as usize, window.get_note_private());
        window.set_note_category(0);
        window.set_note_private(self.settings.is_private(0));
        text
    }

    pub fn note_category_selected(&mut self, category: i32) {
        self.window().set_note_private(self.settings.is_private(category.max(0) as usize));
    }

    fn show_private_categories(&self) {
        let items: Vec<_> = notes::CATEGORIES.iter().enumerate().filter(|(_, (name, _))| *name != notes::SECRET)
            .map(|(i, (name, _))| PrivateCategory { name: (*name).into(), on: self.settings.is_private(i) }).collect();
        self.window().set_private_categories(items.as_slice().into());
        self.window().set_note_private(self.settings.is_private(self.window().get_note_category().max(0) as usize));
    }

    pub fn private_category_toggled(&mut self, index: usize, on: bool) {
        let Some((_, tag)) = notes::CATEGORIES.get(index) else { return };
        self.settings.private_categories.retain(|t| t != tag);
        if on {
            self.settings.private_categories.push((*tag).into());
        }
        self.save_settings();
        self.show_private_categories();
    }

    fn note_at(&mut self, time: f64, text: &str) {
        let Some(recording) = &mut self.recording else { return };
        recording.session.add_note(time, text);
        let notes = SharedString::from(recording.session.notes.as_str());
        self.window().set_live_notes(notes);
        self.save_recording();
    }

    /// Do what a global shortcut asks for. The window may not be visible, so tell what happened.
    fn fulfil(&mut self, wish: Wish) -> Reply {
        let elapsed = self.recording.as_ref().map(Recording::elapsed);
        let nothing = || "Nothing is being recorded.".to_owned();
        match wish {
            Wish::Status => {
                let recording = self.recording.as_ref().ok_or_else(nothing)?;
                return Ok(Some(Now { session: recording.session.folder.clone(), title: recording.session.title.clone(),
                    at: recording.elapsed(), paused: recording.paused.is_some() }));
            }
            Wish::Note { session, at, text } => {
                if self.recording.as_ref().is_some_and(|r| r.session.folder == session) {
                    self.note_at(at.clamp(0.0, elapsed.unwrap_or(0.0)), &text);
                    return Ok(None);
                }
                // The recording was stopped while someone was still writing.
                if session.parent() != Some(&*self.library) {
                    return Err("This session is gone.".into());
                }
                self.save_now();
                let problem = |error: std::io::Error| format!("Can't save the note: {error}");
                let index = self.sessions.iter().position(|s| s.folder == session);
                let mut stopped = match index {
                    Some(index) => self.sessions[index].clone(),
                    None => Session::load(&session).map_err(problem)?,
                };
                stopped.add_note(at, &text);
                stopped.save().map_err(problem)?;
                if let Some(index) = index {
                    if self.current == Some(index) {
                        self.window().set_notes(stopped.notes.as_str().into());
                    }
                    self.sessions[index] = stopped;
                }
                self.update_note(&session, NoteMode::Update);
            }
            Wish::Marker { at, text } => {
                let elapsed = elapsed.ok_or_else(nothing)?;
                let time = at.unwrap_or(elapsed).clamp(0.0, elapsed);
                self.mark_at(time, &text);
                notify(&format!("Marker added at {}", format_time(time)), text.trim(), false);
            }
            Wish::Pause => {
                self.recording.as_ref().ok_or_else(nothing)?;
                self.toggle_pause();
                let paused = self.recording.as_ref().is_some_and(|r| r.paused.is_some());
                notify(if paused { "Recording paused" } else { "Recording goes on" }, "", false);
            }
            Wish::Record => {
                if elapsed.is_none() && !self.window().get_can_record() {
                    return Err("Choose what to record first.".into());
                }
                self.toggle_recording();
                if self.is_recording() == elapsed.is_some() {
                    return Err("Please look at the window of PnP Recorder.".into());
                }
                notify(if self.is_recording() { "Recording" } else { "Recording stopped" }, "", false);
            }
        }
        Ok(None)
    }

    pub fn live_notes_edited(&mut self, text: &str) {
        let Some(recording) = &mut self.recording else { return };
        recording.session.notes = text.into();
        self.notes_due.get_or_insert(Instant::now() + Duration::from_secs(1));
    }

    pub fn mark(&mut self, text: &str) {
        if let Some(time) = self.recording.as_ref().map(Recording::elapsed) {
            let text = self.tagged(text);
            self.mark_at(time, &text);
            self.window().set_marker_text("".into());
        }
    }

    fn mark_at(&mut self, time: f64, text: &str) {
        let Some(recording) = &mut self.recording else { return };
        recording.session.add_marker(time, text.trim());
        let saved = recording.session.save();
        self.window().set_info(format!("Marker added at {}", format_time(time)).into());
        self.info_due = Instant::now() + Duration::from_secs(5);
        if let Err(error) = saved {
            self.message("Can't save the marker", &error.to_string());
        }
    }

    fn show_info(&mut self) {
        self.info_due = Instant::now() + Duration::from_secs(10);
        let error = self.graph.error();
        let text = if error.is_empty() {
            let free = free_space(&self.library).map_or(String::new(), |gb| format!(" ({gb:.0} GB free)"));
            format!("Saving to {}{free}", self.library.display())
        } else {
            error
        };
        self.window().set_info(text.into());
        self.window().set_folder(self.library.display().to_string().into());
        self.show_default_title(); // the date may have changed
    }

    // -- sessions ---------------------------------------------------------

    fn reload(&mut self, select: Option<&Path>) {
        self.save_now();
        let wanted = select.map(Path::to_owned)
            .or_else(|| Some(self.sessions.get(self.current?)?.folder.clone()));
        let recording = self.recording.as_ref().map(|r| r.session.folder.clone());
        self.sessions = Session::list(&self.library);
        self.sessions.retain(|session| Some(&session.folder) != recording.as_ref());
        self.campaigns = self.settings.campaigns.iter().map(|name| (name.clone(), 0)).collect();
        for campaign in self.sessions.iter().filter_map(|s| s.campaign.as_ref()) {
            let latest = self.campaigns.entry(campaign.name.clone()).or_default();
            *latest = campaign.number.max(*latest);
        }
        self.filter.take_if(|name| !self.campaigns.contains_key(name));
        self.settings.campaign.take_if(|name| !self.campaigns.contains_key(name));
        if self.filter.is_some() {
            self.sessions.retain(|s| s.campaign.as_ref().map(|c| &c.name) == self.filter.as_ref());
        }
        self.show_campaigns();
        self.session_model.set_vec(self.sessions.iter().map(session_item).collect::<Vec<_>>());
        let index = self.sessions.iter().position(|s| Some(&s.folder) == wanted.as_ref()).unwrap_or(0);
        self.show_session((!self.sessions.is_empty()).then_some(index));
    }

    pub fn select_session(&mut self, index: usize) {
        self.save_now();
        self.show_session(Some(index));
    }

    fn show_session(&mut self, index: Option<usize>) {
        self.current = index;
        self.summary = None;
        let session = index.and_then(|i| self.sessions.get(i));
        self.player.load(session);
        self.view = View::new(session.map_or(1.0, Session::length));
        self.peaks = session.map_or(Vec::new(), |s| s.tracks.iter().map(|t| s.peaks(t)).collect());
        let window = self.window();
        window.set_current_session(index.map_or(-1, |i| i as i32));
        window.set_session_title(session.map_or("", |s| &s.title).into());
        window.set_notes(session.map_or("", |s| &s.notes).into());
        window.set_summary(session.map_or(String::new(), |s| summary::load(&s.folder)).into());
        self.show_approval();
        self.show_offers();
        window.set_keep_audio(session.is_some_and(|s| s.keep_audio));
        window.set_audio_gone(session.is_some_and(cleanup::is_gone));
        self.show_notes_folder();
        self.track_model.set_vec(session.map_or(Vec::new(), |s| {
            s.tracks.iter().enumerate().map(|(i, track)| {
                let (r, g, b) = COLORS[i % COLORS.len()];
                let name = if track.mic && !s.recorder.is_empty() { s.speaker(track) } else { track.shown_name() };
                TrackItem { name: name.into(), default_name: track.name.as_str().into(), color: Color::from_rgb_u8(r, g, b),
                    volume: track.volume, muted: track.muted, character: s.role(track).0.into(), gm: s.role(track).1 }
            }).collect()
        }));
        self.show_markers();
        self.show_transcript();
        self.show_statistics();
        self.show_timeline();
        self.show_playback();
    }

    // -- services ---------------------------------------------------------

    /// Show in the settings which models are used.
    fn show_services(&mut self) {
        self.offer_services();
        let (choices, window) = (&self.settings.transcribe, self.window());
        let at = |position: Option<usize>, other: usize| position.unwrap_or(other) as i32;
        window.set_transcribe_online(choices.online);
        window.set_local_model(at(LOCAL_MODELS.iter().position(|m| m.name == choices.local_model), 0));
        window.set_service(at(self.offered[0].iter().position(|i| SERVICES[*i].1 == choices.url), self.offered[0].len()));
        window.set_service_url(choices.url.as_str().into());
        window.set_online_model(choices.online_model.as_str().into());
        window.set_opinion(choices.opinion);
        window.set_language(at(LANGUAGES.iter().position(|l| l.0 == choices.language), 0));
        let choices = &self.settings.summary;
        window.set_summary_service(at(self.offered[1].iter().position(|i| summary::SERVICES[*i].1 == choices.url), self.offered[1].len()));
        window.set_summary_url(choices.url.as_str().into());
        window.set_summary_model(choices.model.as_str().into());
        self.show_ask_service();
    }

    /// List the services that the privacy setting allows, and those in use.
    fn offer_services(&mut self) {
        let level = self.settings.privacy;
        let urls = self.service_urls();
        let mut names: [Vec<SharedString>; 2] = Default::default();
        for (i, services) in [&SERVICES[..], &summary::SERVICES[..]].into_iter().enumerate() {
            self.offered[i] = (0..services.len()).filter(|n| level.allows(services[*n].1, "") || services[*n].1 == urls[i]).collect();
            names[i] = self.offered[i].iter().map(|n| {
                let (name, url, _) = services[*n];
                if level.allows(url, "") { name.into() } else { slint::format!("{name} (not allowed)") }
            }).chain(["Other…".into()]).collect();
        }
        let ([speech, texts], window) = (names, self.window());
        window.set_services(ModelRc::new(VecModel::from(speech)));
        window.set_summary_services(ModelRc::new(VecModel::from(texts)));
        window.set_privacy(level as i32);
        window.set_privacy_hint(level.explanation().into());
    }

    /// Say which of the chosen services can't be used.
    fn show_forbidden(&self) {
        let (level, window) = (self.settings.privacy, self.window());
        let problem = |engine| level.check_engine(&engine).err().unwrap_or_default().into();
        window.set_service_problem(problem(self.settings.transcribe.engine()));
        window.set_summary_problem(problem(self.settings.summary.engine()));
    }

    pub fn set_privacy(&mut self, level: usize) {
        let Some(level) = Level::ALL.get(level) else { return };
        self.settings.privacy = *level;
        self.save_settings();
        self.listed = [None, None];
        self.show_services();
        self.look_for_keys();
    }

    fn show_ask_service(&self) {
        self.show_forbidden();
        let choices = &self.settings.summary;
        let name = summary::SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
        let model = if choices.model.is_empty() { "no model chosen" } else { &choices.model };
        self.window().set_ask_how(format!("{name}, {model}").into());
    }

    pub fn settings_changed(&mut self) {
        let window = self.window();
        let pick = |index: i32, count: usize| (index.max(0) as usize).min(count - 1);
        self.settings.transcribe = Choices {
            online: window.get_transcribe_online(),
            local_model: LOCAL_MODELS[pick(window.get_local_model(), LOCAL_MODELS.len())].name.into(),
            url: window.get_service_url().trim().into(),
            online_model: window.get_online_model().trim().into(),
            language: LANGUAGES[pick(window.get_language(), LANGUAGES.len())].0.into(),
            opinion: window.get_opinion(),
        };
        self.settings.summary.url = window.get_summary_url().trim().into();
        self.settings.summary.model = window.get_summary_model().trim().into();
        self.show_ask_service();
        self.save_settings();
        for (i, url) in self.service_urls().iter().enumerate() {
            if self.listed[i].as_ref().is_some_and(|listed| listed != url) {
                self.listed[i] = None;
                self.show_models(i, &[], "");
            }
        }
        self.look_for_keys();
    }

    pub fn recorder_edited(&mut self, name: &str) {
        self.settings.recorder = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(recording) = &mut self.recording {
            recording.session.recorder = self.settings.recorder.clone();
        }
        self.save_settings();
    }

    pub fn settings_opened(&mut self) {
        self.listed = [None, None]; // there may be new ones
        self.show_costs();
        self.look_for_keys();
    }

    fn show_models(&self, i: usize, models: &[String], status: &str) {
        let window = self.window();
        let models: Vec<SharedString> = models.iter().map(Into::into).collect();
        let models = ModelRc::new(VecModel::from(models));
        if i == 0 {
            window.set_service_models(models);
            window.set_service_models_status(status.into());
        } else {
            window.set_summary_models(models);
            window.set_summary_models_status(status.into());
        }
    }

    /// Where no model is entered, find out which ones there are.
    fn look_for_models(&mut self, has_key: [bool; 2]) {
        let missing = [self.settings.transcribe.online && self.settings.transcribe.online_model.is_empty(),
            self.settings.summary.model.is_empty()];
        for (i, url) in self.service_urls().into_iter().enumerate() {
            if !missing[i] || self.listed[i].as_ref() == Some(&url) {
                continue;
            }
            if transcript::allowed_host(&url).is_none() {
                self.show_models(i, &[], "Enter an address that starts with https:// to see the available models.");
            } else if !self.settings.privacy.allows(&url, "") {
                self.show_models(i, &[], ""); // the reason is shown already
            } else if !has_key[i] && url.starts_with("https") {
                self.show_models(i, &[], "Save an API key to see the available models.");
            } else {
                self.show_models(i, &[], "Looking for models…");
                self.listed[i] = Some(url.clone());
                let sender = self.keys.0.clone();
                thread::spawn(move || {
                    let models = transcript::list_models(&url, i == 0);
                    sender.send(KeyNews::Models(i, url, models))
                });
            }
        }
    }

    pub fn select_service(&mut self, index: usize) {
        let (_, url, model) = self.offered[0].get(index).map(|i| SERVICES[*i]).unwrap_or_default();
        self.window().set_service_url(url.into());
        self.window().set_online_model(model.into());
        self.window().set_service_key("".into()); // it belongs to the other service
        self.settings_changed();
    }

    pub fn select_summary_service(&mut self, index: usize) {
        let (_, url, model) = self.offered[1].get(index).map(|i| summary::SERVICES[*i]).unwrap_or_default();
        self.window().set_summary_url(url.into());
        self.window().set_summary_model(model.into());
        self.window().set_summary_key("".into()); // it belongs to the other service
        self.settings_changed();
    }

    fn service_urls(&self) -> [String; 2] {
        [self.settings.transcribe.url.clone(), self.settings.summary.url.clone()]
    }

    /// Find out in the background which services have a key.
    pub fn look_for_keys(&mut self) {
        let (sender, urls) = (self.keys.0.clone(), self.service_urls());
        thread::spawn(move || {
            let found = [0, 1].map(|i| transcript::allowed_host(&urls[i]).is_some_and(|h| service_key::load(h).is_some()));
            let _ = sender.send(KeyNews::Found(urls, found));
        });
    }

    pub fn save_key(&mut self, for_summaries: bool) {
        let window = self.window();
        let key = if for_summaries { window.get_summary_key() } else { window.get_service_key() }.trim().to_owned();
        let url = &self.service_urls()[usize::from(for_summaries)];
        let Some(host) = transcript::allowed_host(url).map(str::to_owned) else {
            return self.message("Please check the service", "It needs an address that starts with https://.");
        };
        if key.is_empty() || window.get_saving_key() {
            return;
        }
        window.set_saving_key(true);
        if for_summaries { window.set_summary_key("".into()) } else { window.set_service_key("".into()) }
        let sender = self.keys.0.clone();
        thread::spawn(move || sender.send(KeyNews::Saved(service_key::save(&host, &key))));
    }

    fn follow_keys(&mut self) {
        while let Ok(news) = self.keys.1.try_recv() {
            match news {
                KeyNews::Found(urls, found) if urls == self.service_urls() => {
                    self.window().set_service_key_saved(found[0]);
                    self.window().set_summary_key_saved(found[1]);
                    self.look_for_models(found);
                }
                KeyNews::Found(..) => {} // has been changed again
                KeyNews::Saved(result) => {
                    self.window().set_saving_key(false);
                    self.listed = [None, None];
                    self.look_for_keys();
                    if let Err(error) = result {
                        self.message("Can't save the key", &error);
                    }
                }
                KeyNews::Models(i, url, models) if self.listed[i].as_ref() == Some(&url) => match models {
                    Ok(models) if models.is_empty() => self.show_models(i, &[], "The service has no models."),
                    Ok(models) => self.show_models(i, &models, ""),
                    Err(error) => self.show_models(i, &[], &error),
                },
                KeyNews::Models(..) => {}
            }
        }
    }

    // -- summary and notes ------------------------------------------------

    pub fn summary_edited(&mut self, text: &str) {
        if self.current.is_some() {
            self.summary = Some(text.into());
            self.save_soon();
        }
    }

    fn campaign_name(session: &Session) -> &str {
        session.campaign.as_ref().map_or("", |campaign| &campaign.name)
    }

    /// The summary of the session before in the same campaign.
    fn previous_summary(&self, session: &Session) -> String {
        let Some(campaign) = &session.campaign else { return String::new() };
        Session::list(&self.library).iter() // latest first
            .filter(|s| s.created < session.created && s.campaign.as_ref().is_some_and(|c| c.name == campaign.name))
            .map(|s| summary::shared(&s.folder)).find(|text| !text.trim().is_empty()).unwrap_or_default()
    }

    pub fn open_summary(&mut self) {
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        if self.job.is_some() {
            return self.message("Already busy", "Please wait for the other transcript or summary, or cancel it first.");
        }
        let (choices, window) = (&self.settings.summary, self.window());
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return self.message("Please check the service", "Summaries need a service and a model. Choose them in the settings.");
        }
        if let Err(error) = self.settings.privacy.check(&choices.url, &choices.model) {
            return self.message(FORBIDDEN, &error);
        }
        let name = summary::SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
        let cost = self.summary_request(session).ok().map_or(String::new(), |request| {
            let long = request.summary.iter().chain(&request.npcs).map(|prompt| prompt.system.len() + prompt.user.len()).sum();
            costs::estimate_text(&choices.url, &choices.model, long)
        });
        window.set_summary_how(format!("{name}, {}{}{cost}", choices.model, if cost.is_empty() { "" } else { "." }).into());
        window.set_summary_instructions(choices.instructions.as_str().into());
        window.set_summary_previous(choices.previous);
        window.set_summary_npcs(choices.npcs);
        window.set_summary_has_npcs(Transcript::load_for(session).ok().flatten().is_some_and(|t| npcs::wanted(&t)));
        window.set_summary_has_previous(!self.previous_summary(session).is_empty());
        self.show_about();
        window.set_summary_asking(true);
    }

    /// What was typed isn't lost while people look at the settings.
    pub fn keep_summary_texts(&mut self) {
        let window = self.window();
        self.settings.summary.previous = window.get_summary_previous();
        self.settings.summary.npcs = window.get_summary_npcs();
        let instructions = window.get_summary_instructions();
        if !instructions.trim().is_empty() {
            self.settings.summary.instructions = instructions.trim().into();
        }
        self.save_settings();
    }

    pub fn summary_closed(&mut self, confirmed: bool) {
        let window = self.window();
        if !confirmed {
            return window.set_summary_asking(false);
        }
        let mut choices = summary::Choices {
            instructions: window.get_summary_instructions().trim().into(),
            previous: window.get_summary_previous(),
            npcs: window.get_summary_npcs(),
            ..self.settings.summary.clone()
        };
        if choices.instructions.is_empty() {
            choices.instructions = summary::INSTRUCTIONS.into();
        }
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)).cloned() else { return };
        let before = std::mem::replace(&mut self.settings.summary, choices);
        let request = match self.summary_request(&session) {
            Ok(request) => request,
            Err(error) => {
                self.settings.summary = before;
                return self.message("Can't include a page", &error); // the dialog stays open
            }
        };
        window.set_summary_asking(false);
        self.save_settings();
        self.start_summary(&request);
    }

    fn summary_request(&self, session: &Session) -> Result<Request, String> {
        let choices = &self.settings.summary;
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return Err("Summaries need a service and a model. Choose them in the settings.".into());
        }
        self.settings.privacy.check(&choices.url, &choices.model)?;
        let campaign = Self::campaign_name(session);
        let text = self.settings.campaign_about.get(campaign).map_or(String::new(), summary::About::text);
        let root = self.settings.notes.as_deref().filter(|_| !campaign.is_empty());
        let setting = notebook::with_pages(&text, root, campaign)?;
        let pages = root.map(|root| notebook::names(root, campaign));
        let previous = if choices.previous { self.previous_summary(session) } else { String::new() };
        let transcript = Transcript::load_for(session).map_err(|e| format!("Can't save the transcript: {e}"))?.unwrap_or_default();
        let npcs = (choices.npcs && npcs::wanted(&transcript))
            .then(|| npcs::prompt(&transcript, &setting, pages.as_deref().unwrap_or_default()));
        let lines = transcript.lines;
        let prompt = summary::prompt(&summary::Material { system: &choices.system, session, lines: &lines,
            instructions: &choices.instructions, setting: &setting, previous: &previous, pages: pages.as_deref() });
        Ok(Request { privacy: self.settings.privacy, session: session.folder.clone(), engine: choices.engine(), language: String::new(),
            npcs, audio_keys: Vec::new(), names: Vec::new(), summary: Some(prompt), pages: false, question: None, reply: None, corrections: Vec::new(), opinion: Opinion::None })
    }

    fn start_summary(&mut self, request: &Request) {
        if self.job.is_some() {
            return self.message("Already busy", "Please wait for the other transcript or summary, or cancel it first.");
        }
        match Job::start(request) {
            Ok(job) => {
                self.job = Some(job);
                self.window().set_panel(2);
                self.window().set_summarizing("Starting…".into());
            }
            Err(error) => self.message("Can't ask the model", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    /// Show in the settings what models are told.
    fn show_prompt(&self) {
        let own = &self.settings.summary.system;
        self.window().set_system_prompt(if own.is_empty() { summary::SYSTEM } else { own }.into());
        self.window().set_prompt_changed(!own.is_empty());
    }

    pub fn prompt_edited(&mut self, text: &str) {
        let text = text.trim();
        self.settings.summary.system = if text == summary::SYSTEM { String::new() } else { text.into() };
        self.window().set_prompt_changed(!self.settings.summary.system.is_empty());
        self.save_settings();
    }

    pub fn restore_prompt(&mut self) {
        self.settings.summary.system.clear();
        self.save_settings();
        self.show_prompt();
    }

    // -- recap --------------------------------------------------------------

    /// Show the recap for the campaign that is recorded for.
    pub fn open_recap(&mut self, kind: Look) {
        if kind == Look::Story {
            return self.open_story();
        }
        self.window().set_recap_story(false);
        self.window().set_recap_update(false);
        let Some(campaign) = self.settings.campaign.clone() else { return };
        self.save_now();
        let running = self.recording.as_ref().map(|recording| &*recording.session.folder);
        let (sessions, missing) = recap::sessions(&self.library, &campaign, running);
        let window = self.window();
        let choices = &self.settings.summary;
        let name = summary::SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
        self.recap = sessions.first().map(|session| session.folder.clone());
        self.recap_kind = kind;
        let preparing = kind == Look::Preparation;
        window.set_recap_preparing(preparing);
        let mut about = match sessions.first() {
            None => format!("“{campaign}” has no summaries yet. Transcribe and summarise its latest session on the Review tab first."),
            Some(latest) if preparing => format!("What matters for the session after “{}”. Only for you: it is never shown in Discord.", latest.title),
            Some(latest) => format!("To read aloud at the beginning of the next session. It looks back from “{}”.", latest.title),
        };
        if let (Some(title), false) = (missing, sessions.is_empty()) {
            about += &format!(" “{title}” is not included, because it has no summary yet.");
        }
        window.set_recap_about(about.into());
        window.set_recap_how(if sessions.is_empty() { String::new() } else {
            format!("{name}, {} gets the latest {}, the open threads{} and what you entered about the campaign.{}", choices.model,
                if sessions.len() == 1 { "summary".into() } else { format!("{} summaries", sessions.len()) },
                if preparing { ", your notes from the latest session, the pages that came up" } else { "" },
                if preparing { " Private notes and pages are left out." } else { "" })
        }.into());
        window.set_recap_text(self.recap.as_deref().map_or(String::new(), |folder| kind.load(folder)).into());
        window.set_recap_wishes(if preparing { &self.settings.preparation_wishes } else { &self.settings.recap_wishes }.into());
        let writing = self.recapping.as_ref().is_some_and(|(folder, other, _)| Some(folder) == self.recap.as_ref() && *other == kind);
        window.set_recap_status(if writing { "Writing…" } else { "" }.into());
        let root = self.settings.notes.as_deref();
        window.set_recap_has_page(root.is_some_and(|root| threads::page(root, &campaign).is_some()));
        let threads = root.map_or(Vec::new(), |root| threads::open(root, &campaign));
        window.set_recap_threads(threads.iter().map(|t| format!("• {}", t.replace("[[", "").replace("]]", ""))).collect::<Vec<_>>().join("\n").into());
        window.set_recap_asking(true);
    }

    /// Show the story of the whole campaign, up to where it's told.
    fn open_story(&mut self) {
        let Some(campaign) = self.settings.campaign.clone() else { return };
        self.save_now();
        let running = self.recording.as_ref().map(|recording| &*recording.session.folder);
        let sessions = recap::summarized(&self.library, &campaign, running);
        let told = recap::told(&sessions);
        let writing = self.recapping.as_ref().filter(|(folder, kind, _)| *kind == Look::Story && sessions.iter().any(|s| s.folder == *folder))
            .map(|(folder, ..)| folder.clone());
        let window = self.window();
        window.set_recap_status(if writing.is_some() { "Writing…" } else { "" }.into());
        window.set_recap_text(told.map_or(String::new(), |i| Look::Story.load(&sessions[i].folder)).into());
        self.recap = writing.or_else(|| sessions.get(told.unwrap_or(0)).map(|session| session.folder.clone()));
        self.recap_kind = Look::Story;
        let count = |n: usize| if n == 1 { "1 summary".into() } else { format!("{n} summaries") };
        window.set_recap_about(match (sessions.first(), told) {
            (None, _) => format!("“{campaign}” has no summaries yet. Transcribe and summarise a session on the Review tab first."),
            (Some(latest), Some(0)) => format!("The whole campaign up to “{}”.", latest.title),
            (Some(latest), Some(new)) => format!("The whole campaign up to “{}”. What is new since then: {}, up to “{}”.",
                sessions[new].title, count(new), latest.title),
            (Some(latest), None) => format!("The whole campaign in one text, for new players or after a long break. It will go up to “{}”.", latest.title),
        }.into());
        let choices = &self.settings.summary;
        let name = summary::SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
        let what = match told {
            Some(new) if new > 0 => format!("this text, {}", count(new)),
            _ => count(sessions.len()),
        };
        window.set_recap_how(if sessions.is_empty() { String::new() } else {
            format!("{name}, {} gets {what} and what you entered about the campaign. Sessions without a summary are left out.", choices.model)
        }.into());
        window.set_recap_wishes(self.settings.story_wishes.as_str().into());
        window.set_recap_preparing(false);
        window.set_recap_story(true);
        window.set_recap_update(told.is_some_and(|new| new > 0));
        window.set_recap_has_page(self.settings.notes.as_deref().is_some_and(|root| notebook::own_page(root, &campaign, STORY).is_some()));
        window.set_recap_threads("".into());
        window.set_recap_asking(true);
    }

    fn write_story(&mut self) {
        let (window, Some(campaign)) = (self.window(), self.settings.campaign.clone()) else { return };
        // What was corrected by hand is continued.
        if let Some(folder) = &self.recap && window.get_recap_text() != Look::Story.load(folder)
            && let Err(error) = Look::Story.save(folder, &window.get_recap_text()) {
            return self.message("Can't save the text", &error.to_string());
        }
        let running = self.recording.as_ref().map(|recording| &*recording.session.folder);
        let sessions = recap::summarized(&self.library, &campaign, running);
        let Some(latest) = sessions.first().map(|session| session.folder.clone()) else { return };
        let about = self.settings.campaign_about.get(&campaign).map_or(String::new(), summary::About::text);
        let about = match notebook::with_pages(&about, self.settings.notes.as_deref(), &campaign) {
            Ok(about) => about,
            Err(error) => return self.message("Can't include a page", &error),
        };
        self.settings.story_wishes = window.get_recap_wishes().trim().into();
        self.save_settings();
        let prompt = recap::story(&campaign, &about, &sessions, &self.settings.story_wishes);
        let request = Request { privacy: self.settings.privacy, session: latest.clone(), engine: self.settings.summary.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), names: Vec::new(), summary: Some(prompt), pages: false, question: None,
            reply: Some(Look::Story.costs().into()), corrections: Vec::new(), opinion: Opinion::None };
        match Job::start(&request) {
            Ok(job) => {
                self.recapping = Some((latest.clone(), Look::Story, job));
                self.recap = Some(latest);
                window.set_recap_status("Writing…".into());
            }
            Err(error) => self.message("Can't ask the model", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    /// Put the story among the campaign's notes, unless people have changed it there.
    fn write_story_page(&mut self, folder: &Path) {
        let (Some(root), Ok(Session { campaign: Some(campaign), .. })) = (self.settings.notes.clone(), Session::load(folder)) else { return };
        match notebook::write_own(&root, &campaign.name, STORY, recap::STORY_PAGE, &Look::Story.load(folder)) {
            Ok(_) => self.window().set_recap_has_page(self.recap_kind == Look::Story || self.window().get_recap_has_page()),
            Err(error) => self.message("Can't write to your notes", &error.to_string()),
        }
    }

    pub fn write_recap(&mut self) {
        let window = self.window();
        let kind = self.recap_kind;
        let Some(folder) = self.recap.clone() else { return };
        if self.recapping.is_some() {
            return self.message("Already writing", "Please wait until the other text is ready.");
        }
        let choices = &self.settings.summary;
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return self.message("Please check the service", "This needs a service and a model. Choose them in the settings.");
        }
        if let Err(error) = self.settings.privacy.check(&choices.url, &choices.model) {
            return self.message(FORBIDDEN, &error);
        }
        if kind == Look::Story {
            return self.write_story();
        }
        let Ok(session) = Session::load(&folder) else { return };
        let (campaign, root) = (Self::campaign_name(&session), self.settings.notes.as_deref());
        let about = self.settings.campaign_about.get(campaign).map_or(String::new(), summary::About::text);
        let about = match notebook::with_pages(&about, root, campaign) {
            Ok(about) => about,
            Err(error) => return self.message("Can't include a page", &error),
        };
        let wishes = window.get_recap_wishes().trim().to_owned();
        let mut sessions = recap::sessions(&self.library, campaign, None).0;
        sessions.retain(|s| s.created <= session.created);
        let threads = root.map_or(Vec::new(), |root| threads::open(root, campaign));
        let mut pages = Vec::new();
        if let (Some(root), Look::Preparation) = (root, kind) {
            let said: String = sessions.iter().map(|s| summary::shared(&s.folder) + "\n").chain(threads.iter().map(|t| format!("{t}\n"))).collect();
            pages = notebook::mentioned(root, campaign, &said);
            pages.retain(|page| !threads::is_page(&page.text));
        }
        let prompt = recap::prompt(kind, campaign, &about, &sessions, &threads, &pages, &wishes);
        let request = Request { privacy: self.settings.privacy, session: folder.clone(), engine: self.settings.summary.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), names: Vec::new(), summary: Some(prompt), pages: false, question: None, reply: Some(kind.costs().into()), corrections: Vec::new(), opinion: Opinion::None };
        *(if kind == Look::Preparation { &mut self.settings.preparation_wishes } else { &mut self.settings.recap_wishes }) = wishes;
        self.save_settings();
        match Job::start(&request) {
            Ok(job) => {
                self.recapping = Some((folder, kind, job));
                window.set_recap_status("Writing…".into());
            }
            Err(error) => self.message("Can't ask the model", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    fn follow_recap(&mut self) {
        while let Some(report) = self.recapping.as_ref().and_then(|(.., job)| job.next()) {
            match report {
                transcript::Report::Answer { text, .. } => {
                    let (folder, kind, _) = self.recapping.take().unwrap();
                    let text = if kind == Look::Recap { ask::clean(&text) } else { text.trim().to_owned() };
                    let window = self.window();
                    if self.recap_kind == kind {
                        window.set_recap_status("".into());
                    }
                    if let Err(error) = kind.save(&folder, &text) {
                        self.message("Can't save the text", &error.to_string());
                    }
                    if self.recap.as_ref() == Some(&folder) && self.recap_kind == kind {
                        window.set_recap_text(text.into());
                    }
                    if kind == Look::Story {
                        self.write_story_page(&folder);
                        if window.get_recap_asking() && self.recap_kind == kind {
                            self.open_story(); // it's up to date now
                        }
                    }
                    if !window.get_recap_asking() {
                        match kind {
                            Look::Recap => notify("The recap is ready", "Click “Previously on…” on the Record tab.", false),
                            Look::Story => notify("The story so far is ready", "Click “Story so far…” on the Record tab.", false),
                            Look::Preparation => notify("Your preparation is ready", "Click “Prepare…” on the Record tab.", false),
                        }
                    }
                }
                transcript::Report::Failed { text } => {
                    self.cancel_recap();
                    self.message("The text could not be written", &text);
                }
                _ => {}
            }
        }
    }

    pub fn cancel_recap(&mut self) {
        let kind = self.recapping.take().map(|(_, kind, _)| kind);
        self.window().set_recap_status("".into());
        if kind == Some(Look::Story) && self.recap_kind == Look::Story && self.window().get_recap_asking() {
            self.open_story(); // back to the text that there is
        }
    }

    /// Keep what was changed by hand.
    pub fn close_recap(&mut self) {
        let window = self.window();
        window.set_recap_asking(false);
        let kind = self.recap_kind;
        let writing = self.recapping.as_ref().map(|(folder, kind, _)| (folder.clone(), *kind));
        let Some(folder) = self.recap.take() else { return };
        let text = window.get_recap_text();
        let unchanged = text == kind.load(&folder) || writing == Some((folder.clone(), kind));
        let result = if unchanged { Ok(()) } else { kind.save(&folder, &text) };
        if kind == Look::Story && !unchanged && result.is_ok() {
            self.write_story_page(&folder);
        }
        if let Err(error) = result {
            self.message("Can't save the text", &error.to_string());
        }
    }

    /// Put the preparation into the notes, as a page that only its owner sees.
    pub fn save_preparation(&mut self) {
        let (window, Some(root)) = (self.window(), self.settings.notes.clone()) else { return };
        let Some(Ok(session)) = self.recap.as_deref().map(Session::load) else { return };
        let Some(campaign) = &session.campaign else { return };
        let page = import::Page { name: format!("Preparation {}", campaign.number + 1), folder: PathBuf::new(),
            text: import::make_private(&(window.get_recap_text().trim().to_owned() + "\n")) };
        match import::add(&root, &campaign.name, notebook::PREPARATION, &[&page]) {
            Ok(done) => {
                let name = done.renamed.first().unwrap_or(&page.name);
                self.message("It's in your notes", &format!("The page is called “{name}”, in the folder {}. It is marked as private, so \
                    players and language models don't get it.", notebook::PREPARATION));
            }
            Err(error) => self.message("Can't write to your notes", &error.to_string()),
        }
    }

    pub fn open_threads(&self) {
        let page = self.settings.notes.as_deref().zip(self.settings.campaign.as_deref()).and_then(|(root, name)| {
            if self.recap_kind == Look::Story { notebook::own_page(root, name, STORY) } else { threads::page(root, name) }
        });
        if let Some(page) = page {
            open_outside(Path::new(&notebook::address(&page)));
        }
    }

    // -- questions --------------------------------------------------------

    fn asked_campaign(&self) -> Option<&String> {
        let known = |name: &&String| self.campaigns.contains_key(*name);
        self.asked_campaign.as_ref().filter(known).or(self.settings.campaign.as_ref().filter(known))
            .or(self.campaigns.keys().next())
    }

    fn show_asked(&self) {
        let window = self.window();
        let names: Vec<SharedString> = self.campaigns.keys().map(Into::into).collect();
        window.set_ask_campaigns(ModelRc::new(VecModel::from(names)));
        let campaign = self.asked_campaign();
        window.set_ask_campaign(self.campaigns.keys().position(|c| Some(c) == campaign).map_or(-1, |i| i as i32));
        let mut items = Vec::new();
        for (exchange, found) in campaign.and_then(|name| self.asked.get(name)).into_iter().flatten() {
            items.push(MessageItem { mine: true, text: exchange.question.as_str().into(), found: "".into() });
            items.push(MessageItem { mine: false, text: exchange.answer.as_str().into(), found: found.as_str().into() });
        }
        if let Some((question, _)) = &self.asking {
            items.push(MessageItem { mine: true, text: question.as_str().into(), found: "".into() });
        }
        window.set_messages(ModelRc::new(VecModel::from(items)));
    }

    pub fn select_asked(&mut self, index: usize) {
        self.asked_campaign = self.campaigns.keys().nth(index).cloned();
        self.show_asked();
    }

    pub fn ask_question(&mut self) {
        let window = self.window();
        let text = window.get_question().trim().to_owned();
        let Some(campaign) = self.asked_campaign().cloned() else { return };
        if text.is_empty() || self.asking.is_some() {
            return;
        }
        let choices = &self.settings.summary;
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return self.message("Please check the service", "Questions need a service and a model. Choose them in the settings.");
        }
        if let Err(error) = self.settings.privacy.check(&choices.url, &choices.model) {
            return self.message(FORBIDDEN, &error);
        }
        self.save_now();
        if !ask::has_material(&self.library, &campaign) && self.settings.notes.is_none() {
            return self.message("Nothing to look at yet", "This campaign has no transcripts, summaries or notes so far.");
        }
        let mut about = self.settings.campaign_about.get(&campaign).map_or(String::new(), summary::About::text);
        // Transcripts only have the names of characters, but people may ask about players.
        if let Some(session) = Session::list(&self.library).iter().find(|s| Self::campaign_name(s) == campaign && s.has_roles()) {
            about += &format!("\n\nPlayers in the latest session:\n{}", session.cast());
        }
        let question = Question { library: self.library.clone(), notes: self.settings.notes.clone(), about: about.trim().into(),
            before: self.asked.get(&campaign).into_iter().flatten().map(|(exchange, _)| exchange.clone()).collect(),
            player: false, campaign: campaign.clone(), text: text.clone() };
        let request = Request { privacy: self.settings.privacy, session: self.library.clone(), engine: self.settings.summary.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), names: Vec::new(), summary: None, pages: false, question: Some(question), reply: None, corrections: Vec::new(), opinion: Opinion::None };
        match Job::start(&request) {
            Ok(job) => {
                self.asked_campaign = Some(campaign); // stays, even if another one is recorded for
                self.asking = Some((text, job));
                window.set_question("".into());
                window.set_ask_status("Searching…".into());
                self.show_asked();
            }
            Err(error) => self.message("Can't ask the model", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    fn follow_answer(&mut self) {
        while let Some(report) = self.asking.as_ref().and_then(|(_, job)| job.next()) {
            match report {
                transcript::Report::Progress { text, .. } => self.window().set_ask_status(format!("{text}…").into()),
                transcript::Report::Answer { text, found } => {
                    let (question, _) = self.asking.take().unwrap();
                    if let Some(campaign) = self.asked_campaign().cloned() {
                        self.asked.entry(campaign).or_default().push((Exchange { question, answer: text }, found));
                    }
                    self.window().set_ask_status("".into());
                    self.show_asked();
                }
                transcript::Report::Failed { text } => {
                    self.cancel_question();
                    self.message("No answer", &text);
                }
                transcript::Report::Note { .. } => {} // only for summaries
                transcript::Report::Finished => {}
            }
        }
    }

    /// Stop waiting, and give the question back unless there is a new one.
    pub fn cancel_question(&mut self) {
        let Some((question, _)) = self.asking.take() else { return };
        let window = self.window();
        window.set_ask_status("".into());
        if window.get_question().is_empty() {
            window.set_question(question.into());
        }
        self.show_asked();
    }

    pub fn clear_asked(&mut self) {
        if let Some(campaign) = self.asked_campaign().cloned() {
            self.asked.remove(&campaign);
            self.show_asked();
        }
    }

    // -- Discord ----------------------------------------------------------

    pub fn chat_toggled(&mut self, on: bool) {
        self.settings.chat = on;
        self.save_settings();
        if on { self.chat.start() } else { self.chat.stop() }
        self.window().set_chat_status(self.chat.status.as_str().into());
        self.show_approval();
    }

    pub fn chat_limit_selected(&mut self, index: usize) {
        self.settings.chat_limit = CHAT_LIMITS.get(index).copied();
        self.save_settings();
    }

    /// Tell the bot which channels are for campaigns.
    fn listen(&mut self) {
        let channels = self.settings.campaign_posts.iter().filter(|(name, _)| self.campaigns.contains_key(*name))
            .map(|(_, id)| *id).collect();
        self.chat.send(&discord::Order::Listen { channels });
    }

    /// Where a session's summary is posted, if anywhere.
    fn post_channel(&self, session: &Session) -> Option<u64> {
        self.settings.campaign_posts.get(Self::campaign_name(session)).copied().filter(|_| self.settings.chat)
    }

    fn show_approval(&self) {
        let window = self.window();
        let session = self.current.and_then(|i| self.sessions.get(i)).filter(|s| !summary::load(&s.folder).trim().is_empty());
        let Some(session) = session else { return window.set_approve_text("".into()) };
        let channel = self.post_channel(session);
        let name = channel.and_then(|id| self.chat.channels.iter().find(|c| c.id == id)).map_or("Discord", |c| &c.name);
        let approved = session.is_approved();
        let (state, action) = match channel {
            _ if approved && !session.are_notes_approved() => ("Your notes have changed. Players can't ask about them until you approve them.".into(), "Approve notes"),
            _ if approved && session.to_post => (format!("Approved. Will be posted in {name} as soon as the bot is connected."), "Don't post"),
            Some(_) if approved && session.posted == session.approved => (format!("Approved and posted in {name}."), "Post again"),
            Some(_) if approved => ("Approved, but not posted.".into(), "Post"),
            Some(_) => (format!("Check the summary and your notes before players see them in {name}."), "Approve and post"),
            None if approved => ("Approved.".into(), "Withdraw approval"),
            None => ("Only approved summaries can be shown in Discord.".into(), "Approve"),
        };
        window.set_approval(state.into());
        window.set_approve_text(action.into());
    }

    /// Change and save a session, whether it is listed or not.
    fn change_session(&mut self, folder: &Path, change: impl FnOnce(&mut Session)) {
        let result = match self.sessions.iter_mut().find(|session| session.folder == folder) {
            Some(session) => { change(session); session.save() }
            None => Session::load(folder).and_then(|mut session| { change(&mut session); session.save() }),
        };
        if let Err(error) = result {
            self.message("Can't save the session", &error.to_string());
        }
        self.show_approval();
    }

    pub fn approve_summary(&mut self) {
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let (folder, text) = (session.folder.clone(), summary::load(&session.folder));
        if text.trim().is_empty() {
            return;
        }
        let notes = summary::checksum(&notes::shared(&session.notes));
        if session.is_approved() && !session.are_notes_approved() {
            return self.change_session(&folder, |session| session.approved_notes = notes);
        }
        let (approved, waiting, channel) = (session.is_approved(), session.to_post, self.post_channel(session).is_some());
        self.chat.posts.retain(|post| *post != folder);
        let post = channel && !(approved && waiting);
        if post {
            self.chat.posts.push(folder.clone());
        }
        self.change_session(&folder, |session| {
            session.approved = if approved && !channel && !waiting { String::new() } else { summary::checksum(&text) };
            session.approved_notes = notes;
            session.to_post = post;
        });
    }

    fn follow_chat(&mut self) {
        if self.settings.chat && self.chat.retry.is_some_and(|at| Instant::now() >= at) {
            self.chat.start();
        }
        while let Some(report) = self.chat.link.as_ref().and_then(|link| link.next(Duration::ZERO)) {
            match report {
                discord::Report::Channels { channels } => {
                    (self.chat.channels, self.chat.status) = (channels, "connected".into());
                    self.listen();
                    self.show_approval();
                }
                discord::Report::Question { id, user, channel, text } => {
                    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    self.take_question(user, channel, |campaign| Asked { id, campaign: campaign.into(), text, title });
                }
                discord::Report::Recap { id, user, name, channel, character } => self.take_recap(id, user, &name, channel, &character),
                discord::Report::Summary { id, channel, number } => {
                    let campaign = players::campaign_of(&self.settings.campaign_posts, channel, self.settings.campaign.as_deref());
                    let text = campaign.map_or("No campaign uses this channel.".into(), |c| players::summary(&self.library, c, number));
                    self.chat.answer(id, &text);
                }
                discord::Report::Note { id, user, name, channel, text } => self.take_note(id, user, &name, channel, &text),
                discord::Report::Privacy { id, .. } => {
                    let paused = self.recording.as_ref().map(|recording| recording.paused.is_some());
                    self.chat.answer(id, &players::privacy(&self.settings, paused));
                }
                discord::Report::Posted { session, error } if error.is_empty() =>
                    self.change_session(&session, |session| session.posted = session.approved.clone()),
                discord::Report::Posted { error, .. } => {
                    self.message("The summary could not be posted", &format!("{error}\n\nYou can try again on the session's Summary tab."));
                }
                discord::Report::Unannounced { text } => self.not_announced(&text),
                discord::Report::Problem { text } => self.chat.status = text,
                discord::Report::Failed { text } => {
                    self.chat.failed(&text);
                    self.show_approval();
                }
            }
        }
        if self.chat.status == "connected" || !self.chat.channels.is_empty() {
            for folder in std::mem::take(&mut self.chat.posts) {
                self.post_summary(folder);
            }
        }
        self.answer_players();
        if self.window().get_chat_status() != self.chat.status.as_str() {
            self.window().set_chat_status(self.chat.status.as_str().into());
        }
    }

    fn post_summary(&mut self, folder: PathBuf) {
        let Ok(session) = Session::load(&folder) else { return };
        let channel = self.post_channel(&session);
        // Cleared before sending, so that a crash can't lead to posting it twice.
        self.change_session(&folder, |session| session.to_post = false);
        // It may have been changed since it was approved.
        let (Some(channel), true) = (channel, session.is_approved() && session.to_post) else { return };
        self.chat.send(&discord::Order::Post { session: folder, channel, text: players::post(&session) });
    }

    fn take_question(&mut self, user: u64, channel: u64, asked: impl FnOnce(&str) -> Asked) {
        let campaign = players::campaign_of(&self.settings.campaign_posts, channel, self.settings.campaign.as_deref());
        let new = asked(campaign.unwrap_or_default());
        let (today, limit) = (local_time("%Y-%m-%d"), self.settings.chat_limit.unwrap_or(CHAT_LIMITS[2]));
        let asked = if self.settings.chat_asked.0 == today { self.settings.chat_asked.1 } else { 0 };
        if self.chat.askers.0 != today {
            self.chat.askers = (today.clone(), Default::default());
        }
        let share = self.chat.askers.1.get(&user).copied().unwrap_or(0);
        let choices = &self.settings.summary;
        let refusal = match campaign {
            None => "No campaign uses this channel.",
            _ if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none()
                || !self.settings.privacy.allows(&choices.url, &choices.model) => "Questions are not set up yet.",
            _ if asked >= limit => "That's enough questions for today. Please try again tomorrow.",
            _ if share >= players::share(limit) => "You have asked your share of questions for today. The others can still ask.",
            _ if self.chat.questions.len() >= players::QUEUE => "Too many questions at once. Please try again in a minute.",
            Some(_) => {
                self.settings.chat_asked = (today, asked + 1);
                *self.chat.askers.1.entry(user).or_default() += 1;
                self.chat.questions.push_back(new);
                return self.save_settings();
            }
        };
        self.chat.answer(new.id, refusal);
    }

    /// Tell someone what their character did. This counts as a question.
    fn take_recap(&mut self, id: String, user: u64, name: &str, channel: u64, character: &str) {
        let campaign = players::campaign_of(&self.settings.campaign_posts, channel, self.settings.campaign.as_deref()).unwrap_or_default();
        let sessions = Session::list(&self.library);
        if !sessions.iter().any(|s| s.is_approved() && Self::campaign_name(s) == campaign) {
            return self.chat.answer(id, "There is no approved summary yet.");
        }
        let names = if character.trim().is_empty() {
            let about = self.settings.campaign_about.get(campaign).cloned().unwrap_or_default();
            players::names_of(&sessions, campaign, &about, user, name)
        } else {
            vec![character.trim().to_owned()]
        };
        self.take_question(user, channel, |campaign| Asked { id, campaign: campaign.into(), text: players::recap(&names),
            title: format!("Recap for {}", names.join(" / ")) });
    }

    /// Answer questions from Discord, one after another.
    fn answer_players(&mut self) {
        while let Some(report) = self.chat.asking.as_ref().and_then(|(_, job)| job.next()) {
            let answer = match report {
                transcript::Report::Answer { text, .. } => text,
                // What went wrong is nothing for players.
                transcript::Report::Failed { text } => {
                    self.chat.status = format!("the last question failed: {text}");
                    "Sorry, there is no answer right now.".into()
                }
                _ => continue,
            };
            let (asked, _) = self.chat.asking.take().unwrap();
            self.chat.answer(asked.id, &format!("> {}\n{answer}", asked.title));
        }
        if self.chat.asking.is_some() {
            return;
        }
        let Some(asked) = self.chat.questions.pop_front() else { return };
        let question = Question { library: self.library.clone(), notes: self.settings.notes.clone(), about: String::new(),
            player: true, before: Vec::new(), campaign: asked.campaign.clone(), text: asked.text.clone() };
        let request = Request { privacy: self.settings.privacy, session: self.library.clone(), engine: self.settings.summary.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), names: Vec::new(), summary: None, pages: false, question: Some(question), reply: None,
            corrections: Vec::new(), opinion: Opinion::None };
        match Job::start(&request) {
            Ok(job) => self.chat.asking = Some((asked, job)),
            Err(_) => self.chat.answer(asked.id, "Sorry, there is no answer right now."),
        }
    }

    // -- pages ------------------------------------------------------------

    /// Show suggestions for the campaign's pages, or ask for some.
    pub fn open_pages(&mut self) {
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let Some(suggestions) = pages::load(&session.folder) else { return self.ask_for_pages() };
        let (Some(root), campaign) = (&self.settings.notes, Self::campaign_name(session)) else { return };
        self.show_pages(&root.clone(), &campaign.to_owned(), From::Session(session.folder.clone()), suggestions);
    }

    fn show_pages(&mut self, root: &Path, campaign: &str, from: From, suggestions: Vec<pages::Suggestion>) {
        let items: Vec<_> = suggestions.iter().map(|suggestion| {
            let (name, about) = match &suggestion.thread {
                Some(Thread::New) => ("New open thread", suggestion.kind.clone()),
                Some(Thread::Done(thread)) => ("Done", thread.clone()),
                None if notebook::page(root, campaign, &suggestion.name).is_none() =>
                    (&*suggestion.name, format!("new page, {}", suggestion.kind)),
                None => (&*suggestion.name, "existing page".into()),
            };
            PageItem { name: name.into(), text: suggestion.text.as_str().into(), chosen: true, about: about.into() }
        }).collect();
        self.window().set_pages_old(matches!(from, From::Old(_)));
        self.pages = Some((from, suggestions.into_iter().map(|s| (s, true)).collect()));
        self.window().set_pages_chosen(items.len() as i32);
        self.window().set_pages(ModelRc::new(VecModel::from(items)));
        self.window().set_pages_asking(true);
    }

    pub fn ask_for_pages(&mut self) {
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        if self.settings.notes.is_none() {
            return;
        }
        if self.job.is_some() {
            return self.message("Already busy", "Please wait for the other transcript or summary, or cancel it first.");
        }
        let (request, list) = match self.pages_request(session) {
            Ok(request) => request,
            Err(error) => return self.message("Can't look for news", &error),
        };
        let choices = &self.settings.summary;
        let host = transcript::allowed_host(&choices.url).unwrap_or_default();
        let text = format!("{} ({host}) gets the transcript, the summary, your notes for this session, what you entered about the campaign, the names of \
            your pages, the open threads, and the text of the pages that came up in this session: {}.\n\nPages with the property \
            “private: true” and text between %% are left out. You decide afterwards what is added.{}",
            choices.model, if list.is_empty() { "none yet" } else { &list }, costs::estimate_text(&choices.url, &choices.model,
                request.summary.as_ref().map_or(0, |prompt| prompt.system.len() + prompt.user.len())));
        self.ask("Look for news about your pages and open threads?", &text, "Send", Dialog::Pages(request));
    }

    /// Ask for suggestions. Also returns the names of the pages that are sent.
    fn pages_request(&self, session: &Session) -> Result<(Request, String), String> {
        let (campaign, choices) = (Self::campaign_name(session), &self.settings.summary);
        let root = self.settings.notes.as_ref().ok_or("There is no folder for notes.")?;
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return Err("This needs a service and a model. Choose them in the settings.".into());
        }
        self.settings.privacy.check(&choices.url, &choices.model)?;
        let about = self.settings.campaign_about.get(campaign).map_or(String::new(), summary::About::text);
        let setting = notebook::with_pages(&about, Some(root), campaign)?;
        let (names, summary) = (notebook::names(root, campaign), summary::shared(&session.folder));
        let lines = Transcript::load(&session.folder).unwrap_or_default().lines;
        let material = summary::Material { system: "", session, lines: &lines, instructions: "", setting: &setting,
            previous: "", pages: Some(&names) };
        let said = format!("{summary}\n{}", summary::material(&summary::Material { pages: None, ..material }));
        let mut found = notebook::mentioned(root, campaign, &said);
        found.retain(|page| !threads::is_page(&page.text));
        let threads = threads::open(root, campaign);
        let material = summary::Material { system: "", session, lines: &lines, instructions: "", setting: &setting,
            previous: "", pages: Some(&names) };
        let request = Request { privacy: self.settings.privacy, session: session.folder.clone(), engine: choices.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), summary: Some(pages::prompt(&material, &summary, &found, &threads)), names: threads, pages: true, question: None, reply: None, corrections: Vec::new(), opinion: Opinion::None };
        let list = found.iter().map(|page| page.name.as_str()).collect::<Vec<_>>().join(", ");
        Ok((request, list))
    }

    pub fn page_toggled(&mut self, index: usize, on: bool) {
        if let Some((_, pages)) = &mut self.pages && let Some(page) = pages.get_mut(index) {
            page.1 = on;
            let chosen = pages.iter().filter(|page| page.1).count();
            self.window().set_pages_chosen(chosen as i32);
        }
    }

    pub fn page_edited(&mut self, index: usize, text: &str) {
        if let Some((_, pages)) = &mut self.pages && let Some(page) = pages.get_mut(index) {
            page.0.text = text.into();
        }
    }

    pub fn add_pages(&mut self) {
        self.window().set_pages_asking(false);
        let (Some((from, pages)), Some(root)) = (self.pages.take(), &self.settings.notes) else { return };
        let chosen: Vec<_> = pages.into_iter().filter(|page| page.1).map(|page| page.0).collect();
        let decided = if let From::Session(folder) = &from { Some(folder.clone()) } else { None };
        let result = match from {
            From::Session(folder) => Session::load(&folder).and_then(|session| pages::add(root, &session, &chosen))
                .inspect(|_| pages::forget(&folder)),
            From::Old(campaign) => Sorted { campaign, pages: chosen }.add(root).inspect(|_| Sorted::forget()),
        };
        self.show_sorting();
        if let (Some(folder), true) = (decided, result.is_ok()) {
            self.change_session(&folder, |session| session.pages_done = true);
        }
        match result {
            Ok(added) => self.message("Notes updated", &format!("Saved {}.", count(added, "change", "changes"))),
            Err(error) => self.message("Can't write to your notes", &error.to_string()),
        }
    }

    // -- sorting old notes --------------------------------------------------

    /// Ask whether a model should make pages of the chosen notes.
    pub fn ask_to_sort(&mut self) {
        let (window, choices) = (self.window(), &self.settings.summary);
        if self.sorting.is_some() || Sorted::load().is_some() {
            return self.message("There are suggestions already", "Decide about them first. You find them in the settings, next to “Old notes”.");
        }
        let Some(host) = transcript::allowed_host(&choices.url).filter(|_| !choices.model.is_empty()) else {
            return self.message("Please check the service", "This needs a service and a model. Choose them in the settings, under Summaries.");
        };
        if let Err(error) = self.settings.privacy.check(&choices.url, &choices.model) {
            return self.message(FORBIDDEN, &error);
        }
        let Some(campaign) = self.campaigns.keys().nth(window.get_import_campaign().max(0) as usize).cloned() else { return };
        let chosen: Vec<_> = self.import.1.iter().zip(window.get_import_pages().iter()).filter(|(_, item)| item.chosen).map(|(page, _)| page).collect();
        let private = chosen.iter().filter(|page| notebook::is_private(&page.text)).count();
        let batches = pages::batches(&chosen);
        if batches.is_empty() {
            return self.message("Nothing to sort", "The ticked notes are empty or private. Private ones are never sent.");
        }
        let about = self.settings.campaign_about.get(&campaign).map_or(String::new(), summary::About::text);
        let about = match notebook::with_pages(&about, self.settings.notes.as_deref(), &campaign) {
            Ok(about) => about,
            Err(error) => return self.message("Can't include a page", &error),
        };
        let size = batches.iter().map(|batch| batch.len() + about.len() + 2000).sum::<usize>();
        let text = format!("{} ({host}) gets the text of {}, what you entered about the campaign and the names of your pages, in {}. \
            It suggests pages about characters, places, factions, items and lore for {campaign}. You decide afterwards what is \
            added.{}{}", choices.model, count(chosen.len() - private, "note", "notes"), count(batches.len(), "request", "requests"),
            if private > 0 { format!(" {} left out.", if private == 1 { "One private note is".into() } else { format!("{private} private notes are") }) } else { String::new() },
            costs::estimate_text(&choices.url, &choices.model, size));
        let sorting = Sorting { about, batches, done: 0, sorted: Sorted { campaign, pages: Vec::new() }, job: None };
        self.ask("Let the model sort these notes?", &text, "Send", Dialog::Sort(sorting));
    }

    fn sort_next(&mut self) {
        let Some(sorting) = &self.sorting else { return };
        let campaign = &sorting.sorted.campaign;
        // Later batches should use the names that earlier ones led to.
        let mut names = self.settings.notes.as_deref().map_or(Vec::new(), |root| notebook::names(root, campaign));
        names.extend(sorting.sorted.pages.iter().map(|page| page.name.clone()));
        let prompt = pages::sort_prompt(campaign, &sorting.about, &names, &sorting.batches[sorting.done]);
        let request = Request { privacy: self.settings.privacy, session: self.library.clone(), engine: self.settings.summary.engine(), language: String::new(),
            npcs: None, audio_keys: Vec::new(), names: Vec::new(), summary: Some(prompt), pages: false, question: None, reply: Some("imports".into()),
            corrections: Vec::new(), opinion: Opinion::None };
        match Job::start(&request) {
            Ok(job) => self.sorting.as_mut().unwrap().job = Some(job),
            Err(error) => self.end_sorting(&format!("pnp-transcribe could not be started: {error}")),
        }
        self.show_sorting();
    }

    fn follow_sorting(&mut self) {
        while let Some(report) = self.sorting.as_ref().and_then(|sorting| sorting.job.as_ref()?.next()) {
            let sorting = self.sorting.as_mut().unwrap();
            let result = match report {
                transcript::Report::Answer { text, .. } => sorting.sorted.take(&text),
                transcript::Report::Failed { text } => Err(text),
                _ => continue,
            };
            sorting.job = None;
            sorting.done += 1;
            match result {
                Err(error) => self.end_sorting(&error),
                Ok(()) if sorting.done == sorting.batches.len() => self.end_sorting(""),
                Ok(()) => self.sort_next(),
            }
        }
    }

    /// Keep what there is, because it may have cost something.
    pub fn end_sorting(&mut self, error: &str) {
        let Some(sorting) = self.sorting.take() else { return };
        let found = !sorting.sorted.pages.is_empty();
        let saved = if found { sorting.sorted.save() } else { Ok(()) };
        self.show_sorting();
        if let Err(error) = saved {
            self.message("Can't save the suggestions", &error.to_string());
        }
        if !error.is_empty() {
            self.message("Sorting your notes stopped", &format!("{error}{}", if found { "\n\nWhat was found until then is in the settings, next to “Old notes”." } else { "" }));
        } else if !found {
            self.message("Nothing found", "The model found nothing in these notes to make pages of.");
        } else {
            notify("Your old notes are sorted", "The suggestions are in the settings, next to “Old notes”.", false);
        }
    }

    fn show_sorting(&self) {
        let window = self.window();
        window.set_sorting(self.sorting.as_ref().map_or(String::new(), |sorting|
            format!("Sorting, part {} of {}…", (sorting.done + 1).min(sorting.batches.len()), sorting.batches.len())).into());
        window.set_sorted(Sorted::load().map_or(0, |sorted| sorted.pages.len()) as i32);
    }

    pub fn open_sorted(&mut self) {
        let (Some(root), Some(sorted)) = (self.settings.notes.clone(), Sorted::load()) else { return };
        if !self.campaigns.contains_key(&sorted.campaign) {
            return self.message("The campaign is gone", &format!("These suggestions are for “{}”. Add a campaign with this name to use them.", sorted.campaign));
        }
        self.show_pages(&root, &sorted.campaign, From::Old(sorted.campaign.clone()), sorted.pages);
    }

    pub fn discard_sorted(&mut self) {
        self.window().set_pages_asking(false);
        self.pages = None;
        Sorted::forget();
        self.show_sorting();
    }

    /// Write a session's note, if notes are wanted.
    fn update_note(&mut self, folder: &Path, mode: NoteMode) {
        let Some(root) = self.settings.notes.clone() else { return };
        let listed = self.sessions.iter_mut().find(|session| session.folder == folder);
        let mut loaded;
        let session = match listed {
            Some(session) => session,
            None => {
                let Ok(session) = Session::load(folder) else { return };
                loaded = session;
                &mut loaded
            }
        };
        let result = notebook::write_session(&root, session, &summary::load(folder), mode).and_then(|outcome| {
            if outcome == Outcome::Written && !session.noted {
                session.noted = true;
                session.save()?;
            }
            Ok(())
        });
        match result {
            Ok(()) => self.notes_error.clear(),
            Err(error) if self.notes_error != error.to_string() => {
                self.notes_error = error.to_string();
                self.message("Can't write to your notes", &error.to_string());
            }
            Err(_) => {}
        }
        self.show_notes_folder();
    }

    fn show_notes_folder(&self) {
        let folder = self.settings.notes.as_ref().map(|folder| folder.display().to_string());
        self.window().set_notes_folder(folder.unwrap_or_default().into());
        let session = self.current.and_then(|i| self.sessions.get(i));
        self.window().set_notes_has_note(self.settings.notes.is_some() && session.is_some_and(|s| s.noted));
    }

    /// Write notes to this folder from now on, beginning with all sessions so far.
    pub fn use_notes(&mut self, folder: Option<PathBuf>) {
        if let Some(folder) = &folder && let Err(error) = std::fs::create_dir_all(folder) {
            return self.message("Can't use this folder", &error.to_string());
        }
        self.settings.notes = folder;
        self.save_settings();
        self.save_now();
        if self.settings.notes.is_some() {
            let recording = self.recording.as_ref().map(|r| r.session.folder.clone());
            let sessions = Session::list(&self.library).into_iter()
                .filter(|s| s.campaign.is_some() && Some(&s.folder) != recording.as_ref());
            for session in sessions {
                self.update_note(&session.folder, NoteMode::Create);
            }
        }
        self.show_notes_folder();
    }

    /// Set up folders and pages for all campaigns.
    pub fn create_structure(&mut self) {
        let Some(root) = self.settings.notes.clone() else { return };
        if self.campaigns.is_empty() {
            return self.message("No campaigns yet", "Add a campaign on the Record tab first.");
        }
        let mut lines = Vec::new();
        for campaign in self.campaigns.keys() {
            match notebook::create_structure(&root, campaign) {
                Ok(created) if created.is_empty() => lines.push(format!("{campaign}: everything was there already.")),
                Ok(created) => lines.push(format!("{campaign}: created {}.", created.join(", "))),
                Err(error) => return self.message("Can't write to your notes", &error.to_string()),
            }
        }
        lines.push("\nNothing that existed was changed.".into());
        self.message("Your notes are set up", &lines.join("\n"));
    }

    fn choose_backup(&mut self) {
        let start = self.settings.backup.clone().filter(|p| p.is_dir()).unwrap_or_else(home);
        let mut kde = command("kdialog");
        kde.args(["--title", "Where to copy all text", "--getexistingdirectory"]).arg(&start);
        let mut gnome = command("zenity");
        gnome.args(["--file-selection", "--directory", "--title=Where to copy all text"]);
        self.pick(kde, gnome, Picked::Backup);
    }

    pub fn use_backup(&mut self, folder: Option<PathBuf>) {
        if let Some(folder) = &folder && let Err(error) = backup::check(&self.library, self.settings.notes.as_deref(), folder) {
            return self.message("Can't use this folder", &error);
        }
        self.settings.backup = folder;
        self.save_settings();
        self.backup = None; // of a copy to another folder
        (self.backup_due, self.backup_failed) = (Instant::now(), false);
        self.show_backup("");
    }

    fn show_backup(&self, status: &str) {
        let folder = self.settings.backup.as_ref().map(|folder| folder.display().to_string());
        self.window().set_backup_folder(folder.unwrap_or_default().into());
        self.window().set_backup_status(status.into());
    }

    fn start_backup(&mut self) {
        let Some(target) = self.settings.backup.clone() else { return };
        let (library, (sender, receiver)) = (self.library.clone(), channel());
        let campaigns = backup::Campaigns { names: self.campaigns.keys().cloned().collect(), notes: self.settings.notes.clone(),
            about: self.settings.campaign_about.clone() };
        thread::spawn(move || sender.send(backup::run(&library, &campaigns, &target)));
        self.backup = Some(receiver);
    }

    /// Copy what has changed every minute. This finds all changes, whatever made them.
    fn follow_backup(&mut self) {
        if let Some(result) = self.backup.as_ref().and_then(|backup| backup.try_recv().ok()) {
            self.backup = None;
            self.backup_due = Instant::now() + Duration::from_secs(60);
            match result {
                Ok(_) => {
                    self.backup_failed = false;
                    self.show_backup(&format!("Up to date at {}.", &days_ago(0)[11..16]));
                }
                Err(error) => {
                    self.show_backup(&format!("Not working: {error}"));
                    if !std::mem::replace(&mut self.backup_failed, true) {
                        notify("The text backup is not working", &error, false);
                    }
                }
            }
        } else if self.backup.is_none() && Instant::now() >= self.backup_due {
            self.start_backup();
        }
    }

    fn show_costs(&self) {
        self.window().set_costs(costs::overview(&costs::load(), &days_ago(0)).into());
    }

    fn choose_notes(&mut self) {
        let start = self.settings.notes.clone().filter(|p| p.is_dir()).unwrap_or_else(home);
        let mut kde = command("kdialog");
        kde.args(["--title", "Where to keep notes", "--getexistingdirectory"]).arg(&start);
        let mut gnome = command("zenity");
        gnome.args(["--file-selection", "--directory", "--title=Where to keep notes"]);
        self.pick(kde, gnome, Picked::Notes);
    }

    fn open_note(&mut self) {
        let note = self.current.and_then(|i| self.sessions.get(i)).zip(self.settings.notes.as_ref())
            .and_then(|(session, root)| notebook::find(root, session));
        match note {
            Some(path) => open_outside(notebook::address(&path)),
            None => self.message("No note found", "It was deleted, or moved out of its campaign's folder."),
        }
    }

    // -- transcript -------------------------------------------------------

    /// Only while they can be seen.
    pub fn show_statistics(&self) {
        let window = self.window();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)).filter(|_| window.get_panel() == 3) else { return };
        let speakers = statistics::speakers(session, &self.peaks);
        let longest = speakers.first().map_or(0.0, |speaker| speaker.seconds).max(0.001);
        let items: Vec<_> = speakers.iter().map(|speaker| {
            let (r, g, b) = COLORS[speaker.track % COLORS.len()];
            SpeakerItem { name: speaker.label.as_str().into(), time: format_time(speaker.seconds).into(),
                share: format!("{:.0} %", speaker.share * 100.0).into(), fraction: (speaker.seconds / longest) as f32,
                color: Color::from_rgb_u8(r, g, b) }
        }).collect();
        window.set_speakers(items.as_slice().into());
        let mut text = format!("This session took {}.", format_time(session.length()));
        let name = Self::campaign_name(session);
        let (count, length) = statistics::campaign(self.sessions.iter(), name);
        if count > 1 {
            text += &format!(" The {count} sessions of {name} took {} in total, or {} on average.", format_time(length), format_time(length / count as f64));
        }
        window.set_statistics(text.into());
    }

    fn show_transcript(&mut self) {
        let session = self.current.and_then(|i| self.sessions.get(i));
        let (transcript, error) = match session.map(Transcript::load_for) {
            Some(Ok(transcript)) => (transcript.unwrap_or_default(), None),
            Some(Err(error)) => (Transcript::default(), Some(error)),
            None => Default::default(),
        };
        let suspects = session.map_or(Vec::new(), |session| {
            let right = self.settings.campaign_about.get(Self::campaign_name(session)).map_or(&[][..], |about| &about.right);
            spelling::suspects(&transcript.lines, &self.names_for(session), right)
        });
        self.lines = transcript.lines.iter().map(|line| line.start).collect();
        let color = |file: &str| {
            let index = session.and_then(|s| s.tracks.iter().position(|t| t.file == file)).unwrap_or(0);
            let (r, g, b) = COLORS[index % COLORS.len()];
            Color::from_rgb_u8(r, g, b)
        };
        let items = transcript.lines.iter().map(|line| LineItem {
            time: format_time(line.start).into(), color: color(&line.track),
            speaker: line.speaker.as_str().into(), text: line.text.as_str().into(), unsure: !line.unsure.is_empty(),
        }).collect::<Vec<_>>();
        if items.len() == self.line_model.row_count() { // keeps the place in the list
            items.into_iter().enumerate().for_each(|(i, item)| update_row(&self.line_model, i, item));
        } else {
            self.line_model.set_vec(items);
        }
        let count = |n: usize, what: &str| if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") };
        let parts: Vec<_> = [(suspects.len(), "name"), (transcript.doubtful().len(), "uncertain passage")].into_iter()
            .filter(|(n, _)| *n > 0).map(|(n, what)| count(n, what)).collect();
        self.suspects = suspects;
        self.window().set_transcript_check(if parts.is_empty() { String::new() } else { format!("{} to check", parts.join(" and ")) }.into());
        self.window().set_transcript_opinion(transcript.wants_opinion());
        self.window().set_transcript_model(transcript.model.into());
        if let Some(error) = error {
            self.message("Can't save the transcript", &error.to_string());
        }
    }

    /// Ask how to correct a line of the transcript, or only words if `index` is below 0.
    pub fn open_correct(&mut self, index: i32) {
        let window = self.window();
        if self.job.as_ref().is_some_and(|job| self.current_folder().as_ref() == Some(&job.session)) {
            return self.message("Already busy", "Please wait for this session's transcript or summary, or cancel it first.");
        }
        let line = usize::try_from(index).ok().and_then(|i| self.line_model.row_data(i));
        self.correcting = line.as_ref().map(|_| index as usize);
        window.set_correct_position("".into());
        window.set_correct_line(line.as_ref().map_or(String::new(), |l| format!("{} {}", l.time, l.speaker)).into());
        let said = self.correcting.zip(self.current_folder()).and_then(|(i, folder)| Transcript::load(&folder)?.lines.into_iter().nth(i));
        window.set_correct_gm(said.as_ref().is_some_and(npcs::by_gm));
        window.set_correct_unsure(said.as_ref().map_or(String::new(), |line| {
            let words: Vec<_> = line.unsure.iter().map(|(word, _)| format!("“{word}”")).collect();
            if words.is_empty() { String::new() } else { format!("The model wasn't sure about {}.", words.join(", ")) }
        }).into());
        let other = said.as_ref().and_then(|line| line.other.clone());
        window.set_correct_compared(other.is_some());
        window.set_correct_other(other.unwrap_or_default().into());
        window.set_correct_npc(said.map_or(String::new(), |line| line.npc).into());
        window.set_correct_text(line.map_or_else(Default::default, |l| l.text));
        window.set_correct_from("".into());
        window.set_correct_to("".into());
        window.set_correct_found("".into());
        window.set_correct_summary(true);
        window.set_correct_remember(true);
        let campaign = self.current.and_then(|i| self.sessions.get(i)).map_or("", Self::campaign_name);
        window.set_correct_campaign(campaign.into());
        window.set_correct_asking(true);
    }

    pub fn correct_edited(&mut self) {
        let window = self.window();
        let from = window.get_correct_from().trim().to_owned();
        let count = |text: &str| transcript::replace_word(text, &from, "").1;
        let times = |n: usize| if n == 1 { "once".into() } else { format!("{n} times") };
        let lines: usize = self.line_model.iter().map(|line| count(&line.text)).sum();
        let mut found = format!("Found {} in the transcript", times(lines));
        if window.get_correct_summary() {
            found += &format!(" and {} in the summary", times(count(&window.get_summary())));
        }
        window.set_correct_found(if from.is_empty() { String::new() } else { found + ". Upper and lower case matter." }.into());
    }

    pub fn open_opinion(&mut self) {
        if self.job.is_some() {
            return self.message("Already busy", "Please wait for the other transcript or summary, or cancel it first.");
        }
        self.ask("Get a second opinion?", "The accurate model listens to the uncertain passages again. Where it hears the same, the mark goes away. \
            Otherwise you see both versions under “Check…”. This takes about 20 seconds for each of up to 40 passages, depending on your computer, where everything stays. \
            The first time, the model is downloaded (574 MB).", "Start", Dialog::Opinion);
    }

    fn start_opinion(&mut self) {
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)).filter(|_| self.job.is_none()) else { return };
        match Job::start(&Request { opinion: Opinion::Only, ..self.transcribe_request(session) }) {
            Ok(job) => {
                self.job = Some(job);
                self.window().set_transcribe_progress(0.0);
                self.window().set_transcribing("Starting…".into());
            }
            Err(error) => self.message("Can't get a second opinion", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    // -- checklist ---------------------------------------------------------

    /// Show how far the session is, as long as anyone can see it.
    pub fn show_steps(&mut self) {
        self.steps_due = Instant::now() + Duration::from_millis(500);
        let window = self.window();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)).filter(|_| window.get_tab() == 1 && window.get_panel() == 4)
            else { return };
        let (has_notes, folder) = (self.settings.notes.is_some(), session.folder.clone());
        let check = window.get_transcript_check();
        let (has_transcript, has_lines) = (!window.get_transcript_model().is_empty() || !self.lines.is_empty(), !self.lines.is_empty());
        let pages = match pages::load(&folder) {
            _ if !has_notes || session.campaign.is_none() => steps::Pages::None,
            Some(pages) if !pages.is_empty() => steps::Pages::Waiting(pages.len()),
            None if !session.pages_done => steps::Pages::Open,
            _ => steps::Pages::Done,
        };
        self.steps = steps::list(&steps::State { has_roles: session.has_roles(), audio_gone: cleanup::is_gone(session), has_transcript, has_lines,
            check: check.trim_end_matches(" to check"), offers: session.offers.len(), has_summary: !window.get_summary().trim().is_empty(),
            approved: session.is_approved() && session.are_notes_approved(), posts: self.post_channel(session).is_some(), pages,
            skipped: &session.skipped });
        let next = self.steps.iter().position(|step| step.is == steps::Is::Open);
        let done = self.steps.iter().filter(|step| matches!(step.is, steps::Is::Done | steps::Is::Skipped)).count();
        let items: Vec<_> = self.steps.iter().enumerate().map(|(i, step)| StepItem { title: step.title.into(), details: step.details.as_str().into(),
            is: step.is as i32, action: step.action.into(), can_skip: step.can_skip, next: next == Some(i) }).collect();
        if !window.get_steps().iter().eq(items.iter().cloned()) {
            window.set_steps(ModelRc::new(VecModel::from(items)));
        }
        window.set_steps_progress(if done == self.steps.len() { "Everything is done".into() } else { format!("{done} of {} done", self.steps.len()) }.into());
        let working = if !self.is_unfinished(&folder) { SharedString::new() }
            else if self.recording.is_some() { "Goes on after the recording".into() }
            else if self.job.as_ref().is_some_and(|job| job.session == folder) {
                let text = window.get_transcribing();
                if text.is_empty() { window.get_summarizing() } else { text }
            } else { "Waiting…".into() };
        window.set_steps_working(working);
        window.set_steps_can_run(match After::ALL.next(session, has_notes) {
            Some(Step::Transcribe) => !cleanup::is_gone(session),
            step => step.is_some(),
        });
    }

    pub fn do_step(&mut self, index: usize) {
        let window = self.window();
        match self.steps.get(index).map(|step| step.todo) {
            Some(Todo::Transcribe) => self.open_transcribe(),
            Some(Todo::Check) => self.open_check(),
            Some(Todo::Offers) => window.set_panel(0),
            Some(Todo::Summarize) => self.open_summary(),
            Some(Todo::Approve) => window.set_panel(2),
            Some(Todo::Pages) => self.open_pages(),
            Some(Todo::Characters) | None => {}
        }
    }

    /// Skip a step, or take that back.
    pub fn skip_step(&mut self, index: usize) {
        self.save_now();
        let (Some(todo), Some(folder)) = (self.steps.get(index).map(|step| step.todo), self.current_folder()) else { return };
        self.change_session(&folder, |session| {
            let count = session.skipped.len();
            session.skipped.retain(|skipped| *skipped != todo);
            if session.skipped.len() == count {
                session.skipped.push(todo);
            }
        });
        self.show_steps();
    }

    /// Ask whether to do everything that needs no decision.
    pub fn ask_auto(&mut self) {
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let Some(first) = After::ALL.next(session, self.settings.notes.is_some()) else { return };
        let folder = session.folder.clone();
        let mut parts = Vec::new();
        if first == Step::Transcribe {
            let choices = &self.settings.transcribe;
            if let Err(error) = self.settings.privacy.check_engine(&choices.engine()) {
                return self.message(FORBIDDEN, &error);
            }
            parts.push(if choices.online {
                if choices.online_model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
                    return self.message("Please check the service", "Online transcription needs a service and a model. Choose them in the settings.");
                }
                let name = SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
                format!("• Transcribe it. {name} gets everyone's voices.")
            } else { "• Transcribe it on this computer.".into() });
        }
        let choices = &self.settings.summary;
        if choices.model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
            return self.message("Please check the service", "Summaries need a service and a model. Choose them in the settings.");
        }
        if let Err(error) = self.settings.privacy.check(&choices.url, &choices.model) {
            return self.message(FORBIDDEN, &error);
        }
        let name = summary::SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
        if first != Step::Pages {
            parts.push(format!("• Summarise it with {name}."));
        }
        if self.settings.notes.is_some() && session.campaign.is_some() {
            parts.push(format!("• Look for news about your pages and open threads with {name}."));
        }
        let text = format!("The app will now, one after another:\n{}\n\n{name} gets the transcript, your notes and what you entered about the \
            campaign{}. Nothing is approved, posted or added to your pages before you have looked at it.", parts.join("\n"),
            if choices.url.starts_with("http://") { "" } else { ", and may charge for it" });
        self.ask("Start auto mode?", &text, "Start", Dialog::Auto(folder));
    }

    fn start_auto(&mut self, folder: PathBuf) {
        for list in [&mut self.settings.unfinished, &mut self.settings.auto] {
            if !list.contains(&folder) {
                list.push(folder.clone());
            }
        }
        self.last_step = None; // it may have been cancelled before
        self.save_settings();
        self.show_steps();
    }

    pub fn cancel_auto(&mut self) {
        let Some(folder) = self.current_folder() else { return };
        if self.job.as_ref().is_some_and(|job| job.session == folder) {
            self.cancel_job();
        }
        self.finished(&folder);
        self.show_steps();
    }

    // -- search -----------------------------------------------------------

    pub fn search_edited(&mut self) {
        self.search_due = Some(Instant::now() + Duration::from_millis(250));
    }

    fn follow_search(&mut self) {
        let window = self.window();
        if self.search_due.take_if(|due| Instant::now() >= *due).is_some() {
            self.save_now();
            let campaign = self.campaign_at(window.get_search_campaign());
            let query = search::Query { library: self.library.clone(), notes: self.settings.notes.clone(),
                campaigns: campaign.as_ref().map_or_else(|| self.campaigns.keys().cloned().collect(), |name| vec![name.clone()]),
                campaign, text: window.get_search_query().into(), whole_words: window.get_search_whole() };
            let (sender, found) = channel();
            std::thread::spawn(move || sender.send(search::find(&query)));
            self.searching = Some(found); // the results of an earlier search don't matter any more
        }
        let Some(found) = self.searching.as_ref().and_then(|found| found.try_recv().ok()) else { return };
        self.searching = None;
        let shown = found.hits.len();
        window.set_search_status(match found.total {
            _ if window.get_search_query().trim().is_empty() => String::new(),
            0 => "Nothing found.".into(),
            1 => "1 place".into(),
            n if n > shown => format!("{n} places. These are the first {shown}."),
            n => format!("{n} places"),
        }.into());
        let items: Vec<_> = found.hits.iter().map(|hit| HitItem { heading: hit.heading.as_str().into(), place: hit.place.as_str().into(),
            before: hit.before.as_str().into(), hit: hit.hit.as_str().into(), after: hit.after.as_str().into() }).collect();
        window.set_search_hits(ModelRc::new(VecModel::from(items)));
        self.hits = found.hits.into_iter().map(|hit| hit.target).collect();
    }

    pub fn open_hit(&mut self, index: usize) {
        let (folder, place) = match self.hits.get(index).cloned() {
            Some(Target::Session(folder, place)) => (folder, place),
            Some(Target::Page(path)) => return open_outside(notebook::address(&path)),
            None => return,
        };
        if self.recording.as_ref().is_some_and(|recording| recording.session.folder == folder) {
            return self.message("This session is being recorded", "You can open it on the Review tab after the recording.");
        }
        self.save_now();
        if let Some(index) = self.sessions.iter().position(|session| session.folder == folder) {
            self.show_session(Some(index));
        } else {
            self.filter = None;
            self.reload(Some(&folder));
        }
        if self.current_folder() != Some(folder) {
            return self.message("Not found", "This session was deleted or moved.");
        }
        let window = self.window();
        window.set_tab(1);
        window.set_panel(match place { Place::Marker(_) | Place::Notes => 0, Place::Line(_) => 1, Place::Summary => 2 });
        if let Place::Marker(time) | Place::Line(time) = place {
            self.seek(time);
        }
        if let Place::Line(time) = place && let Some(line) = self.lines.iter().position(|start| *start == time) {
            window.set_transcript_show(line as i32);
        }
    }

    /// Go through names that may be misheard, and then through uncertain passages.
    pub fn open_check(&mut self) {
        if self.job.as_ref().is_some_and(|job| self.current_folder().as_ref() == Some(&job.session)) {
            return self.message("Already busy", "Please wait for this session's transcript or summary, or cancel it first.");
        }
        self.skipped.clear();
        self.to_check = self.current_folder().and_then(|folder| Transcript::load(&folder)).map_or(0, |t| t.doubtful().len());
        if self.suspects.is_empty() {
            return self.next_passage();
        }
        let window = self.window();
        let items: Vec<_> = self.suspects.iter().map(|s| NameItem {
            change: format!("{} → {}", s.from, s.to).into(), chosen: s.same,
            details: format!("{}, such as: {}", if s.count == 1 { "Once".into() } else { format!("{} times", s.count) }, s.example).into(),
        }).collect();
        window.set_names(ModelRc::new(VecModel::from(items)));
        window.set_names_forget(false);
        window.set_names_asking(true);
    }

    pub fn name_toggled(&mut self, index: usize, on: bool) {
        let names = self.window().get_names();
        if let Some(name) = names.row_data(index) {
            names.set_row_data(index, NameItem { chosen: on, ..name });
        }
    }

    pub fn names_closed(&mut self, confirmed: bool) {
        let window = self.window();
        window.set_names_asking(false);
        if !confirmed {
            return;
        }
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        let (folder, campaign) = (session.folder.clone(), Self::campaign_name(session).to_owned());
        let Ok(Some(mut transcript)) = Transcript::load_for(session) else { return };
        let chosen: Vec<_> = window.get_names().iter().map(|name| name.chosen).collect();
        let mut text = summary::load(&folder);
        let (before, about) = (text.clone(), self.settings.campaign_about.entry(campaign).or_default());
        for (suspect, chosen) in self.suspects.iter().zip(chosen) {
            if chosen {
                transcript.replace_for_good(&suspect.from, &suspect.to);
                text = transcript::replace_word(&text, &suspect.from, &suspect.to).0;
                about.remember(&suspect.from, &suspect.to);
            } else if window.get_names_forget() {
                about.right.push(suspect.from.clone());
            }
        }
        self.save_settings();
        let saved = transcript.save(&folder).and_then(|()| if text == before { Ok(()) } else { summary::save(&folder, &text) });
        window.set_summary(text.into());
        if let Err(error) = saved {
            return self.message("Can't save the correction", &error.to_string());
        }
        self.show_approval();
        self.show_transcript();
        self.update_note(&folder, NoteMode::Update);
        self.update_npcs(&folder);
        self.next_passage();
    }

    /// Show and play the next uncertain passage, or close the window if there is none.
    pub fn next_passage(&mut self) {
        self.stop_passage();
        let window = self.window();
        let left: Vec<_> = self.current_folder().and_then(|folder| Transcript::load(&folder)).map_or(Vec::new(), |t| {
            t.doubtful().into_iter().filter(|i| !self.skipped.contains(&t.lines[*i].start)).collect()
        });
        let Some(next) = left.first() else { return window.set_correct_asking(false) };
        self.open_correct(*next as i32);
        let done = self.to_check.max(left.len()) - left.len();
        window.set_correct_position(format!("Passage {} of {}, the most doubtful ones first", done + 1, done + left.len()).into());
        self.play_passage();
    }

    pub fn skip_passage(&mut self) {
        if let Some(start) = self.correcting.and_then(|i| self.lines.get(i)) {
            self.skipped.push(*start);
        }
        self.next_passage();
    }

    /// Play the line that is being corrected.
    pub fn play_passage(&mut self) {
        let line = self.correcting.zip(self.current_folder()).and_then(|(i, folder)| Transcript::load(&folder)?.lines.into_iter().nth(i));
        let Some(line) = line.filter(|_| !self.window().get_audio_gone()) else { return };
        self.player.seek((line.start - 0.3).max(0.0));
        self.player.play();
        self.play_until = Some(line.end + 0.3);
        self.show_playback();
    }

    fn stop_passage(&mut self) {
        if self.play_until.take().is_some() {
            self.player.pause();
        }
    }

    pub fn correct_closed(&mut self, confirmed: bool) {
        self.stop_passage();
        let window = self.window();
        window.set_correct_asking(false);
        let line = self.correcting.take();
        self.save_now();
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)).filter(|_| confirmed) else { return };
        let folder = session.folder.clone();
        let Ok(Some(mut transcript)) = Transcript::load_for(session) else { return };
        if let Some(line) = line.filter(|i| *i < transcript.lines.len()) {
            let text = window.get_correct_text().split_whitespace().collect::<Vec<_>>().join(" ");
            if window.get_correct_gm() {
                transcript.lines[line].npc = npcs::clean(&window.get_correct_npc());
            }
            transcript.correct(line, &text);
        }
        let (from, to) = (window.get_correct_from().trim().to_owned(), window.get_correct_to().trim().to_owned());
        let mut result = Ok(());
        if !from.is_empty() && !to.is_empty() {
            transcript.replace_for_good(&from, &to);
            if window.get_correct_remember() && from != to {
                let campaign = window.get_correct_campaign().to_string();
                self.settings.campaign_about.entry(campaign).or_default().remember(&from, &to);
                self.save_settings();
            }
            let (text, count) = transcript::replace_word(&summary::load(&folder), &from, &to);
            if count > 0 && window.get_correct_summary() {
                result = summary::save(&folder, &text);
                window.set_summary(text.into());
            }
        }
        if let Err(error) = transcript.save(&folder).and(result) {
            self.message("Can't save the correction", &error.to_string());
        }
        self.show_transcript();
        self.update_note(&folder, NoteMode::Update);
        self.update_npcs(&folder);
    }

    /// Bring the page about NPCs in the notes of a session's campaign up to date.
    fn update_npcs(&self, folder: &Path) {
        if let Ok(Session { campaign: Some(campaign), .. }) = Session::load(folder) {
            self.update_npcs_of(campaign.name);
        }
    }

    fn update_npcs_of(&self, campaign: String) {
        let (Some(root), library) = (self.settings.notes.clone(), self.library.clone()) else { return };
        // This reads all transcripts of the campaign. If it fails, so does writing the session's note, which tells.
        std::thread::spawn(move || npcs::write_overview(&root, &library, &campaign));
    }

    // -- notes of players -------------------------------------------------

    fn show_offers(&self) {
        let offers = self.current.and_then(|i| self.sessions.get(i)).map_or(&[][..], |session| &session.offers);
        let items: Vec<SharedString> = offers.iter().map(|offer| {
            let time = offer.time.map_or(String::new(), |time| format!("{} ", format_time(time)));
            format!("{time}{}: {}", offer.from, offer.text).into()
        }).collect();
        self.window().set_offers(items.as_slice().into());
    }

    pub fn offer_decided(&mut self, index: usize, accept: bool) {
        self.save_now();
        let Some(session) = self.session() else { return };
        session.decide(index, accept);
        let (folder, notes, saved) = (session.folder.clone(), SharedString::from(session.notes.as_str()), session.save());
        self.window().set_notes(notes);
        if let Err(error) = saved {
            self.message("Can't save the session", &error.to_string());
        }
        self.show_offers();
        self.show_approval();
        if accept {
            self.update_note(&folder, NoteMode::Update);
        }
    }

    /// Keep a player's note for the running session, or else for the latest one.
    fn take_note(&mut self, id: String, user: u64, name: &str, channel: u64, text: &str) {
        let text = players::clean_note(text);
        let Some(campaign) = players::campaign_of(&self.settings.campaign_posts, channel, self.settings.campaign.as_deref()).map(str::to_owned)
            else { return self.chat.answer(id, "No campaign uses this channel.") };
        if text.is_empty() {
            return self.chat.answer(id, "The note is empty.");
        }
        let mut sessions = Session::list(&self.library);
        sessions.retain(|session| Self::campaign_name(session) == campaign);
        let mut offer = Offer { user, from: players::known_as(&sessions, &campaign, user, name), text, time: None };
        let (mut kept, title);
        if let Some(recording) = self.recording.as_mut().filter(|recording| Self::campaign_name(&recording.session) == campaign) {
            offer.time = Some(recording.elapsed());
            title = recording.session.title.clone();
            kept = recording.session.offer(offer);
            self.save_recording();
        } else {
            let Some(latest) = sessions.first() else { return self.chat.answer(id, "There is no session yet that this could belong to.") };
            title = latest.title.clone();
            kept = false;
            self.change_session(&latest.folder, |session| kept = session.offer(offer));
            self.show_offers();
        }
        let answer = if kept { format!("Thanks! Your note for “{title}” waits to be approved by whoever records.") }
            else { "Too many of your notes are still waiting to be approved. Please try again later.".into() };
        self.chat.answer(id, &answer);
    }

    pub fn open_transcribe(&mut self) {
        if self.current.is_none() {
            return;
        }
        if self.job.is_some() {
            return self.message("Already busy", "Please wait for the other transcript or summary, or cancel it first.");
        }
        if let Err(error) = self.settings.privacy.check_engine(&self.settings.transcribe.engine()) {
            return self.message(FORBIDDEN, &error);
        }
        let (choices, window) = (&self.settings.transcribe, self.window());
        let engine = if choices.online {
            if choices.online_model.is_empty() || transcript::allowed_host(&choices.url).is_none() {
                return self.message("Please check the service", "Online transcription needs a service and a model. \
                    Choose them in the settings.");
            }
            let name = SERVICES.iter().find(|s| s.1 == choices.url).map_or(&*choices.url, |s| s.0);
            format!("{name}, {}", choices.online_model)
        } else {
            let model = LOCAL_MODELS.iter().find(|m| m.name == choices.local_model).unwrap_or(&LOCAL_MODELS[0]);
            format!("On this computer, {}", model.label)
        };
        let language = LANGUAGES.iter().find(|l| l.0 == choices.language).unwrap_or(&LANGUAGES[0]).1;
        let mut how = format!("{engine}. Language: {}.", language.replace("Detect", "detect"));
        if let (true, Some(session)) = (choices.online, self.current.and_then(|i| self.sessions.get(i))) {
            let blocks: usize = session.tracks.iter().filter(|track| !track.muted).flat_map(|track| {
                let peaks: Vec<f32> = session.peaks(track).into_iter().map(from_half).collect();
                turns::find_turns(0, &peaks)
            }).map(|turn| turn.blocks()).sum();
            let seconds = turns::seconds(blocks);
            let length = if seconds < 90.0 { "about a minute".into() } else { format!("about {:.0} minutes", seconds / 60.0) };
            how += &format!(" There is {length} of speech.{}", costs::estimate_speech(&choices.url, &choices.online_model, seconds));
        }
        window.set_transcribe_how(how.into());
        window.set_transcribe_asking(true);
    }

    pub fn transcribe_closed(&mut self, confirmed: bool) {
        let window = self.window();
        window.set_transcribe_asking(false);
        if !confirmed {
            return;
        }
        self.save_now(); // the transcription reads which tracks are muted
        if let Some(session) = self.session() {
            session.skipped.retain(|todo| *todo != Todo::Check); // there will be other things to check
            let _ = session.save(); // not important
        }
        let Some(session) = self.current.and_then(|i| self.sessions.get(i)) else { return };
        match Job::start(&self.transcribe_request(session)) {
            Ok(job) => {
                self.job = Some(job);
                window.set_panel(1);
                window.set_transcribe_progress(0.0);
                window.set_transcribing("Starting…".into());
            }
            Err(error) => self.message("Can't transcribe", &format!("pnp-transcribe could not be started: {error}")),
        }
    }

    fn transcribe_request(&self, session: &Session) -> Request {
        let choices = &self.settings.transcribe;
        let corrections = self.settings.campaign_about.get(Self::campaign_name(session)).map_or(Vec::new(), summary::About::corrections);
        Request { privacy: self.settings.privacy, session: session.folder.clone(), engine: choices.engine(), language: choices.language.clone(),
            npcs: None, audio_keys: vault::known_keys(), summary: None, names: self.names_for(session), pages: false, question: None, reply: None, corrections,
            opinion: if choices.opinion && !transcript::is_accurate(match &choices.engine() { Engine::Local { model } | Engine::Online { model, .. } => model }) { Opinion::After } else { Opinion::None } }
    }

    /// Names that are likely to be said in a session, most important first.
    fn names_for(&self, session: &Session) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for name in session.roles().into_iter().flat_map(|(name, character, _)| [name, character]) {
            if !name.is_empty() && !names.iter().any(|n| n == name) {
                names.push(name.into());
            }
        }
        if let Some(about) = self.settings.campaign_about.get(Self::campaign_name(session)) {
            // What was corrected before is likely to be said again.
            let known = about.names().into_iter().chain(about.corrections().into_iter().map(|(_, to)| to));
            for name in known {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if let (Some(root), Some(campaign)) = (&self.settings.notes, &session.campaign) {
            names.extend(notebook::names(root, &campaign.name));
        }
        names
    }

    pub fn cancel_transcribe(&mut self) {
        self.job = None;
        self.window().set_transcribing("".into());
        self.window().set_summarizing("".into());
    }

    fn follow_job(&mut self) {
        while let Some(report) = self.job.as_ref().and_then(Job::next) {
            match report {
                transcript::Report::Progress { text, done } => {
                    let folder = &self.job.as_ref().unwrap().session;
                    let here = self.current.and_then(|i| self.sessions.get(i)).is_some_and(|s| s.folder == *folder);
                    let which = if here { "" } else { " another session" };
                    let text = if done < 0.0 { format!("{text}{which}…") } else { format!("{text}{which} – {:.0} %", done * 100.0) };
                    if self.job.as_ref().unwrap().summary {
                        self.window().set_summarizing(text.into());
                    } else {
                        self.window().set_transcribing(text.into());
                        self.window().set_transcribe_progress(done);
                    }
                }
                transcript::Report::Finished if self.job.as_ref().is_some_and(|job| job.pages) => {
                    let folder = self.job.as_ref().unwrap().session.clone();
                    self.cancel_transcribe();
                    if self.is_unfinished(&folder) {
                        continue; // there is a notification once everything is done
                    }
                    let here = self.current.and_then(|i| self.sessions.get(i)).is_some_and(|s| s.folder == folder);
                    if here && self.window().get_tab() == 1 && self.dialogs.is_empty() && !self.is_asking() {
                        self.open_pages();
                    } else {
                        self.message("Suggestions for your notes are ready", "Open the session's summary and click “Update pages…”.");
                    }
                }
                transcript::Report::Finished if self.job.as_ref().is_some_and(|job| job.summary) => {
                    let folder = self.job.as_ref().unwrap().session.clone();
                    self.cancel_transcribe();
                    if self.current.and_then(|i| self.sessions.get(i)).is_some_and(|s| s.folder == folder) {
                        self.summary = None; // edits of the one that was replaced
                        self.window().set_summary(summary::load(&folder).into());
                        self.show_approval();
                        self.show_transcript(); // it may tell now whom the game master speaks as
                    }
                    self.update_note(&folder, NoteMode::Add);
                    self.update_npcs(&folder);
                }
                transcript::Report::Finished => {
                    // Names may have changed in the meantime.
                    self.save_now();
                    if let Some(Ok(session)) = self.job.as_ref().map(|job| Session::load(&job.session)) {
                        let _ = Transcript::load_for(&session);
                    }
                    self.cancel_transcribe();
                    self.show_transcript();
                }
                transcript::Report::Answer { .. } => {} // only for questions
                transcript::Report::Note { text } => self.message(
                    if self.job.as_ref().is_some_and(|job| job.summary) { "The transcript doesn't tell whom the game master speaks as" } else { "There is no second opinion" }, &text),
                transcript::Report::Failed { text } => {
                    let what = if self.job.as_ref().is_some_and(|job| job.pages) { "search for page news" }
                        else if self.job.as_ref().is_some_and(|job| job.summary) { "summary" }
                        else if self.job.as_ref().is_some_and(|job| job.opinion) { "second opinion" } else { "transcription" };
                    let title = format!("The {what} stopped");
                    if self.is_unfinished(&self.job.as_ref().unwrap().session) {
                        notify(&title, &text, true);
                    }
                    self.cancel_job();
                    self.message(&title, &text);
                }
            }
        }
    }

    /// Whether one of the bigger dialogs is open.
    fn is_asking(&self) -> bool {
        let window = self.window();
        window.get_summary_asking() || window.get_recap_asking() || window.get_transcribe_asking() || window.get_correct_asking() || window.get_names_asking() || window.get_move_asking() || window.get_campaign_asking()
            || window.get_import_asking() || window.get_pages_asking() || window.get_bot_asking() || window.get_cleanup_asking() || window.get_encryption_asking()
    }

    pub fn jump_line(&mut self, index: usize) {
        if let Some(start) = self.lines.get(index) {
            self.seek(*start);
        }
    }

    fn session(&mut self) -> Option<&mut Session> {
        self.sessions.get_mut(self.current?)
    }

    fn save_soon(&mut self) {
        self.save_due = Some(Instant::now() + Duration::from_millis(500));
    }

    fn save_now(&mut self) {
        if self.save_due.take().is_none() {
            return;
        }
        let renamed = std::mem::take(&mut self.renamed);
        let summary = self.summary.take();
        let Some(session) = self.session() else { return };
        let folder = session.folder.clone();
        for (index, old) in &renamed {
            let new = session.speaker(&session.tracks[*index]).to_owned();
            session.rename_in_markers(old, &new);
        }
        let saved = session.save().and_then(|()| summary.map_or(Ok(()), |text| summary::save(&folder, &text)));
        self.show_approval();
        if let Err(error) = saved {
            self.message("Can't save changes", &error.to_string());
        }
        if !renamed.is_empty() {
            self.show_markers();
            self.show_transcript();
        }
        self.update_note(&folder, NoteMode::Update);
    }

    pub fn rename_track(&mut self, index: usize, name: &str) {
        let Some(session) = self.session() else { return };
        let Some(old) = session.tracks.get(index).map(|t| session.speaker(t).to_owned()) else { return };
        session.rename_track(index, name);
        self.renamed.entry(index).or_insert(old);
        if let Some(mut item) = self.track_model.row_data(index) {
            item.name = name.into(); // as typed, for when the field is shown again
            update_row(&self.track_model, index, item);
        }
        self.save_soon();
        self.show_statistics();
    }

    /// Set whom someone plays, or whether they are the game master.
    pub fn set_role(&mut self, index: usize, character: Option<&str>, gm: Option<bool>) {
        let Some(session) = self.session() else { return };
        let Some(track) = session.tracks.get(index) else { return };
        let old = session.speaker(track).to_owned();
        // What was entered is kept while they are the game master.
        let (character, gm) = (character.unwrap_or(&track.character).to_owned(), gm.unwrap_or(session.role(track).1));
        let changed = session.set_role(index, &character, gm);
        self.renamed.entry(index).or_insert(old); // so that the transcript follows
        for i in changed {
            if let Some(mut item) = self.track_model.row_data(i) {
                (item.character, item.gm) = (character.as_str().into(), gm); // as typed
                update_row(&self.track_model, i, item);
            }
        }
        self.save_soon();
        self.show_statistics();
    }

    pub fn edited(&mut self, title: &str, notes: &str) {
        let Some(session) = self.session() else { return };
        let title = title.trim();
        session.title = if title.is_empty() {
            session.folder.file_name().unwrap_or_default().to_string_lossy().into()
        } else {
            title.into()
        };
        session.notes = notes.into();
        let item = session_item(session);
        update_row(&self.session_model, self.current.unwrap(), item);
        self.save_soon();
    }

    pub fn set_mix(&mut self, index: usize, volume: Option<f32>, muted: Option<bool>) {
        let Some(track) = self.session().and_then(|s| s.tracks.get_mut(index)) else { return };
        track.volume = volume.unwrap_or(track.volume);
        track.muted = muted.unwrap_or(track.muted);
        let (gain, track_volume, track_muted) = (track.gain(), track.volume, track.muted);
        self.player.set_gain(index, gain);
        if let Some(mut item) = self.track_model.row_data(index) {
            (item.volume, item.muted) = (track_volume, track_muted);
            update_row(&self.track_model, index, item);
        }
        if muted.is_some() {
            self.show_timeline();
        }
        self.save_soon();
        self.show_statistics();
    }

    // -- timeline and markers ---------------------------------------------

    pub fn show_timeline(&mut self) {
        let window = self.window();
        let width = window.get_wave_width();
        if width < 1.0 {
            return;
        }
        let scale = window.window().scale_factor();
        let pixels = |size: f32| (size * scale).round().max(1.0) as u32;
        let view = self.view;
        let ticks: Vec<_> = view.ticks(width).map(|time| Tick {
            fraction: view.fraction_of(time), label: format_time(time).into() }).collect();
        window.set_ticks(ModelRc::new(VecModel::from(ticks)));
        let session = self.current.and_then(|i| self.sessions.get(i));
        let waves: Vec<_> = session.into_iter().flat_map(|s| &s.tracks).zip(&self.peaks).enumerate()
            .map(|(i, (track, peaks))| view.draw(peaks, pixels(width), pixels(LANE_HEIGHT), i, track.muted))
            .collect();
        window.set_waves(ModelRc::new(VecModel::from(waves)));
        window.set_view_size((view.span / view.length) as f32);
        let hidden = view.length - view.span;
        window.set_view_start(if hidden > 0.0 { (view.start / hidden) as f32 } else { 0.0 });
        self.show_markers();
        self.show_playback();
    }

    pub fn change_view(&mut self, change: impl FnOnce(&mut View)) {
        let before = self.view;
        change(&mut self.view);
        if self.view != before {
            self.show_timeline();
        }
    }

    fn show_markers(&mut self) {
        let markers = self.current.and_then(|i| self.sessions.get(i)).map_or(&[][..], |s| &s.markers);
        for (i, marker) in markers.iter().enumerate() {
            let item = MarkerItem { time: format_time(marker.time).into(),
                text: marker.text.as_str().into(), fraction: self.view.fraction_of(marker.time) };
            update_row(&self.marker_model, i, item);
        }
        while self.marker_model.row_count() > markers.len() {
            self.marker_model.remove(self.marker_model.row_count() - 1);
        }
    }

    pub fn add_marker(&mut self) {
        let position = self.player.position();
        if let Some(session) = self.session() {
            session.add_marker(position, "");
            self.save_soon();
            self.marker_model.clear(); // as in remove_marker
            self.show_markers();
        }
    }

    pub fn rename_marker(&mut self, index: usize, text: &str) {
        if let Some(marker) = self.session().and_then(|s| s.markers.get_mut(index)) {
            marker.text = text.trim().into();
            // The model isn't touched while typing, which would move the cursor.
            self.save_soon();
        }
    }

    pub fn remove_marker(&mut self, index: usize) {
        if let Some(session) = self.session().filter(|s| index < s.markers.len()) {
            session.markers.remove(index);
            self.save_soon();
            // Rebuild, because the text fields may hold unsynced edits.
            self.marker_model.clear();
            self.show_markers();
        }
    }

    // -- playback ---------------------------------------------------------

    pub fn toggle_play(&mut self) {
        self.play_until = None;
        if self.window().get_audio_gone() {
            return;
        }
        if self.player.playing() { self.player.pause() } else { self.player.play() }
        self.show_playback();
    }

    pub fn seek(&mut self, seconds: f64) {
        self.play_until = None;
        self.player.seek(seconds);
        self.show_playback();
    }

    pub fn set_speed(&mut self, index: usize) {
        self.player.set_speed(*SPEEDS.get(index).unwrap_or(&1.0));
    }

    pub fn position(&mut self) -> f64 {
        self.player.position()
    }

    fn show_playback(&mut self) {
        let playing = self.player.playing();
        let position = self.player.position();
        let view = self.view;
        if playing && !(view.start..=view.start + view.span).contains(&position) {
            self.view.set(position - view.span * 0.05, view.span);
            if self.view != view {
                return self.show_timeline(); // which comes back here
            }
        }
        let error = self.player.take_error();
        if !error.is_empty() {
            self.message("Playback", &error);
        }
        let length = self.current.and_then(|i| self.sessions.get(i)).map_or(0.0, Session::length);
        let window = self.window();
        window.set_playing(playing);
        window.set_current_line(self.lines.partition_point(|start| *start <= position + 0.05) as i32 - 1);
        window.set_playhead(if self.current.is_some() { self.view.fraction_of(position) } else { -1.0 });
        window.set_time(format!("{} / {}", format_time(position), format_time(length)).into());
    }

    // -- dialogs and files ------------------------------------------------

    // -- warnings ---------------------------------------------------------

    /// Warn about sources that went silent or away.
    fn watch_sources(&mut self) {
        let running = self.recording.as_ref().is_some_and(|recording| recording.paused.is_none());
        let (Some(limit), true) = (self.settings.silence(), running) else {
            return self.window().set_warning("".into());
        };
        let present = self.graph.sources();
        let mut sources = Vec::new();
        for row in &mut self.rows {
            let (heard, source) = (std::mem::take(&mut row.heard), &row.source);
            let Some(capture) = &row.capture else { continue };
            // Applications come and go with their sound.
            let away = source.kind != Kind::App && !present.contains_key(&source.key);
            let state = if away || !capture.running() || !capture.error().is_empty() { State::Gone }
                else if heard { State::Heard } else { State::Quiet };
            sources.push((source.key.clone(), source.name.clone(), state));
        }
        let heard = std::mem::take(&mut self.bot.heard);
        if self.bot.link.is_some() && !self.bot.failed { // there was a message if it failed
            sources.push(("bot".into(), "Discord".into(), if heard { State::Heard } else { State::Quiet }));
        }
        let (wrong, new) = self.watch.update(Instant::now(), limit, &sources);
        self.window().set_warning(wrong.join("\n").into());
        if !new.is_empty() {
            self.warn("Check your recording", &new.join("\n"));
        }
    }

    /// Also tell people who look at another window.
    fn warn(&self, title: &str, text: &str) {
        if self.settings.silence().is_some() {
            notify(title, text, true);
        }
    }

    pub fn silence_selected(&mut self, index: usize) {
        self.settings.silence = SILENCES.get(index).copied();
        self.save_settings();
    }

    // -- after a recording --------------------------------------------------

    pub fn after_changed(&mut self) {
        let window = self.window();
        self.settings.after = After { transcribe: window.get_after_transcribe(), summarize: window.get_after_summarize(),
            pages: window.get_after_pages() };
        self.save_settings();
    }

    /// Go on with what should happen after a recording.
    fn go_on(&mut self) {
        // It would slow the computer down while playing.
        if self.job.is_some() || self.recording.is_some() {
            return;
        }
        let Some(folder) = self.settings.unfinished.first().cloned() else { return };
        let Ok(session) = Session::load(&folder) else { return self.finished(&folder) };
        let after = if self.settings.auto.contains(&folder) { After::ALL } else { self.settings.after };
        let Some(step) = after.next(&session, self.settings.notes.is_some()) else {
            self.finished(&folder);
            let mut parts = vec!["transcript"];
            parts.extend((!summary::load(&folder).trim().is_empty()).then_some("summary"));
            parts.extend(pages::load(&folder).is_some_and(|pages| !pages.is_empty()).then_some("suggestions for your notes"));
            if transcript::Transcript::load(&folder).is_some() {
                notify(&format!("{} is ready", session.title), &format!("Done: {}.", parts.join(", ")), false);
            }
            return;
        };
        let encrypted = session.tracks.iter().any(|t| Path::new(&t.file).extension().is_some_and(|e| e == vault::EXTENSION));
        let key = &self.settings.encryption.key;
        if step == Step::Transcribe && encrypted && !key.is_empty() && !vault::is_ready(key) {
            return; // it's asked for when the app starts
        }
        let this = Some((folder.clone(), step));
        if self.last_step == this { // never ask, and maybe pay, again and again
            self.finished(&folder);
            return self.message(&format!("Can't go on with “{}”", session.title), "The last step had no result.");
        }
        self.last_step = this;
        self.save_now();
        let Ok(session) = Session::load(&folder) else { return };
        let request = match step {
            Step::Transcribe => Ok(self.transcribe_request(&session)),
            Step::Summarize => self.summary_request(&session),
            Step::Pages => self.pages_request(&session).map(|(request, _)| request),
        };
        match request.and_then(|request| Job::start(&request).map_err(|e| format!("pnp-transcribe could not be started: {e}"))) {
            Ok(job) => {
                self.job = Some(job);
                let window = self.window();
                window.set_transcribe_progress(0.0);
                if step == Step::Transcribe { window.set_transcribing("Starting…".into()) } else { window.set_summarizing("Starting…".into()) }
            }
            Err(error) => {
                self.finished(&folder);
                self.message(&format!("Can't go on with “{}”", session.title), &error);
            }
        }
    }

    /// Whether this session is worked on without being asked.
    fn is_unfinished(&self, folder: &Path) -> bool {
        self.settings.unfinished.iter().any(|f| f == folder)
    }

    pub fn unfinished(&self) -> usize {
        self.settings.unfinished.len()
    }

    fn finished(&mut self, folder: &Path) {
        if self.is_unfinished(folder) {
            self.settings.unfinished.retain(|f| f != folder);
            self.settings.auto.retain(|f| f != folder);
            self.save_settings();
        }
    }

    /// Cancel what is being done, and what would come after it.
    pub fn cancel_job(&mut self) {
        if let Some(folder) = self.job.as_ref().map(|job| job.session.clone()) {
            self.finished(&folder);
        }
        self.cancel_transcribe();
    }

    fn message(&mut self, title: &str, text: &str) {
        self.ask(title, text, "", Dialog::Message);
    }

    fn ask(&mut self, title: &str, text: &str, action: &str, dialog: Dialog) {
        self.dialogs.push_back((title.into(), text.into(), action.into(), dialog));
        self.show_dialog();
    }

    fn show_dialog(&self) {
        let window = self.window();
        let empty = String::new();
        let (title, text, action, progress) = match self.dialogs.front() {
            Some((title, text, action, dialog)) => (title, text, action,
                match dialog {
                    Dialog::Export(export) => export.progress(),
                    Dialog::Convert(conversion) => conversion.progress(),
                    Dialog::Key(..) => 0.0, // which also offers to cancel
                    _ => -1.0,
                }),
            None => (&empty, &empty, &empty, -1.0),
        };
        window.set_dialog_title(title.into());
        window.set_dialog_text(text.into());
        window.set_dialog_action(action.into());
        window.set_dialog_progress(progress);
        let naming = matches!(self.dialogs.front(), Some((.., Dialog::NewCampaign)));
        window.set_dialog_input(naming);
        if !title.is_empty() && !naming {
            window.invoke_focus_keys();
        }
    }

    pub fn dialog_closed(&mut self, confirmed: bool) {
        if let Some((.., Dialog::Convert(conversion))) = self.dialogs.front() {
            return conversion.cancel(); // the current track is finished first
        }
        let Some((.., dialog)) = self.dialogs.pop_front() else { return };
        self.show_dialog();
        match dialog {
            Dialog::Export(export) => export.cancel(),
            Dialog::NewCampaign if confirmed => {
                self.add_campaign(&self.window().get_dialog_value());
                self.edit_campaign();
            }
            Dialog::Pages(request) if confirmed => self.start_summary(&request),
            Dialog::Sort(sorting) if confirmed => {
                self.close_import();
                self.sorting = Some(sorting);
                self.sort_next();
            }
            Dialog::Quit if confirmed => self.quit(),
            Dialog::Auto(folder) if confirmed => self.start_auto(folder),
            Dialog::Opinion if confirmed => self.start_opinion(),
            Dialog::Trash if confirmed => self.move_to_trash(),
            Dialog::Replace(path) if confirmed => self.export_to(&path),
            _ => {}
        }
    }

    /// Whether the window may close now; asks first while recording.
    fn may_close(&mut self) -> bool {
        if self.recording.is_some() {
            if !self.dialogs.iter().any(|(.., d)| matches!(d, Dialog::Quit)) {
                self.ask("Still recording", "Stop the recording and quit? It will be saved.",
                    "Stop and quit", Dialog::Quit);
            }
            return false;
        }
        if self.dialogs.iter().any(|(.., d)| matches!(d, Dialog::Convert(_))) {
            return false; // it can be cancelled
        }
        if let Some(job) = &self.job {
            if self.dialogs.iter().any(|(.., d)| matches!(d, Dialog::Quit)) {
                // is being asked already
            } else if job.summary {
                self.ask("Still summarising", "Quit anyway? The summary would have to be made again.", "Quit", Dialog::Quit);
            } else {
                self.ask("Still transcribing", "Quit anyway? What is done so far is kept, and used when you \
                    transcribe this session with the same settings again.", "Quit", Dialog::Quit);
            }
            return false;
        }
        if self.sorting.is_some() {
            if !self.dialogs.iter().any(|(.., d)| matches!(d, Dialog::Quit)) {
                self.ask("Still sorting your notes", "Quit anyway? The suggestions found so far are kept.", "Quit", Dialog::Quit);
            }
            return false;
        }
        true
    }

    /// Save everything and leave.
    pub fn quit(&mut self) {
        self.stop_recording();
        self.save_now();
        if let Some(sorting) = self.sorting.take().filter(|sorting| !sorting.sorted.pages.is_empty()) {
            let _ = sorting.sorted.save();
        }
        if self.settings.backup.is_some() {
            self.start_backup(); // one last time, but don't wait forever for a slow drive
            let _ = self.backup.take().map(|backup| backup.recv_timeout(Duration::from_secs(5)));
        }
        self.player.pause();
        self.remote = None;
        self.bot.link = None;
        self.chat.stop();
        self.job = None;
        self.rows.clear();
        self.graph.close();
        let _ = slint::quit_event_loop();
    }

    fn pick(&mut self, program: Command, fallback: Command, wrap: fn(PathBuf) -> Picked) {
        if std::sync::Arc::strong_count(&self.picking) > 1 {
            return; // one file dialog at a time
        }
        let (sender, busy) = (self.picked.0.clone(), self.picking.clone());
        thread::spawn(move || {
            let _busy = busy;
            for mut program in [program, fallback] {
                if let Ok(output) = program.stdout(Stdio::piped()).output() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    let path = text.trim_end_matches('\n');
                    if output.status.success() && !path.is_empty() {
                        let _ = sender.send(wrap(path.into()));
                    }
                    return;
                }
            }
        });
    }

    // -- old notes --------------------------------------------------------

    pub fn open_import(&mut self) {
        let window = self.window();
        if self.campaigns.is_empty() {
            return self.message("No campaigns yet", "Add a campaign on the Record tab first.");
        }
        self.close_import();
        let campaigns: Vec<SharedString> = self.campaigns.keys().map(Into::into).collect();
        let current = self.settings.campaign.as_ref().and_then(|name| self.campaigns.keys().position(|c| c == name));
        let places = ["The campaign's own"].into_iter().chain(notebook::FOLDERS.iter().map(|(_, name)| *name)).chain(["Sessions"]);
        window.set_import_campaigns(list(campaigns));
        window.set_import_campaign(current.unwrap_or(0) as i32);
        window.set_import_places(list(places.map(SharedString::from).collect()));
        window.set_import_place(0);
        window.set_import_split(false);
        window.set_import_private(false);
        window.set_import_status("".into());
        window.set_import_reading(false);
        window.set_import_asking(true);
    }

    pub fn close_import(&mut self) {
        self.import = Default::default();
        self.window().set_import_pages(list(Vec::new()));
        self.window().set_import_asking(false);
    }

    pub fn choose_import(&mut self, folder: bool) {
        let mut kde = command("kdialog");
        kde.args(["--title", "Which notes to import"]);
        let mut gnome = command("zenity");
        gnome.args(["--file-selection", "--title=Which notes to import"]);
        if folder {
            kde.arg("--getexistingdirectory").arg(home());
            gnome.arg("--directory");
        } else {
            let patterns = import::KINDS.map(|kind| format!("*.{kind}")).join(" ");
            kde.args(["--multiple", "--separate-output", "--getopenfilename"]).arg(home()).arg(format!("Notes ({patterns})"));
            gnome.args(["--multiple", "--separator=\n"]).arg(format!("--file-filter=Notes | {patterns}"));
        }
        self.pick(kde, gnome, Picked::Import);
    }

    pub fn read_notes(&mut self, paths: Vec<PathBuf>) {
        let window = self.window();
        if !window.get_import_asking() || window.get_import_reading() {
            return;
        }
        window.set_import_reading(true);
        window.set_import_status("Reading…".into());
        let sender = self.picked.0.clone();
        thread::spawn(move || sender.send(Picked::Read(import::read(&paths))));
    }

    fn show_import(&mut self, files: import::Files) {
        let window = self.window();
        window.set_import_reading(false);
        if !window.get_import_asking() {
            return;
        }
        let mut status = Vec::new();
        if files.pages.is_empty() {
            status.push("No notes found there.".to_owned());
        }
        if files.others > 0 {
            status.push(format!("Left out: {} of another kind, such as pictures.", count(files.others, "file", "files")));
        }
        status.extend(files.problems.iter().take(5).cloned());
        if files.problems.len() > 5 {
            status.push(format!("{} more couldn't be used.", files.problems.len() - 5));
        }
        window.set_import_status(status.join("\n").into());
        self.import.0 = files.pages;
        self.change_import();
    }

    /// Show what the pages will be.
    pub fn change_import(&mut self) {
        let window = self.window();
        self.import.1 = if window.get_import_split() { self.import.0.iter().flat_map(import::split).collect() } else { self.import.0.clone() };
        let items: Vec<_> = self.import.1.iter().map(|page| {
            let folder = page.folder.display().to_string();
            let start: String = notebook::body(&page.text).split_whitespace().take(20).collect::<Vec<_>>().join(" ").chars().take(120).collect();
            ImportItem { name: page.name.as_str().into(), chosen: true,
                about: if folder.is_empty() { start } else { format!("{folder} · {start}") }.into() }
        }).collect();
        window.set_import_chosen(items.len() as i32);
        window.set_import_pages(list(items));
    }

    pub fn toggle_import(&mut self, index: Option<i32>, on: bool) {
        let window = self.window();
        let pages = window.get_import_pages();
        for (i, mut page) in pages.iter().enumerate() {
            if page.chosen != on && index.is_none_or(|index| index == i as i32) {
                page.chosen = on;
                pages.set_row_data(i, page);
            }
        }
        window.set_import_chosen(pages.iter().filter(|page| page.chosen).count() as i32);
    }

    pub fn import_notes(&mut self) {
        let window = self.window();
        let Some(root) = self.settings.notes.clone() else { return };
        let Some(campaign) = self.campaigns.keys().nth(window.get_import_campaign().max(0) as usize).cloned() else { return };
        let place = match window.get_import_place() {
            place @ 1.. => notebook::FOLDERS.get(place as usize - 1).map_or("Sessions", |(_, name)| *name),
            _ => "",
        };
        let mut pages = std::mem::take(&mut self.import.1);
        if window.get_import_private() {
            pages.iter_mut().for_each(|page| page.text = import::make_private(&page.text));
        }
        let chosen: Vec<_> = pages.iter().zip(window.get_import_pages().iter()).filter(|(_, item)| item.chosen).map(|(page, _)| page).collect();
        let result = import::add(&root, &campaign, place, &chosen);
        self.close_import();
        match result {
            Ok(done) => {
                let mut lines = vec![format!("{} added to {campaign}.", count(done.added, "page", "pages"))];
                if done.same > 0 {
                    lines.push(format!("{} there already, with the same text.", if done.same == 1 { "1 was".into() } else { format!("{} were", done.same) }));
                }
                if !done.renamed.is_empty() {
                    let more = done.renamed.len().saturating_sub(8);
                    lines.push(format!("Their names were taken, so these got a number: {}{}.",
                        done.renamed.iter().take(8).cloned().collect::<Vec<_>>().join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }));
                }
                self.message("Your notes are imported", &lines.join("\n"));
            }
            Err(error) => self.message("Can't import everything", &format!("{error}\nWhat was added until then stays. You can import the same notes again: nothing is added twice.")),
        }
    }

    fn choose_folder(&mut self) {
        let start = self.library.ancestors().find(|p| p.exists()).unwrap_or(Path::new("/")).to_owned();
        let mut kde = command("kdialog");
        kde.args(["--title", "Where to keep sessions", "--getexistingdirectory"]).arg(&start);
        let mut gnome = command("zenity");
        gnome.args(["--file-selection", "--directory", "--title=Where to keep sessions"]);
        self.pick(kde, gnome, Picked::Library);
    }

    fn choose_export(&mut self) {
        let Some(session) = self.session() else { return };
        let start = home().join(session.title.replace('/', "-") + ".mp3");
        let mut kde = command("kdialog");
        kde.args(["--title", "Export mix", "--getsavefilename"]).arg(&start)
            .arg("MP3 (*.mp3)|Opus (*.ogg)|FLAC (*.flac)");
        let mut gnome = command("zenity");
        gnome.args(["--file-selection", "--save", "--title=Export mix"])
            .arg(format!("--filename={}", start.display()));
        self.pick(kde, gnome, Picked::Export);
    }

    fn picked(&mut self, picked: Picked) {
        match picked {
            Picked::Library(folder) => {
                self.settings.library = Some(folder.clone());
                self.save_settings();
                self.save_now();
                self.library = folder;
                if !self.due(self.settings.cleanup).is_empty() {
                    // It was chosen without these sessions in mind.
                    self.settings.cleanup.mode = Mode::Never;
                    self.save_settings();
                    self.show_rule();
                    self.message("Automatic deletion is off now",
                        "It would have deleted audio in the new folder. You can turn it on again in the settings.");
                }
                self.show_info();
                self.reload(None);
            }
            Picked::Notes(folder) => self.use_notes(Some(folder)),
            Picked::Backup(folder) => self.use_backup(Some(folder)),
            Picked::Import(paths) => self.read_notes(paths.to_string_lossy().lines().map(PathBuf::from).collect()),
            Picked::Read(files) => self.show_import(files),
            Picked::Export(path) if codec(&path).is_some() => self.export_to(&path),
            Picked::Export(path) => {
                let mut name = path.into_os_string();
                name.push(".mp3");
                let path = PathBuf::from(name);
                if path.exists() { // the file dialog asked about a different name
                    self.ask("Replace file?", &format!("{} already exists.", path.display()),
                        "Replace", Dialog::Replace(path));
                } else {
                    self.export_to(&path);
                }
            }
        }
    }

    pub fn export_to(&mut self, path: &Path) {
        let Some(session) = self.session() else { return };
        let folder = path.parent().and_then(|p| p.canonicalize().ok());
        if folder.is_some() && folder == session.folder.canonicalize().ok()
            && session.tracks.iter().any(|t| path.file_name() == Some(t.file.as_ref())) {
            return self.message("Export", "That would overwrite a recorded track.");
        }
        match Export::start(session, path) {
            Ok(export) => self.ask("Exporting", &path.display().to_string(), "", Dialog::Export(export)),
            Err(error) => self.message("Export", &error),
        }
    }

    fn move_to_trash(&mut self) {
        let Some(folder) = self.session().map(|s| s.folder.clone()) else { return };
        self.save_now();
        self.player.load(None);
        if self.job.as_ref().is_some_and(|job| job.session == folder) {
            self.cancel_transcribe();
        }
        if let Err(error) = cleanup::trash(&[folder]) {
            self.message("Can't move to trash", &error);
        }
        self.reload(None);
    }

    // -- automatic deletion -------------------------------------------------

    /// The sessions whose audio a rule would delete now.
    fn due(&self, rule: Rule) -> Vec<Session> {
        let recording = self.recording.as_ref().map(|r| &r.session.folder);
        let transcribing = self.job.as_ref().map(|job| &job.session);
        let mut due = rule.due(Session::list(&self.library));
        due.retain(|s| Some(&s.folder) != recording && Some(&s.folder) != transcribing && !self.is_unfinished(&s.folder));
        due
    }

    /// The sessions that would be due if they had a transcript.
    fn waiting(&self, rule: Rule) -> usize {
        if !rule.wait { 0 } else { self.due(Rule { wait: false, ..rule }).iter().filter(|session| !cleanup::has_transcript(session)).count() }
    }

    /// Delete what is due. The list of sessions has to be loaded again afterwards.
    fn clean_up(&mut self) {
        self.save_now();
        let due = self.due(self.settings.cleanup);
        self.show_rule();
        let waiting = self.waiting(self.settings.cleanup);
        if waiting > std::mem::replace(&mut self.reminded, waiting) {
            notify("Old recordings are waiting", &format!("The audio of {} would be deleted by now, but there is no transcript yet. \
                Transcribe or delete them on the Review tab.", cleanup::count(waiting)), false);
        }
        if due.is_empty() {
            return;
        }
        self.player.load(None);
        for session in due {
            if let Err(error) = cleanup::trash(&cleanup::audio(&session)) {
                // Probably the same for all others.
                return self.message("Can't delete old audio", &format!("{}: {error}", session.title));
            }
        }
    }

    // -- encryption ---------------------------------------------------------

    fn show_encryption(&self) {
        self.window().set_encryption_on(self.settings.encryption.on);
    }

    pub fn open_encryption(&mut self) {
        self.save_now();
        self.pending_key = None;
        let window = self.window();
        window.set_encryption_choice(self.settings.encryption.on);
        window.set_encryption_store(self.settings.encryption.store as i32);
        window.set_encryption_note("".into());
        self.encryption_edited();
        window.set_encryption_asking(true);
    }

    /// Tracks that may be converted now.
    fn convertible(&self, encrypt: bool) -> Vec<(PathBuf, String, u64)> {
        let recording = self.recording.as_ref().map(|r| &r.session.folder);
        let transcribing = self.job.as_ref().map(|job| &job.session);
        let mut sessions = Session::list(&self.library);
        sessions.retain(|s| Some(&s.folder) != recording && Some(&s.folder) != transcribing);
        vault::convertible(&sessions, encrypt)
    }

    pub fn encryption_edited(&mut self) {
        let window = self.window();
        let on = window.get_encryption_choice();
        let new = on && self.settings.encryption.key.is_empty()
            && !self.pending_key.as_ref().is_some_and(|key| vault::is_ready(&key.id()));
        if new {
            self.pending_key.get_or_insert_with(Key::generate);
        }
        window.set_encryption_key_new(new);
        window.set_encryption_key(self.pending_key.as_ref().filter(|_| new).map_or(String::new(), Key::recovery).into());
        let tracks = self.convertible(on);
        let bytes: u64 = tracks.iter().map(|t| t.2).sum();
        let what = if on { "Encrypt" } else { "Decrypt" };
        window.set_encryption_convert(false);
        window.set_encryption_existing(if tracks.is_empty() { String::new() } else {
            format!("{what} existing recordings too ({} MB)", bytes.div_ceil(1_000_000))
        }.into());
    }

    /// Get or save a key in the background, because people may have to approve it.
    fn wait_for_key(&mut self, then: Then, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
        if self.dialogs.iter().any(|(.., d)| matches!(d, Dialog::Key(..))) {
            return;
        }
        let (sender, result) = channel();
        thread::spawn(move || sender.send(work()));
        self.ask("Waiting for the key", "You may have to unlock your password store or approve this in 1Password.", "",
            Dialog::Key(result, then));
    }

    fn follow_key(&mut self) {
        let Some(index) = self.dialogs.iter().position(|(.., d)| matches!(d, Dialog::Key(..))) else { return };
        let Dialog::Key(result, _) = &self.dialogs[index].3 else { return };
        let Ok(result) = result.try_recv() else { return };
        let Some((.., Dialog::Key(_, then))) = self.dialogs.remove(index) else { return };
        self.show_dialog();
        let window = self.window();
        match (result, then) {
            (Ok(()), Then::Record) => if self.recording.is_none() { self.start_recording() },
            (Ok(()), Then::Encrypt(encryption, convert)) => self.use_encryption(encryption, convert),
            (Ok(()), Then::ShowSaved) => if let Ok(key) = vault::find(&self.settings.encryption.key) {
                self.show_recovery(&key);
            },
            (Ok(()), Then::Added(key)) => {
                if self.settings.encryption.key.is_empty() {
                    self.pending_key = Some(key); // go on using it
                    self.encryption_edited();
                }
                window.set_encryption_note("Added. Recordings made with this key can be opened now.".into());
            }
            (Err(error), Then::Record) => self.message("Can't record encrypted", &error),
            (Err(error), Then::Encrypt(..)) => self.message("Encryption was not changed", &error),
            (Err(error), Then::ShowSaved | Then::Added(_)) => self.message("Can't get to the key", &error),
        }
    }

    fn show_recovery(&self, key: &Key) {
        if self.window().get_encryption_asking() {
            self.window().set_encryption_key(key.recovery().into());
        }
    }

    /// Copy the recovery key for a minute, and ask clipboard managers not to remember it.
    pub fn copy_key(&mut self) {
        let window = self.window();
        let child = command("wl-copy").args(["--foreground", "--sensitive"]).stdin(Stdio::piped()).spawn();
        let note = match child {
            Ok(mut child) => {
                let _ = child.stdin.take().unwrap().write_all(window.get_encryption_key().as_bytes());
                self.copied = Some((Running(child), Instant::now() + Duration::from_secs(60)));
                "Copied. It disappears from the clipboard after a minute."
            }
            Err(_) => "Can't copy it without the program wl-copy, from the package wl-clipboard.",
        };
        window.set_encryption_note(note.into());
    }

    pub fn show_key(&mut self) {
        let id = self.settings.encryption.key.clone();
        self.wait_for_key(Then::ShowSaved, move || vault::find(&id).map(drop));
    }

    fn chosen_store(&self) -> Store {
        if self.window().get_encryption_store() == 1 { Store::OnePassword } else { Store::System }
    }

    pub fn add_key(&mut self, text: &str) {
        let Some(key) = Key::from_recovery(text) else {
            return self.window().set_encryption_note("That is not a complete recovery key.".into());
        };
        let store = self.chosen_store();
        self.wait_for_key(Then::Added(key.clone()), move || store.keep(&key));
    }

    pub fn encryption_closed(&mut self, confirmed: bool) {
        let window = self.window();
        window.set_encryption_asking(false);
        window.set_encryption_key("".into());
        let pending = self.pending_key.take();
        if !confirmed {
            return;
        }
        let old = self.settings.encryption.clone();
        let mut new = Encryption { on: window.get_encryption_choice(), store: self.chosen_store(), ..old.clone() };
        if new.key.is_empty() {
            match &pending {
                Some(key) if new.on => new.key = key.id(),
                _ => new.store = old.store, // there is nothing to keep yet
            }
        }
        let convert = window.get_encryption_convert();
        if new.key.is_empty() || new == old {
            return self.use_encryption(new, convert);
        }
        let wanted = new.clone();
        self.wait_for_key(Then::Encrypt(new, convert), move || {
            if old.key.is_empty() || old.store != wanted.store {
                let key = match pending {
                    Some(key) if old.key.is_empty() => key,
                    _ => vault::find(&wanted.key)?,
                };
                wanted.store.keep(&key)?;
            }
            wanted.prepare().map(drop)
        });
    }

    fn use_encryption(&mut self, encryption: Encryption, convert: bool) {
        let on = encryption.on;
        let old = std::mem::replace(&mut self.settings.encryption, encryption);
        self.save_settings();
        let new = &self.settings.encryption;
        // Only now, so that a move that is cancelled can't lose the key.
        if old.key == new.key && old.store != new.store && Settings::load().encryption == *new {
            old.store.forget(&old.key);
        }
        self.show_encryption();
        if convert {
            let tracks = self.convertible(on);
            self.player.load(None);
            let title = if on { "Encrypting recordings" } else { "Decrypting recordings" };
            self.ask(title, "Each original is deleted once its copy has been checked.", "",
                Dialog::Convert(Conversion::start(tracks, on)));
        }
    }

    fn follow_conversion(&mut self) {
        let Some(index) = self.dialogs.iter().position(|(.., d)| matches!(d, Dialog::Convert(_))) else { return };
        let Dialog::Convert(conversion) = &self.dialogs[index].3 else { return };
        let done = conversion.done();
        let mut error = None;
        while let Some(result) = conversion.next() {
            let result = result.and_then(|track| track.apply().map_err(|e| format!("{}: {e}", track.from)));
            error = error.or(result.err());
        }
        if index == 0 {
            self.window().set_dialog_progress(conversion.progress());
        }
        if let Some(error) = &error {
            conversion.cancel();
            self.message("Not all recordings were converted", error);
        }
        if done {
            self.dialogs.remove(index);
            self.show_dialog();
            self.reload(None);
        }
    }

    fn show_rule(&self) {
        let waiting = self.waiting(self.settings.cleanup);
        let rest = if waiting == 0 { String::new() } else {
            format!(" – {} without a transcript {} kept", cleanup::count(waiting), if waiting == 1 { "is" } else { "are" })
        };
        self.window().set_cleanup_summary((self.settings.cleanup.summary() + &rest).into());
    }

    pub fn open_cleanup(&mut self) {
        self.save_now();
        let (rule, window) = (self.settings.cleanup, self.window());
        window.set_cleanup_mode(rule.mode as i32);
        window.set_cleanup_days(rule.days as i32);
        window.set_cleanup_sessions(rule.sessions as i32);
        window.set_cleanup_wait(rule.wait);
        self.cleanup_edited();
        window.set_cleanup_asking(true);
    }

    fn chosen_rule(&self) -> Rule {
        let window = self.window();
        Rule {
            mode: match window.get_cleanup_mode() { 1 => Mode::Days, 2 => Mode::Sessions, _ => Mode::Never },
            days: window.get_cleanup_days().max(1) as u32,
            sessions: window.get_cleanup_sessions().max(1) as u32,
            wait: window.get_cleanup_wait(),
        }
    }

    pub fn cleanup_edited(&mut self) {
        self.window().set_cleanup_effect(cleanup::describe(&self.due(self.chosen_rule()), self.waiting(self.chosen_rule())).into());
    }

    pub fn cleanup_closed(&mut self, confirmed: bool) {
        self.window().set_cleanup_asking(false);
        if confirmed {
            self.settings.cleanup = self.chosen_rule();
            self.save_settings();
            self.show_rule();
            self.clean_up();
            self.reload(None);
        }
    }

    pub fn keep_audio(&mut self, keep: bool) {
        if let Some(session) = self.session() {
            session.keep_audio = keep;
            let item = session_item(session);
            update_row(&self.session_model, self.current.unwrap(), item);
            self.save_soon();
            self.save_now();
        }
    }

    // -- regular updates --------------------------------------------------

    pub fn tick(&mut self) {
        self.follow_bot();
        self.follow_chat();
        self.announce();
        self.follow_setup();
        self.follow_job();
        self.follow_answer();
        self.follow_recap();
        self.follow_sorting();
        self.follow_search();
        if Instant::now() >= self.steps_due {
            self.show_steps();
        }
        self.follow_keys();
        self.show_sources();
        self.follow_check();
        while let Ok(picked) = self.picked.1.try_recv() {
            self.picked(picked);
        }
        if let Some(recording) = &self.recording {
            self.window().set_clock(format_time(recording.elapsed()).into());
            let errors: Vec<_> = self.rows.iter().filter_map(|row| {
                let error = row.capture.as_ref()?.write_error();
                (!error.is_empty()).then(|| format!("{}: {error}", row.source.name))
            }).filter(|error| !self.reported.contains(error)).collect();
            for error in errors {
                self.warn("A track stopped recording", &error);
                self.message("A track stopped recording", &error);
                self.reported.push(error);
            }
        }
        if self.notes_due.is_some_and(|due| Instant::now() >= due) {
            self.notes_due = None;
            self.save_recording();
        }
        if self.recording.as_ref().is_some_and(|r| r.paused.is_some()) && Instant::now() >= self.remind_due {
            self.remind_due = Instant::now() + REMIND;
            notify("The recording is still paused", "Click “Resume” to go on recording.", true);
        }
        self.follow_backup();
        while let Some((wish, reply)) = self.remote.as_ref().and_then(|remote| remote.wishes.try_recv().ok()) {
            let _ = reply.send(self.fulfil(wish));
        }
        self.watch_sources();
        self.go_on();
        if Instant::now() >= self.info_due {
            self.show_info();
        }
        if self.save_due.is_some_and(|due| Instant::now() >= due) {
            self.save_now();
        }
        if self.play_until.is_some_and(|end| !self.player.playing() || self.player.position() >= end) {
            self.stop_passage();
        }
        self.show_playback();
        self.copied.take_if(|(_, until)| Instant::now() >= *until);
        self.follow_key();
        self.follow_conversion();
        if let Some((.., Dialog::Export(export))) = self.dialogs.front() {
            self.window().set_dialog_progress(export.progress());
            if let Some(error) = export.result() {
                self.dialogs.pop_front();
                self.show_dialog();
                if !error.is_empty() {
                    self.message("Export failed", &error);
                }
            }
        }
    }
}

fn session_item(session: &Session) -> SessionItem {
    let when = session.created.replace('T', " ");
    let when = when.get(..16).unwrap_or(&when);
    SessionItem { title: session.title.as_str().into(),
        details: if cleanup::is_gone(session) { format!("{when} · audio deleted") }
            else { format!("{when} · {}", format_time(session.length())) }.into(),
        kept: session.keep_audio && !cleanup::is_gone(session) }
}

/// Set a row only if it changed, to avoid needless redraws.
fn update_row<T: Clone + PartialEq + 'static>(model: &VecModel<T>, index: usize, item: T) {
    match model.row_data(index) {
        Some(old) if old == item => {}
        Some(_) => model.set_row_data(index, item),
        None => model.push(item),
    }
}

/// Show a notification on the desktop. It's fine if that isn't possible.
fn notify(title: &str, text: &str, important: bool) {
    let mut program = command("notify-send");
    program.args(["-a", "PnP Recorder", "-i", "pnp-recorder", "-u", if important { "critical" } else { "normal" }, "--", title])
        .arg(text.replace('&', "&amp;").replace('<', "&lt;"));
    thread::spawn(move || program.status());
}

/// Open a folder or link in the program that's meant for it.
fn open_outside(target: impl AsRef<std::ffi::OsStr>) {
    let target = target.as_ref().to_owned();
    // Waited for on its own thread, because children end with their thread.
    thread::spawn(move || command("xdg-open").arg(target).status());
}

/// Where notes could go: a folder that Obsidian can open as a vault of its own.
fn suggested_notes() -> PathBuf {
    let documents = command("xdg-user-dir").arg("DOCUMENTS").stdout(Stdio::piped()).output().ok()
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
        .filter(|path| path.is_absolute()).unwrap_or_else(|| home().join("Documents"));
    documents.join("PnP Campaigns")
}

fn free_space(path: &Path) -> Option<f64> {
    let path = path.ancestors().find(|p| p.exists())?;
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: `path` is a valid C string and `stats` a valid place to write to.
    unsafe {
        let mut stats: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut stats) == 0)
            .then(|| stats.f_bavail as f64 * stats.f_frsize as f64 / 1e9)
    }
}

fn connect(window: &AppWindow, app: &Shared) {
    /// Forward a window callback to a method on the app.
    macro_rules! on {
        ($setter:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
            let app = app.clone();
            window.$setter(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $app = app.borrow_mut();
                $body;
            });
        }};
    }
    on!(on_toggle_source, |app, index, on| app.toggle_source(index as usize, on));
    on!(on_choose_discord, |app, mode| app.choose_discord(mode));
    on!(on_select_bot_channel, |app, index| app.select_bot_channel(index));
    on!(on_open_bot, |app| app.open_bot());
    on!(on_check_bot, |app| app.check_bot());
    window.on_open_portal(|| open_outside("https://discord.com/developers/applications"));
    on!(on_open_invite, |app| open_outside(app.window().get_bot_invite().as_str()));
    on!(on_toggle_recording, |app| app.toggle_recording());
    on!(on_select_campaign, |app, index| app.select_campaign(index));
    on!(on_new_campaign, |app| {
        app.window().set_dialog_value("".into());
        app.ask("New campaign", "What is it called?", "Add", Dialog::NewCampaign);
    });
    on!(on_remove_campaign, |app| app.remove_campaign());
    on!(on_number_edited, |app| app.show_default_title());
    on!(on_select_filter, |app, index| app.select_filter(index));
    on!(on_toggle_pause, |app| app.toggle_pause());
    on!(on_add_note, |app, text| app.add_note(&text));
    on!(on_note_category_selected, |app, index| app.note_category_selected(index));
    on!(on_private_category_toggled, |app, index, on| app.private_category_toggled(index as usize, on));
    on!(on_chat_toggled, |app, on| app.chat_toggled(on));
    on!(on_chat_limit_selected, |app, index| app.chat_limit_selected(index as usize));
    on!(on_approve_summary, |app| app.approve_summary());
    on!(on_live_notes_edited, |app, text| app.live_notes_edited(&text));
    on!(on_mark, |app, text| app.mark(&text));
    on!(on_choose_folder, |app| app.choose_folder());
    on!(on_select_session, |app, index| app.select_session(index as usize));
    on!(on_edited, |app, title, notes| app.edited(&title, &notes));
    on!(on_set_volume, |app, index, volume| app.set_mix(index as usize, Some(volume), None));
    on!(on_set_muted, |app, index, muted| app.set_mix(index as usize, None, Some(muted)));
    // Deferred, because layout can happen while the app is already borrowed.
    let resized = app.clone();
    window.on_wave_resized(move || {
        let app = resized.clone();
        slint::Timer::single_shot(Duration::ZERO, move || app.borrow_mut().show_timeline());
    });
    on!(on_seek_view, |app, at| { let time = app.view.time_at(f64::from(at)); app.seek(time) });
    on!(on_zoom, |app, at, delta| app.change_view(|v| v.zoom(f64::from(at), f64::from(delta) / 60.0)));
    on!(on_pan, |app, delta| app.change_view(|v| {
        v.set(v.start - f64::from(delta) / 60.0 * v.span * 0.1, v.span);
    }));
    on!(on_scroll_to, |app, at| app.change_view(|v| v.set(f64::from(at) * (v.length - v.span), v.span)));
    on!(on_toggle_play, |app| app.toggle_play());
    on!(on_skip, |app, seconds| { let time = app.position() + f64::from(seconds); app.seek(time) });
    on!(on_set_speed, |app, index| app.set_speed(index as usize));
    on!(on_add_marker, |app| app.add_marker());
    on!(on_jump_marker, |app, index| {
        if let Some(time) = app.session().and_then(|s| Some(s.markers.get(index as usize)?.time)) {
            app.seek(time);
        }
    });
    on!(on_rename_marker, |app, index, text| app.rename_marker(index as usize, &text));
    on!(on_remove_marker, |app, index| app.remove_marker(index as usize));
    on!(on_open_encryption, |app| app.open_encryption());
    on!(on_encryption_edited, |app| app.encryption_edited());
    on!(on_copy_key, |app| app.copy_key());
    on!(on_show_key, |app| app.show_key());
    on!(on_add_key, |app, text| app.add_key(&text));
    on!(on_encryption_closed, |app, confirmed| app.encryption_closed(confirmed));
    on!(on_open_cleanup, |app| app.open_cleanup());
    on!(on_cleanup_edited, |app| app.cleanup_edited());
    on!(on_cleanup_closed, |app, confirmed| app.cleanup_closed(confirmed));
    on!(on_keep_audio_toggled, |app, keep| app.keep_audio(keep));
    on!(on_set_character, |app, index, name| app.set_role(index as usize, Some(&name), None));
    on!(on_set_gm, |app, index, on| app.set_role(index as usize, None, Some(on)));
    on!(on_rename_track, |app, index, name| app.rename_track(index as usize, &name));
    on!(on_summary_edited, |app, text| app.summary_edited(&text));
    on!(on_open_summary, |app| app.open_summary());
    on!(on_summary_service_selected, |app, index| app.select_summary_service(index as usize));
    on!(on_edit_campaign, |app| app.edit_campaign());
    on!(on_edit_session_campaign, |app| app.edit_session_campaign());
    on!(on_campaign_closed, |app, confirmed| app.campaign_closed(confirmed));
    on!(on_prompt_edited, |app, text| app.prompt_edited(&text));
    on!(on_restore_prompt, |app| app.restore_prompt());
    on!(on_select_asked, |app, index| app.select_asked(index as usize));
    on!(on_ask_question, |app| app.ask_question());
    on!(on_cancel_question, |app| app.cancel_question());
    on!(on_clear_asked, |app| app.clear_asked());
    on!(on_open_move, |app| app.open_move());
    on!(on_move_selected, |app| app.move_selected());
    on!(on_move_edited, |app| app.move_edited());
    on!(on_move_closed, |app, confirmed| app.move_closed(confirmed));
    on!(on_open_correct, |app, index| app.open_correct(index));
    on!(on_correct_edited, |app| app.correct_edited());
    on!(on_correct_closed, |app, confirmed| {
        let checking = confirmed && !app.window().get_correct_position().is_empty();
        app.correct_closed(confirmed);
        if checking {
            app.next_passage();
        }
    });
    on!(on_open_recap, |app, preparing| app.open_recap(if preparing { Look::Preparation } else { Look::Recap }));
    on!(on_open_story, |app| app.open_recap(Look::Story));
    on!(on_open_check, |app| app.open_check());
    on!(on_open_steps, |app| app.show_steps());
    on!(on_do_step, |app, index| app.do_step(index as usize));
    on!(on_skip_step, |app, index| app.skip_step(index as usize));
    on!(on_ask_auto, |app| app.ask_auto());
    on!(on_cancel_auto, |app| app.cancel_auto());
    on!(on_open_opinion, |app| app.open_opinion());
    on!(on_search_edited, |app| app.search_edited());
    on!(on_open_hit, |app, index| app.open_hit(index as usize));
    on!(on_name_toggled, |app, index, on| app.name_toggled(index as usize, on));
    on!(on_names_closed, |app, confirmed| app.names_closed(confirmed));
    on!(on_skip_passage, |app| app.skip_passage());
    on!(on_play_passage, |app| app.play_passage());
    on!(on_offer_decided, |app, index, accept| app.offer_decided(index as usize, accept));
    on!(on_write_recap, |app| app.write_recap());
    on!(on_cancel_recap, |app| app.cancel_recap());
    on!(on_close_recap, |app| app.close_recap());
    on!(on_open_threads, |app| app.open_threads());
    on!(on_open_pages, |app| app.open_pages());
    on!(on_ask_for_pages, |app| app.ask_for_pages());
    on!(on_page_toggled, |app, index, on| app.page_toggled(index as usize, on));
    on!(on_page_edited, |app, index, text| app.page_edited(index as usize, &text));
    on!(on_add_pages, |app| app.add_pages());
    on!(on_keep_summary_texts, |app| app.keep_summary_texts());
    on!(on_summary_closed, |app, confirmed| app.summary_closed(confirmed));
    on!(on_settings_opened, |app| app.settings_opened());
    on!(on_check_sound, |app| app.check_sound(check::LENGTH));
    on!(on_open_statistics, |app| app.show_statistics());
    on!(on_announce_toggled, |app, on| app.announce_toggled(on));
    on!(on_account_selected, |app, index| app.account_selected(index.max(0) as usize));
    on!(on_recorder_edited, |app, name| app.recorder_edited(&name));
    on!(on_privacy_moved, |app, level| app.set_privacy(level as usize));
    on!(on_settings_changed, |app| app.settings_changed());
    on!(on_save_service_key, |app| app.save_key(false));
    on!(on_save_summary_key, |app| app.save_key(true));
    on!(on_notes_use_suggestion, |app| app.use_notes(Some(suggested_notes())));
    on!(on_notes_create_structure, |app| app.create_structure());
    on!(on_open_import, |app| app.open_import());
    on!(on_sort_import, |app| app.ask_to_sort());
    on!(on_cancel_sorting, |app| app.end_sorting("You cancelled it."));
    on!(on_open_sorted, |app| app.open_sorted());
    on!(on_discard_sorted, |app| app.discard_sorted());
    on!(on_save_preparation, |app| app.save_preparation());
    on!(on_close_import, |app| app.close_import());
    on!(on_choose_import, |app, folder| app.choose_import(folder));
    on!(on_change_import, |app| app.change_import());
    on!(on_toggle_import, |app, index, on| app.toggle_import(Some(index), on));
    on!(on_toggle_all_import, |app, on| app.toggle_import(None, on));
    on!(on_import_notes, |app| app.import_notes());
    window.set_can_change_shortcuts(std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE")));
    window.on_change_shortcuts(|| drop(thread::spawn(|| command("systemsettings").arg("kcm_keys").status())));
    on!(on_choose_backup, |app| app.choose_backup());
    on!(on_stop_backup, |app| app.use_backup(None));
    on!(on_notes_choose, |app| app.choose_notes());
    on!(on_notes_open, |app| app.open_note());
    on!(on_notes_stop, |app| app.use_notes(None));
    on!(on_open_transcribe, |app| app.open_transcribe());
    on!(on_service_selected, |app, index| app.select_service(index as usize));
    on!(on_transcribe_closed, |app, confirmed| app.transcribe_closed(confirmed));
    on!(on_cancel_transcribe, |app| app.cancel_job());
    on!(on_silence_selected, |app, index| app.silence_selected(index as usize));
    on!(on_after_changed, |app| app.after_changed());
    on!(on_jump_line, |app, index| app.jump_line(index as usize));
    on!(on_export_mix, |app| app.choose_export());
    on!(on_open_folder, |app| if let Some(session) = app.session() {
        open_outside(&session.folder);
    });
    on!(on_move_to_trash, |app| if let Some(session) = app.session() {
        let text = format!("Move “{}” and its audio to the trash?", session.title);
        app.ask("Move to trash?", &text, "Move to trash", Dialog::Trash);
    });
    on!(on_dialog_closed, |app, confirmed| app.dialog_closed(confirmed));

    let closing = app.clone();
    window.window().on_close_requested(move || {
        let mut app = closing.borrow_mut();
        if app.may_close() {
            app.quit();
            CloseRequestResponse::HideWindow
        } else {
            CloseRequestResponse::KeepWindowShown
        }
    });
}

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Run `every_tick` 20 times a second for as long as the timer lives.
pub fn start_ticking(app: &Shared, mut every_tick: impl FnMut(&mut App) + 'static) -> slint::Timer {
    let timer = slint::Timer::default();
    let app = app.clone();
    timer.start(slint::TimerMode::Repeated, TICK, move || {
        let mut app = app.borrow_mut();
        app.tick();
        every_tick(&mut app);
    });
    timer
}

