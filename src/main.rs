use std::sync::atomic::{AtomicBool, Ordering};

use pnp_recorder::app::{App, start_ticking};
use pnp_recorder::guard;
use pnp_recorder::overlay;
use pnp_recorder::pipewire::command;
use pnp_recorder::remote::{self, Wish};
use pnp_recorder::settings::Settings;
use slint::ComponentHandle;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_signal: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}


/// Do what a global shortcut stands for.
fn run_command(name: &str) -> Result<(), String> {
    let wish = match name {
        "note" => {
            let now = remote::ask(&Wish::Status)?.ok_or("Nothing is being recorded.")?;
            let window = overlay::open(now, remote::ask).map_err(|e| e.to_string())?;
            return window.run().map_err(|e| e.to_string());
        }
        "lookup" => {
            // This needs neither a recording nor the app itself.
            let settings = Settings::load();
            let root = settings.notes.as_deref().ok_or("Choose a folder for notes in the settings of PnP Recorder first.")?;
            let campaign = settings.campaign.as_deref().ok_or("Choose a campaign in PnP Recorder first.")?;
            let window = overlay::look_up(root, campaign).map_err(|e| e.to_string())?;
            return window.run().map_err(|e| e.to_string());
        }
        "marker" => Wish::Marker { at: None, text: String::new() },
        "pause" => Wish::Pause,
        "record" => Wish::Record,
        _ => return Err("Usage: pnp-recorder [note | lookup | marker | pause | record]".into()),
    };
    remote::ask(&wish).map(drop)
}

fn main() -> Result<(), slint::PlatformError> {
    guard::start();
    // SAFETY: called before any other thread exists; the handler only stores a flag.
    unsafe {
        // One shared heap instead of one per thread keeps memory use down.
        libc::mallopt(libc::M_ARENA_MAX, 1);
        // Ctrl+C or a logout finishes the recording properly, without asking.
        let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
    if let Some(name) = std::env::args().nth(1) {
        if let Err(error) = run_command(&name) {
            eprintln!("{error}");
            let _ = command("notify-send").args(["-a", "PnP Recorder", "-i", "pnp-recorder", "--", "PnP Recorder", &error]).status();
            std::process::exit(1);
        }
        return Ok(());
    }
    let (window, app) = App::start()?;
    slint::set_xdg_app_id("pnp-recorder")?; // needs the window to exist, but not be shown
    let _timer = start_ticking(&app, |app| {
        if INTERRUPTED.swap(false, Ordering::Relaxed) {
            app.quit();
        }
    });
    window.show()?;
    slint::run_event_loop_until_quit()
}
