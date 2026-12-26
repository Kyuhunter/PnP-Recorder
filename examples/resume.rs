//! Opens the app again after examples/clicks.rs quit while recording, and waits until
//! that recording was processed by itself. Run it through tests/clicks.sh.

use std::time::Instant;

use pnp_recorder::app::{App, start_ticking};
use slint::{ComponentHandle, Model};

fn main() {
    let (window, app) = App::start().unwrap();
    let (ui, begin) = (window.as_weak(), Instant::now());
    let (mut done, mut again, mut restarted) = (None, false, None);
    let _timer = start_ticking(&app, move |app| {
        let ui = ui.unwrap();
        assert_eq!(ui.get_dialog_title(), "", "{}", ui.get_dialog_text());
        if app.unfinished() == 0 {
            let done = *done.get_or_insert_with(Instant::now);
            if done.elapsed().as_millis() < 700 {
                return; // the notification is sent in the background
            }
            assert!((ui.get_after_transcribe() || again) && ui.get_transcript().row_count() == 40);
            assert_eq!(ui.get_summary(), "They met [[Strahd]].");
            app.open_pages(); // the suggestions are there already
            assert!(ui.get_pages_asking() && ui.get_pages().row_count() == 1);
            if again {
                return app.quit();
            }
            // Now the same again, but asked for, and although the settings say otherwise.
            again = true;
            ui.set_pages_asking(false);
            let folder = app.current_folder().unwrap();
            for file in ["transcript.json", "summary.md", "pages.json"] {
                std::fs::remove_file(folder.join(file)).unwrap();
            }
            ui.set_after_transcribe(false);
            ui.set_after_summarize(false);
            app.after_changed();
            app.select_session(app.current_index());
            ui.set_tab(1);
            ui.set_panel(4);
            app.show_steps();
            assert_eq!((ui.get_steps_can_run(), ui.get_summary().as_str()), (true, ""));
            app.ask_auto();
            assert!(ui.get_dialog_text().contains("• Transcribe it. Groq gets") && ui.get_dialog_text().contains("• Look for news"), "{}", ui.get_dialog_text());
            app.dialog_closed(true);
            assert!(app.unfinished() == 1 && ui.get_steps_working() == "Waiting…", "{}", ui.get_steps_working());
            restarted = Some(Instant::now());
            return;
        }
        assert!(restarted.unwrap_or(begin).elapsed().as_secs() < 15, "still working on {}", app.unfinished());
    });
    window.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
