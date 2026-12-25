//! Opens the app again after examples/clicks.rs quit while recording, and waits until
//! that recording was processed by itself. Run it through tests/clicks.sh.

use std::time::Instant;

use pnp_recorder::app::{App, start_ticking};
use slint::{ComponentHandle, Model};

fn main() {
    let (window, app) = App::start().unwrap();
    let (ui, begin) = (window.as_weak(), Instant::now());
    let _timer = start_ticking(&app, move |app| {
        let ui = ui.unwrap();
        assert_eq!(ui.get_dialog_title(), "", "{}", ui.get_dialog_text());
        if app.unfinished() == 0 {
            assert!(ui.get_after_pages() && ui.get_transcript().row_count() == 40);
            assert_eq!(ui.get_summary(), "They met [[Strahd]].");
            app.open_pages(); // the suggestions are there already
            assert!(ui.get_pages_asking() && ui.get_pages().row_count() == 1);
            app.quit();
        }
        assert!(begin.elapsed().as_secs() < 15, "still working on {}", app.unfinished());
    });
    window.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
