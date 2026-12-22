//! The `bar` window: created once by Tauri at startup, then only shown and hidden.

use std::sync::atomic::{AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow, WindowEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsHungAppWindow, SetForegroundWindow,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUERY_USER_NOTIFICATION_STATE, QUNS_RUNNING_D3D_FULL_SCREEN,
};

use crate::provider::ResultItem;

pub const LABEL: &str = "bar";

/// Focus-loss events arriving this soon after `show` belong to the show/focus
/// sequence itself and are ignored, so they cannot hide the bar straight away.
const BLUR_GRACE: Duration = Duration::from_millis(250);

static LAST_SHOW: Mutex<Option<Instant>> = Mutex::new(None);

/// How many times the bar has been shown (`show`, not `reveal`): each show
/// starts a new session.
static SHOWS: AtomicU64 = AtomicU64::new(0);

/// The current show count; see [`SHOWS`].
pub fn shows() -> u64 {
    SHOWS.load(Ordering::SeqCst)
}

fn bar(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

/// Hotkey path. Showing is skipped while an exclusive full-screen (D3D) app is
/// running: taking the foreground from it could minimise it.
pub fn toggle(app: &AppHandle) {
    let Some(w) = bar(app) else { return };
    if w.is_visible().unwrap_or(false) {
        hide(app);
    } else {
        let mut steps = crate::timing::Steps::new("show");
        let state = screen_state();
        steps.step("screen_state");
        if hotkey_may_show(state) {
            show_as(app, Shown::Fresh, steps);
        } else {
            steps.cancel();
            crate::tray::set_ignored(app, true);
        }
    }
}

/// Whether Sticky Keys is switched on (a tap of Win then latches it for the
/// next key). False when it can't be read.
pub fn sticky_keys_on() -> bool {
    use windows::Win32::UI::Accessibility::{SKF_STICKYKEYSON, STICKYKEYS};
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETSTICKYKEYS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut keys = STICKYKEYS { cbSize: std::mem::size_of::<STICKYKEYS>() as u32, dwFlags: Default::default() };
    // SAFETY: a read into a correctly sized STICKYKEYS.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETSTICKYKEYS,
            keys.cbSize,
            Some(&mut keys as *mut STICKYKEYS as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && keys.dwFlags.0 & SKF_STICKYKEYSON.0 != 0
}

/// Win-key path ([`toggle`] for a lone Win press). The press was held back
/// from Windows, so it gave Flick no right to take the foreground; if
/// Windows keeps another window in front, the bar's thread joins that
/// window's input queue for a moment and takes it from there.
/// Main thread only (the bar's window thread, for `SetFocus`).
pub fn toggle_from_win_key(app: &AppHandle) {
    let Some(w) = bar(app) else { return };
    if w.is_visible().unwrap_or(false) {
        hide(app);
        return;
    }
    let mut steps = crate::timing::Steps::new("show");
    let state = screen_state();
    steps.step("screen_state");
    if !hotkey_may_show(state) {
        steps.cancel();
        crate::tray::set_ignored(app, true);
        return;
    }
    show_as(app, Shown::Fresh, steps);
    if let Ok(h) = w.hwnd() {
        if take_foreground(HWND(h.0 as _)) {
            // `SetFocus` reached only the frame: focus the page's input the
            // way the normal path does.
            let _ = w.set_focus();
        }
    }
}

/// Makes `hwnd` (a window of this thread) the foreground window with focus.
/// True when it had to join the front window's input queue to do so.
fn take_foreground(hwnd: HWND) -> bool {
    // SAFETY: plain calls on window handles and thread ids; every result is
    // checked, and the input queues are detached again before returning.
    unsafe {
        if GetForegroundWindow() == hwnd {
            return false;
        }
        let _ = SetForegroundWindow(hwnd);
        let front = GetForegroundWindow();
        if front == hwnd {
            return false;
        }
        let front_thread = GetWindowThreadProcessId(front, None);
        let me = GetCurrentThreadId();
        // A hung window's thread could stall this one while attached.
        let hung = !front.is_invalid() && IsHungAppWindow(front).as_bool();
        if !may_attach(front_thread, me, hung) {
            return false;
        }
        if AttachThreadInput(me, front_thread, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = AttachThreadInput(me, front_thread, false);
            return true;
        }
        false
    }
}

/// Whether the bar's thread (`me`) may join the input queue of the front
/// window's thread: not when there is none, it is this thread, or the front
/// window is hung.
fn may_attach(front_thread: u32, me: u32, hung: bool) -> bool {
    front_thread != 0 && front_thread != me && !hung
}

/// `None` when the state cannot be read; that never blocks showing.
fn notification_state() -> Option<QUERY_USER_NOTIFICATION_STATE> {
    // SAFETY: no pointers or preconditions; the wrapper owns the out-parameter.
    unsafe { SHQueryUserNotificationState() }.ok()
}

/// The notification state as the hotkey and the Win key read it: exclusive
/// full-screen counts only while a full-screen window is in front.
pub(crate) fn screen_state() -> Option<QUERY_USER_NOTIFICATION_STATE> {
    in_front_only(notification_state(), full_screen_in_front)
}

/// Windows goes on reporting exclusive full-screen while the game is
/// minimised or behind other windows; it is then not in the way, so the
/// state reads as unknown (which never blocks). `in_front` is asked only
/// for that state.
fn in_front_only(
    state: Option<QUERY_USER_NOTIFICATION_STATE>,
    in_front: impl FnOnce() -> bool,
) -> Option<QUERY_USER_NOTIFICATION_STATE> {
    if state == Some(QUNS_RUNNING_D3D_FULL_SCREEN) && !in_front() {
        return None;
    }
    state
}

/// Whether the window in front fills its whole monitor. The desktop itself
/// doesn't count. True when the window can't be measured: Windows said
/// full-screen, so stay out of the way.
fn full_screen_in_front() -> bool {
    use windows::core::w;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetShellWindow, GetWindowRect, IsIconic};
    // SAFETY: plain reads on window and monitor handles; every result is checked.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() || front == GetShellWindow() || IsIconic(front).as_bool() {
            return false;
        }
        // The desktop's other window (the icons live in a WorkerW after the
        // wallpaper has been changed).
        let mut worker = FindWindowExW(None, None, w!("WorkerW"), None).unwrap_or_default();
        while !worker.is_invalid() {
            if worker == front {
                return false;
            }
            worker = FindWindowExW(None, Some(worker), w!("WorkerW"), None).unwrap_or_default();
        }
        let mut window = RECT::default();
        let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowRect(front, &mut window).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
        {
            return true;
        }
        let m = monitor.rcMonitor;
        fills((window.left, window.top, window.right, window.bottom), (m.left, m.top, m.right, m.bottom))
    }
}

