//! The Settings window: one instance, built on demand, destroyed when closed.

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::settings::WINDOW;

/// Focuses the Settings window, or builds it. Callable from any thread except the
/// main one while it is blocked waiting (menu handlers hand this to a thread).
pub fn open(app: &AppHandle) {
    open_on(app, None);
}

/// The page for `tab`: `settings.html?tab=<tab>` (tab ids are plain words).
fn page(tab: Option<&str>) -> String {
    match tab.filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric())) {
        Some(t) => format!("settings.html?tab={t}"),
        None => "settings.html".into(),
    }
}

/// As [`open`], on `tab` (an open window is told to switch, through its
/// unsaved-changes question).
pub fn open_on(app: &AppHandle, tab: Option<&str>) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let Some(tab) = tab {
            let _ = app.emit_to(WINDOW, "settings:tab", tab);
        }
        return;
    }
    let built = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App(page(tab).into()))
        .title("Flick Settings")
        .inner_size(820.0, 560.0)
        .min_inner_size(800.0, 440.0)
        .decorations(true)
        .resizable(true)
        .skip_taskbar(false)
        .center()
        .build();
    match built {
        Ok(w) => {
            if let Ok(h) = w.hwnd() {
                crate::window::guard_dead_keys(app, h.0 as isize);
            }
            // A pause for hotkey capture (bar and direct keys) must never outlive the window.
            let handle = app.clone();
            w.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    let app = handle.clone();
                    if let Some(state) = app.try_state::<crate::AppState>() {
                        state.win_key.flags.set_paused(false);
                    }
                    std::thread::spawn(move || {
                        crate::hotkey::set_paused(&app, false);
                        // A crashed page never sends the resume itself.
                        if let Some(keys) = app.try_state::<std::sync::Arc<crate::direct_keys::DirectKeys>>() {
                            keys.pause(false);
                        }
                    });
                }
            });
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("could not open the Settings window: {e}"),
    }
}

/// Opens the window off the calling thread (for the tray's menu handler, which runs
/// on the main thread, where building a window would wait on itself).
pub fn open_soon(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || open(&app));
}

/// [`open_on`] off the calling thread.
pub fn open_on_soon(app: &AppHandle, tab: &'static str) {
    let app = app.clone();
    std::thread::spawn(move || open_on(&app, Some(tab)));
}

#[cfg(test)]
mod tests {
    use super::page;

    #[test]
    fn the_page_carries_only_a_plain_tab() {
        assert_eq!(page(None), "settings.html");
        assert_eq!(page(Some("report")), "settings.html?tab=report");
        assert_eq!(page(Some("")), "settings.html");
        assert_eq!(page(Some("a&b=c")), "settings.html");
    }
}
