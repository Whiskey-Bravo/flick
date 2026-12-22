//! Commands the bar front end invokes. None of them run on the main thread.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, State};

use crate::launch;
use crate::notifications::Notifier;
use crate::report;
use crate::provider::{Action, Modifier, Outcome, ResultItem, Then};
use crate::providers::path::Unfolded;
use crate::window;
use crate::AppState;

/// In-memory only. `async` runs it on the async runtime instead of the main thread.
/// `seq` is the page's number for this search: a search is cancelled only by a
/// higher number, so the newest one always completes. Its answer is `None` when
/// a higher number began meanwhile; the page has asked again and drops it, and
/// it is never shown as "no results". No `seq` (or 0): never cancelled.
#[tauri::command(async)]
pub fn query(text: String, scope: Option<String>, seq: Option<u64>, state: State<AppState>) -> Option<Vec<ResultItem>> {
    let timer = crate::timing::query_timer();
    let began = std::time::Instant::now();
    let rows = state.engine.query_newest(&text, scope.as_deref(), seq.unwrap_or(0));
    timer.finish(&text, rows.as_ref().map_or(0, Vec::len));
    // Memory only, for a report the user chooses to send with searches.
    report::note_search(&text);
    let took = began.elapsed().as_millis();
    if took >= SLOW_SEARCH_MS {
        report::event(report::Kind::Slow, &format!("search took {took} ms"));
    }
    rows
}

/// A search taking this long goes in the events log.
const SLOW_SEARCH_MS: u128 = 300;

/// The events-log line for an activation (`what` is `open` or the action's
/// name): names only, never the item. A cancelled UAC prompt is no event.
fn outcome_event(provider: &str, what: &str, result: &Result<Outcome, String>) -> Option<(report::Kind, String)> {
    match result {
        Ok(_) => Some((report::Kind::Action, format!("{provider}: {what}"))),
        Err(e) if e == launch::CANCELLED => None,
        Err(e) => Some((report::Kind::Error, format!("{provider}: {what} failed: {e}"))),
    }
}

fn log_outcome(provider: &str, what: &str, result: &Result<Outcome, String>) {
    if let Some((kind, text)) = outcome_event(provider, what, result) {
        report::event(kind, &text);
    }
}

/// The fresh row of a live row (the clock), for the bar's once-a-second refresh.
/// In-memory only; nothing is ranked, recorded or pinned, and it does not cancel
/// a search in progress.
#[tauri::command(async)]
pub fn live_row(provider: String, id: String, state: State<AppState>) -> Option<ResultItem> {
    let timer = crate::timing::tick_timer();
    let item = live_item(&provider, &id, |p, i| state.engine.item(p, i));
    timer.finish();
    item
}

/// What a folder row has to show under it: memory only, the read runs on the
/// loader's threads. Nothing is ranked or recorded and no search is cancelled.
#[tauri::command(async)]
pub fn unfold(path: String, state: State<AppState>) -> Unfolded {
    state.engine.unfold(&path)
}

/// Only the `answers` provider has live rows: any other provider is not asked
/// (`item` can reach providers that read devices or the disk).
fn live_item(provider: &str, id: &str, ask: impl FnOnce(&str, &str) -> Option<ResultItem>) -> Option<ResultItem> {
    if provider != "answers" {
        return None;
    }
    ask(provider, id).filter(|i| i.live)
}

/// Runs a follow-up once the bar has hidden (paste, clipboard history, snip,
/// colour picker). Looked up as managed state `Arc<dyn AfterHide>`; without
/// it a follow-up is skipped.
pub trait AfterHide: Send + Sync {
    /// `started` is the show count when the bar hid: a follow-up that is
    /// still waiting when the bar is shown again gives up.
    fn run(&self, then: Then, started: u64);
}

/// What to do with the bar once an activation has finished.
#[derive(Debug, PartialEq)]
enum After {
    Hide,
    /// Hide, then run the follow-up.
    Then(Then),
    /// Show again (without `bar:shown`) so the error can be seen.
    Reveal,
    Leave,
}

