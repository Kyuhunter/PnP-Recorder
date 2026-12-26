use std::fs;

use pnp_recorder::capture::to_half;
use pnp_recorder::cleanup::{Mode, Rule, audio, describe, is_gone};
use pnp_recorder::pipewire::{AppProps, Node, Source, classify, plan_links};
use pnp_recorder::privacy::{Level, place};
use pnp_recorder::session::{Campaign, Session, Track, days_ago, format_time};
use pnp_recorder::waveform::View;

fn stream(app: &str, binary: &str) -> Node {
    Node { class: "Stream/Output/Audio".into(), app: AppProps { app: app.into(), binary: binary.into(),
        ..Default::default() }, ..Default::default() }
}

#[test]
fn discord_is_recognised_in_all_its_forms() {
    let discord = Some(Source::discord());
    assert_eq!(classify(&stream("WEBRTC VoiceEngine", ""), None), discord);
    assert_eq!(classify(&stream("Chromium", "Discord"), None), discord);
    let flatpak = AppProps { portal_id: "com.discordapp.Discord".into(), ..Default::default() };
    assert_eq!(classify(&stream("Chromium", ""), Some(&flatpak)), discord);
}

#[test]
fn other_streams_are_told_apart() {
    assert_eq!(classify(&stream("Firefox", "firefox"), None).unwrap().key, "app:firefox");
    let own = Node { name: "dndrec-playback".into(), ..stream("PnP Recorder", "") };
    assert_eq!(classify(&own, None), None);
    assert_eq!(classify(&Node { class: "Stream/Input/Audio".into(), ..Default::default() }, None), None);
}

#[test]
fn channels_are_linked_sensibly() {
    let inputs = [(10, "FL"), (11, "FR")];
    assert_eq!(plan_links(&[(1, "FL"), (2, "FR")], &inputs), [(1, 10), (2, 11)]);
    assert_eq!(plan_links(&[(1, "MONO")], &inputs), [(1, 10), (1, 11)]);
    assert_eq!(plan_links(&[(1, "FL")], &inputs), [(1, 10), (1, 11)]);
    assert_eq!(plan_links(&[(1, "RL"), (2, "RR"), (3, "FC")], &inputs), [(1, 10), (2, 11), (3, 10), (3, 11)]);
}

