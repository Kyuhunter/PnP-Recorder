//! Opens the window for quick notes and types into it. Run through tests/clicks.sh.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use pnp_recorder::overlay;
use pnp_recorder::remote::{Now, Wish};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};

fn main() {
    let now = Now { session: "/x".into(), title: "Curse of Strahd #12".into(), at: 2530.0, paused: false };
    let asked: Rc<RefCell<Vec<Wish>>> = Rc::default();
    let (noted, fail) = (asked.clone(), RefCell::new(true));
    let window = overlay::open(now, move |wish| {
        noted.borrow_mut().push(wish.clone());
        if fail.replace(false) { Err("PnP Recorder is not open.".into()) } else { Ok(None) }
    }).unwrap();
    let weak = window.as_weak();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, Duration::from_millis(900), move || {
        let ui = weak.unwrap();
        println!("has the keyboard: {}", ui.window().is_visible() && ui.get_focused());
        let press = |text: slint::SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        press(Key::Return.into()); // nothing to save yet
        "Found a kéy".chars().for_each(|c| press(c.into()));
        press(Key::Return.into());
        assert_eq!((ui.get_error().as_str(), ui.get_text().as_str()), ("PnP Recorder is not open.", "Found a kéy")); // kept
        let image = ui.window().take_snapshot().unwrap();
        let mut data = format!("P6 {} {} 255\n", image.width(), image.height()).into_bytes();
        data.extend(image.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(std::env::var("E2E_SHOTS").unwrap() + "/overlay.ppm", data).unwrap();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: "m".into() });
    });
    window.run().unwrap();
    let text = || "Found a kéy".to_owned();
    assert_eq!(*asked.borrow(), [Wish::Note { session: "/x".into(), at: 2530.0, text: text() },
        Wish::Marker { at: Some(2530.0), text: text() }]);
}