/// A cancelled UAC prompt is not an error: hide silently, like Win search
/// (the engine has already skipped recording a pick, as for any `Err`).
/// Other errors bring the bar back only after Ctrl+Shift+Enter, where the UAC
/// prompt took focus; otherwise the user may have moved on (a broken shortcut
/// takes seconds) and a reveal would steal their keystrokes.
fn settle(result: Result<Outcome, String>, modifier: Modifier) -> (Result<Outcome, String>, After) {
    match result {
        Ok(Outcome::Hide) => (Ok(Outcome::Hide), After::Hide),
        Ok(Outcome::HideThen { then }) => (Ok(Outcome::Hide), After::Then(then)),
        // The bar stays: it shows the filled text, the next step, or stays as is.
        Ok(outcome @ (Outcome::Fill { .. } | Outcome::Step { .. } | Outcome::Keep | Outcome::Removed)) => (Ok(outcome), After::Leave),
        Err(e) if e == launch::CANCELLED => (Ok(Outcome::Hide), After::Hide),
        Err(e) if modifier == Modifier::CtrlShift => (Err(e), After::Reveal),
        Err(e) => (Err(e), After::Leave),
    }
}

/// `after` for an activation that began at show count `started`, now that the
/// count is `now`: when the bar was shown again meanwhile it belongs to a new
/// session, which a late result must neither hide nor bring back.
fn after_for(after: After, started: u64, now: u64) -> After {
    match after {
        After::Hide | After::Then(_) | After::Reveal if started != now => After::Leave,
        other => other,
    }
}

/// Activation can block for seconds (UAC prompt, broken shortcut), so it runs
/// on a blocking-pool thread. See `settle` and `after_for` for what happens
/// to the bar.
/// The page's panel is `height` CSS px tall: under Acrylic the window is made
/// as tall as it. Synchronous, so it runs on the main thread with the window.
#[tauri::command]
pub fn bar_shape(app: tauri::AppHandle, height: f64) {
    crate::window::apply_bar_shape(&app, height);
}

#[tauri::command]
pub async fn activate(
    provider: String,
    id: String,
    modifier: Modifier,
    text: String,
    scope: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Outcome, String> {
    let engine = state.engine.clone();
    let started = window::shows();
    let name = provider.clone();
    let row = id.clone();
    let pressed = Instant::now();
    let departure = Arc::new(Departure::default());
    // Windows can take seconds to start something. The launch is under way
    // by then, with the bar still in front when it began (so the new window may
    // take the front); after that the bar need not stay. An elevation prompt
    // hides it by itself.
    if only_opens(&provider) && modifier != Modifier::CtrlShift {
        let (departure, app) = (departure.clone(), app.clone());
        std::thread::spawn(move || {
            std::thread::sleep(LAUNCH_PATIENCE);
            departure.give_up(|| {
                if window::shows() == started {
                    window::hide(&app);
                }
            });
        });
    }
    let result = tauri::async_runtime::spawn_blocking(move || engine.activate(&provider, &id, modifier, &text, scope.as_deref()))
        .await
        .map_err(|e| format!("activation failed: {e}"))
        .and_then(|r| r);
    log_outcome(&name, "open", &result);
    if departure.finished() {
        let (result, after, notice) = settle_late(result, pressed.elapsed(), window::shows() != started);
        if let (Some(error), Some(notifier)) = (notice, app.try_state::<Arc<dyn Notifier>>()) {
            let title = state.engine.item(&name, &row).map_or(row, |i| i.title);
            let notifier = notifier.inner().clone();
            std::thread::spawn(move || notifier.show("Flick", &format!("{title}: {error}")));
        }
        finish(&app, after_for(after, started, window::shows()));
        return result;
    }
    let (result, after) = settle(result, modifier);
    finish(&app, after_for(after, started, window::shows()));
    result
}

/// How long a launch may take before the bar stops waiting for it.
const LAUNCH_PATIENCE: Duration = Duration::from_millis(120);
/// A launch that fails this soon after Enter brings the bar back with the
/// error; later the user has moved on, and a notification says it.
const COME_BACK_WITHIN: Duration = Duration::from_secs(2);

/// Whether Enter on a row of `provider` does nothing but open something, so
/// the bar has nothing more to show. The others may answer in the bar.
fn only_opens(provider: &str) -> bool {
    matches!(provider, "apps" | "files" | "games" | "bookmarks" | "settings" | "recent" | "downloads")
}

/// Whether the bar left before its launch was over. The launch and the wait
/// for it both decide here, so exactly one of them hides the bar.
#[derive(Default)]
struct Departure(std::sync::Mutex<(bool, bool)>);

impl Departure {
    /// Patience is over. `leave` runs unless the launch has finished.
    fn give_up(&self, leave: impl FnOnce()) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !state.0 {
            state.1 = true;
            leave();
        }
    }

    /// The launch is over: whether the bar has left already.
    fn finished(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = true;
        state.1
    }
}