#[test]
fn a_session_survives_a_crash_and_a_round_trip() {
    let library = std::env::temp_dir().join(format!("dndrec-session-{}", std::process::id()));
    let session = Session::create(&library, "Crash", None).unwrap();
    // As written by the earlier Python version, with a track cut short.
    fs::write(session.folder.join("session.json"), r#"{"title": "Crash", "created": "2026-12-23T20:00:00",
        "duration": null, "notes": "", "markers": [{"time": 5.0, "text": "B"}],
        "tracks": [{"name": "Änne", "file": "01-nne.flac", "volume": 1.0, "muted": false}]}"#).unwrap();
    fs::write(session.folder.join("01-nne.peaks"), [0u8; 2 * 20 * 90]).unwrap();
    let mut loaded = Session::load(&session.folder).unwrap();
    assert_eq!(loaded.length(), 90.0);
    assert_eq!(loaded.add_marker(2.0, "A"), 0);
    loaded.save().unwrap();
    assert_eq!(Session::list(&library)[0].markers, loaded.markers);
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn campaign_sessions_are_named_and_remembered() {
    let library = std::env::temp_dir().join(format!("dndrec-campaign-{}", std::process::id()));
    let campaign = Some(Campaign { name: "Curse of Strahd".into(), number: 12 });
    let session = Session::create(&library, "", campaign.clone()).unwrap();
    let date = session.created.split('T').next().unwrap();
    assert_eq!(session.title, format!("Curse of Strahd #12 - {date}"));
    assert_eq!(Session::load(&session.folder).unwrap().campaign, campaign);
    assert_eq!(Session::create(&library, "Finale", campaign).unwrap().title, "Finale");
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn the_timeline_zooms_around_the_pointer_and_finds_peaks() {
    let mut view = View::new(4.0 * 3600.0);
    let target = view.time_at(0.25);
    (0..30).for_each(|_| view.zoom(0.25, 1.0));
    assert!((view.time_at(0.25) - target).abs() < 0.01);
    assert!(view.span < 30.0);
    (0..60).for_each(|_| view.zoom(0.25, -1.0));
    assert_eq!(view, View::new(4.0 * 3600.0));

    let mut peaks = vec![0u16; 4 * 3600 * 20];
    peaks[2 * 3600 * 20] = to_half(0.5);
    let columns = view.columns(&peaks, 800);
    assert_eq!(columns.iter().position(|p| *p > 0.0), Some(400));
    assert_eq!(columns.iter().filter(|p| **p > 0.0).count(), 1);
    assert!(view.ticks(800.0).count() <= 10);
    assert_eq!(format_time(3725.9), "1:02:05");
}

#[test]
fn player_files_never_clash() {
    use pnp_recorder::bot::track_file;
    let folder = std::env::temp_dir().join(format!("pnp-files-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    assert_eq!(track_file(&folder, "Zoë!", false), "bot-01-zo.flac");
    std::fs::write(folder.join("bot-01-zo.flac"), "").unwrap();
    assert_eq!(track_file(&folder, "../../Ben", true), "bot-02-ben.pnpa");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn given_names_are_kept_for_the_next_session() {
    let library = std::env::temp_dir().join(format!("pnp-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let campaign = |name: &str| Some(Campaign { name: name.into(), number: 1 });
    let add = |created: &str, name: &str, track: &str, identity: &str, given: &str| {
        let mut session = Session::create(&library, "", campaign(name)).unwrap();
        session.created = created.into();
        session.tracks.push(Track::new(track, "a.flac".into(), identity.into()));
        session.rename_track(0, given);
        session.save().unwrap();
    };
    add("2026-01-01", "Strahd", "Ben", "discord:1", " Thorin ");
    add("2026-01-02", "Avernus", "Ben", "discord:1", "Elena");
    add("2026-01-03", "Avernus", "Ana", "", "Mira"); // from before people had identities
    add("2026-01-04", "Avernus", "Cid", "discord:3", "Cid"); // the same as the default
    let mut next = Session::create(&library, "", campaign("Strahd")).unwrap();
    assert_eq!(next.usual_name("discord:1", "Ben has a new name").as_deref(), Some("Thorin"));
    assert_eq!(next.usual_name("discord:2", "Ana").as_deref(), Some("Mira"));
    assert_eq!(next.usual_name("discord:3", "Cid"), None);
    assert_eq!(next.usual_name("discord:4", "Ben"), None); // someone else
    next.campaign = campaign("New");
    assert_eq!(next.usual_name("discord:1", "Ben").as_deref(), Some("Elena")); // the latest

    next.tracks = vec![Track { mic: true, ..Track::new("USB Mic", "1.flac".into(), "mic:x".into()) },
        Track::new("Ana (Discord)", "2.flac".into(), "discord:2".into())];
    let speakers = |s: &Session| s.tracks.iter().map(|t| s.speaker(t).to_owned()).collect::<Vec<_>>();
    assert_eq!(speakers(&next), ["Ana", "Ana"]);
    next.rename_track(1, "Game master");
    assert_eq!(speakers(&next), ["Game master", "Game master"]);
    next.rename_track(1, "");
    next.rename_track(0, "Me");
    assert_eq!(speakers(&next), ["Me", "Ana"]);

    // The name from the settings comes before that of the device or Discord, but after given ones.
    next.recorder = "Dana".into();
    assert_eq!(speakers(&next), ["Me", "Dana"]);
    next.rename_track(0, "");
    assert_eq!(speakers(&next), ["Dana", "Dana"]);
    assert_eq!(next.people(), ["Dana"]);
    next.rename_track(1, "Mira");
    assert_eq!(speakers(&next), ["Mira", "Mira"]);
    next.tracks[1] = Track::new("Ben", "2.flac".into(), "discord:1".into());
    assert_eq!(speakers(&next), ["Dana", "Ben"]); // others keep theirs
    next.tracks.push(Track { mic: true, ..Track::new("Webcam", "3.flac".into(), "mic:y".into()) });
    assert_eq!(speakers(&next), ["USB Mic", "Ben", "Webcam"]); // whose is whose?
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn only_audio_that_is_due_is_deleted() {
    let library = std::env::temp_dir().join(format!("pnp-cleanup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let add = |title: &str, campaign: &str, created: String, keep: bool| {
        let campaign = (!campaign.is_empty()).then(|| Campaign { name: campaign.into(), number: 1 });
        let mut session = Session::create(&library, title, campaign).unwrap();
        (session.created, session.keep_audio) = (created, keep);
        for file in ["1.flac", "../outside.flac", "session.json", "missing.flac"] {
            session.tracks.push(Track::new("A", file.into(), String::new()));
        }
        fs::write(session.folder.join("1.flac"), "audio").unwrap();
        session.save().unwrap();
    };
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("outside.flac"), "not ours").unwrap();
    for (i, days) in [0, 5, 29, 31, 400].into_iter().enumerate() {
        add(&format!("S{i}"), "Strahd", days_ago(days), i == 3);
        add(&format!("A{i}"), if i < 2 { "Avernus" } else { "" }, days_ago(days), false);
    }
    add("undated", "", String::new(), false);
    let due_if = |mode, days, sessions, wait| {
        let due = Rule { mode, days, sessions, wait }.due(Session::list(&library));
        let mut titles: Vec<_> = due.iter().map(|s| s.title.clone()).collect();
        titles.sort();
        titles
    };
    let due = |mode, days, sessions| due_if(mode, days, sessions, false);
    assert!(due(Mode::Never, 1, 1).is_empty() && Rule::default().mode == Mode::Never);
    assert_eq!(due(Mode::Days, 30, 1), ["A3", "A4", "S4"]); // S3 is protected
    assert_eq!(due(Mode::Sessions, 1, 2), ["S2", "S4"]);
    assert_eq!(due(Mode::Sessions, 1, 0), ["A1", "S1", "S2", "S4"]); // never the latest

    // Without a transcript, the text would be lost as well.
    assert!(due_if(Mode::Sessions, 1, 0, true).is_empty() && Rule::default().wait);
    assert!(serde_json::from_str::<Rule>(r#"{"mode": "sessions", "sessions": 3}"#).unwrap().wait, "also for older settings");
    let oldest = Session::list(&library).into_iter().find(|s| s.title == "S4").unwrap();
    fs::write(oldest.folder.join("transcript.json"), "{}").unwrap();
    assert_eq!(due_if(Mode::Sessions, 1, 0, true), ["S4"]);
    assert_eq!(describe(&[], 2), "Right now, nothing would be deleted. 2 sessions would be due, but have no transcript yet.");

    let session = Session::list(&library).remove(0);
    assert_eq!(audio(&session), [session.folder.join("1.flac")]); // nothing else is ever touched
    fs::remove_file(session.folder.join("1.flac")).unwrap();
    fs::remove_file(library.join("outside.flac")).unwrap();
    let mut session = Session::load(&session.folder).unwrap();
    session.tracks.retain(|t| t.file.ends_with("flac"));
    assert!(is_gone(&session) && audio(&session).is_empty());
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn the_bot_never_joins_a_strangers_call() {
    use pnp_recorder::bot::{VoiceChannel, pick_channel};
    let channel = |id, people| VoiceChannel { id, name: format!("{id}"), people, members: Vec::new() };
    let channels = [channel(1, 0), channel(2, 3), channel(3, 3)];
    assert_eq!(pick_channel(&channels, Some(1)), Some(0));
    assert_eq!(pick_channel(&channels, Some(9)), None); // gone, so don't guess
    assert_eq!(pick_channel(&channels, None), Some(1));
    assert_eq!(pick_channel(&[], None), None);
}

#[test]
fn words_are_replaced_whole() {
    use pnp_recorder::transcript::replace_word;
    let replace = |text| replace_word(text, "Strad", "Strahd");
    assert_eq!(replace("Strad, Strads Schloss, Stradivari. (Strad)"), ("Strahd, Strahds Schloss, Stradivari. (Strahd)".into(), 3));
    assert_eq!(replace("Bistrad strad"), ("Bistrad strad".into(), 0));
    assert_eq!(replace_word("Ö Ü Ö", "Ö", ""), (" Ü ".into(), 2));
    assert_eq!(replace_word("text", "", "x"), ("text".into(), 0));
}

#[test]
fn a_session_can_get_a_campaign_later() {
    let folder = std::env::temp_dir().join(format!("pnp-move-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let mut session = Session::create(&folder, "", None).unwrap();
    session.move_to(Some(Campaign { name: "Strahd".into(), number: 2 }));
    assert_eq!(session.title, format!("Strahd #2 - {}", &session.created[..10]));
    session.move_to(None);
    assert_eq!(session.title, format!("Session {}", &session.created[..10]));
    session.move_to(Some(Campaign { name: "Strahd".into(), number: 3 }));
    assert!(session.title.starts_with("Strahd #3 - "));
    session.title = "Bot test – General".into();
    session.move_to(Some(Campaign { name: "Other".into(), number: 1 }));
    assert_eq!(session.title, "Bot test – General");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn pauses_are_left_out_of_the_time() {
    use std::{thread::sleep, time::Duration};
    let library = std::env::temp_dir().join(format!("pnp-pause-{}", std::process::id()));
    let mut recording = pnp_recorder::session::Recording::start(&library, "", None).unwrap();
    sleep(Duration::from_millis(50));
    recording.pause(std::iter::empty());
    let length = recording.elapsed();
    sleep(Duration::from_millis(200));
    assert_eq!(recording.elapsed(), length);
    recording.pause(std::iter::empty()); // changes nothing
    recording.resume(std::iter::empty());
    assert!((length..length + 0.1).contains(&recording.elapsed()));
    recording.resume(std::iter::empty());
    assert!(recording.elapsed() < length + 0.1);
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn costs_follow_the_price_list() {
    use pnp_recorder::costs::*;
    let text = |host, model, sent, received| dollars(host, model, Usage { sent, received, seconds: 0.0 }).map(|d| (d * 1e4).round() / 1e4);
    assert_eq!(text("api.anthropic.com", "claude-sonnet-5-6", 100_000, 2000), Some(0.22));
    assert_eq!(text("api.anthropic.com", "claude-sonnet-5-6-20261001", 100_000, 2000), Some(0.22));
    assert_eq!(text("api.anthropic.com", "claude-sonnet-5-7", 100_000, 2000), None);
    assert_eq!(text("api.anthropic.com", "claude-haiku-5-5", 200_000, 1000), Some(0.1025));
    assert_eq!(text("example.com", "claude-sonnet-5-6", 1, 1), None);
    assert_eq!(text("api.openai.com", "gpt-6-sol-pro", 1, 1), None);
    let hour = Usage { seconds: 3600.0, ..Usage::default() };
    assert!((dollars("api.mistral.ai", "voxtral-small-transcribe-3-1", hour).unwrap() - 0.24).abs() < 1e-9);
    assert_eq!((minimum("api.groq.com", "whisper-large-v3-turbo"), minimum("api.openai.com", "gpt-transcribe")), (10.0, 0.0));
    assert_eq!(estimate_text("http://localhost:11434/v1", "x", 9000), "");
    assert_eq!(estimate_text("https://api.mistral.ai/v1", "new", 9000), " The app doesn't know its price.");
    assert_eq!(estimate_text("https://api.anthropic.com/v1", "claude-sonnet-5-6", 240_000), " Costs about $0.20.");

    let entry = |time: &str, what: &str, dollars| Entry { time: time.into(), what: what.into(), host: String::new(),
        model: String::new(), usage: Usage::default(), dollars };
    assert_eq!(overview(&[], "2026-01-02"), "Nothing so far");
    let entries = [entry("2025-11-30", "summaries", Some(1.0)), entry("2025-12-31", "recaps", Some(0.001)),
        entry("2026-01-01", "summaries", Some(0.2)), entry("2026-01-02", "transcripts", Some(0.5)), entry("2026-01-02", "questions", None)];
    assert_eq!(overview(&entries, "2026-01-02T10:00:00"), "This month: $0.70 (summaries $0.20, transcripts $0.50)\n\
        Last month: less than $0.01\nIn total: $1.70 (recaps less than $0.01, summaries $1.20, transcripts $0.50)\n\
        Not included: 1 request to models whose price the app doesn't know");
}

#[test]
fn only_text_is_backed_up() {
    use pnp_recorder::backup::{self, Campaigns};
    let run = |library: &std::path::Path, target: &std::path::Path| backup::run(library, &Campaigns::default(), target);
    let root = std::env::temp_dir().join(format!("pnp-backup-{}", std::process::id()));
    let (library, copy) = (root.join("library"), root.join("copy"));
    let session = Session::create(&library, "One", None).unwrap();
    for file in ["transcript.txt", "summary.md", "01-mic.flac", "01-mic.pnpa", "01-mic.peaks", "transcript.partial"] {
        fs::write(session.folder.join(file), "first").unwrap();
    }
    fs::create_dir(library.join("no session")).unwrap();
    fs::write(library.join("no session/a.txt"), "").unwrap();
    assert!(run(&library, &copy).unwrap_err().contains("not available") && !copy.exists());
    assert!(run(&library, &library.join("x")).is_err() && run(&library, &root).is_err());
    fs::create_dir(&copy).unwrap();
    assert_eq!(run(&library, &copy), Ok(3));
    assert_eq!(run(&library, &copy), Ok(0));
    fs::write(session.folder.join("summary.md"), "later").unwrap(); // as long as before
    fs::remove_file(session.folder.join("transcript.txt")).unwrap();
    assert_eq!(run(&library, &copy), Ok(1));
    let copy = copy.join(session.folder.file_name().unwrap());
    assert_eq!(fs::read_to_string(copy.join("summary.md")).unwrap(), "later");
    assert_eq!(fs::read_dir(&copy).unwrap().count(), 3, "what is gone stays in the backup");
    assert_eq!(Session::load(&copy).unwrap().title, "One");
    // Pages and descriptions of campaigns, but nothing else from the folder for notes.
    let notes = root.join("notes");
    for file in ["Curse/Characters/Strahd.md", "Curse/map.png", "Diary/Me.md", "Loose.md"] {
        fs::create_dir_all(notes.join(file).parent().unwrap()).unwrap();
        fs::write(notes.join(file), "first").unwrap();
    }
    let about = pnp_recorder::summary::About { setting: "A gothic land".into(), ..Default::default() };
    let campaigns = Campaigns { names: vec!["Curse".into(), "Unused".into()], notes: Some(notes.clone()),
        about: [("Curse".into(), about), ("Unused".into(), Default::default())].into() };
    let copy = root.join("copy");
    assert_eq!(backup::run(&library, &campaigns, &copy), Ok(2));
    assert_eq!(backup::run(&library, &campaigns, &copy), Ok(0));
    assert_eq!(fs::read_to_string(copy.join("Campaign descriptions/Curse.md")).unwrap(), "# Curse\n\n## Setting\n\nA gothic land\n");
    assert_eq!(fs::read_to_string(copy.join("Campaign pages/Curse/Characters/Strahd.md")).unwrap(), "first");
    assert!(!copy.join("Campaign pages/Diary").exists() && !copy.join("Campaign pages/Loose.md").exists());
    assert!(!copy.join("Campaign pages/Curse/map.png").exists());
    assert!(backup::check(&library, Some(&notes), &notes.join("Curse")).unwrap_err().contains("notes"));
    fs::remove_dir_all(&notes).unwrap(); // such as a drive that isn't connected
    assert!(backup::run(&library, &campaigns, &copy).unwrap_err().contains("not available"));
    assert!(copy.join("Campaign pages/Curse/Characters/Strahd.md").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn corrections_are_remembered() {
    let mut about = pnp_recorder::summary::About { corrections: "Strad = Strahd\nnonsense\nBarova -> Barovia\n= x".into(), ..Default::default() };
    let pairs = |list: &[(&str, &str)]| list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    assert_eq!(about.corrections(), pairs(&[("Strad", "Strahd"), ("Barova", "Barovia")]));
    about.remember("Irena", "Ireena");
    about.remember("Strad", "Stradivari"); // another opinion
    about.remember("Barovia", "Barova"); // the other way round
    assert_eq!(about.corrections(), pairs(&[("Irena", "Ireena"), ("Strad", "Stradivari"), ("Barovia", "Barova")]));
    assert!(about.corrections.contains("nonsense") && about.text().is_empty());
}

#[test]
fn sessions_of_older_versions_can_be_opened() {
    let folder = std::env::temp_dir().join(format!("pnp-older-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("session.json"), r#"{"title": "Old", "created": "2025-01-01T10:00:00", "duration": 1.0,
        "notes": "", "tracks": [], "markers": []}"#).unwrap();
    assert_eq!(Session::load(&folder).unwrap().title, "Old");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn the_privacy_setting_decides_which_services_may_be_used() {
    let services = |level: Level| -> Vec<&str> {
        pnp_recorder::summary::SERVICES.iter().filter(|s| level.allows(s.1, s.2)).map(|s| s.0).collect()
    };
    assert_eq!(services(Level::World).len(), 7);
    assert_eq!(services(Level::Eu), ["Mistral", "IONOS", "STACKIT", "Ollama on this computer"]);
    assert_eq!(services(Level::Germany), ["IONOS", "Ollama on this computer"]);
    assert_eq!(services(Level::Local), ["Ollama on this computer"]);
    let speech: Vec<_> = pnp_recorder::transcript::SERVICES.iter().map(|s| place(s.1, s.2)).collect();
    assert_eq!(speech, [Level::World, Level::World, Level::Eu, Level::Germany]);

    assert_eq!(place("http://127.0.0.1:8080/v1", "whisper"), Level::Local);
    assert_eq!(place("http://[::1]:8080/v1", "whisper"), Level::Local);
    assert_eq!(place("https://eu.api.openai.com/v1", "gpt-transcribe"), Level::Eu);
    // Ollama runs these on its own servers.
    assert_eq!(place("http://localhost:11434/v1", "gpt-oss:120b-cloud"), Level::World);
    assert!(Level::Local.check("http://localhost:11434/v1", "kimi:cloud").unwrap_err().contains("Ollama's servers"));
    // Addresses that only look right.
    for url in ["https://api.mistral.ai.example.com/v1", "https://example.com/api.mistral.ai", "https://localhost.example.com/v1",
        "https://api.mistral.ai@example.com/v1", "https://example.com#api.mistral.ai", "http://api.mistral.ai/v1",
        "https://us.api.mistral.ai/v1", "https://127.0.0.1.example.com/v1", ""] {
        assert_eq!(place(url, "model"), Level::World, "{url}");
        assert!(Level::Eu.check(url, "model").is_err() && Level::World.check(url, "model").is_ok());
    }
    // Everybody starts with what was possible before.
    let old = pnp_recorder::settings::Settings::read(b"{}").unwrap();
    assert_eq!(old.privacy, Level::World);
    assert!(pnp_recorder::settings::Settings::read(br#"{"privacy":"germany"}"#).unwrap().privacy == Level::Germany);
}

#[test]
fn speaking_time_is_counted_per_person() {
    use pnp_recorder::statistics::{campaign, speakers};
    let library = std::env::temp_dir().join(format!("pnp-statistics-{}", std::process::id()));
    let mut session = Session::create(&library, "A", Some(Campaign { name: "C".into(), number: 1 })).unwrap();
    // Seconds of quiet and speech, one after the other.
    let peaks = |times: &[usize]| times.iter().enumerate()
        .flat_map(|(i, seconds)| std::iter::repeat_n(to_half([0.001, 0.4][i % 2]), seconds * 20)).collect::<Vec<_>>();
    for (name, muted) in [("Ben", false), ("Ana", false), ("Ben", false), ("Copy", true), ("Cleo", false)] {
        session.tracks.push(Track { muted, ..Track::new(name, format!("{}.flac", session.tracks.len()), name.into()) });
    }
    session.duration = Some(100.0);
    let all = speakers(&session, &[peaks(&[10, 10, 40]), peaks(&[5, 30, 25]), peaks(&[5, 10, 45]), peaks(&[0, 60]), peaks(&[60])]);
    assert!(all.iter().map(|s| (s.name.as_str(), s.track)).eq([("Ana", 1), ("Ben", 0), ("Cleo", 4)]), "{all:?}");
    assert!((all[0].seconds - 30.0).abs() < 1.0 && (all[1].seconds - 20.0).abs() < 1.0 && all[2].seconds == 0.0, "{all:?}");
    assert!((all.iter().map(|s| s.share).sum::<f64>() - 1.0).abs() < 1e-9 && (all[0].share - 0.6).abs() < 0.02);
    assert_eq!(campaign([&session, &session].into_iter(), "C"), (2, 200.0));
    assert_eq!(campaign([&session].into_iter(), ""), (0, 0.0));
    let nobody = speakers(&session, &[]);
    assert!(nobody.is_empty());
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn the_sound_check_finds_bad_sources() {
    use pnp_recorder::check::Heard;
    use pnp_recorder::pipewire::Kind;
    let verdict = |peaks: &[f32], kind, problem| {
        let mut heard = Heard::default();
        peaks.iter().for_each(|peak| heard.add(*peak));
        heard.verdict("X", kind, problem)
    };
    assert_eq!(verdict(&[0.01, 0.3], Kind::Mic, ""), (true, "X: sounds good.".into()));
    for (peaks, word) in [(&[0.0, 0.0][..], "silent"), (&[0.01, 0.02], "very quiet"), (&[0.99, 0.5, 1.0], "distorted")] {
        let (fine, text) = verdict(peaks, Kind::Mic, "");
        assert!(!fine && text.contains(word), "{text}");
    }
    assert!(verdict(&[0.99, 0.5], Kind::Mic, "").0); // once can happen
    assert!(verdict(&[0.0], Kind::App, "").0 && verdict(&[0.02], Kind::Out, "").0);
    assert_eq!(verdict(&[0.3], Kind::Mic, "not connected."), (false, "X: not connected.".into()));
    assert!(verdict(&[], Kind::App, "not playing anything right now.").0);
}

#[test]
fn characters_belong_to_a_person_in_a_campaign() {
    let library = std::env::temp_dir().join(format!("pnp-roles-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let session = |name: &str| Session::create(&library, "", (!name.is_empty()).then(|| Campaign { name: name.into(), number: 1 })).unwrap();
    let mut first = session("Strahd");
    first.tracks = vec![Track { mic: true, ..Track::new("USB Mic", "1.flac".into(), "mic:x".into()) },
        Track::new("Ana (Discord)", "2.flac".into(), "discord:2".into()), Track::new("Ben", "3.flac".into(), "discord:1".into()),
        Track::new("Music", "4.flac".into(), "app:music".into())];
    // The microphone and the Discord track are of the same person.
    assert_eq!(first.set_role(1, "", true), [0, 1]);
    assert_eq!(first.set_role(2, " Thorin ", false), [2]);
    assert!(first.set_role(9, "X", false).is_empty());
    first.rename_track(2, "Benjamin");
    let labels = |s: &Session| s.tracks.iter().map(|t| s.label(t)).collect::<Vec<_>>();
    assert_eq!(labels(&first), ["Ana (GM)", "Ana (GM)", "Benjamin (Thorin)", "Music"]);
    let spoken = |s: &Session| s.tracks.iter().map(|t| s.in_game_name(t).to_owned()).collect::<Vec<_>>();
    assert_eq!(spoken(&first), ["GM", "GM", "Thorin", "Music"]);
    assert_eq!(first.cast(), "Ana is the game master, Benjamin plays Thorin");
    assert_eq!(first.roles(), [("Ana", "", true), ("Benjamin", "Thorin", false)]);
    first.save().unwrap();
    assert_eq!(labels(&Session::load(&first.folder).unwrap()), labels(&first));

    let ben = || Track::new("ben_2", "a.flac".into(), "discord:1".into());
    let mut next = session("Strahd");
    let track = next.with_usual(ben());
    assert_eq!((track.renamed.as_deref(), track.character.as_str(), track.gm), (Some("Benjamin"), "Thorin", false));
    assert!(next.with_usual(Track::new("USB Mic", "b.flac".into(), "mic:x".into())).gm);
    for other in ["Avernus", ""] { // the same person, but someone else to play
        let track = session(other).with_usual(ben());
        assert_eq!((track.renamed.as_deref(), track.character.as_str()), (Some("Benjamin"), ""));
    }
    // The Discord track is new, but the microphone knows who this is.
    next.tracks = vec![Track { mic: true, ..first.tracks[0].clone() }, Track::new("Ana (Discord)", "2.flac".into(), "discord:2".into())];
    assert_eq!(labels(&next), ["Ana (GM)", "Ana (GM)"]);
    next.set_role(0, "Mira", false);
    assert_eq!(labels(&next), ["Ana (Mira)", "Ana (Mira)"]);
    next.rename_track(1, "Mira");
    assert_eq!(labels(&next)[1], "Mira"); // nothing to add
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn models_learn_who_plays_whom() {
    use pnp_recorder::summary::{Material, prompt};
    let library = std::env::temp_dir().join(format!("pnp-cast-{}", std::process::id()));
    let mut session = Session::create(&library, "One", None).unwrap();
    session.tracks = ["Dana", "Ben", "Cleo"].iter().enumerate().map(|(i, name)| Track::new(name, format!("bot-{i}.flac"), name.to_string())).collect();
    let ask = |session: &Session| prompt(&Material { system: "", session, lines: &[], instructions: "", setting: "", previous: "", pages: None });
    let before = ask(&session);
    assert!(before.user.contains("Players: Dana, Ben, Cleo") && !before.system.contains("game master GM"), "{}", before.user);
    session.set_role(0, "", true);
    session.set_role(1, "Thorin", false);
    let after = ask(&session);
    assert!(after.user.contains("Players: Dana is the game master, Ben plays Thorin, Cleo") && after.system.contains("game master GM"), "{}", after.user);
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn transcripts_tell_whom_the_game_master_speaks_as() {
    use pnp_recorder::npcs;
    use pnp_recorder::transcript::{Line, Transcript};
    let library = std::env::temp_dir().join(format!("pnp-npcs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let mut session = Session::create(&library, "One", None).unwrap();
    session.tracks = vec![Track { gm: true, ..Track::new("Dana", "bot-1.flac".into(), "discord:1".into()) },
        Track { character: "Thorin".into(), ..Track::new("Ben", "bot-2.flac".into(), "discord:2".into()) }];
    session.save().unwrap();
    let line = |track: &str, text: &str| Line { start: 0.0, end: 1.0, speaker: String::new(), track: track.into(), text: text.into(), npc: String::new(), unsure: Vec::new(), fixed: false, other: None };
    let folder = session.folder.clone();
    Transcript { model: "x".into(), lines: vec![line("bot-1.flac", "The door opens."), line("bot-2.flac", "Hello?"),
        line("bot-1.flac", "Who goes there?"), line("bot-1.flac", "Bring him back.")], ..Default::default() }.save(&folder).unwrap();
    let load = || Transcript::load_for(&session).unwrap().unwrap();
    assert!(npcs::wanted(&load()));
    let prompt = npcs::prompt(&load(), "By the sea", &["Ilse".into()]);
    assert!(prompt.user.contains("\n0 GM: The door opens.\nThorin: Hello?\n2 GM: Who goes there?"), "{}", prompt.user);
    assert!(prompt.user.contains("By the sea") && prompt.user.contains("<known_names>\nIlse"));

    assert!(npcs::note(&folder, &prompt, &|_| Ok("Sorry".into())).is_err() && npcs::wanted(&load()));
    let mut corrected = load();
    corrected.lines[3].npc = "Jory".into(); // by hand
    corrected.save(&folder).unwrap();
    // Lines of players and lines that don't exist are left alone.
    let answer = r#"Sure: {"npcs": [{"name": " [[Ilse]]\n", "lines": [2, 1, 3, 99]}]}"#;
    npcs::note(&folder, &prompt, &|_| Ok(answer.into())).unwrap();
    let speakers = || load().lines.into_iter().map(|l| l.speaker).collect::<Vec<_>>();
    assert_eq!(speakers(), ["GM", "Thorin", "GM as Ilse", "GM as Jory"]);
    assert!(!npcs::wanted(&load()));
    assert!(fs::read_to_string(folder.join("transcript.txt")).unwrap().contains("GM as Ilse: Who goes there?"));
    let mut transcript = load();
    transcript.replace("Ilse", "Elsa");
    transcript.save(&folder).unwrap();
    assert_eq!(speakers()[2], "GM as Elsa");
    session.set_role(0, "Mira", false); // not the game master after all
    assert_eq!(Transcript::load_for(&session).unwrap().unwrap().lines[2].speaker, "Mira");
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn misheard_names_are_found() {
    use pnp_recorder::spelling::suspects;
    use pnp_recorder::transcript::Line;
    let line = |text: &str| Line { start: 0.0, end: 1.0, speaker: "Ben".into(), track: String::new(), text: text.into(), npc: String::new(), unsure: Vec::new(), fixed: false, other: None };
    let lines = [line("Strad ist in Barofia."), line("Das ist Strads Schloss, und Ireena wartet. Der Strand ist leer."), line("Wir sind in Bar Ovia, sagt Strahds Diener.")];
    let names = ["Strahd von Zarovich", "Barovia", "Ireena", "Jo"].map(String::from);
    let found = suspects(&lines, &names, &[]);
    let short: Vec<_> = found.iter().map(|s| (s.from.as_str(), s.to.as_str(), s.same, s.count)).collect();
    assert_eq!(short, [("Strad", "Strahd", true, 2), ("Bar Ovia", "Barovia", true, 1), ("Barofia", "Barovia", false, 1), ("Strand", "Strahd", false, 1)]);
    assert_eq!(found[0].example, "Strad ist in Barofia.");
    assert_eq!(suspects(&lines, &names, &["Strand".into()]).len(), 3); // was looked at before
    assert!(suspects(&lines, &[], &[]).is_empty());
}

#[test]
fn only_the_greatest_doubts_remain() {
    use pnp_recorder::transcript::{Line, Transcript};
    let lines = (0..100).map(|i| Line { start: f64::from(i), end: 0.0, speaker: String::new(), track: String::new(), text: "Strad came".into(), npc: String::new(),
        unsure: if i % 2 == 0 { vec![("Strad".into(), 0.4 - i as f32 / 1000.0)] } else { Vec::new() }, fixed: false, other: None }).collect();
    let mut transcript = Transcript { lines, ..Default::default() };
    assert_eq!(transcript.doubtful()[..2], [98, 96]);
    transcript.limit_doubts();
    assert_eq!((transcript.doubtful().len(), transcript.lines[0].unsure.len()), (40, 0));
    transcript.replace("Strad", "Strahd"); // that settles it
    assert!(transcript.doubtful().is_empty());
}

#[test]
fn players_can_offer_notes() {
    use pnp_recorder::players::{clean_note, known_as};
    use pnp_recorder::session::{Offer, discord_identity};
    let library = std::env::temp_dir().join(format!("pnp-offers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let mut session = Session::create(&library, "", Some(Campaign { name: "Curse".into(), number: 1 })).unwrap();
    session.tracks = vec![Track { character: "Thorin".into(), ..Track::new("ben_2", "bot-1.flac".into(), discord_identity(8)) }];
    let sessions = [session.clone()];
    assert_eq!((known_as(&sessions, "Curse", 8, "x"), known_as(&sessions, "Curse", 9, "Eve: #1")), ("Thorin".into(), "Eve 1".into()));
    assert_eq!((known_as(&sessions, "Other", 8, " "), clean_note("a\n- %%b")), ("A player".into(), "a - b".into()));

    let offer = |user, text: &str, time| Offer { user, from: "Thorin".into(), text: text.into(), time };
    session.notes = "Mine".into();
    assert!(session.offer(offer(8, "We owe Roe", Some(65.0))) && session.offer(offer(8, "Nonsense", None)) && session.offer(offer(8, "Later", None)));
    session.save().unwrap();
    let mut session = Session::load(&session.folder).unwrap();
    assert_eq!((session.offers.len(), session.notes.as_str()), (3, "Mine")); // not before they are approved
    session.decide(1, false);
    session.decide(0, true);
    session.decide(0, true);
    session.decide(0, true); // there is none
    assert_eq!(session.notes, "Mine\n- 0:01:05 Thorin: We owe Roe\n- Thorin: Later\n");
    assert!((0..10).all(|_| session.offer(offer(8, "x", None))) && !session.offer(offer(8, "x", None)) && session.offer(offer(9, "x", None)));
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn corrections_survive_a_new_transcript() {
    use pnp_recorder::transcript::{Line, Transcript};
    let line = |start: f64, speaker: &str, text: &str| Line { start, end: start + 2.0, speaker: speaker.into(), track: format!("{}.flac", &speaker[..2]),
        text: text.into(), npc: String::new(), unsure: vec![("x".into(), 0.1)], fixed: false, other: None };
    let fresh = || Transcript { lines: vec![line(0.0, "GM", "Ich bin Ilse"), line(1.0, "Ben", "Hallo Strad"), line(5.0, "Ben", "Äh"),
        line(9.0, "Ben", "Gut")], ..Default::default() };
    let mut old = fresh();
    old.lines[0].npc = "Ilse".into();
    old.npcs = true;
    old.correct(1, "Hallo, Graf");
    old.correct(2, "");
    old.correct(2, "Gut"); // looked at, and right
    old.replace_for_good("Ich", "Icke");
    old.lines.iter_mut().for_each(|line| line.track = line.track.replace("flac", "pnpa")); // encrypted in the meantime

    let mut new = fresh();
    new.lines[1].end += 0.4; // a bit different
    new.lines.remove(3); // heard nothing this time
    new.keep(&old, &["GM.pnpa", "Be.pnpa"]);
    let texts: Vec<_> = new.lines.iter().map(|l| (l.text.as_str(), l.npc.as_str(), l.fixed)).collect();
    assert_eq!(texts, [("Icke bin Ilse", "Ilse", false), ("Hallo, Graf", "", true), ("Gut", "", true)]);
    assert!(new.npcs && new.removed.len() == 1);

    let mut new = fresh();
    new.lines.push(line(20.0, "GM", "Neu")); // nobody has looked for NPCs here
    new.keep(&old, &["GM.flac"]);
    assert!(!new.npcs && new.lines[0].npc == "Ilse");
}

#[test]
fn a_second_opinion_settles_or_shows_both() {
    use pnp_recorder::transcript::{Line, Transcript};
    let line = |start: f64, text: &str| Line { start, end: start + 2.0, speaker: "Ben".into(), track: "a".into(), text: text.into(), npc: String::new(),
        unsure: vec![("Strände".into(), 0.1)], fixed: false, other: None };
    let mut transcript = Transcript { lines: vec![line(0.0, "Die Strände."), line(3.0, "Die Schränke")], ..Default::default() };
    assert!(transcript.wants_opinion());
    let spans: Vec<_> = transcript.lines.iter().map(Line::span).collect();
    transcript.compare(&spans[0], "die Strände");
    transcript.compare(&spans[1], "Die Strände");
    assert!(transcript.lines[0].unsure.is_empty() && transcript.lines[0].other.is_none());
    assert_eq!((transcript.lines[1].other.as_deref(), transcript.doubtful()), (Some("Die Strände"), vec![1]));
    assert!(!transcript.wants_opinion());
    transcript.correct(1, "Die Strände");
    assert!(transcript.lines[1].fixed && transcript.lines[1].other.is_none() && transcript.doubtful().is_empty());
}

#[test]
fn the_checklist_tells_what_is_next() {
    use pnp_recorder::steps::{Is, Pages, State, Todo, list};
    let open = |state: &State| list(state).into_iter().filter(|step| step.is == Is::Open).map(|step| step.todo).collect::<Vec<_>>();
    let is = |state: &State, todo| list(state).into_iter().find(|step| step.todo == todo).map(|step| step.is);
    let new = State { pages: Pages::Open, ..State::default() };
    assert_eq!(open(&new), [Todo::Characters, Todo::Transcribe]);
    assert_eq!((is(&new, Todo::Offers), is(&new, Todo::Pages)), (None, Some(Is::Blocked)));
    assert_eq!(is(&State { audio_gone: true, ..State::default() }, Todo::Transcribe), Some(Is::Blocked));
    let heard = State { has_roles: true, has_transcript: true, has_lines: true, check: "2 names", offers: 1, ..State::default() };
    assert_eq!(open(&heard), [Todo::Check, Todo::Offers, Todo::Summarize]);
    assert_eq!(is(&heard, Todo::Pages), None, "no folder for notes");
    let skipped = State { skipped: &[Todo::Check, Todo::Summarize], ..heard };
    assert_eq!((is(&skipped, Todo::Check), is(&skipped, Todo::Summarize)), (Some(Is::Skipped), Some(Is::Open)), "not everything can be skipped");
    let told = State { check: "", offers: 0, has_summary: true, pages: Pages::Waiting(2), ..skipped };
    assert_eq!(open(&told), [Todo::Approve, Todo::Pages]);
    assert_eq!(is(&told, Todo::Check), Some(Is::Done), "it was skipped, but nothing is left");
    assert!(open(&State { approved: true, pages: Pages::Done, ..told }).is_empty());
}
