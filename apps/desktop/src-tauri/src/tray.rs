//! Closing to the tray: X may keep Pooch running in the
//! background, where it can be opened again or quit from its icon.
//!
//! The window is only ever hidden while an icon exists to bring it back.
//! There is none on Linux: many desktops show no such icons, the library
//! can't tell, and it panics where a system library is missing. Closing the
//! window closes Pooch there. Whoever hosts is asked first, each time
//! ([`Backend::press_x`]).
//!
//! What X does is the person's choice ([`Choice`]). It is kept with the
//! app's settings, which belong to the window; this side reads it.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

use crate::backend::{Backend, Hosting, UiEvent};

/// What pressing X does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Not chosen yet: ask.
    Ask,
    /// Keep running in the background.
    Keep,
    /// Close Pooch.
    Close,
}

/// The setting's name in `desktop.json`.
pub const SETTING: &str = "onClose";

/// The choice in the app's settings. Anything unknown asks.
pub fn choice(prefs: &serde_json::Value) -> Choice {
    match prefs.get(SETTING).and_then(serde_json::Value::as_str) {
        Some("keep") => Choice::Keep,
        Some("close") => Choice::Close,
        _ => Choice::Ask,
    }
}

/// What to do now that X was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// Let the window close.
    Close,
    /// Leave it open: a question is on screen.
    Asked,
    /// Hide it.
    Hide,
}

/// Which communities this computer hosts, in a line for the menu.
#[derive(Debug, Default)]
struct HostingLine(BTreeMap<String, bool>);

impl HostingLine {
    /// Takes in a change; `true` stands for running, `false` for starting.
    fn set(&mut self, community: &str, h: &Hosting) {
        if h.running || h.starting {
            self.0.insert(community.into(), h.running);
        } else {
            self.0.remove(community);
        }
    }

    fn words(&self) -> &'static str {
        if self.0.values().any(|running| *running) {
            "Hosting is on"
        } else if self.0.is_empty() {
            "Hosting is off"
        } else {
            "Hosting is starting…"
        }
    }
}

/// The icon, once it exists (as managed state).
pub struct Tray<R: Runtime> {
    line: MenuItem<R>,
    hosting: Mutex<HostingLine>,
}

/// Whether this system gets an icon.
const fn possible() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Puts the icon up. If that fails, there is none and X closes.
pub fn set_up<R: Runtime>(app: &AppHandle<R>) {
    if possible()
        && let Err(e) = build(app)
    {
        eprintln!("Pooch has no icon in the tray: {e}");
    }
}

fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let Some(icon) = app.default_window_icon().cloned() else {
        return Ok(());
    };
    let line = MenuItemBuilder::with_id("hosting", HostingLine::default().words())
        .enabled(false)
        .build(app)?;
    let menu = MenuBuilder::new(app)
        .text("open", "Open Pooch")
        .item(&line)
        .separator()
        .text("quit", "Quit")
        .build()?;
    TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("Pooch")
        .menu(&menu)
        // Each system's habit: a click opens the menu on a Mac and the
        // window on Windows.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show(app),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|icon, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
                && !cfg!(target_os = "macos")
            {
                show(icon.app_handle());
            }
        })
        .build(app)?;
    app.manage(Tray {
        line,
        hosting: Mutex::default(),
    });
    Ok(())
}

/// Whether the window can be hidden and found again.
pub fn exists<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Tray<R>>().is_some()
}

/// Brings the window up.
pub fn show<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Hides the window, if there is an icon to bring it back. A recovery code
/// that nobody decided about yet is let go of (spike 17).
pub fn hide<R: Runtime>(app: &AppHandle<R>) -> bool {
    let window = app.get_webview_window("main").filter(|_| exists(app));
    let hidden = window.is_some_and(|w| w.hide().is_ok());
    if hidden {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(b) = app.try_state::<Backend>() {
                b.recover_cancel().await;
            }
        });
    }
    hidden
}

/// How long a window without a tray has to say that it asks. (KDE holds a
/// logout up when a window is still there after 10 s.)
const MUST_REACT: Duration = Duration::from_secs(8);

/// Whether the window, told just now to ask before closing, doesn't even say
/// after a while that it does: then its page hangs, and so does the clock
/// that would close it.
pub async fn is_ignored(backend: &Backend) -> bool {
    tokio::time::sleep(MUST_REACT).await;
    // (Asked again since: that one has a clock of its own.)
    backend.ignores_the_question(MUST_REACT)
}

/// Closes the window if it [ignores the question](is_ignored).
pub fn close_if_ignored<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(backend) = app.try_state::<Backend>() else {
            return;
        };
        if is_ignored(&backend).await
            && let Some(w) = app.get_webview_window("main")
        {
            let _ = w.destroy();
        }
    });
}

/// Quits, unless files in a message box weren't sent: that is asked first,
/// in the window.
fn quit<R: Runtime>(app: &AppHandle<R>) {
    let asked = app
        .try_state::<Backend>()
        .is_some_and(|b| b.ask_before_closing());
    if asked {
        show(app);
    } else if let Some(w) = app.get_webview_window("main") {
        let _ = w.destroy();
    } else {
        app.exit(0);
    }
}

/// Keeps the menu's line about hosting up to date.
pub fn heard<R: Runtime>(app: &AppHandle<R>, e: &UiEvent) {
    let UiEvent::Hosting { community, hosting } = e else {
        return;
    };
    let Some(tray) = app.try_state::<Tray<R>>() else {
        return;
    };
    let words = {
        let mut line = tray
            .hosting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        line.set(community, hosting);
        line.words()
    };
    // (Not from here: it would wait for the main thread, which may be
    // waiting for hosting to stop.)
    let line = tray.line.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = line.set_text(words);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_choice_is_asked_until_it_is_made() {
        assert_eq!(choice(&json!({})), Choice::Ask);
        assert_eq!(choice(&json!({ "onClose": 3 })), Choice::Ask);
        assert_eq!(choice(&json!({ "onClose": "what" })), Choice::Ask);
        assert_eq!(choice(&json!({ "onClose": "keep" })), Choice::Keep);
        assert_eq!(choice(&json!({ "onClose": "close" })), Choice::Close);
    }

    #[test]
    fn the_menu_says_whether_hosting_is_on() {
        let state = |running, starting| Hosting {
            running,
            starting,
            reach: None,
            problem: None,
        };
        let mut l = HostingLine::default();
        assert_eq!(l.words(), "Hosting is off");
        l.set("a", &state(false, true));
        assert_eq!(l.words(), "Hosting is starting…");
        l.set("a", &state(true, false));
        l.set("b", &state(false, true));
        assert_eq!(l.words(), "Hosting is on");
        l.set("a", &state(false, false));
        l.set("b", &state(false, false));
        assert_eq!(l.words(), "Hosting is off");
    }
}