/// What is left to do for a launch that ended `took` after Enter, with the
/// bar gone already: nothing, bring it back, or (`Some`) notify with a text.
/// `reopened`: the bar was opened again meanwhile, and is not to be disturbed.
fn settle_late(result: Result<Outcome, String>, took: Duration, reopened: bool) -> (Result<Outcome, String>, After, Option<String>) {
    match result {
        Err(e) if e == launch::CANCELLED => (Ok(Outcome::Hide), After::Leave, None),
        Err(e) if took <= COME_BACK_WITHIN && !reopened => (Err(e), After::Reveal, None),
        Err(e) => (Ok(Outcome::Hide), After::Leave, Some(e)),
        ok => (ok, After::Leave, None),
    }
}

/// Does what `after` says to the bar. A follow-up runs on its own thread,
/// never on the async runtime: a paste waits up to 500 ms and the colour
/// picker runs a message loop.
fn finish(app: &AppHandle, after: After) {
    match after {
        After::Hide => window::hide(app),
        After::Then(then) => {
            let started = window::shows();
            window::hide(app);
            if let Some(follow) = app.try_state::<Arc<dyn AfterHide>>() {
                let follow = Arc::clone(&follow);
                std::thread::spawn(move || follow.run(then, started));
            }
        }
        After::Reveal => window::reveal(app),
        After::Leave => {}
    }
}

/// Pins or unpins an item; returns whether it is now pinned.
#[tauri::command(async)]
pub fn toggle_pin(provider: String, id: String, state: State<AppState>) -> bool {
    state.engine.toggle_pin(&provider, &id)
}

/// Past searches, newest first (for Up/Down in the bar).
#[tauri::command(async)]
pub fn past_searches(state: State<AppState>) -> Vec<String> {
    state.engine.past_searches()
}

