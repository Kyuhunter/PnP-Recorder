use std::fs;

use pnp_recorder::capture::to_half;
use pnp_recorder::cleanup::{Mode, Rule, audio, is_gone};
use pnp_recorder::pipewire::{AppProps, Node, Source, classify, plan_links};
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
    let due = |mode, days, sessions| {
        let due = Rule { mode, days, sessions }.due(Session::list(&library));
        let mut titles: Vec<_> = due.iter().map(|s| s.title.clone()).collect();
        titles.sort();
        titles
    };
    assert!(due(Mode::Never, 1, 1).is_empty() && Rule::default().mode == Mode::Never);
    assert_eq!(due(Mode::Days, 30, 1), ["A3", "A4", "S4"]); // S3 is protected
    assert_eq!(due(Mode::Sessions, 1, 2), ["S2", "S4"]);
    assert_eq!(due(Mode::Sessions, 1, 0), ["A1", "S1", "S2", "S4"]); // never the latest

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
    let channel = |id, people| VoiceChannel { id, name: format!("{id}"), people };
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
