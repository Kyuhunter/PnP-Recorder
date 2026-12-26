//! Drives the real window with simulated clicks and keys. Run through tests/clicks.sh.

use std::time::Duration;

use pnp_recorder::app::{App, start_ticking};
use pnp_recorder::pipewire::{Running, command};
use pnp_recorder::remote::{Wish, ask};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model, LogicalPosition, SharedString};

fn main() {
    let (window, app) = App::start().unwrap();
    let _ticking = start_ticking(&app, |_| {});
    let shots = std::env::var("E2E_SHOTS").unwrap();
    let weak = window.as_weak();
    let send = move |event| weak.unwrap().window().dispatch_event(event);
    let click = {
        let send = send.clone();
        move |x, y| {
            let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
            send(WindowEvent::PointerMoved { position });
            send(WindowEvent::PointerPressed { position, button });
            send(WindowEvent::PointerReleased { position, button });
        }
    };
    let press = {
        let send = send.clone();
        move |text: SharedString| {
            send(WindowEvent::KeyPressed { text: text.clone() });
            send(WindowEvent::KeyReleased { text });
        }
    };
    let weak = window.as_weak();
    let shot = move |name: &str| {
        let image = weak.unwrap().window().take_snapshot().unwrap();
        let mut data = format!("P6 {} {} 255\n", image.width(), image.height()).into_bytes();
        data.extend(image.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(format!("{shots}/{name}.ppm"), data).unwrap();
    };
    let start_app = |name: &str| {
        Running(command("/usr/bin/pw-play").args(["--target", "0", "-P",
            &format!(r#"{{"application.name": "{name}", "application.process.binary": "{name}", "node.name": "{name}"}}"#)])
            .arg(std::env::var("E2E_TONE").unwrap()).spawn().unwrap())
    };
    let mut players = vec![start_app("aa-first"), start_app("zz-last")];
    let weak = window.as_weak();
    let (mut step, mut setup) = (0, 0);
    let mut from_afar = None;
    let driver = slint::Timer::default();
    driver.start(slint::TimerMode::Repeated, Duration::from_millis(900), move || {
        let ui = weak.unwrap();
        if (1..6).contains(&setup) { // between the first two steps, the bot is set up
            setup += 1;
            match setup {
                2 => {
                    assert!(ui.get_bot_asking() && ui.get_bot_step() == 1 && !ui.get_bot_checking());
                    assert_eq!((ui.get_discord_mode(), ui.get_bot_status().as_str()), (0, "not set up yet"));
                    ui.set_bot_token("bad".into());
                    shot("bot-token");
                    ui.invoke_check_bot();
                }
                3 => {
                    assert_eq!((ui.get_bot_error().as_str(), ui.get_bot_token().as_str()),
                        ("Discord doesn't accept this token.", "bad"));
                    ui.set_bot_token("good".into());
                    ui.invoke_check_bot();
                }
                4 => {
                    assert_eq!((ui.get_bot_step(), ui.get_bot_servers().as_str()), (2, "Tavern, Keep"));
                    assert!(ui.get_bot_error().is_empty() && ui.get_bot_token().is_empty());
                    shot("bot-ready");
                    click(430.0, 328.0); // Replace token
                    shot("bot-replacing");
                    ui.set_bot_token("good".into());
                    ui.invoke_check_bot();
                }
                5 => {
                    shot("bot-replaced");
                    press(Key::Escape.into());
                }
                _ => {
                    assert!(!ui.get_bot_asking());
                    assert_eq!((ui.get_discord_mode(), ui.get_bot_channels().row_count()), (2, 2)); // started by itself
                    shot("bot-row");
                    click(39.0, 228.0);
                }
            }
            return;
        }
        if step == 0 && setup == 0 {
            click(39.0, 262.0);
            setup = 1;
            return;
        }
        step += 1;
        match step {
            1 => { // Discord's choices at y=194, 228 and 262; aa-first at 330, zz-last at 364
                assert_eq!((app.borrow().selected(), ui.get_discord_mode()), (vec!["Discord"], 1));
                click(39.0, 364.0);
                assert_eq!(app.borrow().selected(), ["Discord", "zz-last"]);
                click(39.0, 194.0);
                assert_eq!((app.borrow().selected(), ui.get_discord_mode()), (vec!["zz-last"], 0));
                click(39.0, 262.0);
                assert_eq!((app.borrow().selected(), ui.get_discord_mode()), (vec!["zz-last"], 2));
                click(200.0, 228.0); // on the text
                assert_eq!((app.borrow().selected(), ui.get_discord_mode()), (vec!["Discord", "zz-last"], 1));
                shot("mixed");
                click(39.0, 262.0);
                assert_eq!((app.borrow().selected(), ui.get_discord_mode()), (vec!["zz-last"], 2));
                ui.invoke_new_campaign();
                shot("naming"); // also creates the text field, which takes the focus
                "Curse  of Strahd ".chars().for_each(|c| press(c.into()));
                press(Key::Return.into());
                assert!(ui.get_dialog_title().is_empty() && ui.get_campaign_asking());
                assert_eq!(ui.get_campaign_name(), "Curse of Strahd");
                ui.set_campaign_setting("A gothic land. [[Nobody]]".into());
                ui.set_campaign_characters("Ana is the game master".into());
                shot("campaign");
                ui.invoke_campaign_closed(true);
                ui.invoke_edit_campaign();
                assert_eq!(ui.get_campaign_characters(), "Ana is the game master"); // remembered
                ui.invoke_campaign_closed(false);
                assert!(ui.get_default_title().starts_with("Curse of Strahd #1 - 20"));
                ui.set_session_number(7); // as if joining a running campaign
                ui.invoke_number_edited();
                shot("ticked");
            }
            2 => drop(players.remove(0)), // moves the ticked row up
            3 => {
                let image = ui.window().take_snapshot().unwrap();
                let pixel = |x: u32, y: u32| image.as_slice()[(y * image.width() + x) as usize];
                assert_ne!(pixel(33, 324), pixel(33, 392), "zz-last should look ticked");
                shot("shifted");
                assert_eq!((ui.get_bot_channels().row_count(), ui.get_bot_channel()), (2, 1)); // the busier one
                click(95.0, 580.0);
            }
            4 => {
                assert!(app.borrow().is_recording());
                assert_eq!((ui.get_players().row_count(), ui.get_bot_status().as_str()), (2, "in the call"));
                assert!(ui.get_discord_locked() && ui.get_players().row_data(0).unwrap().level > 0.1);
                click(39.0, 228.0); // locked
                assert_eq!(ui.get_discord_mode(), 2);
                shot("players");
                click(400.0, 630.0); // the marker field
                "Met  a bat ".chars().for_each(|c| press(c.into()));
                press(Key::Return.into());
                assert!(ui.get_live_notes().starts_with("- 0:00:0") && ui.get_live_notes().ends_with(" Met a bat\n"), "{}", ui.get_live_notes());
                assert!(ui.get_marker_text().is_empty());
                "hi m".chars().for_each(|c| press(c.into()));
                ui.invoke_mark(ui.get_marker_text());
                ui.set_note_category(8);
                ui.invoke_note_category_selected(8);
                assert!(ui.get_note_private()); // secrets always are
                ui.set_note_category(0);
                ui.invoke_note_category_selected(0);
                assert!(!ui.get_note_private());
                click(245.0, 580.0); // pause
                assert!(ui.get_paused() && app.borrow().is_recording());
                ui.invoke_live_notes_edited((ui.get_live_notes() + "By hand").into());
                shot("paused");
            }
            5 => {
                assert!(ui.get_paused() && ui.get_clock().as_str() <= "0:00:02", "{}", ui.get_clock()); // stands still
                click(245.0, 580.0); // go on
                assert!(!ui.get_paused());
                // As global shortcuts do. This waits for the app, so it needs a thread.
                let session = app.borrow().recording_folder().unwrap();
                from_afar = Some(std::thread::spawn(move || {
                    let now = ask(&Wish::Status).unwrap().unwrap();
                    assert!(now.session == session && !now.paused && now.title.starts_with("Curse of Strahd #7"));
                    ask(&Wish::Note { session: now.session, at: 0.2, text: "Far  away".into() }).unwrap();
                    ask(&Wish::Marker { at: None, text: "From afar".into() }).unwrap();
                    ask(&Wish::Pause).unwrap();
                    assert!(ask(&Wish::Status).unwrap().unwrap().paused);
                    ask(&Wish::Pause).unwrap();
                    now.at
                }));
                send(WindowEvent::CloseRequested);
            }
            6 => {
                assert!(from_afar.take().unwrap().join().unwrap() > 0.0);
                assert!(ui.get_live_notes().ends_with("By hand\n- 0:00:00 Far away\n"), "{}", ui.get_live_notes());
                shot("closing");
                assert_eq!(ui.get_dialog_title(), "Still recording");
                press(Key::Escape.into());
                assert!(app.borrow().is_recording() && ui.get_dialog_title().is_empty());
                click(95.0, 580.0); // stop
                assert!(!app.borrow().is_recording());
                assert_eq!(ui.get_tab(), 1);
                assert!(ui.get_discord_mode() == 2 && !ui.get_discord_locked() && ui.get_players().row_count() == 0);
            }
            7 => {
                press(' '.into());
                let session = app.borrow().current_folder().unwrap();
                from_afar = Some(std::thread::spawn(move || {
                    assert_eq!(ask(&Wish::Status), Err("Nothing is being recorded.".into()));
                    assert!(ask(&Wish::Pause).is_err());
                    assert!(ask(&Wish::Note { session: "/tmp".into(), at: 1.0, text: "x".into() }).is_err());
                    ask(&Wish::Note { session, at: 1.0, text: "Late".into() }).unwrap(); // was still being typed
                    1.0
                }));
            }
            8 => {
                from_afar.take().unwrap().join().unwrap();
                assert!(ui.get_notes().ends_with("- 0:00:01 Late\n"), "{}", ui.get_notes());
                assert!(ui.get_playing());
                click(282.0, 423.0);
                assert!(!ui.get_playing());
                let before = app.borrow_mut().position();
                click(1000.0, 150.0); // on the waveform
                assert!(app.borrow_mut().position() > before);
                shot("reviewed");
                app.borrow_mut().add_campaign("Empty");
                assert!(ui.get_default_title().starts_with("Empty #1 - ") && ui.get_campaign_unused());
                assert_eq!(ui.get_bot_channel(), 1); // the last one
                ui.invoke_select_bot_channel(0);
                assert_eq!(ui.get_bot_channel(), 0);
                ui.invoke_select_filter(2);
                assert_eq!(ui.get_sessions().row_count(), 0);
                shot("empty");
                ui.invoke_remove_campaign(); // also ends the filter
                assert_eq!((ui.get_sessions().row_count(), ui.get_filters().row_count()), (1, 2));
                ui.invoke_select_filter(1);
                assert_eq!(ui.get_sessions().row_count(), 1);
                app.borrow_mut().add_campaign("curse of strahd"); // selects the existing one
                assert_eq!(ui.get_campaigns().row_count(), 2);
                assert_eq!(ui.get_bot_channel(), 1); // has its own, from when it was recorded
                std::fs::write(std::env::var("E2E_SHOTS").unwrap() + "/hide-quiet", "").unwrap();
                assert!(ui.get_default_title().starts_with("Curse of Strahd #8 - "));
                ui.invoke_remove_campaign(); // refused, it has a session
                assert_eq!(ui.get_campaign(), 1);
                ui.invoke_open_transcribe();
                assert!(ui.get_transcribe_asking() && !ui.get_transcribe_online());
                assert!(ui.get_transcribe_how().starts_with("On this computer, Fast"), "{}", ui.get_transcribe_how());
                assert_eq!(ui.get_languages().row_data(ui.get_language() as usize).unwrap(), "German");
                shot("ask-local");
                ui.invoke_open_settings(); // as its button does
                assert!(!ui.get_transcribe_asking() && ui.get_tab() == 2);
                shot("settings-local");
                ui.set_transcribe_online(true);
                ui.set_service(1);
                ui.invoke_service_selected(1);
                assert_eq!(ui.get_online_model(), "whisper-large-v3-turbo");
                ui.set_service_url("http://example.com/v1".into()); // not encrypted
                ui.invoke_settings_changed();
                shot("settings-online");
                ui.invoke_open_transcribe();
                assert!(!ui.get_transcribe_asking() && ui.get_dialog_title() == "Please check the service");
                press(Key::Return.into());
                ui.set_service(1);
                ui.invoke_service_selected(1);
                ui.set_service_key("sk-secret".into());
                ui.invoke_save_service_key();
                assert!(ui.get_service_key().is_empty() && ui.get_saving_key());
                ui.set_tab(1);
                ui.invoke_open_transcribe();
                assert_eq!(ui.get_transcribe_how(), "Groq, whisper-large-v3-turbo. Language: German. There is about a minute of speech. Costs less than $0.01.");
                shot("ask-online");
                ui.invoke_transcribe_closed(true);
                assert!(!ui.get_transcribe_asking() && ui.get_panel() == 1);
            }
            9 => {
                app.borrow_mut().select_campaign(0); // last used with the channel that is gone now
                assert_eq!((ui.get_bot_channel(), ui.get_bot_status().as_str()), (-1, "choose a voice channel"));
                ui.set_tab(0);
                shot("no-channel");
                ui.invoke_toggle_recording();
                assert!(!app.borrow().is_recording() && ui.get_dialog_title() == "Which voice channel?");
                press(Key::Return.into());
                app.borrow_mut().select_campaign(1);
                assert_eq!((ui.get_bot_channel(), ui.get_bot_status().as_str()), (0, ""));
                ui.set_tab(1);
                assert_eq!(ui.get_transcribing(), "Transcribing – 50 %");
                shot("transcribing");
                send(WindowEvent::CloseRequested);
                assert_eq!(ui.get_dialog_title(), "Still transcribing");
                press(Key::Escape.into());
            }
            10 => {
                assert_eq!((ui.get_transcript().row_count(), ui.get_transcribing().as_str()), (40, ""));
                click(900.0, 560.0); // a line
                assert!(ui.get_current_line() >= 0 && app.borrow_mut().position() > 0.0);
                shot("transcript");
                click(330.0, 206.0); // the name of Ben's track
                press(Key::End.into());
                (0..3).for_each(|_| press(Key::Backspace.into()));
                "Thorin".chars().for_each(|c| press(c.into()));
                press(Key::Return.into());
                assert_eq!(ui.get_transcript().row_data(0).unwrap().speaker, "Ben"); // saved a little later
                click(40.0, 20.0); // back to Record
            }
            11 => {
                click(118.0, 20.0);
                shot("renamed");
                assert_eq!(ui.get_tracks().row_data(1).unwrap().name, "Thorin");
                assert_eq!(ui.get_transcript().row_data(0).unwrap().speaker, "Thorin");
                assert_eq!(ui.get_transcript().row_data(1).unwrap().speaker, "Ana");
                assert_eq!(ui.get_markers().row_data(0).unwrap().text, "Thorin joined");
                click(480.0, 206.0); // the character next to it
                "Oakenfist".chars().for_each(|c| press(c.into()));
                press(Key::Return.into());
                assert_eq!(ui.get_tracks().row_data(1).unwrap().character, "Oakenfist");
                click(512.0, 316.0); // GM, for Ana
                assert!(ui.get_tracks().row_data(2).unwrap().gm);
                shot("roles");
                assert!(ui.get_service_key_saved() && !ui.get_saving_key());
                click(1053.0, 20.0); // the gear on the far right
                assert_eq!(ui.get_tab(), 2);
                shot("settings");
                click(450.0, 278.0); // the name of whoever records
                "Dana".chars().for_each(|c| press(c.into()));
                assert_eq!(ui.get_recorder(), "Dana");
                ui.set_online_model("".into());
                ui.invoke_settings_changed();
                click(495.0, 106.0); // the privacy slider, at Germany
                assert_eq!(ui.get_privacy(), 2);
                assert_eq!(ui.get_summary_services().iter().collect::<Vec<_>>(), ["Claude (not allowed)", "IONOS", "Ollama on this computer", "Other…"]);
                assert_eq!((ui.get_summary_service(), ui.get_service()), (0, 0)); // still shown, but not used
                assert!(ui.get_summary_problem().contains("Germany only") && ui.get_service_problem().contains("Germany only"));
                shot("privacy");
                ui.invoke_open_transcribe();
                assert!(!ui.get_transcribe_asking() && ui.get_dialog_title() == "Not allowed by your privacy setting");
                press(Key::Return.into());
                click(115.0, 106.0); // worldwide
                assert_eq!((ui.get_privacy(), ui.get_summary_problem().as_str(), ui.get_service_problem().as_str()), (0, "", ""));
                assert_eq!((ui.get_service(), ui.get_summary_services().row_count()), (1, 8));
                click(735.0, 430.0); // the button for automatic deletion
                assert!(ui.get_cleanup_asking());
                click(299.0, 341.0); // the last choice
                assert_eq!(ui.get_cleanup_mode(), 2);
                assert!(ui.get_cleanup_wait());
                shot("cleanup");
                press(Key::Escape.into());
                assert!(!ui.get_cleanup_asking() && ui.get_cleanup_summary() == "off");
                ui.set_tab(0);
                ui.invoke_open_encryption();
                assert_eq!((ui.get_encryption_key().as_str(), ui.get_encryption_existing().as_str()), ("", ""));
                click(279.0, 192.0); // on
                assert!(ui.get_encryption_choice() && ui.get_encryption_key_new());
                assert_eq!(ui.get_encryption_key().len(), 69);
                assert!(ui.get_encryption_existing().starts_with("Encrypt existing recordings too ("));
                ui.set_encryption_convert(true);
                shot("encryption");
                ui.invoke_encryption_closed(true);
                assert_eq!(ui.get_dialog_title(), "Waiting for the key");
                assert!(!ui.get_encryption_on() && ui.get_encryption_key().is_empty());
                app.borrow_mut().check_sound(Duration::from_millis(500));
            }
            12 => {
                assert!(ui.get_dialog_title().starts_with("Sound check"), "{}", ui.get_dialog_title());
                assert!(ui.get_dialog_text().contains("zz-last: ") && ui.get_check_left() == 0, "{}", ui.get_dialog_text());
                shot("sound-check");
                press(Key::Return.into());
                assert!(ui.get_encryption_on() && ui.get_dialog_title().is_empty());
                assert_eq!(ui.get_accounts().iter().collect::<Vec<_>>(), ["The bot's owner", "Ana", "Ben"]);
                ui.invoke_account_selected(2);
                assert_eq!((ui.get_account(), ui.get_accounts().row_data(1).unwrap().as_str()), (1, "Ben"));
                assert_eq!((ui.get_service_models().row_count(), ui.get_service_models_status().as_str()), (12, ""));
                assert_eq!(ui.get_summary_models().row_count(), 0); // a model is entered there
                ui.invoke_open_settings();
                shot("models-top");
                let scroll = |delta_y| send(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(900.0, 400.0), delta_x: 0.0, delta_y });
                ui.set_chat_on(true);
                scroll(-400.0);
                shot("account");
                ui.set_chat_on(false);
                scroll(-639.0);
                shot("models");
                click(400.0, 455.0); // one of them
                assert!(ui.get_online_model().starts_with("whisper-"), "{}", ui.get_online_model());
                shot("model-chosen");
                assert!(ui.get_chat_status().is_empty());
                ui.set_chat_on(true);
                ui.invoke_chat_toggled(true);
                ui.invoke_private_category_toggled(5, true);
                assert!(ui.get_private_categories().iter().filter(|c| c.on).map(|c| c.name).eq(["Quest"]));
                ui.invoke_open_encryption();
                ui.set_encryption_store(1); // move the key to 1Password
                shot("one-password");
                ui.invoke_encryption_closed(true);
                ui.set_tab(1);
                assert_eq!(ui.get_transcript().row_data(0).unwrap().speaker, "Oakenfist");
                assert_eq!(ui.get_transcript().row_data(1).unwrap().speaker, "GM");
                app.borrow_mut().seek(0.0);
                app.borrow_mut().toggle_play();
            }
            13 => {
                assert!(ui.get_playing() && app.borrow_mut().position() > 0.3); // an encrypted track
                app.borrow_mut().toggle_play();
                ui.set_panel(0);
                shot("notes-panel");
                ui.set_panel(3);
                ui.invoke_open_statistics();
                assert!(ui.get_speakers().iter().any(|s| s.name == "Thorin (Oakenfist)" && s.fraction > 0.0), "{:?}", ui.get_speakers().iter().collect::<Vec<_>>());
                shot("statistics");
                ui.set_panel(0);
                assert!(ui.get_notes_folder().is_empty() && !ui.get_notes_has_note());
                let notes = std::path::PathBuf::from(std::env::var("E2E_SHOTS").unwrap()).join("notes");
                app.borrow_mut().use_notes(Some(notes.clone()));
                let library = notes.with_file_name("library");
                app.borrow_mut().use_backup(Some(library.join("copy")));
                assert!(ui.get_dialog_title() == "Can't use this folder" && ui.get_backup_folder().is_empty());
                press(Key::Return.into());
                std::fs::create_dir(notes.with_file_name("copy")).unwrap();
                app.borrow_mut().use_backup(Some(notes.with_file_name("copy")));
                assert_eq!(ui.get_costs(), "Nothing so far");
                pnp_recorder::costs::log("summaries", "https://api.mistral.ai/v1", "mistral-5-flash",
                    pnp_recorder::costs::Usage { sent: 1_000_000, received: 1_000_000, seconds: 0.0 }).unwrap();
                assert!(ui.get_notes_has_note() && !ui.get_notes_folder().is_empty());
                shot("notes-on");
                ui.set_tab(2);
                ui.invoke_notes_create_structure();
                assert_eq!(ui.get_dialog_title(), "Your notes are set up");
                assert!(notes.join("Curse of Strahd/Characters").is_dir(), "{}", ui.get_dialog_text());
                shot("structure");
                press(Key::Return.into());
                shot("structure-button");
                // Old notes: two files, one with several sections, and a page that is there already.
                let old = notes.with_file_name("old");
                std::fs::create_dir_all(old.join("People")).unwrap();
                std::fs::write(old.join("Log.md"), "# The mill\nBroken\n# The feast\nLoud\n").unwrap();
                std::fs::write(old.join("People/Ismark.txt"), "Sold us out").unwrap();
                std::fs::write(old.join("map.png"), "").unwrap();
                ui.invoke_open_import();
                shot("import-empty");
                app.borrow_mut().read_notes(vec![old]);
                assert!(ui.get_import_reading());
                for _ in 0..100 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    app.borrow_mut().tick();
                    if !ui.get_import_reading() { break; }
                }
                assert_eq!((ui.get_import_chosen(), ui.get_import_status().as_str()), (2, "Left out: 1 file of another kind, such as pictures."));
                ui.set_import_split(true);
                ui.invoke_change_import();
                assert_eq!(ui.get_import_chosen(), 3);
                ui.invoke_toggle_import(0, false);
                assert_eq!(ui.get_import_chosen(), 2);
                shot("import");
                // A model can make pages of them instead.
                ui.invoke_toggle_import(1, false);
                ui.invoke_sort_import();
                assert_eq!(ui.get_dialog_title(), "Can't include a page"); // the description needs one that is missing
                press(Key::Return.into());
                let missing = notes.join("Curse of Strahd/Nobody.md");
                std::fs::write(&missing, "Here for now").unwrap();
                ui.invoke_sort_import();
                assert_eq!(ui.get_dialog_title(), "Let the model sort these notes?");
                assert!(ui.get_dialog_text().contains("gets the text of 1 note,") && ui.get_dialog_text().contains("in 1 request."), "{}", ui.get_dialog_text());
                shot("ask-sort");
                press(Key::Escape.into());
                assert!(ui.get_import_asking() && ui.get_sorting().is_empty());
                ui.invoke_sort_import();
                ui.invoke_dialog_closed(true);
                assert!(!ui.get_import_asking() && ui.get_sorting() == "Sorting, part 1 of 1…");
                for _ in 0..100 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    app.borrow_mut().tick();
                    if ui.get_sorting().is_empty() { break; }
                }
                assert_eq!((ui.get_sorted(), ui.get_dialog_text().as_str()), (1, ""));
                std::fs::remove_file(missing).unwrap();
                shot("sorted");
                ui.invoke_open_sorted();
                assert!(ui.get_pages_asking() && ui.get_pages_old());
                assert_eq!(ui.get_pages().row_data(0).unwrap().about, "new page, character");
                shot("sorted-pages");
                ui.invoke_add_pages();
                assert_eq!((ui.get_sorted(), ui.get_dialog_text().as_str()), (0, "Saved 1 change."));
                assert!(std::fs::read_to_string(notes.join("Curse of Strahd/Characters/Ismark.md")).unwrap().contains("## Old notes\n\nSold the group out"));
                std::fs::remove_file(notes.join("Curse of Strahd/Characters/Ismark.md")).unwrap();
                press(Key::Return.into());
                ui.invoke_open_import();
                app.borrow_mut().read_notes(vec![notes.with_file_name("old")]);
                for _ in 0..100 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    app.borrow_mut().tick();
                    if !ui.get_import_reading() { break; }
                }
                ui.set_import_split(true);
                ui.invoke_change_import();
                ui.invoke_toggle_import(0, false);
                ui.invoke_import_notes();
                assert_eq!((ui.get_dialog_title().as_str(), ui.get_dialog_text().as_str()), ("Your notes are imported", "2 pages added to Curse of Strahd."));
                assert!(!ui.get_import_asking() && !notes.join("Curse of Strahd/The mill.md").exists());
                assert_eq!(std::fs::read_to_string(notes.join("Curse of Strahd/People/Ismark.md")).unwrap(), "Sold us out");
                press(Key::Return.into());
                std::fs::remove_file(notes.join("Curse of Strahd/People/Ismark.md")).unwrap();
                std::fs::remove_file(notes.join("Curse of Strahd/The feast.md")).unwrap();
                ui.set_tab(1);
                std::fs::write(notes.join("Curse of Strahd/Strahd.md"), "Counts are vampires").unwrap();
                ui.set_panel(2);
                click(200.0, 20.0); // the tab for questions
                assert_eq!((ui.get_tab(), ui.get_messages().row_count()), (3, 0));
                shot("ask-empty");
                click(400.0, 610.0);
                "her help".chars().for_each(|c| press(c.into()));
                press(Key::Return.into());
                assert_eq!((ui.get_messages().row_count(), ui.get_question().as_str()), (1, ""));
                shot("asking");
                ui.set_tab(1);
                app.borrow_mut().open_summary();
                assert!(ui.get_summary_asking() && !ui.get_summary_has_previous());
                assert!(ui.get_summary_how().starts_with("Claude, "));
                shot("ask-summary");
                ui.set_summary_instructions("Typed before".into());
                ui.invoke_open_settings(); // as its button does
                shot("settings-again");
                send(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(400.0, 400.0), delta_x: 0.0, delta_y: -2000.0 });
                shot("settings-end");
                assert!(ui.get_costs().starts_with("This month: $0.81\nLast month: $0.00\n"), "{}", ui.get_costs());
                ui.set_tab(1);
                app.borrow_mut().open_summary();
                assert_eq!(ui.get_summary_instructions(), "Typed before"); // still there
                assert!(!ui.get_prompt_changed() && ui.get_system_prompt().starts_with("You write the record"));
                ui.invoke_prompt_edited("Write like a bard.".into());
                assert!(ui.get_prompt_changed());
                shot("ask-again");
                ui.invoke_summary_closed(true);
                assert_eq!(ui.get_dialog_title(), "Can't include a page");
                press(Key::Return.into());
                assert!(ui.get_summary_asking());
                ui.invoke_edit_session_campaign();
                ui.set_campaign_setting("A gothic land. [[Strahd]]".into());
                ui.invoke_campaign_closed(true);
                assert!(ui.get_summary_about().contains("[[Strahd]]"));
                assert!(ui.get_dialog_title().is_empty());
                ui.invoke_summary_closed(true);
                assert!(!ui.get_summary_asking());
                // Another name for the campaign, and back.
                for (old, new) in [("Curse of Strahd", "Barovia"), ("Barovia", "Curse of Strahd")] {
                    ui.invoke_edit_session_campaign();
                    assert_eq!(ui.get_campaign_new_name(), old);
                    ui.set_campaign_new_name(new.into());
                    shot("rename-campaign");
                    ui.invoke_campaign_closed(true);
                    assert_eq!(ui.get_dialog_text(), "");
                    assert_eq!(ui.get_filters().row_data(1).unwrap(), new);
                    assert!(ui.get_session_title().starts_with(&format!("{new} #")), "{}", ui.get_session_title());
                    assert!(notes.join(new).join("Strahd.md").exists() && !notes.join(old).exists());
                    ui.invoke_edit_session_campaign();
                    assert!(ui.get_campaign_setting().contains("A gothic land")); // moved along
                    ui.invoke_campaign_closed(false);
                }
                ui.set_tab(0);
                click(95.0, 580.0);
            }
            14 => {
                assert_eq!((ui.get_summary().as_str(), ui.get_summarizing().as_str()), ("They met [[Strahd]].", ""));
                let speaker = |i| ui.get_transcript().row_data(i).unwrap().speaker;
                assert_eq!((speaker(1).as_str(), speaker(3).as_str()), ("GM as Rahadin", "GM"));
                ui.set_tab(3);
                assert_eq!(ui.get_messages().row_data(1).unwrap().text, "You promised her help");
                assert!(ui.get_backup_status().starts_with("Up to date at "), "{}", ui.get_backup_status());
                shot("answered");
                ui.set_question("more".into());
                ui.invoke_ask_question();
                ui.invoke_cancel_question(); // gives the question back
                assert_eq!((ui.get_messages().row_count(), ui.get_question().as_str()), (2, "more"));
                ui.invoke_clear_asked();
                assert_eq!(ui.get_messages().row_count(), 0);
                ui.set_tab(1);
                shot("summary");
                ui.set_tab(0);
                app.borrow_mut().open_summary();
                assert!(ui.get_summary_about().contains("A gothic land. [[Strahd]]"));
                assert!(ui.get_summary_how().contains(". Costs "), "{}", ui.get_summary_how());
                ui.invoke_summary_closed(false);
                ui.invoke_restore_prompt();
                assert!(!ui.get_prompt_changed() && ui.get_system_prompt().starts_with("You write the record"));
                // Two sessions of this campaign now, one of them being recorded.
                ui.invoke_open_cleanup();
                assert_eq!(ui.get_cleanup_mode(), 0);
                ui.set_cleanup_mode(2);
                ui.set_cleanup_sessions(1);
                ui.invoke_cleanup_edited();
                assert!(ui.get_cleanup_effect().starts_with("Saving this deletes the audio of 1 session now"));
                ui.invoke_cleanup_closed(false);
                assert_eq!((ui.get_cleanup_summary().as_str(), ui.get_audio_gone()), ("off", false));
                assert!(!ui.get_sessions().row_data(0).unwrap().kept);
                ui.invoke_keep_audio_toggled(true); // protects it
                assert!(ui.get_sessions().row_data(0).unwrap().kept); // shows a lock
                ui.set_tab(1);
                shot("kept");
                ui.set_tab(0);
                ui.invoke_open_cleanup();
                ui.set_cleanup_mode(2);
                ui.set_cleanup_sessions(1);
                ui.invoke_cleanup_edited();
                assert_eq!(ui.get_cleanup_effect(), "Right now, nothing would be deleted.");
                ui.invoke_cleanup_closed(true);
                assert!(!ui.get_audio_gone() && ui.get_cleanup_summary() == "all but the latest 1 per campaign");
                ui.invoke_keep_audio_toggled(false);
                assert!(!ui.get_sessions().row_data(0).unwrap().kept);
                ui.invoke_open_cleanup();
                ui.invoke_cleanup_closed(true);
                assert!(ui.get_audio_gone() && ui.get_transcript().row_count() == 40);
                ui.set_tab(1);
                shot("deleted");
                ui.set_tab(0);
                ui.invoke_focus_keys(); // as closing the dialog by hand does
                assert_eq!(ui.get_dialog_title(), "The Discord bot stopped recording"); // it crashed
                assert!(app.borrow().is_recording() && ui.get_discord_mode() == 0);
                assert!(!ui.get_discord_locked()); // the app can take over from the bot
                shot("crashed");
                press(Key::Return.into());
                // One page that exists and a new one. The third is left out.
                ui.set_tab(1);
                let session = app.borrow().current_folder().unwrap();
                let suggest = |name: &str, text: &str| pnp_recorder::pages::Suggestion { name: name.into(), kind: "character".into(), text: text.into(), thread: None };
                pnp_recorder::pages::save(&session, &[suggest("Strahd", "Invited the group"), suggest("Ireena", "Is in danger"),
                    suggest("Bat", "Flew by"), pnp_recorder::pages::Suggestion { kind: "promise".into(),
                        text: "Help Ireena".into(), thread: Some(pnp_recorder::pages::Thread::New), ..Default::default() }]).unwrap();
                ui.invoke_open_pages();
                assert!(ui.get_pages_asking() && ui.get_pages_chosen() == 4);
                assert_eq!(ui.get_pages().row_data(0).unwrap().about, "existing page");
                shot("pages");
                ui.invoke_page_toggled(2, false);
                ui.invoke_page_edited(1, "Is in great danger".into());
                assert_eq!(ui.get_pages_chosen(), 3);
                ui.invoke_add_pages();
                assert_eq!((ui.get_pages_asking(), ui.get_dialog_text().as_str()), (false, "Saved 3 changes."));
                shot("pages-added");
                press(Key::Return.into());
                // Misheard names, and then what the model wasn't sure about.
                ui.set_panel(1);
                assert_eq!(ui.get_transcript_check(), "1 name and 2 uncertain passages to check");
                shot("to-check");
                ui.invoke_open_check();
                let name = ui.get_names().row_data(0).unwrap();
                assert!(ui.get_names_asking() && name.chosen && name.change == "Straahd → Strahd", "{name:?}");
                shot("names");
                ui.invoke_names_closed(true);
                assert!(ui.get_transcript().row_data(5).unwrap().text.ends_with(" Strahd!"));
                assert!(!ui.get_names_asking() && ui.get_correct_asking() && ui.get_correct_text().starts_with("7: "));
                assert_eq!(ui.get_correct_position(), "Passage 1 of 2, the most doubtful ones first");
                assert_eq!(ui.get_correct_unsure(), "The model wasn't sure about “pillars”.");
                assert!(ui.get_correct_compared() && ui.get_correct_other() == "7: Behind the pillows");
                shot("passage");
                ui.set_correct_text(ui.get_correct_other());
                ui.invoke_correct_closed(true);
                assert_eq!(ui.get_transcript().row_data(7).unwrap().text, "7: Behind the pillows");
                assert!(!ui.get_correct_compared());
                assert!(ui.get_correct_position().starts_with("Passage 2 of 2") && ui.get_correct_text().starts_with("9: "));
                ui.invoke_skip_passage();
                assert!(!ui.get_correct_asking() && !ui.get_playing());
                assert_eq!(ui.get_transcript_check(), "1 uncertain passage to check");
                // Correct a line, and a word everywhere.
                let said = ui.get_transcript().row_data(1).unwrap().text;
                let word = said.split(' ').next().unwrap().to_owned();
                ui.invoke_open_correct(0);
                assert_eq!(ui.get_correct_text(), ui.get_transcript().row_data(0).unwrap().text);
                ui.set_correct_text("Quite different".into());
                ui.set_correct_from(word.as_str().into());
                ui.set_correct_to("Vallaki".into());
                ui.invoke_correct_edited();
                assert!(ui.get_correct_found().starts_with("Found ") && ui.get_correct_remember());
                shot("correct");
                ui.invoke_correct_closed(true);
                assert_eq!(ui.get_transcript().row_data(0).unwrap().text, "Quite different");
                assert!(ui.get_transcript().row_data(1).unwrap().text.starts_with("Vallaki"));
                assert!(std::fs::read_to_string(session.join("transcript.txt")).unwrap().contains(": Quite different\n"));
                ui.invoke_open_correct(0);
                ui.set_correct_text("".into());
                ui.invoke_correct_closed(true);
                assert_eq!(ui.get_transcript().row_count(), 39);
                shot("corrected");
                ui.invoke_edit_session_campaign();
                assert_eq!(ui.get_campaign_corrections(), format!("Straahd → Strahd\n{word} → Vallaki"));
                shot("campaign-corrections");
                ui.invoke_campaign_closed(true);
                // Out of its campaign, and back with another number.
                ui.invoke_open_move();
                assert_eq!(ui.get_move_campaign(), 1);
                ui.set_move_campaign(0);
                ui.invoke_move_selected();
                assert!(ui.get_move_effect().starts_with("Without a campaign"));
                ui.invoke_move_closed(true);
                ui.invoke_open_move();
                assert_eq!(ui.get_move_campaign(), 0);
                ui.set_move_campaign(1);
                ui.invoke_move_selected();
                ui.set_move_number(77);
                ui.invoke_move_edited();
                shot("move");
                ui.invoke_move_closed(true);
                assert_eq!(ui.get_dialog_text(), "");
                assert!(ui.get_session_title().starts_with("Curse of Strahd #77 - "), "{}", ui.get_session_title());
                // Players only see the summary once it's approved.
                ui.set_panel(2);
                assert_eq!((ui.get_approve_text().as_str(), ui.get_chat_status().as_str()), ("Approve", "connected"));
                ui.invoke_edit_session_campaign();
                assert_eq!((ui.get_campaign_post_channels().row_count(), ui.get_campaign_post_channel()), (3, 0));
                ui.set_campaign_post_channel(2);
                shot("campaign-channel");
                ui.invoke_campaign_closed(true);
                assert_eq!(ui.get_approval(), "Check the summary and your notes before players see them in #recaps.");
                shot("approve");
                ui.invoke_approve_summary();
                assert_eq!(ui.get_approve_text(), "Don't post");
                ui.set_note_category(5);
                ui.invoke_note_category_selected(5);
                assert!(ui.get_note_private()); // as chosen in the settings
                ui.invoke_add_note("He knows".into());
                assert!(ui.get_live_notes().ends_with(" He knows #quest #private\n"), "{}", ui.get_live_notes());
                assert!(ui.get_note_category() == 0 && !ui.get_note_private());
                ui.invoke_open_pages(); // nothing is left, so this asks for more
                assert_eq!(ui.get_dialog_title(), "Look for news about your pages and open threads?");
                assert!(ui.get_dialog_text().contains("in this session: Strahd."), "{}", ui.get_dialog_text());
                shot("ask-pages");
                press(Key::Escape.into());
                assert!(ui.get_dialog_title().is_empty());
                ui.set_tab(0);
                click(1010.0, 109.0); // Previously on…
                assert!(ui.get_recap_asking() && ui.get_recap_text().is_empty());
                assert!(ui.get_recap_about().contains("#77 - "), "{}", ui.get_recap_about());
                assert!(ui.get_recap_threads().starts_with("• Help Ireena (promise, Curse of Strahd 7"), "{}", ui.get_recap_threads());
                ui.set_recap_wishes("short".into());
                ui.invoke_write_recap();
                shot("recap-writing");
                ui.set_after_transcribe(true);
                ui.set_after_summarize(true);
                ui.set_after_pages(true);
                ui.invoke_after_changed();
                ui.set_tab(2);
                shot("after");
                ui.set_tab(0);
                assert_eq!(ui.get_warning(), "");
                players.clear();
            }
            15 => {
                assert_eq!((ui.get_recap_text().as_str(), ui.get_recap_status().as_str()), ("Previously on Curse of Strahd", ""));
                shot("recap");
                ui.set_recap_text("Changed by hand".into());
                ui.invoke_close_recap();
                ui.invoke_open_recap(false);
                assert_eq!((ui.get_recap_text().as_str(), ui.get_recap_wishes().as_str()), ("Changed by hand", "short"));
                press(Key::Escape.into());
                assert!(!ui.get_recap_asking());
                ui.invoke_open_recap(true);
                assert!(ui.get_recap_preparing() && ui.get_recap_text().is_empty() && ui.get_recap_wishes().is_empty());
                ui.invoke_write_recap();
                for _ in 0..100 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    app.borrow_mut().tick();
                    if ui.get_recap_status().is_empty() { break; }
                }
                assert_eq!(ui.get_recap_text(), "## Where they are\n- With [[Strahd]]"); // links stay
                shot("preparation");
                ui.invoke_save_preparation();
                assert_eq!(ui.get_dialog_title(), "It's in your notes");
                let page = std::path::PathBuf::from(std::env::var("E2E_SHOTS").unwrap()).join("notes/Curse of Strahd/Preparation/Preparation 78.md");
                assert!(std::fs::read_to_string(page).unwrap().contains("private: true"));
                press(Key::Return.into());
                press(Key::Escape.into());
                ui.invoke_open_story();
                assert!(ui.get_recap_story() && ui.get_recap_text().is_empty() && !ui.get_recap_update(), "{}", ui.get_recap_about());
                ui.set_recap_wishes("like a saga".into());
                ui.invoke_write_recap();
                for _ in 0..100 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    app.borrow_mut().tick();
                    if ui.get_recap_status().is_empty() { break; }
                }
                assert_eq!(ui.get_recap_text(), "It began with [[Strahd]].");
                assert!(ui.get_recap_has_page() && ui.get_recap_about().contains("up to “Curse of Strahd #77"), "{}", ui.get_recap_about());
                shot("story");
                press(Key::Escape.into());
                ui.invoke_open_recap(false);
                assert_eq!(ui.get_recap_text(), "Changed by hand"); // each has its own
                press(Key::Escape.into());
            }
            16 => {
                assert_eq!((ui.get_approval().as_str(), ui.get_approve_text().as_str()), ("Approved and posted in #recaps.", "Post again"));
                assert_eq!(ui.get_chat_status(), "the last question failed: No credit");
                ui.set_tab(1);
                ui.set_panel(0);
                assert_eq!((ui.get_offers().row_count(), ui.get_dialog_text().as_str()), (0, "")); // it's for the running session
                ui.set_panel(4);
                ui.invoke_open_steps();
                let steps = || ui.get_steps().iter().map(|step| (step.title.to_string(), step.is)).collect::<Vec<_>>();
                let is = |title: &str| steps().iter().find(|step| step.0.starts_with(title)).unwrap_or_else(|| panic!("{title}")).1;
                assert_eq!((is("Enter"), is("Transcribe"), is("Check"), is("Summarise"), is("Approve"), is("Update")), (1, 1, 0, 1, 1, 1), "{:?}", steps());
                assert!(!ui.get_steps_can_run() && ui.get_steps_progress() == "5 of 6 done", "{}", ui.get_steps_progress());
                ui.invoke_skip_step(2);
                assert!(is("Check") == 2 && ui.get_steps_progress() == "Everything is done");
                ui.invoke_skip_step(2);
                assert_eq!(is("Check"), 0);
                shot("steps");
                ui.set_tab(4);
                let search = |text: &str| {
                    ui.set_search_query(text.into());
                    ui.invoke_search_edited();
                    ui.set_search_status("…".into());
                    for _ in 0..100 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        app.borrow_mut().tick();
                        if ui.get_search_status() != "…" { break; }
                    }
                    ui.get_search_hits()
                };
                assert_eq!(search("counts ARE").row_data(0).unwrap().place, "Page");
                assert_eq!(search("nowhere").row_count(), 0);
                assert_eq!(ui.get_search_status(), "Nothing found.");
                let hits = search("dark hall");
                assert!(hits.row_count() > 30, "{}", ui.get_search_status());
                press(Key::Escape.into());
                shot("search");
                let place = hits.row_data(hits.row_count() - 1).unwrap().place;
                ui.set_panel(0);
                ui.invoke_open_hit(hits.row_count() as i32 - 1);
                assert_eq!((ui.get_tab(), ui.get_panel(), ui.get_dialog_text().as_str()), (1, 1, ""), "{place}");
                assert_eq!(ui.get_transcript_show(), ui.get_transcript().row_count() as i32 - 1);
                ui.set_panel(0);
                shot("posted");
                ui.set_tab(2);
                shot("settings-chat");
                send(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(900.0, 400.0), delta_x: 0.0, delta_y: -330.0 });
                shot("settings-chat-2");
                ui.set_tab(0);
            }
            17 => {}
            18 => {
                assert_eq!(ui.get_warning(), "zz-last has been silent for 2 seconds.");
                shot("silent");
                assert_eq!(ui.get_session_number(), 8); // the one being recorded, although #77 exists
                ui.invoke_choose_discord(1); // so players are told now
                send(WindowEvent::CloseRequested);
            }
            19 => {
                println!("quitting while recording");
                press(Key::Return.into());
            }
            _ => panic!("the app did not quit"),
        }
    });
    window.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