/// Runs a row's menu action (show in Explorer, copy path, ...). Opening a
/// window can block, so it runs on a blocking-pool thread; the bar is then
/// handled like after `activate`.
#[tauri::command]
pub async fn act(
    provider: String,
    id: String,
    action: Action,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Outcome, String> {
    let engine = state.engine.clone();
    let started = window::shows();
    let name = provider.clone();
    let what = serde_json::to_string(&action).unwrap_or_default().trim_matches('"').to_string();
    let result = tauri::async_runtime::spawn_blocking(move || engine.act(&provider, &id, action))
        .await
        .map_err(|e| format!("action failed: {e}"))
        .and_then(|r| r);
    log_outcome(&name, &what, &result);
    let (result, after) = settle(result, Modifier::None);
    finish(&app, after_for(after, started, window::shows()));
    result
}

/// Renames a file or folder row; the new row id, or `None` when the user said
/// No to a prompt of Windows' own (nothing renamed, no error). The bar stays. The shell
/// call can block, so it runs on a blocking-pool thread.
#[tauri::command]
pub async fn rename(provider: String, id: String, new_name: String, state: State<'_, AppState>) -> Result<Option<String>, String> {
    let engine = state.engine.clone();
    declined_as_none(
        tauri::async_runtime::spawn_blocking(move || engine.rename(&provider, &id, &new_name))
            .await
            .map_err(|e| format!("rename failed: {e}"))
            .and_then(|r| r),
    )
}

/// A rename the user declined in Windows' prompt is no error: `None`.
fn declined_as_none(r: Result<String, String>) -> Result<Option<String>, String> {
    match r {
        Err(e) if e == crate::file_ops::RENAME_DECLINED => Ok(None),
        other => other.map(Some),
    }
}

/// Shows Windows' own menu for a file or folder row (More options…) with its
/// corner at `x, y` physical pixels from the bar window's top-left corner,
/// and runs what is picked: `true` when a
/// command ran (the bar then hides), `false` when the menu was dismissed (the
/// bar stays and takes the keyboard back). The bar is held open while the
/// menu shows; no time limit, since the user may keep it open. On an error
/// the bar stays too, and the page shows it.
#[tauri::command]
pub async fn more_options(
    provider: String,
    id: String,
    x: i32,
    y: i32,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<bool, String> {
    let engine = state.engine.clone();
    let started = window::shows();
    let (x, y) = window::to_screen(&app, x, y);
    let result = tauri::async_runtime::spawn_blocking(move || {
        engine.more_options(&provider, &id, |path| window::holding_open(|| crate::shell_menu::show(path, x, y)))
    })
    .await
    .map_err(|e| format!("More options failed: {e}"))
    .and_then(|r| r);
    // A bar shown again meanwhile belongs to a new session: left alone.
    if window::shows() == started {
        match result {
            Ok(true) => window::hide(&app),
            _ => window::refocus(&app),
        }
    }
    result
}

#[tauri::command]
pub fn hide(app: AppHandle) {
    window::hide(&app);
}

#[cfg(test)]
mod tests {
    use super::declined_as_none;

    #[test]
    fn a_declined_rename_is_none_a_real_error_stays() {
        assert_eq!(declined_as_none(Err(crate::file_ops::RENAME_DECLINED.into())), Ok(None));
        assert_eq!(declined_as_none(Err("Couldn't rename a".into())), Err("Couldn't rename a".to_string()));
        assert_eq!(declined_as_none(Ok("C:b".into())), Ok(Some("C:b".to_string())));
    }

    use super::*;
    use crate::launch;

    #[test]
    fn activations_become_names_only_events() {
        let ok = outcome_event("apps", "open", &Ok(Outcome::Hide)).unwrap();
        assert_eq!(ok, (report::Kind::Action, "apps: open".to_string()));
        let err = outcome_event("files", "rename", &Err("File not found".into())).unwrap();
        assert_eq!(err, (report::Kind::Error, "files: rename failed: File not found".to_string()));
        assert_eq!(outcome_event("apps", "open", &Err(launch::CANCELLED.into())), None, "a declined UAC prompt");
    }

    #[test]
    fn live_rows_come_only_from_the_answers_provider() {
        let live = || Some(ResultItem { live: true, ..Default::default() });
        // Another provider is not asked at all.
        let mut asked = false;
        let out = live_item("devices", "connect:headset", |_, _| {
            asked = true;
            live()
        });
        assert!(out.is_none());
        assert!(!asked, "the engine must not be called for another provider");
        // `answers` is asked, and only a live row comes back.
        assert!(live_item("answers", "clock", |_, _| live()).is_some());
        assert!(live_item("answers", "clock", |_, _| Some(ResultItem::default())).is_none());
    }

    #[test]
    fn cancelled_elevation_hides_silently() {
        for m in [Modifier::None, Modifier::Ctrl, Modifier::CtrlShift] {
            assert_eq!(settle(Err(launch::CANCELLED.into()), m), (Ok(Outcome::Hide), After::Hide));
        }
    }

    #[test]
    fn errors_reveal_the_bar_only_after_ctrl_shift() {
        let err = || Err("file not found".to_string());
        assert_eq!(settle(err(), Modifier::CtrlShift), (err(), After::Reveal));
        assert_eq!(settle(err(), Modifier::None), (err(), After::Leave));
        assert_eq!(settle(err(), Modifier::Ctrl), (err(), After::Leave));
    }

    #[test]
    fn hide_outcome_hides_and_others_leave_the_bar() {
        assert_eq!(settle(Ok(Outcome::Hide), Modifier::None), (Ok(Outcome::Hide), After::Hide));
        assert_eq!(settle(Ok(Outcome::Keep), Modifier::None), (Ok(Outcome::Keep), After::Leave));
    }

    #[test]
    fn the_bar_leaves_once_and_only_before_the_launch_is_over() {
        let left = std::cell::Cell::new(0);
        let leave = || left.set(left.get() + 1);
        let slow = Departure::default();
        slow.give_up(leave);
        assert!(slow.finished());
        assert_eq!(left.get(), 1);
        let quick = Departure::default();
        assert!(!quick.finished());
        quick.give_up(leave);
        assert_eq!(left.get(), 1, "the launch was over: it hides the bar itself");
    }

    #[test]
    fn a_launch_that_fails_after_the_bar_left_is_still_told() {
        let s = Duration::from_secs;
        let err = || Err("file not found".to_string());
        assert_eq!(settle_late(Ok(Outcome::Hide), s(9), false), (Ok(Outcome::Hide), After::Leave, None));
        assert_eq!(settle_late(err(), s(1), false), (err(), After::Reveal, None));
        assert_eq!(settle_late(err(), s(1), true), (Ok(Outcome::Hide), After::Leave, Some("file not found".to_string())));
        assert_eq!(settle_late(err(), s(9), false), (Ok(Outcome::Hide), After::Leave, Some("file not found".to_string())));
        assert_eq!(settle_late(Err(launch::CANCELLED.into()), s(1), false), (Ok(Outcome::Hide), After::Leave, None));
        // Rows that may answer in the bar keep it until they have.
        for stays in ["shortcuts", "chores", "windows", "update", "answers", "workspaces", "path"] {
            assert!(!only_opens(stays), "{stays}");
        }
    }

    #[test]
    fn a_bar_shown_again_meanwhile_is_left_alone() {
        assert_eq!(after_for(After::Hide, 3, 4), After::Leave);
        assert_eq!(after_for(After::Reveal, 3, 4), After::Leave);
        assert_eq!(after_for(After::Leave, 3, 4), After::Leave);
        assert_eq!(after_for(After::Hide, 3, 3), After::Hide);
        assert_eq!(after_for(After::Reveal, 3, 3), After::Reveal);
        assert_eq!(after_for(After::Leave, 3, 3), After::Leave);
    }

    #[test]
    fn hide_then_hides_and_runs_the_follow_up() {
        for m in [Modifier::None, Modifier::Ctrl, Modifier::CtrlShift] {
            for then in [Then::Paste { before: 0 }, Then::ClipboardHistory, Then::Snip, Then::PickColor, Then::StartMenu] {
                assert_eq!(settle(Ok(Outcome::HideThen { then: then.clone() }), m), (Ok(Outcome::Hide), After::Then(then)));
            }
        }
    }

    #[test]
    fn a_follow_up_is_dropped_when_the_bar_was_shown_again() {
        assert_eq!(after_for(After::Then(Then::Paste { before: 0 }), 3, 4), After::Leave);
        assert_eq!(after_for(After::Then(Then::Paste { before: 0 }), 3, 3), After::Then(Then::Paste { before: 0 }));
    }

    #[test]
    fn fill_and_step_outcomes_never_hide_the_bar() {
        let fill = || Ok(Outcome::Fill { text: "search ".into() });
        let step = || Ok(Outcome::Step { prompt: "proj".into(), scope: "shortcut:proj".into() });
        for m in [Modifier::None, Modifier::Ctrl, Modifier::CtrlShift] {
            assert_eq!(settle(fill(), m), (fill(), After::Leave));
            assert_eq!(settle(step(), m), (step(), After::Leave));
        }
    }
}