/// Whether `window` covers all of `monitor` (each left, top, right, bottom).
fn fills(window: (i32, i32, i32, i32), monitor: (i32, i32, i32, i32)) -> bool {
    window.0 <= monitor.0 && window.1 <= monitor.1 && window.2 >= monitor.2 && window.3 >= monitor.3
}

/// Only exclusive full-screen blocks the hotkey. Borderless full-screen and
/// presentation mode (`QUNS_BUSY`, `QUNS_PRESENTATION_MODE`) do not.
pub(crate) fn hotkey_may_show(state: Option<QUERY_USER_NOTIFICATION_STATE>) -> bool {
    state != Some(QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// What the page is told when the bar is shown.
enum Shown<'a> {
    /// `bar:shown`: a fresh, empty bar.
    Fresh,
    /// `bar:armed` with the item: it waits for the second Enter.
    Armed(&'a ResultItem),
    /// `bar:reopen` with `{ text, error }`: the text is put back with the error under it.
    Reopen { text: &'a str, error: &'a str },
    /// `bar:step` with `{ prompt, scope }`: the bar opens in that pick list.
    Step { prompt: &'a str, scope: &'a str },
}

/// Centre horizontally, top edge at 25% of the monitor under the mouse cursor;
/// show; focus; emit `bar:shown`, then `config:error` with the stored error (or null).
pub fn show(app: &AppHandle) {
    show_as(app, Shown::Fresh, crate::timing::Steps::new("show"));
}

/// Like [`show`], but the bar opens with `item` armed (a direct hotkey on an
/// item that asks for a second Enter): `bar:armed` instead of `bar:shown`.
pub fn show_armed(app: &AppHandle, item: &ResultItem) {
    show_as(app, Shown::Armed(item), crate::timing::Steps::new("show"));
}

/// Like [`show`], but the bar opens with `text` and `error` under it (a
/// workspace whose items did not all open): `bar:reopen` instead of `bar:shown`.
/// An empty `error` shows none (a direct hotkey on an item that needs typing).
pub fn reopen(app: &AppHandle, text: &str, error: &str) {
    show_as(app, Shown::Reopen { text, error }, crate::timing::Steps::new("show"));
}

/// Like [`show`], but the bar opens in the pick list `scope` under `prompt`,
/// as after Enter on its row (a direct hotkey on an item that asks to choose).
pub fn show_step(app: &AppHandle, prompt: &str, scope: &str) {
    show_as(app, Shown::Step { prompt, scope }, crate::timing::Steps::new("show"));
}

fn show_as(app: &AppHandle, shown: Shown, mut steps: crate::timing::Steps) {
    // Every open starts fresh: a `v` or `qr` read that raced the last hide
    // is dropped too.
    if let Some(state) = app.try_state::<crate::AppState>() {
        state.providers.on_hide();
    }
    steps.step("on_hide");
    let Some(w) = bar(app) else {
        steps.cancel();
        return;
    };
    // Before the bar takes focus: `v`'s Enter pastes into this window. When
    // the bar is already up (tray Open, a second launch) the foreground is
    // the bar itself, so the window remembered when it opened stays.
    let hidden = !w.is_visible().unwrap_or(false);
    if hidden {
        crate::paste::remember_foreground();
    }
    steps.step("remember_foreground");
    SHOWS.fetch_add(1, Ordering::SeqCst);
    set_weather_hidden(app, false);
    if let Some(pos) = placement(app, &w) {
        let _ = w.set_position(pos);
    }
    steps.step("placement");
    // After the move and before the bar is on screen: Glass shows what is
    // behind it. An already open bar keeps the picture it has.
    if hidden {
        refresh_effects(app);
        take_backdrop(app, &w);
        // Acrylic: the window kept the last list's height. Shrunk before it is
        // on screen, so no tall blur shows below the fresh bar; the page tells
        // the panel's height right after and the window grows to it.
        if ACRYLIC.load(Ordering::SeqCst) {
            let _ = w.set_size(tauri::LogicalSize::new(BAR_WIDTH, 1.0));
        }
    }
    steps.step("backdrop");
    // Before the bar is on screen: its WebView is told to use normal memory
    // again, but only if it was told to use less. Usually one short lock.
    crate::webview_memory::shown(app);
    steps.step("webview_normal");
    reveal_window(&w, &mut steps);
    if hidden {
        start_live(app);
    }
    let _ = match shown {
        Shown::Fresh => app.emit_to(LABEL, "bar:shown", ()),
        Shown::Armed(item) => app.emit_to(LABEL, "bar:armed", item),
        Shown::Reopen { text, error } => {
            app.emit_to(LABEL, "bar:reopen", serde_json::json!({ "text": text, "error": error }))
        }
        Shown::Step { prompt, scope } => {
            app.emit_to(LABEL, "bar:step", serde_json::json!({ "prompt": prompt, "scope": scope }))
        }
    };
    // Re-send the stored error so one raised before the page listened is not lost.
    if let Some(state) = app.try_state::<crate::AppState>() {
        // Open windows and the audio state are read off this thread.
        state.providers.refresh_on_show();
        let _ = app.emit_to(LABEL, "config:error", state.config_error());
    }
    // After the bar is up: a shown bar means the last press is no longer ignored.
    crate::tray::set_ignored(app, false);
    steps.step("after");
}

/// Show and focus where it was, without `bar:shown`, so the page keeps its
/// state (used to bring back a failed activation's error).
pub fn reveal(app: &AppHandle) {
    set_weather_hidden(app, false);
    if let Some(w) = bar(app) {
        // Hiding let go of the picture behind the glass.
        let hidden = !w.is_visible().unwrap_or(false);
        if hidden {
            take_backdrop(app, &w);
        }
        // The bar comes back without `show_as`: the memory tracker must still
        // learn that it is visible (and put the WebView back to normal).
        crate::webview_memory::shown(app);
        reveal_window(&w, &mut crate::timing::Steps::off());
        if hidden {
            start_live(app);
        }
    }
}

fn reveal_window(w: &WebviewWindow, steps: &mut crate::timing::Steps) {
    *LAST_SHOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    let _ = w.show();
    steps.step("window_show");
    let _ = w.set_focus();
    steps.step("set_focus");
    // After the bar has the focus: the taskbar comes up without taking it.
    crate::taskbar::raise(w.app_handle());
    watch_focus(w.app_handle());
}

/// When the bar is looked at again after a show, in milliseconds after it.
/// The first is past the blur grace.
const FOCUS_CHECKS_MS: [u64; 3] = [300, 700, 1500];

/// Whether an open bar has to take the keyboard again: it is on screen but
/// another window is in front, so nothing typed reaches it and no focus loss
/// will ever hide it. `same_show` is false once the bar has been shown again
/// (that show has its own checks). `held`: the bar is held open (Windows' own
/// menu or prompt for a row is in front on purpose); taking the foreground
/// then would close that menu.
fn must_refocus(same_show: bool, visible: bool, in_front: bool, held: bool) -> bool {
    same_show && visible && !in_front && !held
}

/// Windows sometimes refuses the bar the foreground (another window took it
/// while the bar opened, or the window in front would not give it up): the
/// bar is then visible but deaf. Looks again a few times and takes it.
fn watch_focus(app: &AppHandle) {
    let app = app.clone();
    let show = shows();
    std::thread::spawn(move || {
        let mut waited = 0;
        for at in FOCUS_CHECKS_MS {
            std::thread::sleep(Duration::from_millis(at - waited));
            waited = at;
            if shows() != show {
                return;
            }
            let handle = app.clone();
            // The window's own thread: `SetFocus` needs it.
            let _ = app.run_on_main_thread(move || {
                let Some(w) = bar(&handle) else { return };
                let Ok(h) = w.hwnd() else { return };
                let hwnd = HWND(h.0 as _);
                let visible = w.is_visible().unwrap_or(false);
                // SAFETY: no arguments.
                let in_front = unsafe { GetForegroundWindow() } == hwnd;
                if must_refocus(shows() == show, visible, in_front, held_open()) {
                    let _ = w.set_focus();
                    take_foreground(hwnd);
                    let _ = w.set_focus();
                }
            });
        }
    });
}

/// Glass is on: a picture of what is behind the bar is taken at each show.
static GLASS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The bar window's size (logical pixels): as the config file gives it, and
/// under Glass, whose panel sits a little lower and casts a shadow, so a
/// full list needs more room than the plain window has.
const BAR_WIDTH: f64 = 680.0;
const BAR_HEIGHT: f64 = 420.0;
const GLASS_BAR_HEIGHT: f64 = 460.0;

/// Switches the Glass theme's backdrop on or off (see backdrop.rs) and gives
/// the window the height that theme needs. Without a bar window nothing is
/// recorded, so the next call (the next reload) does it.
pub fn set_glass(app: &AppHandle, on: bool) {
    if !on {
        crate::live::forget();
        crate::backdrop::clear();
    }
    if bar(app).is_none() {
        return;
    }
    if on != GLASS.swap(on, Ordering::SeqCst) {
        fit_window(app);
    }
}

/// The bar window's height (CSS px) for the theme in force; `None` under
/// Acrylic, where the page's panel decides (`apply_bar_shape`).
fn window_height(acrylic: bool, glass: bool) -> Option<f64> {
    match (acrylic, glass) {
        (true, _) => None,
        (false, true) => Some(GLASS_BAR_HEIGHT),
        (false, false) => Some(BAR_HEIGHT),
    }
}

/// Gives the bar window its theme's height. On the main thread, like
/// `apply_bar_shape`, and reading the themes when it runs: a theme switch and
/// a panel resize then never leave the window at the other one's height.
fn fit_window(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(height) = window_height(ACRYLIC.load(Ordering::SeqCst), GLASS.load(Ordering::SeqCst)) else { return };
        if let Some(w) = bar(&handle) {
            let _ = w.set_size(tauri::LogicalSize::new(BAR_WIDTH, height));
        }
    });
}

