//! # pooch-desktop
//!
//! The Pooch desktop app (spike 6): communities, channels, messages and
//! members side by side in one window, over the same Rust core as the CLI.
//!
//! The Rust side is a **thin layer**. The window (Svelte, in `../src`)
//! calls [`commands`], each of which calls one method of [`backend`],
//! which calls `pooch-client`. Each open community's event stream is
//! forwarded to the window as the `pooch:event` Tauri event. There is no
//! protocol logic here: no logs, keys, sync or permission rules.
//!
//! Security settings (see `docs/poc/spike-6.md`):
//! - a strict content security policy (`tauri.conf.json`): only the app's
//!   own scripts and styles, no remote anything;
//! - the window may call only this app's own commands, plus listening to
//!   events (`capabilities/main.json`, checked against [`commands::COMMANDS`]
//!   by a test); no shell, file system, HTTP or opener plugins;
//! - pictures people send come through one URI scheme of the app's own
//!   ([`files::SCHEME`], spike 9), the only addition to the policy's
//!   `img-src`;
//! - the webview may not navigate away from the app ([`navigation_allowed`]);
//! - notifications are shown from this side, so the window has no
//!   notification permission of its own; a click on one comes back as an
//!   event ([`notices`], spike 13).
//!
//! `pooch-desktop --self-test [DIR]` runs [`selftest`] without a window.

pub mod backend;
pub mod commands;
pub mod error;
pub mod files;
pub mod notices;
pub mod prefs;
pub mod recovering;
pub mod selftest;
pub mod tray;

use std::sync::Arc;

use tauri::{Emitter, Manager, Url};
use tauri_plugin_notification::NotificationExt;

use crate::backend::{Backend, LOCAL_ONLY_ENV, Sink, UiEvent};
use crate::tray::Press;

/// The Tauri event the window listens to.
pub const EVENT: &str = "pooch:event";

/// The dev server `pnpm tauri dev` loads (debug builds only).
pub const DEV_URL: &str = "http://127.0.0.1:1420";

/// May the webview go to `url`? Only the app's own pages: links in
/// messages never navigate the window.
pub fn navigation_allowed(url: &Url) -> bool {
    match url.scheme() {
        // Linux and macOS serve the app as tauri://localhost.
        "tauri" => url.host_str() == Some("localhost"),
        // Windows serves it as http(s)://tauri.localhost.
        "http" | "https" if url.host_str() == Some("tauri.localhost") => true,
        "http" if cfg!(debug_assertions) => {
            url.host_str() == Some(DEV_HOST) && url.port() == Some(DEV_PORT)
        }
        "about" => url.as_str() == "about:blank",
        _ => false,
    }
}

/// The dev server's host and port, as in [`DEV_URL`].
const DEV_HOST: &str = "127.0.0.1";
const DEV_PORT: u16 = 1420;

/// Why the window can't open here, if it can't: on Linux and the BSDs
/// there must be a desktop session (X11 or Wayland). Said plainly, rather
/// than letting the windowing library panic.
pub fn no_desktop() -> Option<&'static str> {
    no_desktop_with(|k| std::env::var_os(k).filter(|v| !v.is_empty()).is_some())
}

fn no_desktop_with(is_set: impl Fn(&str) -> bool) -> Option<&'static str> {
    let needs_session = cfg!(all(unix, not(target_os = "macos")));
    if needs_session && !is_set("DISPLAY") && !is_set("WAYLAND_DISPLAY") {
        Some(
            "Pooch needs a desktop session to open its window, and there isn't one here \
             (no DISPLAY or WAYLAND_DISPLAY). Start it from your desktop, or run \
             `pooch-desktop --self-test` to check it without a window.",
        )
    } else {
        None
    }
}

fn navigation_guard<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("pooch-navigation")
        .on_navigation(|_, url| navigation_allowed(url))
        .build()
}

/// Brings the window up at what notification `id` was about.
fn open_notice<R: tauri::Runtime>(app: &tauri::AppHandle<R>, id: i32) {
    tray::show(app);
    if let Some(b) = app.try_state::<Backend>() {
        b.open_notice(id);
    }
}

