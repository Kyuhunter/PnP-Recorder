//! Makes the pictures for the documentation, with an invented campaign. Run through docs/screenshots.sh.
//!
//! Everything about the computer it runs on, such as its audio devices, is replaced before a picture is taken.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pnp_recorder::app::{App, AppWindow, HitItem, ImportItem, LineItem, LookupWindow, MessageItem, NoteWindow, NameItem, PageItem, SourceItem, StepItem};
use pnp_recorder::capture::to_half;
use pnp_recorder::session::{Campaign, Marker, Session, Track, discord_identity};
use pnp_recorder::summary::{self, About};
use serde_json::json;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Window};

/// How many values a waveform has per second.
const RATE: f64 = 20.0;
const CAMPAIGN: &str = "The Salt Crown";
const PEOPLE: [&str; 4] = ["Dana", "Ana", "Ben", "Cleo"];
const LABELS: [&str; 4] = ["Dana (GM)", "Ana (Mira)", "Ben (Thorin)", "Cleo (Wren)"];
const SPOKEN: [&str; 4] = ["GM", "Mira", "Thorin", "Wren"];
const CHARACTERS: [&str; 4] = ["", "Mira", "Thorin", "Wren"];
const LINES: [(usize, &str); 12] = [
    (0, "The tide has gone out, and the door of the lighthouse stands open."),
    (2, "I hold my lantern up. Is anyone in there?"),
    (0, "Only the keeper, Ilse. She looks as if she hasn't slept for days."),
    (1, "I sit down next to her. What happened to your brother?"),
    (0, "\"He went down to the drowned chapel, and he took the bell with him.\""),
    (3, "Wait, the bell from the harbour? The one that keeps the fog away?"),
    (0, "She nods. \"Bring him back, and the boat is yours.\""),
    (1, "Then we promise. We go at the next low tide."),
    (2, "I would like it on record that I never agreed to go under water."),
    (3, "Noted. I pack the rope and both of the lamps."),
    (0, "Far out, something rings. Once, and then again."),
    (2, "Of course it does."),
];
const SUMMARY: &str = "The group reached the lighthouse of [[Greywater]] and found its keeper [[Ilse]] alone and exhausted.\n\n\
    ## What happened\n\
    - Ilse's brother [[Joren]] went down to the [[Drowned Chapel]] and took the harbour bell with him.\n\
    - Without the bell, nothing keeps the fog away from the town.\n\
    - Mira packed rope and lamps. Thorin came along under protest.\n\n\
    ## Open\n\
    - The group promised Ilse to bring Joren back at the next low tide. Her boat is the reward.\n\
    - Someone is already ringing the bell, far out at sea.";
