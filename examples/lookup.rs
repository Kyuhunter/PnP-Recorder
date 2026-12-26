//! Opens the window for looking something up and types into it. Run through tests/clicks.sh.

use std::time::Duration;

use pnp_recorder::overlay;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model};

fn main() {
    let shots = std::path::PathBuf::from(std::env::var("E2E_SHOTS").unwrap());
    let root = shots.join("lookup-notes");
    let folder = root.join("Curse of Strahd/Characters");
    std::fs::create_dir_all(&folder).unwrap();
    let secret = "---\nprivate: true\n---\nSold the group to [[Strahd]].\n\n".to_owned() + &"He is afraid of wolves.\n\n".repeat(30);
    std::fs::write(folder.join("Ismark.md"), secret).unwrap();
    std::fs::write(folder.join("Ireena.md"), "Sister of [[Ismark]].").unwrap();
    let window = overlay::look_up(&root, "Curse of Strahd").unwrap();
    let weak = window.as_weak();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, Duration::from_millis(900), move || {
        let ui = weak.unwrap();
        let press = |text: slint::SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        press(Key::Return.into()); // nothing to open yet
        "ismar".chars().for_each(|c| press(c.into()));
        assert!(ui.get_names().iter().eq(["Ismark", "Ireena"]));
        assert!(ui.get_private() && ui.get_text().starts_with("Sold the group to Strahd."), "{}", ui.get_text());
        let image = ui.window().take_snapshot().unwrap();
        let mut data = format!("P6 {} {} 255\n", image.width(), image.height()).into_bytes();
        data.extend(image.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(shots.join("lookup.ppm"), data).unwrap();
        press(Key::DownArrow.into());
        press(Key::DownArrow.into()); // stays at the last one
        assert_eq!((ui.get_current(), ui.get_text().as_str(), ui.get_private()), (1, "Sister of Ismark.", false));
        press(Key::Escape.into());
    });
    window.run().unwrap();
    println!("looked something up");
}