/// Acrylic is on: Windows draws its live blur under the whole bar window, so
/// the window is kept as tall as the panel (`apply_bar_shape`) and rounded
/// by Windows. (A window region does not clip the blur: Windows ignores it.)
static ACRYLIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Switches the Acrylic theme's live blur and Windows' round corners on or
/// off. Off also gives the window back its full height (Glass's, if Glass is
/// what replaced it), so no other theme is left short or blurred. Without a
/// bar window nothing is recorded, so the next call does it.
pub fn set_acrylic(app: &AppHandle, on: bool) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DEFAULT, DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
    };
    let Some(Ok(h)) = bar(app).map(|w| w.hwnd()) else { return };
    if on == ACRYLIC.swap(on, Ordering::SeqCst) {
        return;
    }
    let hwnd = HWND(h.0 as _);
    let backdrop: DWM_SYSTEMBACKDROP_TYPE = if on { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
    let corners: DWM_WINDOW_CORNER_PREFERENCE = if on { DWMWCP_ROUND } else { DWMWCP_DEFAULT };
    // SAFETY: `hwnd` is the bar's live window; each value is its attribute's
    // documented type, passed with its size.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&corners as *const DWM_WINDOW_CORNER_PREFERENCE).cast(), 4);
    }
    if !on {
        fit_window(app);
    }
}