/// Starting Pooch again shows the window that is open. What
/// the second start was given (its arguments and folder) comes from
/// another process and is ignored.
///
/// Not on macOS, which opens the running app by itself, and where the
/// plugin would use a socket with a fixed name in the shared `/tmp`. Not
/// with a data folder of one's own either: that is another Pooch.
fn one_window(app: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    if cfg!(target_os = "macos") || std::env::var_os("POOCH_DATA_DIR").is_some() {
        return app;
    }
    app.plugin(tauri_plugin_single_instance::init(|app, _args, _folder| {
        tray::show(app);
    }))
}

/// Starts the app; returns when the window closes.
pub fn run() {
    if let Err(e) = try_run() {
        eprintln!("Pooch couldn't start: {e}");
        std::process::exit(1);
    }
}

fn try_run() -> Result<(), Box<dyn std::error::Error>> {
    // (First, as the plugin asks: a second start ends before anything else
    // begins.)
    one_window(tauri::Builder::default())
        .plugin(tauri_plugin_notification::init())
        .plugin(navigation_guard())
        .setup(|app| {
            let handle = app.handle().clone();
            let sink: Sink = Arc::new(move |e: UiEvent| {
                tray::heard(&handle, &e);
                let _ = handle.emit(EVENT, e);
            });
            let local_only = std::env::var(LOCAL_ONLY_ENV).is_ok_and(|v| v == "1");
            app.manage(Backend::new(None, local_only, sink)?);
            tray::set_up(app.handle());
            // A click on a notification brings the window up at what it was
            // about (spike 13). The window itself isn't asked for this.
            let handle = app.handle().clone();
            app.notification().on_action(move |a| {
                if let Some(n) = a.notification().filter(|_| a.action_id() == "tap") {
                    open_notice(&handle, n.id());
                }
            })?;
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol(files::SCHEME, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                let answer = match app.try_state::<Backend>() {
                    Some(b) => files::answer(&b, request.method(), request.uri().path()).await,
                    None => files::nothing(tauri::http::StatusCode::NOT_FOUND),
                };
                responder.respond(answer);
            });
        })
        .invoke_handler(crate::pooch_handler!())
        .build(tauri::generate_context!())?
        .run(|app, event| {
            let Some(backend) = app.try_state::<Backend>() else {
                return;
            };
            match event {
                tauri::RunEvent::WindowEvent {
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } => match backend.press_x(tray::exists(app)) {
                    Press::Close => {}
                    Press::Asked => {
                        api.prevent_close();
                        if !tray::exists(app) {
                            tray::close_if_ignored(app);
                        }
                    }
                    // (If it can't be hidden, it closes.)
                    Press::Hide => {
                        if tray::hide(app) {
                            api.prevent_close();
                        }
                    }
                },
                // A click on the Dock's icon while the window is hidden.
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => tray::show(app),
                tauri::RunEvent::Exit => {
                    tauri::async_runtime::block_on(backend.shutdown());
                }
                _ => {}
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn only_the_app_itself_is_navigable() {
        assert!(navigation_allowed(&url("tauri://localhost/")));
        assert!(navigation_allowed(&url("tauri://localhost/index.html")));
        assert!(navigation_allowed(&url("http://tauri.localhost/")));
        assert!(navigation_allowed(&url("https://tauri.localhost/")));
        assert!(navigation_allowed(&url("about:blank")));
        for bad in [
            "https://pooch.chat/i#abc",
            "https://example.com/",
            "http://localhost.evil.example/",
            "tauri://evil/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "http://127.0.0.1:9999/",
            "http://127.0.0.1:14200/",
            "http://127.0.0.1.evil.example:1420/",
            "https://127.0.0.1:1420/",
        ] {
            assert!(!navigation_allowed(&url(bad)), "{bad}");
        }
        assert_eq!(
            navigation_allowed(&url("http://127.0.0.1:1420/")),
            cfg!(debug_assertions)
        );
        assert_eq!(DEV_URL, format!("http://{DEV_HOST}:{DEV_PORT}"));
    }

    #[test]
    fn a_missing_desktop_session_is_said_plainly() {
        let linux_like = cfg!(all(unix, not(target_os = "macos")));
        assert_eq!(no_desktop_with(|_| false).is_some(), linux_like);
        assert!(no_desktop_with(|k| k == "DISPLAY").is_none());
        assert!(no_desktop_with(|k| k == "WAYLAND_DISPLAY").is_none());
    }
}
