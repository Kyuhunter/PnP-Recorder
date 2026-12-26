//! A small window for a quick note, shown on top of whatever else is open. It runs
//! as a process of its own, and only for as long as it is needed.

use slint::winit_030::winit::platform::startup_notify::WindowAttributesExtStartupNotify;
use slint::winit_030::winit::window::ActivationToken;
use slint::{BackendSelector, ComponentHandle, PlatformError, SharedString};

use crate::app::NoteWindow;
use crate::notes;
use crate::remote::{Now, Reply, Wish};
use crate::session::format_time;
use crate::settings::Settings;

/// Show it for a note about this moment.
pub fn open(now: Now, ask: impl Fn(&Wish) -> Reply + 'static) -> Result<NoteWindow, PlatformError> {
    // The desktop passes this on after a shortcut, so that the window may take the keyboard.
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok().filter(|token| !token.is_empty());
    BackendSelector::new().with_winit_window_attributes_hook(move |attributes| match &token {
        Some(token) => attributes.with_activation_token(ActivationToken::from_raw(token.clone())),
        None => attributes,
    }).select()?;
    let window = NoteWindow::new()?;
    slint::set_xdg_app_id("pnp-recorder")?;
    window.set_about(format!("{}{}  ·  {}", format_time(now.at), if now.paused { " (paused)" } else { "" }, now.title).into());
    let names: Vec<_> = notes::CATEGORIES.iter().map(|(name, _)| SharedString::from(*name)).collect();
    window.set_categories(names.as_slice().into());
    let (weak, settings) = (window.as_weak(), Settings::load());
    window.on_category_selected(move |i| weak.unwrap().set_private(settings.is_private(i.max(0) as usize)));
    let weak = window.as_weak();
    window.on_done(move |text, marker| {
        let text = notes::tagged(&text, weak.unwrap().get_category().max(0) as usize, weak.unwrap().get_private());
        let wish = if marker { Wish::Marker { at: Some(now.at), text } } else {
            Wish::Note { session: now.session.clone(), at: now.at, text }
        };
        let window = weak.unwrap();
        match ask(&wish) {
            Ok(_) => close(&window),
            Err(error) => window.set_error(error.into()), // the text can still be copied
        }
    });
    let weak = window.as_weak();
    window.on_cancel(move || close(&weak.unwrap()));
    Ok(window)
}

fn close(window: &NoteWindow) {
    let _ = window.hide();
    let _ = slint::quit_event_loop();
}