/// Before a show under a see-through theme: picks up a Transparency effects
/// setting changed while Flick ran, so the bar never shows white text on the
/// solid colour Windows puts in place of the blur. Other themes read nothing.
fn refresh_effects(app: &AppHandle) {
    let Some(state) = app.try_state::<crate::AppState>() else { return };
    let look = state.mirror.appearance();
    let on = match look.theme.as_str() {
        "acrylic" => ACRYLIC.load(Ordering::SeqCst),
        "glass" => GLASS.load(Ordering::SeqCst),
        _ => return,
    };
    let live = see_through(&look.theme);
    if live == on {
        return;
    }
    let look = crate::theme::with_effects(look, live);
    set_glass(app, look.glass);
    set_acrylic(app, look.acrylic);
    let _ = app.emit("appearance:changed", look);
}

/// The bar window's height in screen pixels under Acrylic for a panel
/// `panel_height` CSS px tall at `scale` (1.25 at 125%): rounded up, so no
/// pixel of the panel is cut off; at least 1, at most the plain window's height.
fn acrylic_height(panel_height: f64, scale: f64) -> u32 {
    (panel_height * scale).ceil().clamp(1.0, (BAR_HEIGHT * scale).round()) as u32
}

/// Acrylic only: makes the bar window as tall as its panel, `panel_height`
/// CSS px (the page reports it whenever the panel changes size), so the blur
/// shows only where the panel is.
pub fn apply_bar_shape(app: &AppHandle, panel_height: f64) {
    if !ACRYLIC.load(Ordering::SeqCst) {
        return;
    }
    if let Some(w) = bar(app) {
        let Ok(scale) = w.scale_factor() else { return };
        let Ok(size) = w.outer_size() else { return };
        let _ = w.set_size(tauri::PhysicalSize::new(size.width, acrylic_height(panel_height, scale)));
    }
}

