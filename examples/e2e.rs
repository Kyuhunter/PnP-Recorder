//! End-to-end check with the real window and PipeWire, but without a real mic
//! or audible sound. Run it through tests/e2e.sh, which sets up fake devices.

use std::time::Instant;

use pnp_recorder::app::{App, start_ticking};
use pnp_recorder::pipewire::{Running, command};
use pnp_recorder::session::Session;
use slint::ComponentHandle;

fn discord() -> Running {
    Running(command("/usr/bin/pw-play").args(["--target", "0", "-P",
        r#"{"application.name": "WEBRTC VoiceEngine", "node.name": "fake-discord"}"#,
        &std::env::var("E2E_TONE").unwrap()]).spawn().unwrap())
}

fn main() {
    let library = std::path::PathBuf::from(std::env::var("E2E_LIBRARY").unwrap());
    let shots = std::env::var("E2E_SHOTS").unwrap();
    let (window, app) = App::start().unwrap();
    let weak = window.as_weak();
    let shot = move |name: &str| {
        let image = weak.unwrap().window().take_snapshot().unwrap();
        let mut data = format!("P6 {} {} 255\n", image.width(), image.height()).into_bytes();
        data.extend(image.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(format!("{shots}/{name}.ppm"), data).unwrap();
    };
    let begin = Instant::now();
    let mut step = 0;
    let mut fake: Option<Running> = None;
    let mut mark = (Instant::now(), 0.0);
    let ui = window.as_weak();
    let _timer = start_ticking(&app, move |app| {
        let now = begin.elapsed().as_secs_f64();
        let due = [1.5, 4.5, 8.0, 8.5, 11.5, 14.5, 15.5, 18.5, 19.0, 21.0, 21.5, 23.0, 24.0, 27.0, 28.0];
        if step == due.len() || now < due[step] {
            return;
        }
        step += 1;
        let check = |app: &mut App, name: &str, rate: f64| {
            let expected = mark.1 + (mark.0.elapsed().as_secs_f64() - 0.15) * rate;
            let position = app.position();
            println!("{name}: at {position:.2}, expected {expected:.2}");
            assert!((position - expected).abs() < 0.45, "{name}");
        };
        match step {
            1 => { ui.unwrap().set_new_title("Curse of Strahd 12".into()); app.toggle_recording(); }
            2 => fake = Some(discord()),
            3 => { app.mark("Boss fight"); shot("record"); }
            4 => drop(fake.take()),
            5 => fake = Some(discord()),
            6 => { app.toggle_recording(); drop(fake.take()); }
            7 => { app.toggle_play(); mark = (Instant::now(), 0.0); }
            8 => { check(app, "play", 1.0); app.seek(5.0); mark = (Instant::now(), 5.0); }
            9 => { app.set_mix(1, Some(1.5), Some(true)); shot("review"); }
            10 => check(app, "seek", 1.0),
            11 => { app.set_speed(4); app.seek(2.0); mark = (Instant::now(), 2.0); }
            12 => { check(app, "double speed", 2.0); app.toggle_play(); }
            13 => { app.change_view(|v| v.set(3.0, 6.0)); app.export_to(&library.join("mix.mp3")); }
            14 => { shot("zoomed"); }
            _ => app.quit(),
        }
    });
    window.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
    let session = &Session::list(std::path::Path::new(&std::env::var("E2E_LIBRARY").unwrap()))[0];
    println!("{}", session.folder.display());
}
