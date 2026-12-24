use std::fs;

use pnp_recorder::capture::to_half;
use pnp_recorder::pipewire::{AppProps, Node, Source, classify, plan_links};
use pnp_recorder::session::{Campaign, Session, format_time};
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
fn nobody_is_heard_twice() {
    use pnp_recorder::bot::{mute_backup, track_file};
    let library = std::env::temp_dir().join(format!("pnp-backup-{}", std::process::id()));
    let mut session = Session::create(&library, "Test", None).unwrap();
    let mut add = |name: &str, file: &str, muted| session.tracks.push(
        pnp_recorder::session::Track { name: name.into(), file: file.into(), volume: 1.0, muted });
    add("Discord", "01-discord.flac", false);
    add("Mic", "02-mic.flac", false);
    let own = ["bot-01-me.flac".to_owned()];
    add("Me (Discord)", &own[0], true);
    let muted = |session: &Session| session.tracks.iter().map(|t| t.muted).collect::<Vec<_>>();
    mute_backup(&mut session, "Discord", &own, false);
    assert_eq!(muted(&session), [false, false, true], "only the mixed track has the others");
    session.tracks.push(pnp_recorder::session::Track { name: "Discord".into(),
        file: "bot-02-discord.flac".into(), volume: 1.0, muted: false }); // a player with an awkward name
    mute_backup(&mut session, "Discord", &own, false);
    assert_eq!(muted(&session), [true, false, true, false]);
    mute_backup(&mut session, "Discord", &own, true);
    assert_eq!(muted(&session), [false, false, true, true]);

    assert_eq!(track_file(&session.folder, "Zoë!"), "bot-01-zo.flac");
    std::fs::write(session.folder.join("bot-01-zo.flac"), "").unwrap();
    assert_eq!(track_file(&session.folder, "../../Ben"), "bot-02-ben.flac");
    std::fs::remove_dir_all(library).unwrap();
}
