//! The Settings window's Report page: the details a report can carry, and
//! "Open on GitHub" (copy the whole report, open the pre-filled issue).

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::clipboard::{Clipboard, WindowsClipboard};
use crate::config::Config;
use crate::{report, AppState};

/// Only this page may be opened, whatever the page sends.
const ISSUE_PREFIX: &str = "https://github.com/Whiskey-Bravo/flick/issues/new?";

#[derive(Serialize)]
pub struct ReportDetails {
    pub version: String,
    pub windows: String,
    pub settings: Vec<(String, String)>,
    pub events: Vec<String>,
    pub searches: Vec<String>,
    pub crashed: bool,
}

/// The main settings, in the order the report lists them. Never shortcut,
/// snippet or workspace contents, nor folder lists.
pub fn settings_pairs(c: &Config) -> Vec<(String, String)> {
    let on = |b: bool| if b { "on" } else { "off" }.to_string();
    vec![
        ("hotkey".into(), c.hotkey.clone()),
        // Empty means the default (see `Config`).
        ("theme".into(), or_default(&c.theme, "dark")),
        ("animations".into(), or_default(&c.animations, "minimal")),
        ("win_key".into(), on(c.win_key)),
        ("show_taskbar".into(), on(c.show_taskbar)),
        ("online".into(), on(c.online)),
        ("tab_completion".into(), on(c.tab_completion)),
        ("history".into(), on(c.history)),
    ]
}

fn or_default(value: &str, default: &str) -> String {
    if value.trim().is_empty() { default.into() } else { value.into() }
}

/// "Windows 11 build 26300" from the build number (11 from build 22000 on).
pub fn windows_text(build: Option<u32>) -> String {
    match build {
        Some(b) if b >= 22000 => format!("Windows 11 build {b}"),
        Some(b) => format!("Windows 10 build {b}"),
        None => "Windows (build unknown)".into(),
    }
}

/// "2 (100%, 150%)": the monitors and their scaling.
pub fn monitors_text(scales: &[f64]) -> String {
    let list: Vec<String> = scales.iter().map(|s| format!("{}%", (s * 100.0).round())).collect();
    format!("{} ({})", scales.len(), list.join(", "))
}

/// The issue link when it is Flick's own new-issue page.
pub fn checked_url(url: &str) -> Result<&str, String> {
    if url.starts_with(ISSUE_PREFIX) && !url.contains(['\r', '\n', ' ']) {
        Ok(url)
    } else {
        Err("not Flick's issue page".into())
    }
}

#[tauri::command(async)]
pub fn report_details(app: AppHandle, state: State<AppState>) -> ReportDetails {
    let mut settings = settings_pairs(&state.config.lock().unwrap_or_else(|e| e.into_inner()));
    let scales: Vec<f64> = app
        .get_webview_window(crate::settings::WINDOW)
        .and_then(|w| w.available_monitors().ok())
        .map(|ms| ms.iter().map(|m| m.scale_factor()).collect())
        .unwrap_or_default();
    if !scales.is_empty() {
        settings.push(("monitors".into(), monitors_text(&scales)));
    }
    ReportDetails {
        version: app.package_info().version.to_string(),
        windows: windows_text(crate::window::registry::build()),
        settings,
        events: report::recent(),
        searches: report::searches(),
        crashed: report::crashed(),
    }
}

/// Copies the whole report, then opens the pre-filled issue. The report's
/// text is never logged.
#[tauri::command(async)]
pub fn open_report(url: String, text: String) -> Result<(), String> {
    let url = checked_url(&url)?;
    WindowsClipboard.set_text(&text)?;
    crate::launch::open_uri(url)?;
    report::clear_crash();
    report::event(report::Kind::Action, "report: opened on GitHub");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_pairs_order_and_values() {
        let c = Config { win_key: true, online: false, ..Config::default() };
        let pairs = settings_pairs(&c);
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["hotkey", "theme", "animations", "win_key", "show_taskbar", "online", "tab_completion", "history"]);
        assert_eq!(pairs[3].1, "on");
        assert_eq!(pairs[5].1, "off");
        assert_eq!(pairs[0].1, c.hotkey);
        // Unset: the default the bar uses, never an empty value.
        let plain = settings_pairs(&Config { theme: String::new(), animations: String::new(), ..Config::default() });
        assert_eq!((plain[1].1.as_str(), plain[2].1.as_str()), ("dark", "minimal"));
    }

    #[test]
    fn windows_and_monitors_text() {
        assert_eq!(windows_text(Some(26300)), "Windows 11 build 26300");
        assert_eq!(windows_text(Some(19045)), "Windows 10 build 19045");
        assert_eq!(windows_text(None), "Windows (build unknown)");
        assert_eq!(monitors_text(&[1.0, 1.5]), "2 (100%, 150%)");
    }

    #[test]
    fn open_report_refuses_other_urls() {
        let good = "https://github.com/Whiskey-Bravo/flick/issues/new?template=bug.yml&title=x";
        assert_eq!(checked_url(good), Ok(good));
        for bad in [
            "https://github.com/someone/else/issues/new?x",
            "https://evil.example/?https://github.com/Whiskey-Bravo/flick/issues/new?",
            "file:///C:/x",
            "https://github.com/Whiskey-Bravo/flick/issues/new?a=1\nb",
        ] {
            assert!(checked_url(bad).is_err(), "{bad}");
        }
    }
}
