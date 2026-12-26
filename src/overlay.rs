//! Small windows for a quick note and for looking something up, shown on top of whatever
//! else is open. Each runs as a process of its own, and only for as long as it is needed.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use slint::winit_030::winit::platform::startup_notify::WindowAttributesExtStartupNotify;
use slint::winit_030::winit::window::ActivationToken;
use slint::{BackendSelector, ComponentHandle, PlatformError, SharedString};

use crate::app::{LookupWindow, NoteWindow};
use crate::pipewire::command;
use crate::{lookup, notebook, notes};
use crate::remote::{Now, Reply, Wish};
use crate::session::format_time;
use crate::settings::Settings;

/// Let the next window come to the front.
fn prepare() -> Result<(), PlatformError> {
    // The desktop passes this on after a shortcut, so that the window may take the keyboard.
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok().filter(|token| !token.is_empty());
    BackendSelector::new().with_winit_window_attributes_hook(move |attributes| match &token {
        Some(token) => attributes.with_activation_token(ActivationToken::from_raw(token.clone())),
        None => attributes,
    }).select()
}

/// Show pages of a campaign that fit what is typed.
pub fn look_up(root: &Path, campaign: &str) -> Result<LookupWindow, PlatformError> {
    prepare()?;
    let window = LookupWindow::new()?;
    slint::set_xdg_app_id("pnp-recorder")?;
    window.set_campaign(campaign.into());
    let entries = Rc::new(lookup::load(root, campaign));
    window.set_empty(entries.is_empty());
    let found: Rc<RefCell<Vec<usize>>> = Rc::default();
    let (weak, all, list) = (window.as_weak(), entries.clone(), found.clone());
    let show = move |index: usize| {
        let window = weak.unwrap();
        let entry = list.borrow().get(index).map(|i| &all[*i]);
        window.set_current(index as i32);
        window.set_text(entry.map_or("", |entry| &entry.text).into());
        window.set_private(entry.is_some_and(|entry| entry.private));
    };
    let (weak, all, list, select) = (window.as_weak(), entries.clone(), found.clone(), show.clone());
    window.on_search(move |query| {
        *list.borrow_mut() = lookup::find(&all, &query);
        let names: Vec<_> = list.borrow().iter().map(|i| SharedString::from(&all[*i].name)).collect();
        weak.unwrap().set_names(names.as_slice().into());
        select(0);
    });
    window.on_selected(move |index| show(index.max(0) as usize));
    let weak = window.as_weak();
    window.on_open(move || {
        let window = weak.unwrap();
        if let Some(i) = found.borrow().get(window.get_current().max(0) as usize) {
            let _ = window.hide();
            // Not in the background, because that would end with this program.
            let _ = command("xdg-open").arg(notebook::address(&entries[*i].path)).status();
            let _ = slint::quit_event_loop();
        }
    });
    let weak = window.as_weak();
    window.on_cancel(move || {
        let _ = weak.unwrap().hide();
        let _ = slint::quit_event_loop();
    });
    Ok(window)
}

/// Show the window for a note about this moment.
pub fn open(now: Now, ask: impl Fn(&Wish) -> Reply + 'static) -> Result<NoteWindow, PlatformError> {
    prepare()?;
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
