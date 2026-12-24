use std::sync::atomic::{AtomicBool, Ordering};

use pnp_recorder::app::{App, start_ticking};
use slint::ComponentHandle;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_signal: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}


fn main() -> Result<(), slint::PlatformError> {
    // SAFETY: called before any other thread exists; the handler only stores a flag.
    unsafe {
        // One shared heap instead of one per thread keeps memory use down.
        libc::mallopt(libc::M_ARENA_MAX, 1);
        // Ctrl+C or a logout finishes the recording properly, without asking.
        let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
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