/// Whether Windows can show the Acrylic theme's live blur: Windows 11 22H2
/// (build 22621) or later, with Transparency effects on. Read from the
/// registry each time (cheap; the setting can change while Flick runs).
pub fn acrylic_live() -> bool {
    acrylic_possible(registry::build(), registry::transparency())
}

/// Whether Glass is to be shown: not with Transparency effects off, which
/// asks every program for solid surfaces.
pub fn glass_live() -> bool {
    registry::transparency() != Some(0)
}

/// Whether the see-through look of `theme` is to be shown now; true for the
/// themes that have none.
pub fn see_through(theme: &str) -> bool {
    match theme {
        "acrylic" => acrylic_live(),
        "glass" => glass_live(),
        _ => true,
    }
}

/// The rule behind [`acrylic_live`]: an unknown build counts as too old, an
/// unknown Transparency setting as on (Windows' default).
fn acrylic_possible(build: Option<u32>, transparency: Option<u32>) -> bool {
    build.is_some_and(|b| b >= 22621) && transparency != Some(0)
}

pub(crate) mod registry {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};

    /// Windows' build number, e.g. 26100.
    pub fn build() -> Option<u32> {
        let mut buf = [0u16; 32];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `buf` is `bytes` long and outlives the call.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
                w!("CurrentBuildNumber"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
            .ok()
            .ok()?;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().parse().ok()
    }

    /// Settings > Personalization > Colors > Transparency effects (0: off).
    pub fn transparency() -> Option<u32> {
        dword(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("EnableTransparency"))
    }

    fn dword(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<u32> {
        let mut value = 0u32;
        let mut bytes = std::mem::size_of::<u32>() as u32;
        // SAFETY: `value` is a u32 and `bytes` its size.
        unsafe { RegGetValueW(root, key, name, RRF_RT_REG_DWORD, None, Some((&mut value as *mut u32).cast()), Some(&mut bytes)).ok().ok()? };
        Some(value)
    }
}

/// Glass only, and only while the bar is still hidden: takes the picture of
/// the screen where the bar window is about to appear and tells the page
/// about it (id 0: none could be taken).
fn take_backdrop(app: &AppHandle, w: &WebviewWindow) {
    if !GLASS.load(Ordering::SeqCst) {
        return;
    }
    let taken = w.outer_position().ok().zip(w.outer_size().ok()).and_then(|(at, size)| {
        crate::backdrop::take(at.x, at.y, size.width, size.height)
    });
    let _ = app.emit_to(LABEL, "bar:backdrop", taken.unwrap_or_default());
}

/// Glass only, once the bar is on screen: its picture goes live.
fn start_live(app: &AppHandle) {
    if GLASS.load(Ordering::SeqCst) {
        crate::live::start(app);
    }
}

/// Tells the weather store whether the bar is hidden (memory only).
fn set_weather_hidden(app: &AppHandle, hidden: bool) {
    if let Some(state) = app.try_state::<crate::AppState>() {
        state.providers.weather.set_hidden(hidden);
    }
}

pub fn hide(app: &AppHandle) {
    crate::live::stop();
    // A weather city still waiting for the typing pause is forgotten, so a
    // hidden bar never sends a request.
    set_weather_hidden(app, true);
    // Clipboard history and clipboard text are held only while the bar is open.
    if let Some(state) = app.try_state::<crate::AppState>() {
        state.providers.on_hide();
    }
    let _ = app.emit_to(LABEL, "bar:hidden", ());
    if let Some(w) = bar(app) {
        // The bar hides itself (Esc, Enter, the hotkey) rather than having
        // lost the focus to a click elsewhere: then the focus is handed back.
        // SAFETY: no arguments.
        let had_focus = w.hwnd().is_ok_and(|h| unsafe { GetForegroundWindow() } == HWND(h.0 as _));
        let _ = w.hide();
        if had_focus {
            crate::taskbar::after_own_hide(app, crate::paste::previous());
        }
    }
    crate::taskbar::lower(app);
    // The picture of what was behind the bar is held only while it is open.
    crate::backdrop::clear();
    // After the window is gone: the WebView gives its memory back once the
    // bar has stayed hidden for a while.
    crate::webview_memory::hidden(app);
}

/// Hide on focus loss; turn close requests (Alt+F4) into hides so the window
/// is never destroyed.
pub fn install_handlers(app: &AppHandle) {
    let Some(w) = bar(app) else { return };
    if let Ok(h) = w.hwnd() {
        BAR_HWND.store(h.0 as isize, Ordering::SeqCst);
        guard_dead_keys(app, h.0 as isize);
    }
    let handle = app.clone();
    w.on_window_event(move |event| match event {
        WindowEvent::Focused(false) if hides_on_blur(held_open(), within_blur_grace()) => hide(&handle),
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide(&handle);
        }
        _ => {}
    });
}