const NOTES: &str = "- 0:14:08 Ilse has not slept for days #character\n- 0:31:40 The bell keeps the fog away #lore\n\
    - 0:52:15 Joren rang it himself #character #private\n- 1:20:03 Low tide is at midnight #quest\n";

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Sessions of the invented campaign. Their audio is silence, but the waveforms look like people who talk.
fn fill(library: &Path) {
    for number in 9..=12_u32 {
        let campaign = Campaign { name: CAMPAIGN.into(), number };
        let title = format!("{CAMPAIGN} #{number} - 2026-{:02}-{:02}", 9 + (number - 9), 4 + number);
        let mut session = Session::create(library, &title, Some(campaign)).unwrap();
        session.created = format!("{}T19:0{}:00", &title[title.len() - 10..], number - 9);
        let length = 8100.0 + f64::from(number * 317 % 1000);
        (session.duration, session.keep_audio, session.notes) = (Some(length), number == 10, NOTES.into());
        for (time, text) in [(848.0, "The lighthouse"), (3135.0, "Break"), (4803.0, "Our promise"), (7010.0, "The bell")] {
            session.markers.push(Marker { time, text: text.into() });
        }
        for (i, name) in PEOPLE.iter().enumerate() {
            let file = format!("{}.flac", name.to_lowercase());
            std::fs::copy(library.join("../silence.flac"), session.folder.join(&file)).unwrap();
            let mut seed = u64::from(number) * 77 + i as u64;
            let mut random = move || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 40) as f32 / 16_777_216.0 };
            let (mut left, mut loud) = (0, 0.0);
            let peaks: Vec<u8> = (0..(length * RATE) as usize).flat_map(|_| {
                if left == 0 {
                    let talks = random() < if i == 0 { 0.55 } else { 0.28 };
                    left = ((2.0 + random() * 40.0) * RATE as f32) as usize;
                    loud = if talks { 0.25 + random() * 0.5 } else { 0.0 };
                }
                left -= 1;
                to_half(loud * (0.35 + 0.65 * random())).to_le_bytes()
            }).collect();
            std::fs::write(session.folder.join(file.replace("flac", "peaks")), peaks).unwrap();
            session.tracks.push(Track { character: CHARACTERS[i].into(), gm: i == 0, ..Track::new(name, file, discord_identity(i as u64)) });
        }
        summary::save(&session.folder, SUMMARY).unwrap();
        let lines: Vec<_> = LINES.iter().enumerate().map(|(i, (who, text))| json!({"start": 848.0 + 7.0 * i as f64, "end": 854.0 + 7.0 * i as f64,
            "speaker": SPOKEN[*who], "track": format!("{}.flac", PEOPLE[*who].to_lowercase()), "text": text})).collect();
        std::fs::write(session.folder.join("transcript.json"), json!({"model": "Whisper small", "lines": lines}).to_string()).unwrap();
        session.save().unwrap();
    }
}

fn picture(window: &Window, folder: &Path, name: &str) {
    let image = window.take_snapshot().unwrap();
    let mut data = format!("P6 {} {} 255\n", image.width(), image.height()).into_bytes();
    data.extend(image.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
    std::fs::write(folder.join(format!("{name}.ppm")), data).unwrap();
}

fn source(heading: &str, name: &str, status: &str, checked: bool, level: f32) -> SourceItem {
    SourceItem { heading: heading.into(), name: name.into(), status: status.into(), checked, locked: false, level, clipping: false }
}

/// Replace what comes from this computer.
fn disguise(ui: &AppWindow) {
    ui.set_sources(list(vec![
        source("Other applications", "Firefox", "", false, -1.0),
        source("", "Tabletop Audio", "", true, 0.35),
        source("Microphones", "USB Microphone", "", true, 0.6),
        source("", "Webcam", "", false, -1.0),
        source("Everything playing through a device", "Headphones", "", false, -1.0),
    ]));
    ui.set_info("Saving to ~/Music/PnP Sessions (212 GB free)".into());
    ui.set_folder("~/Music/PnP Sessions".into());
    ui.set_notes_folder("~/Documents/PnP Campaigns".into());
    ui.set_backup_folder("~/Backup/PnP".into());
    ui.set_backup_status("Up to date at 23:14.".into());
    ui.set_default_title(format!("{CAMPAIGN} #13 - 2026-12-27").as_str().into());
    ui.set_costs("This month: $0.34\nLast month: $0.41\nIn total: $1.12".into());
}

fn main() {
    let work = PathBuf::from(std::env::var("DEMO").unwrap());
    fill(&work.join("library"));
    let about = About { system: "Dungeon World".into(), setting: "Greywater is a harbour town that sinks a little deeper every year.".into(),
        characters: "Dana is the game master. Ana plays Mira, a smuggler. Ben plays Thorin, a dwarf who hates water. Cleo plays Wren, a bard.".into(),
        corrections: "Greywarter = Greywater".into(), ..Default::default() };
    let settings = json!({"library": work.join("library"), "campaign": CAMPAIGN, "campaigns": [CAMPAIGN], "campaign_about": {CAMPAIGN: about}});
    std::fs::write(work.join("config/pnp-recorder/settings.json"), settings.to_string()).unwrap();
    // Without ticking, nothing changes what is shown.
    let (window, _app) = App::start().unwrap();
    let weak = window.as_weak();
    let shown = std::cell::Cell::new(false);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(1200), move || {
        let ui = weak.unwrap();
        if !shown.replace(true) {
            ui.set_tab(1); // the waveforms need to know their size
            ui.window().take_snapshot().unwrap(); // even if the desktop doesn't show the window right now
            return disguise(&ui);
        }
        ui.invoke_wave_resized();
        ui.set_tab(0);
        let shot = |name: &str| picture(ui.window(), &work, name);
        disguise(&ui);

        ui.set_can_record(true);
        ui.set_discord_mode(2);
        ui.set_bot_status("in the call".into());
        ui.set_bot_channels(list(vec!["Table (4)".into()]));
        ui.set_bot_channel(0);
        ui.set_players(list(vec![source("", LABELS[1], "", true, 0.05), source("", LABELS[2], "", true, 0.7), source("", LABELS[3], "", true, 0.0)]));
        ui.set_recording(true);
        ui.set_discord_locked(true);
        ui.set_clock("1:20:41".into());
        ui.set_live_notes(NOTES.into());
        shot("record");
        ui.set_recording(false);
        ui.set_discord_locked(false);
        ui.set_players(list(Vec::new()));
        ui.set_bot_status("".into());
        ui.set_clock("0:00:00".into());

        ui.set_recap_asking(true);
        ui.set_recap_about(format!("To read aloud at the beginning of the next session. It looks back from “{CAMPAIGN} #12 - 2026-12-16”.").as_str().into());
        ui.set_recap_how("Claude, claude-sonnet-5-6 gets the latest 3 summaries, the open threads and what you entered about the campaign.".into());
        ui.set_recap_text("The fog has swallowed the harbour of Greywater, and the bell that kept it away is gone. In the lighthouse, you found Ilse, \
            who has waited for her brother for three nights.\n\nYou gave her your word: at the next low tide, you will go down to the drowned chapel \
            and bring Joren home. The lamps are packed. The tide is turning. And far out at sea, someone is ringing the bell…".into());
        ui.set_recap_threads("• Bring Joren back to Ilse (promise)\n• Who rings the harbour bell? (mystery)\n• Pay back the 40 silver to Captain Roe (debt)".into());
        ui.set_recap_has_page(true);
        shot("recap");
        ui.set_recap_story(true);
        let threads = ui.get_recap_threads();
        ui.set_recap_threads("".into());
        ui.set_recap_update(true);
        ui.set_recap_about(format!("The whole campaign up to “{CAMPAIGN} #11 - 2026-11-15”. What is new since then: 1 summary, up to “{CAMPAIGN} #12 - 2026-12-16”.").as_str().into());
        ui.set_recap_how("Claude, claude-sonnet-5-6 gets this text, 1 summary and what you entered about the campaign. Sessions without a summary are left out.".into());
        ui.set_recap_text("## The sinking town\nIt began with a letter from [[Greywater]], a harbour town that sinks a little deeper every year. [[Mira]], [[Thorin]] and \
            [[Wren]] came for the pay and stayed for the fog.\n\n## The silent bell\nWhen the harbour bell fell silent, the fog came in and no ship could leave. \
            [[Captain Roe]] lent the group 40 silver to find out who had taken it. The trail led to the lighthouse.\n\n\
            Now the group stands at its door, and the tide is going out.".into());
        shot("story");
        ui.set_recap_story(false);
        ui.set_recap_threads(threads);
        ui.set_recap_update(false);
        ui.set_recap_preparing(true);
        ui.set_recap_about(format!("What matters for the session after “{CAMPAIGN} #12 - 2026-12-16”. Only for you: it is never shown in Discord.").as_str().into());
        ui.set_recap_how("Claude, claude-sonnet-5-6 gets the latest 3 summaries, the open threads, your notes from the latest session, the pages that came up \
            and what you entered about the campaign. Private notes and pages are left out.".into());
        ui.set_recap_text("## Where they are\n- In the lighthouse with [[Ilse]], waiting for low tide at midnight.\n\n## Likely to appear\n- [[Joren]]: took the \
            harbour bell. The group hasn't met him yet.\n- [[Captain Roe]]: still waits for 40 silver.\n\n## Promises\n- The group brings Joren back. Ilse gives \
            them her boat for it.\n\n## Ideas\n- The bell answers when someone rings a lamp.".into());
        shot("prepare");
        ui.set_recap_asking(false);

        ui.invoke_edit_campaign();
        shot("campaign");
        ui.invoke_campaign_closed(false);

        ui.set_tab(1);
        ui.set_panel(1);
        ui.set_transcript(list(LINES.iter().enumerate().map(|(i, (who, text))| {
            let (r, g, b) = [(76, 141, 255), (47, 158, 120), (229, 140, 50), (180, 100, 220)][*who];
            LineItem { time: format!("0:{}:{:02}", 14 + (8 + 7 * i) / 60, (8 + 7 * i) % 60).as_str().into(), speaker: SPOKEN[*who].into(),
                color: slint::Color::from_rgb_u8(r, g, b), text: (*text).into(), unsure: i == 1 }
        }).collect()));
        ui.set_transcript_opinion(true);
        ui.set_transcript_check("2 names and 9 uncertain passages to check".into());
        shot("review");
        let name = |change: &str, details: &str, chosen| NameItem { change: change.into(), details: details.into(), chosen };
        ui.set_names(list(vec![
            name("Jorren → Joren", "3 times, such as: Jorren took the bell, didn't he?", true),
            name("Grey Water → Greywater", "Once, such as: How do we get back to Grey Water?", true),
            name("Thoren → Thorin", "2 times, such as: Thoren goes first.", false),
        ]));
        ui.set_names_asking(true);
        shot("names");
        ui.set_names_asking(false);
        ui.set_correct_line(format!("0:14:15 {}", SPOKEN[LINES[1].0]).as_str().into());
        ui.set_correct_text(LINES[1].1.into());
        ui.set_correct_unsure("The model wasn't sure about “lantern”.".into());
        ui.set_correct_position("Passage 1 of 9, the most doubtful ones first".into());
        ui.set_correct_campaign(CAMPAIGN.into());
        ui.set_correct_compared(true);
        ui.set_correct_other("I hold my lamp up. Is anyone in there?".into());
        ui.set_correct_asking(true);
        shot("passage");
        ui.set_correct_asking(false);
        ui.set_offers(list(["0:52:15 Mira: We promised Ilse to be back before low tide", "Wren: The bell has a crack, I looked at it"].map(SharedString::from).to_vec()));
        ui.set_panel(0);
        shot("offers");
        ui.set_offers(list(Vec::new()));
        ui.set_panel(4);
        let step = |title: &str, details: &str, is, action: &str, can_skip, next| StepItem { title: title.into(), details: details.into(), is,
            action: action.into(), can_skip, next };
        ui.set_steps(list(vec![
            step("Enter who played whom", "", 1, "", false, false),
            step("Transcribe", "", 1, "", false, false),
            step("Check the transcript", "3 names and 9 uncertain passages", 0, "Check…", true, true),
            step("Summarise", "", 0, "Summarise…", false, false),
            step("Approve the summary and notes", "Needs a summary", 3, "", false, false),
            step("Update your pages", "Needs a summary", 3, "", false, false),
        ]));
        ui.set_steps_progress("2 of 6 done".into());
        ui.set_steps_can_run(true);
        shot("steps");
        ui.set_panel(3);
        ui.invoke_open_statistics();
        shot("statistics");
        ui.set_panel(2);
        ui.set_summary(SUMMARY.into());
        ui.set_notes_has_note(true);
        ui.set_approve_text("Approve and post".into());
        ui.set_approval("Check the summary and your notes before players see them in #recaps.".into());
        shot("summary");
        ui.set_pages_asking(true);
        let page = |name: &str, about: &str, text: &str| PageItem { name: name.into(), about: about.into(), text: text.into(), chosen: true };
        ui.set_pages(list(vec![
            page("Ilse", "existing page", "Keeper of the lighthouse. Offered her boat if the group brings back her brother [[Joren]]."),
            page("Joren", "new page, character", "Ilse's brother. Took the harbour bell down to the [[Drowned Chapel]]."),
            page("New open thread", "promise", "Bring Joren back at the next low tide"),
        ]));
        ui.set_pages_chosen(3);
        shot("pages");
        ui.set_pages_asking(false);

        ui.set_tab(3);
        ui.set_ask_campaigns(list(vec![CAMPAIGN.into()]));
        let message = |mine, text: &str, found: &str| MessageItem { mine, text: text.into(), found: found.into() };
        ui.set_messages(list(vec![
            message(true, "What did we promise Ilse?", ""),
            message(false, "You promised to bring her brother Joren back from the drowned chapel at the next low tide. In return, you get her boat \
                (The Salt Crown #12).", "Looked at 3 pages, 4 session records and 6 transcript passages"),
            message(true, "And why does the bell matter?", ""),
            message(false, "It keeps the fog away from Greywater. Since Joren took it, the harbour can't be used (page “Greywater”, session #12).",
                "Looked at 4 pages, 4 session records and 5 transcript passages"),
        ]));
        shot("ask");
        ui.set_tab(4);
        ui.set_search_query("bell".into());
        ui.set_search_campaigns(list(vec!["Everything".into(), CAMPAIGN.into()]));
        ui.set_search_status("6 places".into());
        let hit = |heading: &str, place: &str, before: &str, hit: &str, after: &str| HitItem { heading: heading.into(), place: place.into(),
            before: before.into(), hit: hit.into(), after: after.into() };
        let title = format!("{CAMPAIGN} #12 - 2026-12-16");
        ui.set_search_hits(list(vec![
            hit("Greywater", "Page", "The harbour ", "bell", " keeps the fog away."),
            hit("Joren", "Page", "Took the harbour ", "bell", " down to the Drowned Chapel."),
            hit(&title, "Marker, 1:56:50", "The ", "bell", ""),
            hit(&title, "Notes", "- 0:31:40 The ", "bell", " keeps the fog away #lore"),
            hit(&title, "GM as Ilse, 0:14:36", "He went down to the drowned chapel when the ", "bell", " fell silent."),
            hit(&title, "Wren, 1:56:52", "Quiet. Do you hear that ", "bell", "?"),
        ]));
        shot("search");

        ui.set_tab(2);
        shot("settings");
        ui.set_cleanup_mode(2);
        ui.set_cleanup_sessions(3);
        ui.set_cleanup_wait(true);
        ui.set_cleanup_effect("Saving this deletes the audio of 1 session now (184 MB).".into());
        ui.set_cleanup_asking(true);
        shot("deletion");
        ui.set_cleanup_asking(false);
        ui.set_import_asking(true);
        ui.set_import_campaigns(list(vec![CAMPAIGN.into()]));
        ui.set_import_places(list(vec!["Characters".into()]));
        let old = |name: &str, about: &str| ImportItem { name: name.into(), about: about.into(), chosen: true };
        ui.set_import_pages(list(vec![old("Captain Roe", "People"), old("The harbour council", "People"), old("Rumours in Greywater", "Log.docx")]));
        ui.set_import_chosen(3);
        shot("import");
        ui.set_import_asking(false);

        let note = NoteWindow::new().unwrap();
        note.set_about(format!("1:20:41 in {CAMPAIGN} #13").as_str().into());
        note.set_text("Low tide is at midnight".into());
        note.set_categories(list(vec!["Quest".into()]));
        note.set_category(0);
        note.show().unwrap();
        picture(note.window(), &work, "note");
        let look = LookupWindow::new().unwrap();
        look.set_campaign(CAMPAIGN.into());
        look.set_query("ilse".into());
        look.set_names(list(["Ilse", "Joren", "Lighthouse", "Open threads"].map(SharedString::from).to_vec()));
        look.set_text("Keeper of the lighthouse of Greywater.\n\nHas waited three nights for her brother Joren.\n\nThe Salt Crown #12\n\n\
            Offered her boat if the group brings him back.".into());
        look.show().unwrap();
        picture(look.window(), &work, "lookup");
        slint::quit_event_loop().unwrap();
    });
    window.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