/// Keeps tao from crashing on a dead key (see `dead_keys`); the subclass has
/// to go in on the window's own (main) thread.
pub fn guard_dead_keys(app: &AppHandle, hwnd: isize) {
    let _ = app.run_on_main_thread(move || crate::dead_keys::guard(hwnd));
}

/// The bar window's handle once its handlers are installed (0 before).
static BAR_HWND: AtomicIsize = AtomicIsize::new(0);

/// The bar window's handle, for a Windows prompt that the bar should own
/// (so it opens in front of it, not behind other windows).
pub fn bar_hwnd() -> Option<HWND> {
    match BAR_HWND.load(Ordering::SeqCst) {
        0 => None,
        h => Some(HWND(h as _)),
    }
}

/// How many holds are on: while any is, a focus loss does not hide the bar
/// (Windows' own menu for a row takes the foreground while it shows).
static HOLDS: AtomicUsize = AtomicUsize::new(0);

/// Switches a hold on or off; see [`HOLDS`]. Prefer [`holding_open`], which
/// always switches it off again.
pub fn hold_open(on: bool) {
    if on {
        HOLDS.fetch_add(1, Ordering::SeqCst);
    } else {
        let _ = HOLDS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }
}

fn held_open() -> bool {
    HOLDS.load(Ordering::SeqCst) > 0
}

/// Runs `f` with the bar held open; the hold is released however `f` ends
/// (an error or a panic included).
pub fn holding_open<T>(f: impl FnOnce() -> T) -> T {
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            hold_open(false);
        }
    }
    hold_open(true);
    let _release = Release;
    f()
}

/// Whether a focus loss hides the bar: not while it is held open, nor within
/// the grace after a show.
fn hides_on_blur(held: bool, in_grace: bool) -> bool {
    !held && !in_grace
}

/// Gives the keyboard back to a bar that is still on screen (after Windows'
/// own menu was dismissed: the bar lost the foreground while held open, so no
/// focus loss will come to hide it, and nothing typed would reach it).
pub fn refocus(app: &AppHandle) {
    let handle = app.clone();
    // The window's own thread: `SetFocus` needs it.
    let _ = app.run_on_main_thread(move || {
        let Some(w) = bar(&handle) else { return };
        if !w.is_visible().unwrap_or(false) {
            return;
        }
        let _ = w.set_focus();
        if let Ok(h) = w.hwnd() {
            take_foreground(HWND(h.0 as _));
            let _ = w.set_focus();
        }
    });
}

/// A point given in physical pixels from the bar window's top-left corner, in
/// screen pixels. The page can't place it itself: its `screenX` is not in
/// screen pixels on a monitor whose scaling differs from the main one's.
/// Unchanged when the window's position can't be read.
pub fn to_screen(app: &AppHandle, x: i32, y: i32) -> (i32, i32) {
    match bar(app).and_then(|w| w.inner_position().ok()) {
        Some(at) => (at.x.saturating_add(x), at.y.saturating_add(y)),
        None => (x, y),
    }
}

fn within_blur_grace() -> bool {
    LAST_SHOW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|t| t.elapsed() < BLUR_GRACE)
}

fn placement(app: &AppHandle, w: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
    let cursor = app.cursor_position().ok();
    let monitor = cursor
        .and_then(|c| app.monitor_from_point(c.x, c.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())?;
    // The window's logical width, scaled for the target monitor (they can differ in DPI).
    let logical_width = w.outer_size().ok()?.width as f64 / w.scale_factor().ok()?;
    let width = (logical_width * monitor.scale_factor()).round() as u32;
    let (x, y) = bar_position(
        (monitor.position().x, monitor.position().y),
        (monitor.size().width, monitor.size().height),
        width,
    );
    Some(PhysicalPosition::new(x, y))
}

/// Top-left corner for a window `width` wide on a monitor at `origin` with `size`
/// (all physical pixels): horizontally centred, top edge at 25% of the height.
fn bar_position(origin: (i32, i32), size: (u32, u32), width: u32) -> (i32, i32) {
    let x = origin.0 + (size.0 as i32 - width as i32) / 2;
    let y = origin.1 + (size.1 / 4) as i32;
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_acrylic_window_is_as_tall_as_its_panel() {
        assert_eq!(acrylic_height(64.0, 1.0), 64);
        // In screen pixels, rounded up: never a pixel of the panel cut off.
        assert_eq!(acrylic_height(64.0, 1.25), 80);
        assert_eq!(acrylic_height(64.4, 1.5), 97);
        assert_eq!(acrylic_height(0.0, 1.25), 1, "never empty");
        assert_eq!(acrylic_height(500.0, 1.5), 630, "never taller than the plain window");
    }

    #[test]
    fn each_theme_gets_its_window_height() {
        // Acrylic: the page's panel decides (`apply_bar_shape`).
        assert_eq!(window_height(true, false), None);
        assert_eq!(window_height(false, true), Some(GLASS_BAR_HEIGHT));
        assert_eq!(window_height(false, false), Some(BAR_HEIGHT));
    }

    #[test]
    fn solid_themes_never_ask_windows_about_transparency() {
        assert!(see_through("dark") && see_through("custom"));
    }

    #[test]
    fn acrylic_needs_22h2_and_transparency_effects() {
        assert!(acrylic_possible(Some(22621), Some(1)));
        assert!(acrylic_possible(Some(26100), None), "an unset Transparency setting is Windows' default, on");
        assert!(!acrylic_possible(Some(22000), Some(1)), "Windows 11 21H2");
        assert!(!acrylic_possible(Some(19045), Some(1)), "Windows 10");
        assert!(!acrylic_possible(Some(26100), Some(0)), "Transparency effects off");
        assert!(!acrylic_possible(None, Some(1)), "an unknown build");
    }

    #[test]
    fn hold_open_suppresses_blur_hide_and_is_released_on_error() {
        assert!(hides_on_blur(false, false), "a plain focus loss hides the bar");
        assert!(!hides_on_blur(false, true), "inside the show's grace");
        assert!(!hides_on_blur(true, false), "held open while Windows' menu shows");
        assert!(!hides_on_blur(true, true));
        // Released when the work fails, and when it panics.
        let out: Result<bool, String> = holding_open(|| {
            assert!(held_open());
            Err("File not found".into())
        });
        assert_eq!(out, Err("File not found".to_string()));
        assert!(!held_open());
        let panicked = std::panic::catch_unwind(|| holding_open(|| -> bool { panic!("menu failed") }));
        assert!(panicked.is_err());
        assert!(!held_open());
        // Switched off more often than on: never below zero.
        hold_open(false);
        assert!(!held_open());
    }

    #[test]
    fn an_open_bar_that_is_not_in_front_takes_the_keyboard_again() {
        assert!(must_refocus(true, true, false, false), "on screen, another window in front");
        assert!(!must_refocus(true, true, true, false), "it has the keyboard");
        assert!(!must_refocus(true, false, false, false), "hidden: nothing to take");
        assert!(!must_refocus(false, true, false, false), "shown again since: that show checks itself");
        // The first look comes after the grace in which a focus loss is ignored.
        assert!(Duration::from_millis(FOCUS_CHECKS_MS[0]) > BLUR_GRACE);
        assert!(FOCUS_CHECKS_MS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn a_held_bar_never_takes_the_foreground_back() {
        // Windows' More options menu or its permanent-delete prompt is in front
        // on purpose: taking the foreground would close it.
        assert!(!must_refocus(true, true, false, true));
    }

    #[test]
    fn never_attaches_to_a_hung_missing_or_own_thread() {
        assert!(may_attach(20, 10, false));
        assert!(!may_attach(20, 10, true), "the front window is hung");
        assert!(!may_attach(0, 10, false), "no front window");
        assert!(!may_attach(10, 10, false), "the bar's own thread");
    }

    #[test]
    fn a_minimised_full_screen_game_does_not_block() {
        use windows::Win32::UI::Shell::QUNS_BUSY;
        let game = Some(QUNS_RUNNING_D3D_FULL_SCREEN);
        // The game is in front: blocked.
        assert!(!hotkey_may_show(in_front_only(game, || true)));
        // Minimised or behind another window: Windows still reports it, Flick opens.
        assert!(hotkey_may_show(in_front_only(game, || false)));
        // Other states are passed on untouched, and the front window isn't asked.
        assert_eq!(in_front_only(Some(QUNS_BUSY), || panic!("not asked")), Some(QUNS_BUSY));
        assert_eq!(in_front_only(None, || panic!("not asked")), None);
    }

    #[test]
    fn a_window_fills_a_monitor_only_when_it_covers_all_of_it() {
        let monitor = (0, 0, 1920, 1080);
        assert!(fills((0, 0, 1920, 1080), monitor));
        assert!(fills((-8, -8, 1928, 1088), monitor));
        // Maximised: stops at the taskbar.
        assert!(!fills((-8, -8, 1928, 1040), monitor));
        assert!(!fills((100, 100, 900, 700), monitor));
        // On a second monitor to the left.
        assert!(fills((-1920, 0, 0, 1080), (-1920, 0, 0, 1080)));
        assert!(!fills((0, 0, 1920, 1080), (-1920, 0, 0, 1080)));
    }

    #[test]
    fn only_exclusive_full_screen_blocks_hotkey_show() {
        use windows::Win32::UI::Shell::{
            QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT,
            QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
        };
        assert!(!hotkey_may_show(Some(QUNS_RUNNING_D3D_FULL_SCREEN)));
        for state in [
            QUNS_NOT_PRESENT,
            QUNS_BUSY,
            QUNS_PRESENTATION_MODE,
            QUNS_ACCEPTS_NOTIFICATIONS,
            QUNS_QUIET_TIME,
            QUNS_APP,
        ] {
            assert!(hotkey_may_show(Some(state)), "{state:?}");
        }
        assert!(hotkey_may_show(None));
    }

    #[test]
    fn centred_at_quarter_height_on_primary() {
        assert_eq!(bar_position((0, 0), (1920, 1080), 680), (620, 270));
    }

    #[test]
    fn offset_monitor_is_respected() {
        // A second monitor to the left of the primary one.
        assert_eq!(bar_position((-2560, 0), (2560, 1440), 1020), (-2560 + 770, 360));
    }

    #[test]
    fn window_wider_than_monitor_still_centres() {
        assert_eq!(bar_position((0, 0), (600, 800), 680), (-40, 200));
    }
}
