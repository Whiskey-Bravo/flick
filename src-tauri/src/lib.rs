mod after_hide;
mod answers;
mod backdrop;
mod glass_layer;
mod live;
mod bookmarks;
mod clipboard;
mod env_refresh;
mod cliphistory;
mod cloud_roots;
mod dead_keys;
mod chores;
mod commands;
mod config;
mod config_edit;
mod controls;
mod devices;
mod dirs;
mod direct_keys;
mod engine;
mod file_ops;
mod fuzzy;
mod games;
mod history;
mod hotkey;
mod hotkey_notice;
mod icon;
mod item_search;
mod launch;
mod login_task;
mod mirror;
mod net;
mod notifications;
mod paste;
mod pins;
mod picker;
mod provider;
mod process;
mod providers;
mod quote;
mod ranking;
mod refresh;
mod media_session;
mod pomodoro;
mod reminders;
mod report;
mod report_cmd;
mod settings;
mod settings_window;
mod shell_menu;
mod status;
mod updates;
mod webview_memory;
mod taskbar;
mod theme;
mod timing;
mod tray;
mod uninstall;
mod window;
mod winkey;
mod winkey_logic;
mod winkey_helper;
mod winlist;
mod wsl_detect;
mod zone;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use answers::number::{Formats, WindowsFormats};
use bookmarks::{BookmarkSource, Firefox};
use chores::{Chores, SystemChores};
use devices::{BtAudio, KsBtAudio, WlanWifi, Wifi};
use direct_keys::{DirectKeys, PluginKeys, PressGate, PressTarget, REPEAT_GATE};
use games::{GameSource, SystemGames};
use notifications::{Notifier, SystemNotifier, TITLE};
use provider::{Outcome, ResultItem, Then};
use providers::bookmarks::BookmarksProvider;
use providers::chores::ChoresProvider;
use providers::devices::DevicesProvider;
use providers::games::GamesProvider;
use providers::timers::TimersProvider;
use providers::words::WordsProvider;
use providers::workspaces::{ItemRunner, Report, WorkspacesProvider};
use reminders::{Fire, Reminders};
use answers::rates::RatesStore;
use answers::weather::WeatherStore;
use after_hide::FollowUps;
use cliphistory::{ClipHistory, WinRtHistory};
use clipboard::{ClipboardText, WindowsClipboard};
use commands::AfterHide;
use config::Config;
use engine::Engine;
use launch::{Launcher, SystemLauncher};
use provider::Provider;
use providers::answers::{AnswersConfig, AnswersProvider, DUCKDUCKGO};
use providers::apps::AppsProvider;
use providers::clips::ClipsProvider;
use providers::files::FilesProvider;
use providers::crash::{CrashMark, CrashProvider, ReportOpener};
use providers::flick::{FlickProvider, Opener};
use providers::path::PathProvider;
use providers::recent::{DownloadsProvider, RecentProvider};
use dirs::{DirEntry, FileSystem, Loader, SystemFolders, KnownFolders, Links, ShellLinks, SystemFs};
use providers::history::HistoryProvider;
use providers::power::{PowerProvider, PowerRunner, SystemPower};
use providers::make::MakeProvider;
use providers::qr::QrProvider;
use providers::screen::{ColorProvider, SnipProvider};
use providers::settings::SettingsProvider;
use providers::status::StatusProvider;
use providers::system::SystemProvider;
use providers::windows::WindowsProvider;
use status::{StatusStore, SystemStatus};
use winlist::{SystemWindows, WindowList};
use controls::SystemControls;
use providers::shortcuts::{ShortcutsProvider, Staged};
use providers::update::UpdateProvider;
use providers::welcome::WelcomeProvider;
use updates::{PluginSource, Updates};
use providers::wsl::WslProvider;
use history::History;
use pins::Pins;
use ranking::Ranking;

const GAMES_REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);
const FILES_REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
const SHORTCUTS_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// The providers that are refreshed in the background or take config, shared
/// between the engine and the threads that keep them up to date.
#[derive(Clone)]
struct Providers {
    answers: Arc<AnswersProvider>,
    /// The answers' weather store: the home city is set on it off the query path.
    weather: Arc<WeatherStore>,
    rates: Arc<RatesStore>,
    /// The Windows locale: defaults for the answers' currency and temperature unit.
    formats: Arc<dyn Formats>,
    apps: Arc<AppsProvider>,
    /// Open windows: refreshed whenever the bar is shown.
    windows: Arc<WindowList>,
    /// Re-reads the open windows and the audio state, one run at a time.
    refresher: Arc<refresh::Refresher>,
    /// Volume, media, theme and radio commands; caches the audio state.
    system: Arc<SystemProvider>,
    /// Battery, CPU, memory, disk and IP answers.
    status: Arc<StatusProvider>,
    files: Arc<FilesProvider>,
    path: Arc<PathProvider>,
    downloads: Arc<DownloadsProvider>,
    recent: Arc<RecentProvider>,
    /// `v`: Windows' clipboard history, held until the bar hides.
    clips: Arc<ClipsProvider>,
    /// `qr`: the clipboard text, held until the bar hides.
    qr: Arc<QrProvider>,
    /// `password`, `uuid`, `lorem`, `hash`: made on the spot, forgotten when the bar hides.
    make: Arc<MakeProvider>,
    /// `json`, `upper`, `b64`…: the clipboard text changed, forgotten when the bar hides.
    texttools: Arc<providers::texttools::TextToolsProvider>,
    /// Saved texts from the config, pasted by name.
    snippets: Arc<providers::snippets::SnippetsProvider>,
    /// `:herz`, `emoji heart`: emoji and symbols, pasted.
    emoji: Arc<providers::emoji::EmojiProvider>,
    /// `music`: what plays, read when asked, forgotten when the bar hides.
    nowplaying: Arc<providers::nowplaying::NowPlayingProvider>,
    shortcuts: Arc<ShortcutsProvider>,
    /// "Open in Claude": the prompt step after the folder action.
    claude: Arc<providers::claude::ClaudeProvider>,
    wsl: Arc<WslProvider>,
    welcome: Arc<WelcomeProvider>,
    update: Arc<UpdateProvider>,
    /// Installed games: scanned with the apps.
    games: Arc<GamesProvider>,
    /// Firefox bookmarks: read at start, then when the bar shows and they are stale.
    bookmarks: Arc<BookmarksProvider>,
    workspaces: Arc<WorkspacesProvider>,
    /// The one strong handle that keeps the reminder thread alive.
    reminders: Arc<Reminders>,
    timers: Arc<TimersProvider>,
    /// `tr` and `def`.
    words: Arc<WordsProvider>,
    /// `connect`, `disconnect` and `wifi`.
    devices: Arc<DevicesProvider>,
    /// Recycle Bin, eject, DNS cache and Explorer.
    chores: Arc<ChoresProvider>,
}

impl Providers {
    /// Cheap: no disk access. File roots and shortcuts arrive with the config.
    #[allow(clippy::too_many_arguments)]
    fn new(
        answers: Answers,
        control: Control,
        browse: Browse,
        capture: Capture,
        extras: Extras,
        apps: Arc<AppsProvider>,
        launcher: Arc<dyn Launcher>,
        distro: &str,
        open_settings: Opener,
        updates: Arc<Updates>,
    ) -> Self {
        Self {
            answers: answers.provider,
            weather: answers.weather,
            rates: answers.rates,
            formats: answers.formats,
            apps,
            refresher: control.refresher,
            windows: control.windows,
            system: control.system,
            status: control.status,
            nowplaying: control.nowplaying,
            files: FilesProvider::new(launcher.clone(), Arc::new(WindowsClipboard), Arc::new(file_ops::SystemFileOps)),
            path: browse.path,
            downloads: browse.downloads,
            recent: browse.recent,
            clips: capture.clips,
            qr: capture.qr,
            make: capture.make,
            texttools: capture.texttools,
            snippets: capture.snippets,
            emoji: capture.emoji,
            shortcuts: {
                let shortcuts = ShortcutsProvider::new(launcher.clone(), distro);
                // Looked at again on every reload (`reload_with`).
                shortcuts.set_claude_app(launch::link_scheme_registered("claude"));
                shortcuts
            },
            claude: providers::claude::ClaudeProvider::new(launcher.clone()),
            wsl: WslProvider::new(launcher, distro),
            welcome: WelcomeProvider::new(Box::new(window::shows), open_settings),
            update: UpdateProvider::new(updates),
            games: extras.games,
            bookmarks: extras.bookmarks,
            workspaces: extras.workspaces,
            reminders: extras.reminders,
            timers: extras.timers,
            words: extras.words,
            devices: extras.devices,
            chores: extras.chores,
        }
    }

    /// Reads the open windows and the audio state, and the bookmarks when they
    /// are stale. All can block, so this runs on other threads, never the caller's.
    pub(crate) fn refresh_on_show(&self) {
        self.refresher.request();
        self.bookmarks.refresh_if_stale();
        cloud_roots::shared().refresh_if_due();
        // Store installs (and, without a watcher, shortcuts): a background thread.
        self.apps.refresh_on_show();
        // The time zone may have changed while Flick ran (travel, a manual
        // change). Read here, not on the query path: it is quick, as the zone
        // data is built into Flick.
        self.answers.zone().set(jiff::tz::TimeZone::system());
    }

    /// The bar hid: drop the clipboard history and clipboard text read for it,
    /// and the `tr`/`def` text still waiting for the typing pause.
    pub(crate) fn on_hide(&self) {
        self.clips.forget();
        self.qr.forget();
        self.make.forget();
        self.texttools.forget();
        self.nowplaying.forget();
        self.words.hide();
    }
}

/// Games, bookmarks, workspaces, timers and reminders, `tr`/`def`, devices and chores.
struct Extras {
    games: Arc<GamesProvider>,
    bookmarks: Arc<BookmarksProvider>,
    workspaces: Arc<WorkspacesProvider>,
    reminders: Arc<Reminders>,
    timers: Arc<TimersProvider>,
    words: Arc<WordsProvider>,
    devices: Arc<DevicesProvider>,
    chores: Arc<ChoresProvider>,
}

/// What the extras read and change on this PC (tests use fakes).
struct ExtraSources {
    games: Arc<dyn GameSource>,
    bookmarks: Arc<dyn BookmarkSource>,
    clipboard: Arc<dyn clipboard::Clipboard>,
    fetch: Arc<dyn net::Fetch>,
    bt: Arc<dyn BtAudio>,
    wifi: Arc<dyn Wifi>,
    chores: Arc<dyn Chores>,
    /// `reminders.json`.
    reminders: PathBuf,
    now: dirs::Clock,
    /// Shared with the answers.
    tz: Arc<zone::LocalZone>,
}

impl Extras {
    /// Cheap, no I/O: games and bookmarks are read by background threads, the
    /// reminders file by the reminder thread (`Reminders::start`).
    /// `fire` shows a reminder's notification; `report` tells how a workspace run went.
    fn new(
        launcher: Arc<dyn Launcher>,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        open_settings: Opener,
        fire: Fire,
        report: Report,
        tz: Arc<zone::LocalZone>,
    ) -> Self {
        let sources = ExtraSources {
            games: Arc::new(SystemGames),
            bookmarks: Arc::new(Firefox::default()),
            clipboard: Arc::new(WindowsClipboard),
            fetch: Arc::new(net::WinHttp),
            bt: Arc::new(KsBtAudio),
            wifi: Arc::new(WlanWifi),
            chores: Arc::new(SystemChores),
            reminders: reminders_path(),
            now: Arc::new(std::time::SystemTime::now),
            tz,
        };
        Self::over(launcher, on_ready, open_settings, fire, report, sources)
    }

    /// The providers over any sources (tests use fakes).
    fn over(
        launcher: Arc<dyn Launcher>,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        open_settings: Opener,
        fire: Fire,
        report: Report,
        s: ExtraSources,
    ) -> Self {
        let reminders = Reminders::new(s.reminders, s.now.clone(), fire);
        Extras {
            games: GamesProvider::new(s.games, launcher.clone()),
            bookmarks: BookmarksProvider::new(s.bookmarks, launcher, s.clipboard.clone()),
            workspaces: WorkspacesProvider::new(report),
            timers: Arc::new(TimersProvider::new(reminders.clone(), s.now, s.tz, on_ready.clone())),
            reminders,
            words: Arc::new(WordsProvider::new(s.fetch, s.clipboard, open_settings, on_ready.clone())),
            devices: Arc::new(DevicesProvider::new(s.bt, s.wifi, on_ready.clone())),
            chores: Arc::new(ChoresProvider::new(s.chores, on_ready)),
        }
    }
}

/// The job behind `refresh_on_show`; `on_done` runs after each completed run.
fn refresh_windows_and_audio(
    windows: Arc<WindowList>,
    system: Arc<SystemProvider>,
    on_done: Arc<dyn Fn() + Send + Sync>,
) -> Arc<refresh::Refresher> {
    refresh::Refresher::new(
        Box::new(move || {
            // The window list reads each window's AppUserModelID through COM.
            launch::with_com(|| windows.refresh());
            system.refresh();
        }),
        Box::new(move || on_done()),
    )
}

/// The providers that steer running windows and the PC.
struct Control {
    refresher: Arc<refresh::Refresher>,
    windows: Arc<WindowList>,
    system: Arc<SystemProvider>,
    status: Arc<StatusProvider>,
    nowplaying: Arc<providers::nowplaying::NowPlayingProvider>,
}

impl Control {
    /// Cheap: nothing is read until the bar is shown or a status is asked for.
    /// `on_ready` runs when a status sample has finished.
    fn new(launcher: Arc<dyn Launcher>, on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        let store = StatusStore::new(
            Arc::new(SystemStatus),
            Arc::new(net::WinHttp),
            on_ready.clone(),
            Duration::from_millis(500),
        );
        let windows = WindowList::new(Arc::new(SystemWindows::new()));
        let system = Arc::new(SystemProvider::new(Arc::new(SystemControls), launcher));
        // Done: the bar re-runs its query, so a row typed for the old snapshot is rebuilt.
        let refresher = refresh_windows_and_audio(windows.clone(), system.clone(), on_ready.clone());
        Control {
            refresher,
            windows,
            system,
            status: Arc::new(StatusProvider::new(store, Arc::new(WindowsClipboard))),
            nowplaying: Arc::new(providers::nowplaying::NowPlayingProvider::new(
                Arc::new(media_session::SystemSessions),
                Arc::new(|key| controls::Controls::media(&SystemControls, key)),
                on_ready,
            )),
        }
    }
}

/// Folder browsing: a typed path, `dl` and `recent`.
struct Browse {
    path: Arc<PathProvider>,
    downloads: Arc<DownloadsProvider>,
    recent: Arc<RecentProvider>,
}

impl Browse {
    /// Cheap: nothing is read until a path, `dl` or `recent` is typed. Reads
    /// run on loader threads; `on_ready` runs when one has finished.
    fn new(launcher: Arc<dyn Launcher>, on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let folders = SystemFolders;
        Self::over(
            launcher,
            on_ready,
            Arc::new(SystemFs),
            Arc::new(ShellLinks),
            home,
            folders.downloads(),
            folders.recent(),
            Arc::new(std::time::SystemTime::now),
        )
    }

    /// The providers over any file system, links, folders and clock (tests use fakes).
    #[allow(clippy::too_many_arguments)]
    fn over(
        launcher: Arc<dyn Launcher>,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        fs: Arc<dyn FileSystem>,
        links: Arc<dyn Links>,
        home: Option<PathBuf>,
        downloads: Option<PathBuf>,
        recent: Option<PathBuf>,
        now: dirs::Clock,
    ) -> Self {
        // One loader for path browsing and `dl`: they read the same kind of listing.
        let dirs: Arc<Loader<Vec<DirEntry>>> = Loader::new(on_ready.clone(), dirs::FRESH, dirs::SLOW);
        let store = Loader::new(on_ready, dirs::FRESH, dirs::SLOW);
        let clipboard: Arc<dyn clipboard::Clipboard> = Arc::new(WindowsClipboard);
        Browse {
            path: Arc::new(PathProvider::new(dirs.clone(), fs.clone(), home, launcher.clone(), clipboard.clone(), Arc::new(file_ops::SystemFileOps))),
            downloads: Arc::new(DownloadsProvider::new(
                dirs,
                fs.clone(),
                downloads,
                launcher.clone(),
                clipboard.clone(),
                Arc::new(file_ops::SystemFileOps),
                now.clone(),
            )),
            recent: Arc::new(RecentProvider::new(store, fs, links, recent, launcher, clipboard, Arc::new(file_ops::SystemFileOps), now)),
        }
    }
}

/// The clipboard rows: `v` and `qr`.
struct Capture {
    clips: Arc<ClipsProvider>,
    qr: Arc<QrProvider>,
    make: Arc<MakeProvider>,
    texttools: Arc<providers::texttools::TextToolsProvider>,
    snippets: Arc<providers::snippets::SnippetsProvider>,
    emoji: Arc<providers::emoji::EmojiProvider>,
}

impl Capture {
    /// Cheap: nothing is read until `v` or `qr` is typed. Reads run on loader
    /// threads; `on_ready` runs when one has finished.
    fn new(launcher: Arc<dyn Launcher>, on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::over(
            Arc::new(WinRtHistory::new()),
            Arc::new(WindowsClipboard),
            Arc::new(WindowsClipboard),
            launcher,
            Arc::new(std::time::SystemTime::now),
            on_ready,
            Arc::new(paste::clipboard_sequence),
        )
    }

    /// The providers over any history, clipboard and clock (tests use fakes).
    fn over(
        history: Arc<dyn ClipHistory>,
        text: Arc<dyn ClipboardText>,
        clipboard: Arc<dyn clipboard::Clipboard>,
        launcher: Arc<dyn Launcher>,
        now: dirs::Clock,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        sequence: paste::Sequence,
    ) -> Self {
        Capture {
            snippets: Arc::new(providers::snippets::SnippetsProvider::new(clipboard.clone(), sequence.clone())),
            emoji: Arc::new(providers::emoji::EmojiProvider::new(clipboard.clone(), sequence.clone())),
            texttools: Arc::new(providers::texttools::TextToolsProvider::new(
                text.clone(),
                clipboard.clone(),
                sequence.clone(),
                on_ready.clone(),
            )),
            clips: Arc::new(ClipsProvider::new(history, launcher, now, on_ready.clone(), sequence)),
            qr: Arc::new(QrProvider::new(text.clone(), clipboard.clone(), on_ready.clone())),
            make: Arc::new(MakeProvider::new(text, clipboard, Arc::new(providers::make::OsRandom), on_ready)),
        }
    }
}

/// The answers provider and the stores behind it.
struct Answers {
    provider: Arc<AnswersProvider>,
    weather: Arc<WeatherStore>,
    rates: Arc<RatesStore>,
    formats: Arc<dyn Formats>,
}

impl Answers {
    /// Cheap: reads the locale and time zone, no files or network. The stores
    /// load on a background thread (`load_answer_stores`); `on_ready` runs
    /// when a fetch has finished.
    fn new(launcher: Arc<dyn Launcher>, on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        let formats: Arc<dyn Formats> = Arc::new(WindowsFormats::new());
        let fetch: Arc<dyn net::Fetch> = Arc::new(net::WinHttp);
        let rates = RatesStore::new(rates_path(), fetch.clone(), on_ready.clone());
        let weather = WeatherStore::new(weather_path(), fetch, on_ready);
        let provider = AnswersProvider::new(
            formats.clone(),
            rates.clone(),
            weather.clone(),
            Arc::new(WindowsClipboard),
            launcher,
            Box::new(launch::open_config),
            Arc::new(jiff::Timestamp::now),
        );
        Answers { provider, weather, rates, formats }
    }
}

/// The answer keys of `c` with their defaults filled in: currency from the
/// Windows region (EUR when that is not an ECB currency), temperature unit
/// from the region, DuckDuckGo as the search engine.
fn answers_config(c: &Config, formats: &dyn Formats) -> AnswersConfig {
    let known = |code: &String| answers::units::CURRENCIES.contains(&code.as_str());
    let currency = Some(c.currency.trim().to_uppercase())
        .filter(|code| !code.is_empty())
        .or_else(|| formats.currency().map(|code| code.to_uppercase()).filter(known))
        .unwrap_or_else(|| "EUR".to_string());
    let fahrenheit = match c.temperature_unit.as_str() {
        "f" => true,
        "c" => false,
        _ => formats.fahrenheit(),
    };
    let search_engine = if c.search_engine.is_empty() { DUCKDUCKGO.to_string() } else { c.search_engine.clone() };
    AnswersConfig {
        online: c.online,
        weather_city: c.weather_city.trim().to_string(),
        currency,
        fahrenheit,
        search_engine,
    }
}

pub(crate) struct AppState {
    pub(crate) engine: Arc<Engine>,
    /// Shared with the engine; the config's `history` switch is applied to it.
    pub(crate) history: Arc<History>,
    providers: Providers,
    /// What the last update check found; in memory only.
    pub(crate) updates: Arc<Updates>,
    /// Last good config. Held for the whole of a reload, which serialises
    /// reloads and every push of config into the providers.
    ///
    /// THE MAIN THREAD NEVER LOCKS THIS. A reload holds it while it waits for
    /// the main thread (the global-shortcut plugin does its work there), so a
    /// main-thread lock would hang Flick for good. What the main thread needs
    /// of the config is read from `mirror`, which `store_config` keeps in step.
    /// `reload_with` and `change_bar_hotkey` hold it across the hotkey
    /// registration (which waits for the main thread); that is safe only
    /// because of the rule above. Nothing else may hold it across a call that
    /// waits for the main thread (a tray, menu or window call).
    pub(crate) config: Mutex<Config>,
    /// The settings the main thread reads, copied in by `store_config`.
    pub(crate) mirror: mirror::ConfigMirror,
    /// Result of the last successful WSL detection; `Unknown` until one
    /// succeeds. Lock order: `config`, then this.
    pub(crate) detected: Mutex<WslState>,
    /// Configured accelerator last applied successfully; `None` when the last
    /// `hotkey::apply` failed (the previous hotkey may then still be active).
    pub(crate) hotkey: Mutex<Option<String>>,
    /// The accelerator registered as the bar hotkey now: kept when an apply
    /// fails, since `hotkey::apply` registers the previous one again. `None`
    /// until one has registered. The direct hotkeys are checked against it.
    bar_hotkey: Mutex<Option<String>>,
    /// Keeps the config watcher alive for the life of the app.
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    /// Latest config/hotkey error text, re-sent on every show so an error from
    /// startup (emitted before the page listened) still reaches the bar.
    config_error: Mutex<Option<String>>,
    /// The Win-key hook (the `win_key` setting) and what it reads.
    pub(crate) win_key: WinKey,
}

impl AppState {
    /// Stores `new` into `config` (`slot`, the locked guard's content) and
    /// into the main thread's copy; the only place a config is stored after
    /// start. Returns the config it replaced.
    fn store_config(&self, slot: &mut Config, new: Config) -> Config {
        self.mirror.store(slot, new)
    }

    pub(crate) fn config_error(&self) -> Option<String> {
        self.config_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// How often the full-screen and Sticky Keys state (and the hook's health)
/// is read while the Win-key hook runs.
const WIN_KEY_POLL: Duration = Duration::from_millis(500);
/// The wait before the helper is started again after it failed to start or
/// ended on its own.
const WIN_KEY_RETRY: Duration = Duration::from_secs(10);

/// Whether the worker starts the helper now, without being asked: the
/// setting is on, no helper runs, and the last start is long enough ago.
fn win_key_start_due(on: bool, running: bool, since_last_start: Option<Duration>) -> bool {
    on && !running && since_last_start.is_none_or(|d| d >= WIN_KEY_RETRY)
}

/// What decides whether a lone Win press opens Flick. Each is set elsewhere;
/// a change wakes the thread that tells the helper.
#[derive(Default)]
pub(crate) struct WinKeyFlags {
    /// The `win_key` setting.
    on: AtomicBool,
    /// Settings is capturing keys for a hotkey box.
    paused: AtomicBool,
    /// The bar window exists.
    bar_ready: AtomicBool,
    /// An exclusive full-screen app is in front; read every [`WIN_KEY_POLL`]
    /// off the hook thread, since the hook callback must not call the shell.
    full_screen: AtomicBool,
    /// Sticky Keys is on: a tap of Win latches it, so it stays with Windows.
    sticky_keys: AtomicBool,
    /// Wakes the running helper's writer; `None` while no helper runs.
    waker: Mutex<Option<winkey_helper::Waker>>,
}

impl WinKeyFlags {
    fn may_take(&self) -> bool {
        winkey_logic::take_lone(
            self.on.load(Ordering::SeqCst),
            self.paused.load(Ordering::SeqCst),
            self.bar_ready.load(Ordering::SeqCst),
            self.full_screen.load(Ordering::SeqCst),
            self.sticky_keys.load(Ordering::SeqCst),
        )
    }

    /// Stores `value` and, if that changed it, has the helper told.
    fn set(&self, flag: &AtomicBool, value: bool) {
        if flag.swap(value, Ordering::SeqCst) != value {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = &*self.waker.lock().unwrap_or_else(|e| e.into_inner()) {
            waker.changed();
        }
    }

    /// The running helper's waker (or `None` once it is gone). The helper is
    /// told the current state at once, in case it changed while starting.
    fn set_waker(&self, waker: Option<winkey_helper::Waker>) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = waker;
        self.wake();
    }

    fn set_on(&self, on: bool) {
        self.set(&self.on, on);
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.set(&self.paused, paused);
    }

    fn set_bar_ready(&self, ready: bool) {
        self.set(&self.bar_ready, ready);
    }

    fn note_sticky_keys(&self, on: bool) {
        self.set(&self.sticky_keys, on);
    }

    /// Reads what only Windows knows: full-screen and Sticky Keys.
    fn read_desktop(&self) {
        self.note_screen(window::screen_state());
        self.note_sticky_keys(window::sticky_keys_on());
    }

    /// Records the shell's notification state: only exclusive full-screen
    /// (the state that stops the bar hotkey) leaves Win to Windows.
    fn note_screen(&self, state: Option<windows::Win32::UI::Shell::QUERY_USER_NOTIFICATION_STATE>) {
        self.set(&self.full_screen, !window::hotkey_may_show(state));
    }
}

/// The Win-key hook as the app runs it. One worker thread ([`win_key_worker`])
/// starts and stops the hook, in order, with the last wanted state winning:
/// starting can block for seconds, so it never runs on the main thread. The
/// same thread starts it again when a start failed or the helper ended.
pub(crate) struct WinKey {
    pub(crate) flags: Arc<WinKeyFlags>,
    hook: Mutex<Option<winkey_helper::WinKeyHelper>>,
    /// The last start failed, so there is no hook to ask.
    failed: AtomicBool,
    wanted: mpsc::Sender<bool>,
}

impl WinKey {
    fn new(wanted: mpsc::Sender<bool>) -> WinKey {
        WinKey { flags: Arc::default(), hook: Mutex::new(None), failed: AtomicBool::new(false), wanted }
    }

    /// Asks for the hook on or off. Turning it off reaches the helper at
    /// once, before the hook has stopped.
    fn want(&self, on: bool) {
        self.flags.set_on(on);
        let _ = self.wanted.send(on);
    }

    /// False when a start failed, or the running hook couldn't be reinstalled.
    /// True while nothing has been asked yet or a start is under way.
    pub(crate) fn healthy(&self) -> bool {
        match &*self.hook.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(hook) => hook.healthy(),
            None => !self.failed.load(Ordering::SeqCst),
        }
    }

    fn running(&self) -> bool {
        self.hook.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Clears away a helper that ended on its own (crashed, or was ended in
    /// Task Manager). True when there was one; the hook then counts as failed
    /// until the next start.
    fn reap(&self) -> bool {
        let old = {
            let mut hook = self.hook.lock().unwrap_or_else(|e| e.into_inner());
            if !hook.as_ref().is_some_and(|h| h.ended()) {
                return false;
            }
            hook.take()
        };
        self.flags.set_waker(None);
        self.failed.store(true, Ordering::SeqCst);
        drop(old);
        true
    }

    /// The worker thread couldn't be started, so no hook ever will be: say so
    /// in Settings when the setting is on.
    fn no_worker(&self) {
        self.failed.store(true, Ordering::SeqCst);
    }
}

/// Starts and stops the Win-key hook as [`WinKey::want`] asks. While the hook
/// runs it also reads the full-screen and Sticky Keys state and tells
/// Settings when the hook's health changes. A helper that failed to start or
/// ended on its own is started again, at most every [`WIN_KEY_RETRY`].
fn win_key_worker(app: AppHandle, wanted: mpsc::Receiver<bool>) {
    let state = app.state::<AppState>();
    let win = &state.win_key;
    let mut told_healthy = true;
    // The last state asked for, and when a start was last tried.
    let mut on = false;
    let mut last_start: Option<Instant> = None;
    loop {
        let wait = if win.running() {
            Some(WIN_KEY_POLL)
        } else if on {
            // No helper although the setting is on: try again later.
            Some(WIN_KEY_RETRY)
        } else {
            None
        };
        let next = match wait {
            Some(wait) => match wanted.recv_timeout(wait) {
                Ok(on) => Some(on),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            },
            None => match wanted.recv() {
                Ok(on) => Some(on),
                Err(_) => return,
            },
        };
        let mut tell = win.reap();
        if let Some(asked) = next {
            on = asked;
            // Only the last of a burst counts.
            while let Ok(asked) = wanted.try_recv() {
                on = asked;
            }
            if on && !win.running() {
                last_start = Some(Instant::now());
            }
            tell |= win_key_apply(&app, win, on);
        } else if win_key_start_due(on, win.running(), last_start.map(|at| at.elapsed())) {
            last_start = Some(Instant::now());
            tell |= win_key_apply(&app, win, true);
        }
        if win.running() {
            win.flags.read_desktop();
        }
        let healthy = win.healthy();
        if healthy != told_healthy {
            told_healthy = healthy;
            tell = true;
        }
        // After the start or stop has finished, so the status Settings reads is current.
        if tell {
            let _ = app.emit_to(settings::WINDOW, "settings:changed", ());
        }
    }
}

/// Starts or stops the hook to match `want`. True when something changed.
fn win_key_apply(app: &AppHandle, win: &WinKey, want: bool) -> bool {
    if !want {
        let old = win.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        win.flags.set_waker(None);
        let was_failed = win.failed.swap(false, Ordering::SeqCst);
        let changed = old.is_some() || was_failed;
        if let Some(hook) = old {
            hook.stop();
        }
        return changed;
    }
    if win.running() {
        return false;
    }
    // Read before the first press, not 500 ms after it.
    win.flags.read_desktop();
    let flags = win.flags.clone();
    let may_take: Box<dyn Fn() -> bool + Send + Sync> = Box::new(move || flags.may_take());
    let handle = app.clone();
    // Runs on the thread reading the helper: hand off to the main thread and
    // return. The answer goes back once the main thread has acted, so a
    // stuck main thread shows as no answer and the helper stops taking Win.
    let on_lone: Box<dyn Fn(winkey_helper::Waker) + Send + Sync> = Box::new(move |answer| {
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            window::toggle_from_win_key(&app);
            answer.ack();
        });
    });
    match winkey_helper::WinKeyHelper::start(may_take, on_lone) {
        Ok(hook) => {
            let waker = hook.waker();
            *win.hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
            win.flags.set_waker(Some(waker));
            win.failed.store(false, Ordering::SeqCst);
        }
        Err(reason) => {
            eprintln!("{reason}");
            win.failed.store(true, Ordering::SeqCst);
        }
    }
    true
}

/// The one place providers are put together: used by `run()` and by the tests.
/// Registration order is the order of the help list.
fn build_engine(
    p: &Providers,
    power: Box<dyn PowerRunner>,
    openers: Openers,
    ranking: Arc<Ranking>,
    history: Arc<History>,
    pins: Arc<Pins>,
) -> Engine {
    let Openers { config: open_config, settings: open_settings, report: open_report } = openers;
    let report_for_flick = open_report.clone();
    let providers: Vec<Box<dyn Provider>> = vec![
        // First, so its row tops the empty bar. It has no help line.
        Box::new(p.update.clone()),
        // After a crash, the offer to report it: right under an update.
        Box::new(CrashProvider::new(
            CrashMark { crashed: Box::new(report::crashed), clear: Box::new(report::clear_crash) },
            open_report,
        )),
        Box::new(p.answers.clone()),
        Box::new(p.apps.clone()),
        Box::new(WindowsProvider::new(p.windows.clone())),
        Box::new(p.files.clone()),
        Box::new(p.path.clone()),
        Box::new(p.downloads.clone()),
        Box::new(p.recent.clone()),
        Box::new(p.clips.clone()),
        Box::new(p.qr.clone()),
        Box::new(p.make.clone()),
        Box::new(p.texttools.clone()),
        Box::new(SnipProvider),
        Box::new(ColorProvider),
        Box::new(p.games.clone()),
        Box::new(p.bookmarks.clone()),
        Box::new(p.workspaces.clone()),
        Box::new(p.shortcuts.clone()),
        Box::new(p.claude.clone()),
        Box::new(p.snippets.clone()),
        Box::new(p.emoji.clone()),
        Box::new(p.wsl.clone()),
        Box::new(SettingsProvider),
        Box::new(p.system.clone()),
        Box::new(p.nowplaying.clone()),
        Box::new(p.devices.clone()),
        Box::new(p.status.clone()),
        Box::new(p.chores.clone()),
        Box::new(p.timers.clone()),
        Box::new(p.words.clone()),
        Box::new(PowerProvider::new(power)),
        Box::new(FlickProvider::new(open_config, open_settings).with_report(Box::new(move || report_for_flick()))),
        Box::new(HistoryProvider::new(history.clone())),
        // Last: it has no help line, so the help list is unchanged.
        Box::new(p.welcome.clone()),
    ];
    Engine::new(providers, ranking, history, pins).with_path(p.path.clone())
}

/// Opens the Settings window; builds it off the calling thread.
/// What Flick's own rows open: the config file, Settings, and its Report page.
struct Openers {
    config: Opener,
    settings: Opener,
    report: ReportOpener,
}

/// Opens Settings on the Report page.
fn report_opener(app: &AppHandle) -> ReportOpener {
    let app = app.clone();
    Arc::new(move || {
        settings_window::open_on_soon(&app, "report");
        Ok(())
    })
}

fn settings_opener(app: &AppHandle) -> Opener {
    let app = app.clone();
    Box::new(move || {
        settings_window::open_soon(&app);
        Ok(())
    })
}

/// What detection has said about WSL so far.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum WslState {
    /// No detection has succeeded yet (not run, or it timed out).
    Unknown,
    /// Detection found no usable WSL.
    NoWsl,
    /// Detection found these distros; `default` is the one to use.
    Present { default: String, distros: Vec<String> },
}

impl WslState {
    /// `None` for a failed detection: the caller keeps its previous state.
    fn from_detection(detection: wsl_detect::Detection) -> Option<WslState> {
        match detection {
            wsl_detect::Detection::Found(Some(f)) => Some(WslState::Present { default: f.default, distros: f.distros }),
            wsl_detect::Detection::Found(None) => Some(WslState::NoWsl),
            wsl_detect::Detection::Failed => None,
        }
    }
}

/// The distro to run WSL commands in: `""` when detection positively found no
/// WSL; else the configured one; else the detected one, else `""`.
fn effective_distro(configured: &str, detected: &WslState) -> String {
    match detected {
        WslState::NoWsl => String::new(),
        _ if !configured.is_empty() => configured.to_string(),
        WslState::Present { default, .. } => default.clone(),
        WslState::Unknown => String::new(),
    }
}

/// Keeps the previous state when `wsl.exe` did not answer in time.
fn record_detection(state: &AppState, detection: wsl_detect::Detection) {
    if let Some(new) = WslState::from_detection(detection) {
        *state.detected.lock().unwrap_or_else(|e| e.into_inner()) = new;
    }
}

/// Puts the effective distro into the providers and stages `config`'s
/// shortcuts with it. `detected` decides whether the configured or detected
/// distro is used. No disk access, so it runs under the config lock (which
/// orders the stagings); apply the result once that lock is released, never
/// on the main thread (it reads the pick folders).
#[must_use]
fn push_distro(p: &Providers, config: &Config, detected: &WslState) -> Staged {
    let distro = effective_distro(&config.wsl_distro, detected);
    p.wsl.set_distro(&distro);
    p.shortcuts.stage(config.shortcuts.clone(), &distro, &config.search_engine)
}

/// Stores a detection and pushes the resulting distro with the last good
/// config, whether or not the config file currently parses. Takes the config
/// lock (then `detected`); call with no lock held, after `wsl.exe` has run.
/// The pick folders are read after the config lock is released.
fn apply_detection(state: &AppState, detection: wsl_detect::Detection) {
    let staged = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        record_detection(state, detection);
        let detected = state.detected.lock().unwrap_or_else(|e| e.into_inner()).clone();
        push_distro(&state.providers, &config, &detected)
    };
    state.providers.shortcuts.apply(staged);
}

/// What [`push_config`] leaves to its caller.
struct Pushed {
    /// The file roots changed: the caller moves the watcher and rescans the
    /// files in the background, once the config lock is released.
    roots_changed: bool,
    /// The new shortcuts, to apply once the config lock is released.
    shortcuts: Staged,
}

/// Push a newly loaded `new` config (replacing `old`) into the providers;
/// `detected` decides whether the configured or detected distro is used.
/// No disk access: the shortcuts come back staged (see [`push_distro`]).
#[must_use]
fn push_config(p: &Providers, old: &Config, new: &Config, detected: &WslState) -> Pushed {
    let shortcuts = push_distro(p, new, detected);
    p.status.set_online(new.online);
    p.words.set_online(new.online);
    p.words.set_languages(&new.tr_languages);
    p.workspaces.set(new.workspaces.clone());
    p.snippets.set(new.snippets.clone());
    p.emoji.set_tone(&new.emoji_skin_tone);
    // Unchanged roots are not re-set: that would restart a running scan and
    // re-register the watcher for nothing. No disk access here (see
    // `FilesProvider::rewatch`).
    let roots_changed = old.file_roots != new.file_roots;
    if roots_changed {
        p.files.set_roots(new.file_roots.clone());
    }
    Pushed { roots_changed, shortcuts }
}

/// What a reload pushes, under the config lock: the newly `loaded` config when
/// it parsed; else, after a fresh WSL detection (`redetected`), the last good
/// `current` one with the new distro; else nothing (it is in already).
/// Returns whether the file roots changed and the shortcuts to apply once the
/// lock is released: at most one read of the pick folders per reload.
fn push_reload(p: &Providers, current: &Config, loaded: &config::Loaded, detected: &WslState, redetected: bool) -> (bool, Option<Staged>) {
    if loaded.error.is_none() {
        let pushed = push_config(p, current, &loaded.config, detected);
        (pushed.roots_changed, Some(pushed.shortcuts))
    } else if redetected {
        (false, Some(push_distro(p, current, detected)))
    } else {
        (false, None)
    }
}

fn picks_path() -> PathBuf {
    config::config_path().with_file_name("picks.json")
}

fn history_path() -> PathBuf {
    config::config_path().with_file_name("history.json")
}

fn pins_path() -> PathBuf {
    config::config_path().with_file_name("pins.json")
}

fn rates_path() -> PathBuf {
    config::config_path().with_file_name("rates.json")
}

fn weather_path() -> PathBuf {
    config::config_path().with_file_name("weather.json")
}

/// Keeps the tray tooltip's countdown of the next timer or pomodoro phase
/// current: read from memory every few seconds, applied only when it changed.
fn start_countdown(app: &AppHandle, reminders: Arc<Reminders>) {
    let app = app.clone();
    std::thread::spawn(move || loop {
        let now = reminders::unix_ceil(std::time::SystemTime::now());
        tray::set_countdown(&app, pomodoro::tray_line(&reminders.pending(), now).as_deref());
        std::thread::sleep(std::time::Duration::from_secs(10));
    });
}

fn reminders_path() -> PathBuf {
    config::config_path().with_file_name("reminders.json")
}

/// Runs the Win-key helper when this process was started as one (see
/// winkey_helper.rs) and returns true; false for a normal start. Also handles
/// `--remove-login-task` (the uninstaller's: removes the sign-in task and the
/// Run value, then exits without a window).
pub fn run_helper_if_asked() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if login_task::wants_remove_login_task(&args) {
        if login_task::remove_for_uninstall(&login_task::WindowsLoginStart) {
            let _ = std::fs::write(login_task::restore_marker(&config::config_path()), b"");
        }
        return true;
    }
    match winkey_helper::helper_parent(&args) {
        Some(parent) => {
            winkey_helper::helper_main(parent);
            true
        }
        None => false,
    }
}

pub fn run() {
    timing::init();
    // Everything Flick starts inherits this directory unless told otherwise:
    // the user profile, not wherever Flick happened to be started from (and
    // Flick then holds no handle on that folder).
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let _ = std::env::set_current_dir(home);
    }
    let icons = icon::IconServer::new(Arc::new(icon::ShellIcons));
    tauri::Builder::default()
        // Must be first: a second launch shows the running instance and exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| window::show(app)))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::query,
            commands::bar_shape,
            commands::live_row,
            commands::unfold,
            commands::activate,
            commands::hide,
            live::glass_moves,
            commands::toggle_pin,
            commands::past_searches,
            timing::timing_enabled,
            timing::timing_mark,
            commands::act,
            commands::rename,
            commands::more_options,
            settings::settings_state,
            settings::settings_set,
            settings::settings_save_shortcut,
            settings::settings_check_shortcut,
            settings::settings_delete_shortcut,
            settings::settings_set_start_at_login,
            settings::settings_clear_history,
            settings::settings_pick_folder,
            settings::settings_pick_icon,
            settings::settings_pins,
            settings::settings_move_pin,
            settings::settings_check_city,
            settings::settings_open_file,
            settings::settings_currencies,
            settings::settings_pause_hotkey,
            settings::settings_save_workspace,
            settings::settings_check_workspace,
            settings::settings_delete_workspace,
            settings::settings_save_snippet,
            settings::settings_check_snippet,
            settings::settings_delete_snippet,
            settings::settings_save_hotkey,
            settings::settings_delete_hotkey,
            item_search::settings_search_items,
            item_search::settings_items_found,
            direct_keys::settings_hotkey_status,
            settings::settings_win_key_status,
            appearance,
            updates::settings_update_status,
            updates::settings_check_now,
            updates::settings_install_update,
            report_cmd::report_details,
            report_cmd::open_report
        ])
        // Result-row icons. Answered on the icon workers, never on this thread.
        .register_asynchronous_uri_scheme_protocol(icon::SCHEME, move |_ctx, request, responder| {
            let uri = request.uri();
            icons.request(uri.path(), uri.query(), move |status, body| {
                responder.respond(icon::response(status, body));
            });
        })
        // The Glass theme's picture of what is behind the bar (backdrop.rs).
        .register_uri_scheme_protocol(backdrop::SCHEME, |_ctx, _request| backdrop::response())
        .setup(|app| {
            setup(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running Flick")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                on_exit(app);
            }
        });
}

/// The Save window for a QR code, with no parent (the bar is hidden by then).
/// Blocks until the window closes, so it runs only on the follow-up's thread.
fn save_qr_window(app: AppHandle, notifier: Arc<dyn Notifier>) -> impl Fn(&str) + Send + Sync + 'static {
    move |text: &str| {
        use tauri_plugin_dialog::DialogExt;
        let ask = |name: &str| {
            app.dialog().file().add_filter("PNG picture", &["png"]).set_file_name(name).blocking_save_file()?.into_path().ok()
        };
        providers::qr::save_qr(text, &ask, notifier.as_ref());
    }
}

/// Startup order: config → providers and engine → background index threads →
/// hotkey → tray → config watcher. Nothing here may stop startup, and nothing
/// here scans the disk: every index is built on a background thread.
fn setup(app: &AppHandle) {
    let path = config::config_path();
    // First: the events log and the crash catcher, so even a crash during
    // the rest of the start is recorded for a report.
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        report::init(dir);
        report::install_panic_hook();
    }
    // Whether folder rows offer "Open in Claude"; looked at again on reload.
    launch::set_claude_app();
    let first_run = !path.exists();
    cloud_roots::shared().refresh_if_due();
    let loaded = config::load(&path, None);

    // One launcher for every provider that starts something.
    let launcher: Arc<dyn Launcher> = Arc::new(SystemLauncher);
    let ready = app.clone();
    // The bar re-runs its query when the text is unchanged, so a placeholder turns into the answer.
    // The Settings item picker asks again too (a device list read for `connect` has ended).
    let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = ready.emit_to(window::LABEL, "answers:ready", ());
        let _ = ready.emit_to(settings::WINDOW, "answers:ready", ());
    });
    let answers = Answers::new(launcher.clone(), on_ready.clone());
    let browse = Browse::new(launcher.clone(), on_ready.clone());
    let capture = Capture::new(launcher.clone(), on_ready.clone());
    // Reminders that ring and direct hotkeys that fail say so in a notification.
    let notifier: Arc<dyn Notifier> = Arc::new(SystemNotifier);
    app.manage(notifier.clone());
    app.manage(hotkey_notice::HotkeyNotice::default());
    let saved_notifier = notifier.clone();
    let fire: Fire = Arc::new(move |body: &str| {
        let _ = notifier.show(TITLE, body);
    });
    // A workspace whose items did not all open brings the bar back with its name and the count.
    let reopen = app.clone();
    let report: Report = Arc::new(move |name: &str, message: &str| window::reopen(&reopen, name, message));
    let extras = Extras::new(launcher.clone(), on_ready.clone(), settings_opener(app), fire, report, answers.provider.zone());
    let control = Control::new(launcher.clone(), on_ready);
    // Paste, Win+V, the snip and the colour picker, run once the bar has hidden.
    app.manage::<Arc<dyn AfterHide>>(Arc::new(FollowUps {
        desktop: Arc::new(paste::SystemDesktop::new()),
        launcher: launcher.clone(),
        previous: paste::previous,
        pick_color: Box::new(|| picker::start(Arc::new(picker::GdiScreen), Arc::new(WindowsClipboard))),
        save_qr: Box::new(save_qr_window(app.clone(), saved_notifier)),
        settle: after_hide::settle,
        shows: window::shows,
        ops: Arc::new(file_ops::SystemFileOps),
        reopen: {
            let app = app.clone();
            Box::new(move |error| window::reopen(&app, "", error))
        },
    }));
    let updates = Arc::new(Updates::new(Arc::new(PluginSource::new(app.clone())), updates::on_change(app.clone())));
    updates.set_enabled(loaded.config.check_updates);
    let providers = Providers::new(answers, control, browse, capture, extras, AppsProvider::new(launcher.clone()), launcher,
        &effective_distro(&loaded.config.wsl_distro, &WslState::Unknown),
        settings_opener(app),
        updates.clone(),
    );
    providers.apps.set_windows(providers.windows.clone());
    providers.answers.set_config(&answers_config(&loaded.config, providers.formats.as_ref()));
    providers.status.set_online(loaded.config.online);
    providers.words.set_online(loaded.config.online);
    providers.words.set_languages(&loaded.config.tr_languages);
    providers.workspaces.set(loaded.config.workspaces.clone());
    providers.snippets.set(loaded.config.snippets.clone());
    providers.emoji.set_tone(&loaded.config.emoji_skin_tone);
    // Cheap (no watcher yet, no scan): the first file scan uses these roots.
    providers.files.set_roots(loaded.config.file_roots.clone());
    let ranking = Arc::new(Ranking::load(picks_path()));
    // With a config that can't be used, the file stays as it is: whether it is
    // wanted is not sure, and the shortcuts it names are missing. `reload_with`
    // ends that pause.
    let history = if loaded.paused { History::paused(history_path()) } else { History::load(history_path(), loaded.config.history) };
    let history = Arc::new(history);
    if !loaded.paused {
        history.resume_later();
    }
    let pins = Arc::new(Pins::load(pins_path()));
    pins.read_later();
    let engine = Arc::new(build_engine(
        &providers,
        Box::new(SystemPower),
        Openers { config: Box::new(launch::open_config), settings: settings_opener(app), report: report_opener(app) },
        ranking,
        history.clone(),
        pins,
    ));
    let runner: std::sync::Weak<dyn ItemRunner> = Arc::<Engine>::downgrade(&engine);
    providers.workspaces.set_runner(runner);
    let (win_key_tx, win_key_rx) = mpsc::channel();
    app.manage(AppState {
        engine,
        history,
        providers: providers.clone(),
        updates,
        config: Mutex::new(loaded.config.clone()),
        mirror: mirror::ConfigMirror::new(&loaded.config),
        detected: Mutex::new(WslState::Unknown),
        hotkey: Mutex::new(None),
        bar_hotkey: Mutex::new(None),
        watcher: Mutex::new(None),
        config_error: Mutex::new(None),
        win_key: WinKey::new(win_key_tx),
    });
    // Once: reads reminders.json, rings what was missed while Flick was not
    // running, then each one when it falls due. `AppState` keeps it alive.
    providers.reminders.start();
    start_countdown(app, providers.reminders.clone());

    start_index_threads(app, providers);
    updates::start_scheduler(app);

    window::install_handlers(app);
    // The bar starts hidden: the WebView's memory is given back after a while.
    webview_memory::start(app);

    let keys = Arc::new(DirectKeys::new(Arc::new(PluginKeys::new(app.clone(), on_direct_press))));
    app.manage(keys.clone());
    let hotkey_error = apply_hotkey(app, &loaded.config.hotkey, true);
    // After the bar hotkey, against the one that registered: it always wins.
    keys.apply(&registered_bar(app, &loaded.config.hotkey), &loaded.config.direct_hotkeys);

    // Programs started from Flick see environment variables changed in
    // Windows while it runs.
    env_refresh::start();

    // The Win key: its worker starts the hook when the setting is on.
    {
        let state = app.state::<AppState>();
        let look = current_appearance(&state);
        window::set_glass(app, look.glass);
        window::set_acrylic(app, look.acrylic);
        state.win_key.flags.set_bar_ready(app.get_webview_window(window::LABEL).is_some());
        let worker = app.clone();
        std::thread::Builder::new()
            .name("flick-winkey-control".into())
            .spawn(move || win_key_worker(worker, win_key_rx))
            .map(drop)
            .unwrap_or_else(|e| {
                eprintln!("could not start the Win key worker: {e}");
                state.win_key.no_worker();
            });
        if loaded.config.win_key {
            state.win_key.want(true);
        }
    }
    if first_run {
        // Armed before the show: the empty query that `bar:shown` triggers must find it ready.
        let state = app.state::<AppState>();
        state.providers.welcome.arm(hotkey_error.is_none().then_some(loaded.config.hotkey.as_str()));
        window::show(app);
    }

    let _ = tray::build(app, hotkey_error.as_deref(), |app| {
        let app = app.clone();
        // Off the main thread: all of these can block. Config first, so a
        // slow PowerShell or file scan never delays it.
        std::thread::spawn(move || {
            // No lock held while `wsl.exe` runs. The reload pushes the new
            // distro even when the config has an error, and reads the pick
            // folders once either way.
            let detection = wsl_detect::detect();
            reload_config_after_detection(&app, detection);
            let state = app.state::<AppState>();
            let p = &state.providers;
            p.apps.refresh_now();
            p.games.refresh();
            p.bookmarks.refresh_now();
            p.files.refresh();
        });
    });

    start_login(app, first_run);

    if loaded.paused {
        read_config_later(app, path.clone());
    }
    let watch_handle = app.clone();
    if let Ok(w) = config::watch(path, move || reload_config(&watch_handle)) {
        *app.state::<AppState>().watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
    }

    emit_config_error(app, join_errors(loaded.error, hotkey_error));
    report::event(report::Kind::Start, &format!("Flick {} started", app.package_info().version));
}

/// The config could not be used at start. When that was only because another
/// program held the file, it is loaded as soon as it can be read; a mistake in
/// it is waited out by the watcher.
fn read_config_later(app: &AppHandle, path: std::path::PathBuf) {
    let app = app.clone();
    std::thread::spawn(move || {
        for wait in [1, 2, 5, 10].into_iter().chain(std::iter::repeat(30)) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if config::parse(&text).is_ok() {
                    reload_config(&app);
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(wait));
        }
    });
}

/// Start at login, in the background (Task Scheduler and the registry block):
/// the first run, or the first start after a manual upgrade removed it (the
/// uninstaller's restore marker), turns it on; any other start moves an old
/// install (Run value, or a task for another exe) over; then the tray's check
/// mark follows the real state. Debug builds, and copies that were never
/// installed, only read: they would register their own exe. Their first run
/// leaves the marker, for the Flick that is installed later.
fn start_login(app: &AppHandle, first_run: bool) {
    let app = app.clone();
    std::thread::spawn(move || {
        let s = &login_task::WindowsLoginStart;
        let marker = login_task::restore_marker(&config::config_path());
        let exe = std::env::current_exe();
        let installed = !cfg!(debug_assertions) && exe.as_ref().is_ok_and(|exe| login_task::LoginStart::installed(s, exe));
        if first_run && !installed {
            // The first run of an installed Flick is still to come.
            let _ = std::fs::write(&marker, b"");
        }
        let on = match exe {
            Ok(exe) if installed => {
                let restore = marker.exists();
                let on = login_task::at_start(s, first_run || restore, &exe);
                if restore {
                    let _ = std::fs::remove_file(&marker);
                }
                on
            }
            _ => login_task::is_enabled(s),
        };
        tray::set_login_checked(&app, on);
    });
}

/// The threads that build and refresh the indexes, each doing its disk work
/// with no lock held that a query needs (build, then swap):
/// - apps: now, then when the Start-menu folders change (watcher), and in the
///   background when the bar opens and the Store list is a minute old; games:
///   now, then every 10 minutes;
/// - bookmarks: now (then whenever the bar shows and they are 5 minutes old);
/// - shortcuts: the config's definitions now, pick folders every 5 minutes;
/// - files: the folder watcher, a scan now, then every 30 minutes a rescan only if
///   the watcher lost track of something (or could not start).
fn start_index_threads(app: &AppHandle, p: Providers) {
    load_answer_stores(app, &p);

    let (apps, games) = (p.apps, p.games);
    std::thread::spawn(move || {
        // The Start-menu watcher first, so a shortcut added during the first
        // scan is not missed; it refreshes the apps once changes are quiet.
        // The thread keeps it alive. Without one, the apps are refreshed
        // when the bar opens (`refresh_on_show`).
        let on_change = apps.clone();
        let on_lost = apps.clone();
        // Set before the watcher exists, so an early error is not overwritten.
        apps.set_watching(true);
        let _watcher = providers::apps_watch::watch(
            &providers::apps::start_menu_roots(),
            providers::apps_watch::QUIET,
            move || on_change.refresh(),
            move || on_lost.set_watching(false),
        )
        .ok();
        if _watcher.is_none() {
            apps.set_watching(false);
        }
        apps.refresh();
        loop {
            games.refresh();
            std::thread::sleep(GAMES_REFRESH_INTERVAL);
        }
    });

    // Its own thread (Firefox's database can be slow to copy), marked as
    // running so a show meanwhile does not start a second read.
    p.bookmarks.refresh_if_stale();

    let handle = app.clone();
    let shortcuts = p.shortcuts;
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        let staged = {
            // Right away, with no detection yet. Staged under the config lock,
            // so this never replaces the definitions of a reload that ran
            // first with older ones; the pick folders are read after it.
            let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            let detected = state.detected.lock().unwrap_or_else(|e| e.into_inner()).clone();
            push_distro(&state.providers, &config, &detected)
        };
        state.providers.shortcuts.apply(staged);
        // `wsl.exe` can take seconds: run it with no lock held.
        apply_detection(&state, wsl_detect::detect());
        loop {
            std::thread::sleep(SHORTCUTS_REFRESH_INTERVAL);
            // A timed-out (or never successful) detection is retried here,
            // again with no lock held.
            let unknown = *state.detected.lock().unwrap_or_else(|e| e.into_inner()) == WslState::Unknown;
            if unknown {
                apply_detection(&state, wsl_detect::detect());
            }
            shortcuts.refresh();
        }
    });

    let files = p.files;
    std::thread::spawn(move || {
        // A reload's `set_roots` runs either before (and the watcher starts
        // on its roots) or after (and its `rewatch` waits for the watcher,
        // then moves it). Without a watcher the periodic rescan (then always
        // due) picks changes up.
        let _ = files.watch();
        // The first scan always runs. After it, the 30-minute tick scans
        // only when the watcher lost track of something or there is none.
        files.refresh();
        loop {
            std::thread::sleep(FILES_REFRESH_INTERVAL);
            files.refresh_if_due();
        }
    });
}

/// Reads `rates.json` and `weather.json`, then gives the weather store the home
/// city of the current config. The weather steps run under the config lock,
/// so a reload never sets the home city between them; the rates, which a
/// reload never touches, are read before it, so a reload waits for one file
/// at most.
fn load_answer_stores(app: &AppHandle, p: &Providers) {
    let (rates, weather) = (p.rates.clone(), p.weather.clone());
    let handle = app.clone();
    std::thread::spawn(move || {
        rates.load();
        let state = handle.state::<AppState>();
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        weather.load();
        weather.set_home(config.weather_city.trim());
    });
}

/// Registers `accelerator`, records the result and tells the tray and the user
/// when it did not work (`announce` false: not for a Settings attempt that was refused).
/// Returns the user-facing error text on failure.
pub(crate) fn apply_hotkey(app: &AppHandle, accelerator: &str, announce: bool) -> Option<String> {
    let result = hotkey::apply(app, accelerator);
    let state = app.state::<AppState>();
    *state.hotkey.lock().unwrap_or_else(|e| e.into_inner()) = result.is_ok().then(|| accelerator.to_string());
    if result.is_ok() {
        *state.bar_hotkey.lock().unwrap_or_else(|e| e.into_inner()) = Some(accelerator.to_string());
    }
    let error = result.err();
    if reports_hotkey(announce, error.as_deref()) {
        tray::set_error(app, error.as_deref());
        announce_hotkey_error(app, accelerator, error.as_deref());
    }
    error
}

/// Whether a hotkey result goes to the tray and the notification. A refused
/// attempt from the Settings window (`announce` false) does not: the window
/// shows the error itself and the old hotkey is back in use.
fn reports_hotkey(announce: bool, error: Option<&str>) -> bool {
    announce || error.is_none()
}

/// Says in a notification that the bar hotkey does not work, once per distinct
/// error. Shown on its own thread (the toast can take a moment), and a failure
/// to show it changes nothing.
fn announce_hotkey_error(app: &AppHandle, accelerator: &str, error: Option<&str>) {
    let Some(notice) = app.try_state::<hotkey_notice::HotkeyNotice>() else { return };
    let Some((title, body)) = notice.update(accelerator, error) else { return };
    let Some(notifier) = app.try_state::<Arc<dyn Notifier>>() else { return };
    let notifier = notifier.inner().clone();
    std::thread::spawn(move || {
        let _ = notifier.show(&title, &body);
    });
}

/// The bar hotkey registered now, or `configured` when none has registered
/// yet (that combo is then kept from the direct keys too).
fn registered_bar(app: &AppHandle, configured: &str) -> String {
    let state = app.state::<AppState>();
    let registered = state.bar_hotkey.lock().unwrap_or_else(|e| e.into_inner()).clone();
    registered.unwrap_or_else(|| configured.to_string())
}

/// A direct hotkey was pressed. This may run on the main thread: only the
/// repeat gate and the lookup happen here; the item opens on its own thread.
fn on_direct_press(app: &AppHandle, keys: &str) {
    static GATE: LazyLock<PressGate> = LazyLock::new(|| PressGate::new(REPEAT_GATE));
    if !GATE.allow(keys, Instant::now()) {
        return;
    }
    let Some(item) = app.try_state::<Arc<DirectKeys>>().and_then(|k| k.item_for(keys)) else {
        return;
    };
    let app = app.clone();
    std::thread::spawn(move || direct_keys::press(&AppPress { app }, &item));
}

/// What a direct hotkey acts on in the running app.
struct AppPress {
    app: AppHandle,
}

impl PressTarget for AppPress {
    fn item(&self, provider: &str, id: &str) -> Option<ResultItem> {
        self.app.state::<AppState>().engine.item(provider, id)
    }

    fn ready(&self, provider: &str) -> bool {
        self.app.state::<AppState>().engine.ready(provider)
    }

    fn open(&self, provider: &str, id: &str) -> Result<Outcome, String> {
        self.app.state::<AppState>().engine.open_item(provider, id)
    }

    fn show_armed(&self, item: ResultItem) {
        window::show_armed(&self.app, &item);
    }

    fn show_filled(&self, text: &str) {
        window::reopen(&self.app, text, "");
    }

    fn show_step(&self, prompt: &str, scope: &str) {
        window::show_step(&self.app, prompt, scope);
    }

    fn follow_up(&self, then: Then) {
        if let Some(follow) = self.app.try_state::<Arc<dyn AfterHide>>() {
            follow.run(then, window::shows());
        }
    }

    fn failed(&self, message: &str) {
        if let Some(notifier) = self.app.try_state::<Arc<dyn Notifier>>() {
            let _ = notifier.show(TITLE, message);
        }
    }
}

/// Flick is quitting, by Quit (`RunEvent::Exit`) or by the updater, which
/// starts the installer and ends the process without that event (it runs this
/// as its `on_before_exit`). Safe to run more than once.
pub(crate) fn on_exit(app: &AppHandle) {
    report::event_now(report::Kind::Stop, "Flick quit");
    live::quitting();
    let state = app.try_state::<AppState>();
    quit_cleanup(state.as_ref().map(|s| s.providers.reminders.as_ref()));
    // Ends the helper, and with it the hook. Stopping waits for the helper
    // process to go: it ends at once, and a stuck one is ended after 0.5 s.
    // The worker is told too, so it doesn't start a new helper before the end.
    if let Some(state) = state {
        state.win_key.want(false);
        let hook = state.win_key.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(hook) = hook {
            hook.stop();
        }
    }
}

/// The updater ran [`on_exit`] but the installer didn't start, so Flick runs
/// on: the Win key is asked for again as the setting says. Takes the config
/// lock, so never on the main thread (the updater installs on its own thread).
pub(crate) fn resume_after_failed_install(app: &AppHandle) {
    let state = app.state::<AppState>();
    let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
    // Under the config lock, like a reload, so the switches stay in order.
    state.win_key.want(config.win_key);
}

/// A reminder change whose save failed is written now (or it would ring again
/// as missed at the next start), and a notification balloon still showing
/// takes its icon out of the notification area. A second run finds nothing
/// left to do.
fn quit_cleanup(reminders: Option<&Reminders>) {
    if let Some(reminders) = reminders {
        reminders.flush();
    }
    notifications::remove_balloons();
}

/// Reload with last-good fallback; push a successfully loaded config into the
/// providers (rescanning files in the background when their folders changed);
/// re-apply the hotkey if it changed (or the last attempt failed); emit
/// `config:error`. The pick folders are read after the config lock is
/// released. Never call on the main thread.
pub(crate) fn reload_config(app: &AppHandle) {
    reload_with(app, None);
}

/// [`reload_config`] after a fresh WSL `detection` (tray Reload): the
/// detection is stored under the config lock and its distro pushed even when
/// the config has an error, with one read of the pick folders either way.
fn reload_config_after_detection(app: &AppHandle, detection: wsl_detect::Detection) {
    reload_with(app, Some(detection));
}

fn reload_with(app: &AppHandle, detection: Option<wsl_detect::Detection>) {
    let state = app.state::<AppState>();
    // Before the shortcuts are staged below: a Claude app installed (or
    // removed) since the last look changes what the built-in `claude` opens.
    // Also decides whether folder rows offer "Open in Claude".
    state.providers.shortcuts.set_claude_app(launch::set_claude_app());
    let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
    let redetected = detection.is_some();
    if let Some(detection) = detection {
        record_detection(&state, detection);
    }
    let loaded = config::load(&config::config_path(), Some(&config));
    let detected = state.detected.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // On error `loaded.config` is the last good one, already pushed (only
    // its distro may be new).
    let (roots_changed, staged) = push_reload(&state.providers, &config, &loaded, &detected, redetected);
    if roots_changed {
        // Off this thread and outside the lock: registering folders touches
        // the disk. `rewatch` always ends on the latest roots, whatever order
        // two reloads' threads run in.
        let files = state.providers.files.clone();
        std::thread::spawn(move || {
            files.rewatch();
            files.refresh();
        });
    }
    // Under the config lock, so concurrent reloads apply the switch in order.
    // At most one `remove_file`, and only when the switch changed.
    // A paused history waits for the shortcuts below: without them the bar
    // would forget the ones it names.
    let resume = loaded.error.is_none() && state.history.is_paused();
    if loaded.config.history != config.history && !resume {
        state.history.set_enabled(loaded.config.history);
    }
    let p = &state.providers;
    p.answers.set_config(&answers_config(&loaded.config, p.formats.as_ref()));
    // Touches weather.json: only when the home city changed.
    if loaded.config.weather_city.trim() != config.weather_city.trim() {
        p.weather.set_home(loaded.config.weather_city.trim());
    }
    let old = state.store_config(&mut config, loaded.config);
    if loaded.error.is_none() {
        state.updates.set_enabled(config.check_updates);
    }
    // Under the config lock, so the worker gets the switches in config order.
    // Its own thread starts or stops the hook (asking again also retries a
    // failed start at once) and emits `settings:changed` when that is done.
    state.win_key.want(config.win_key);
    let applied = state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // Under the config lock, so two reloads never apply hotkeys interleaved.
    let keys = app.state::<Arc<DirectKeys>>();
    let hotkey_error = reapply_hotkeys(
        &keys,
        &old,
        &config,
        hotkey_needs_apply(applied.as_deref(), &config.hotkey),
        |accelerator| apply_hotkey(app, accelerator, true),
        || registered_bar(app, &config.hotkey),
    );
    // Under the config lock, so concurrent reloads report in order.
    emit_config_error(app, join_errors(loaded.error, hotkey_error));
    // Disk I/O, with the config lock released. Staged under it, so the last
    // reload's shortcuts win even if an earlier one finishes reading later.
    drop(config);
    if let Some(staged) = staged {
        state.providers.shortcuts.apply(staged);
    }
    if resume {
        // Under the config lock again: by the switch now in force.
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        state.history.set_enabled(config.history);
        state.history.resume_later();
    }
    // After the direct keys and the shortcuts are in, so the Hotkeys status
    // read on this is fresh. It carries nothing, so its order needs no lock.
    let _ = app.emit_to(settings::WINDOW, "settings:changed", ());
    // Both pages repaint with the theme and animation level now in force.
    let appearance = current_appearance(&state);
    window::set_glass(app, appearance.glass);
    window::set_acrylic(app, appearance.acrylic);
    let _ = app.emit("appearance:changed", appearance);
}

/// The theme and animation level of the config in force.
/// Read from the main thread's copy: the `appearance` command and the setup
/// run on the main thread, which never locks the config.
fn current_appearance(state: &AppState) -> theme::Appearance {
    let look = state.mirror.appearance();
    let live = window::see_through(&look.theme);
    theme::with_effects(look, live)
}

/// What a page applies when it loads: the theme's colours and the animation
/// level. Changes arrive as `appearance:changed`.
#[tauri::command]
fn appearance(state: tauri::State<AppState>) -> theme::Appearance {
    current_appearance(&state)
}

/// `applied` is the configured hotkey that last registered successfully (`None`
/// after a failure). Re-apply when the config asks for something else, which
/// also retries a hotkey that failed before.
fn hotkey_needs_apply(applied: Option<&str>, wanted: &str) -> bool {
    applied != Some(wanted)
}

/// The direct hotkeys are applied again when the bar hotkey is (its combo
/// decides which of them may register) or when their definitions changed.
fn direct_keys_need_apply(old: &Config, new: &Config, bar_reapplied: bool) -> bool {
    bar_reapplied || old.direct_hotkeys != new.direct_hotkeys
}

/// The hotkeys after a config change, in the order that lets the bar win: the
/// direct keys let go first (the bar may move onto one of their combos), then
/// `apply_bar` registers the bar hotkey, then the direct keys register again
/// against `registered_bar`, the bar hotkey that is registered now. Returns the
/// bar hotkey's error. Never on the main thread.
fn reapply_hotkeys(
    keys: &DirectKeys,
    old: &Config,
    new: &Config,
    bar_needs_apply: bool,
    apply_bar: impl FnOnce(&str) -> Option<String>,
    registered_bar: impl FnOnce() -> String,
) -> Option<String> {
    if bar_needs_apply {
        return swap_bar_hotkey(keys, &new.hotkey, &new.direct_hotkeys, apply_bar, registered_bar);
    }
    if direct_keys_need_apply(old, new, false) {
        keys.release_all();
        keys.apply(&registered_bar(), &new.direct_hotkeys);
    }
    None
}

/// Moves the bar hotkey to `wanted` with the direct keys `defs` around it: they
/// let go first (the bar may move onto one of their combos), the bar registers,
/// then they register again against `registered_bar`, the bar hotkey that is
/// registered now (the old one when `wanted` failed). Used by a reload and by
/// the Settings window, so both let the bar win. Returns the bar hotkey's error.
/// Never on the main thread; callers hold the config lock.
pub(crate) fn swap_bar_hotkey(
    keys: &DirectKeys,
    wanted: &str,
    defs: &[config::DirectHotkeyDef],
    apply_bar: impl FnOnce(&str) -> Option<String>,
    registered_bar: impl FnOnce() -> String,
) -> Option<String> {
    keys.release_all();
    let error = apply_bar(wanted);
    keys.apply(&registered_bar(), defs);
    error
}

/// The Settings window's bar hotkey change, under the config lock (so a reload
/// never interleaves): the direct keys follow it as on a reload, and the reload
/// that follows finds the bar and the direct keys already in line.
pub(crate) fn change_bar_hotkey(app: &AppHandle, wanted: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
    let applied = state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let keys = app.state::<Arc<DirectKeys>>();
    settings::set_hotkey(&config::config_path(), applied.as_deref(), wanted, |h| {
        swap_bar_hotkey(&keys, h, &config.direct_hotkeys, |a| apply_hotkey(app, a, false), || registered_bar(app, &config.hotkey))
            .map_or(Ok(()), Err)
    })
}

/// Config error first, then hotkey error.
fn join_errors(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    }
}

/// Stores the error for later shows, then emits it now.
fn emit_config_error(app: &AppHandle, error: Option<String>) {
    if let Some(e) = &error {
        report::event(report::Kind::Error, &format!("config: {e}"));
    }
    *app.state::<AppState>().config_error.lock().unwrap_or_else(|e| e.into_inner()) = error.clone();
    let _ = app.emit_to(window::LABEL, "config:error", error);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use config::{ItemRef, ShortcutDef};
    use direct_keys::KeyRegistry;
    use launch::testing::RecordingLauncher;
    use provider::Outcome;
    use providers::apps::{AppEntry, AppKind};
    use providers::files::FileEntry;
    use providers::power::PowerAction;
    use controls::{Audio, Controls, MediaKey, RadioKind};
    use status::{Battery, CpuTimes, Disk, Memory, StatusSource};
    use winlist::{WinInfo, WindowOps};

    /// Windows that exist only in memory; nothing is ever closed or focused.
    struct FakeWins(Vec<WinInfo>);

    impl WindowOps for FakeWins {
        fn list(&self) -> Vec<WinInfo> {
            self.0.clone()
        }
        fn exists(&self, _hwnd: isize) -> bool {
            true
        }
        fn focus(&self, _hwnd: isize) -> Result<(), String> {
            Ok(())
        }
        fn close(&self, _hwnd: isize, _pid: u32) -> Result<(), String> {
            Ok(())
        }
        fn kill(&self, _pid: u32, _exe: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct FakeControls;

    impl Controls for FakeControls {
        fn audio(&self) -> Result<Audio, String> {
            Ok(Audio { volume: 40, muted: false })
        }
        fn set_volume(&self, _pct: u8) -> Result<(), String> {
            Ok(())
        }
        fn set_muted(&self, _on: bool) -> Result<(), String> {
            Ok(())
        }
        fn media(&self, _key: MediaKey) -> Result<(), String> {
            Ok(())
        }
        fn set_dark(&self, _dark: bool) -> Result<(), String> {
            Ok(())
        }
        fn set_radio(&self, _kind: RadioKind, _on: bool) -> Result<(), String> {
            Ok(())
        }
    }

    struct FakeStatus;

    impl StatusSource for FakeStatus {
        fn battery(&self) -> Option<Battery> {
            Some(Battery { percent: 82, charging: false, plugged_in: false, minutes_left: None })
        }
        fn memory(&self) -> Memory {
            Memory { used: 1, total: 2 }
        }
        fn disks(&self) -> Vec<Disk> {
            vec![]
        }
        fn cpu_times(&self) -> CpuTimes {
            CpuTimes { idle: 0, kernel: 0, user: 0 }
        }
        fn local_ips(&self) -> Vec<String> {
            vec![]
        }
    }

    struct RecordingRunner(Arc<Mutex<Vec<PowerAction>>>);

    impl PowerRunner for RecordingRunner {
        fn run(&self, a: PowerAction) -> Result<(), String> {
            self.0.lock().unwrap().push(a);
            Ok(())
        }
    }

    /// Every real provider, wired as in `run()`, with nothing that can start a
    /// process: a recording launcher, a recording power runner and a counting
    /// config opener. Keep `dir` alive for the whole test (it holds picks.json).
    struct Rig {
        /// Shared, so the workspace runner can hold it weakly, as in `setup`.
        engine: Arc<Engine>,
        providers: Providers,
        launcher: Arc<RecordingLauncher>,
        power: Arc<Mutex<Vec<PowerAction>>>,
        opened: Arc<AtomicUsize>,
        dir: tempfile::TempDir,
        ranking: Arc<Ranking>,
        history: Arc<History>,
        /// Signalled when a status sample has finished.
        status_ready: std::sync::mpsc::Receiver<()>,
        /// Signalled when a folder, Downloads or Recent read has finished.
        browse_ready: std::sync::mpsc::Receiver<()>,
        links: Arc<dirs::testing::FakeLinks>,
        /// Windows' clipboard history as `v` reads it.
        clip_history: Arc<cliphistory::testing::FakeHistory>,
        /// The clipboard text as `qr` reads it.
        clip_text: Arc<clipboard::FakeText>,
        /// Signalled when a clipboard history or clipboard read has finished.
        capture_ready: std::sync::mpsc::Receiver<()>,
        /// Every URL asked for (weather, rates, status, `tr`, `def`).
        fetch: Arc<net::FakeFetch>,
        /// Signalled when a device, Recycle Bin, drive or lookup read has finished.
        extras_ready: std::sync::mpsc::Receiver<()>,
        /// What a workspace run reported: `(name, message)`.
        reports: std::sync::mpsc::Receiver<(String, String)>,
        bt: Arc<devices::testing::FakeBt>,
    }

    fn rig(apps: Vec<AppEntry>, files: Vec<FileEntry>) -> Rig {
        rig_with(apps, files, vec![], Default::default())
    }

    fn rig_with(apps: Vec<AppEntry>, files: Vec<FileEntry>, wins: Vec<WinInfo>, fs: Arc<dirs::testing::FakeFs>) -> Rig {
        rig_apps(|l| AppsProvider::with_launcher(l, apps), files, wins, fs)
    }

    fn rig_apps(
        make_apps: impl FnOnce(Arc<RecordingLauncher>) -> Arc<AppsProvider>,
        files: Vec<FileEntry>,
        wins: Vec<WinInfo>,
        fs: Arc<dirs::testing::FakeFs>,
    ) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let ranking = Arc::new(Ranking::load(dir.path().join("picks.json")));
        let launcher = Arc::new(RecordingLauncher::default());
        let fetch = Arc::new(net::FakeFetch::offline());
        let rates = RatesStore::new(dir.path().join("rates.json"), fetch.clone(), Arc::new(|| {}));
        let weather = WeatherStore::new(dir.path().join("weather.json"), fetch.clone(), Arc::new(|| {}));
        let formats: Arc<dyn Formats> = Arc::new(answers::number::TestFormats { decimal: ',', group: '.' });
        let answers = AnswersProvider::new(
            formats.clone(),
            rates.clone(),
            weather.clone(),
            Arc::new(clipboard::FakeClipboard::default()),
            launcher.clone(),
            Box::new(|| Ok(())),
            Arc::new(|| "2026-11-17T18:00:00Z".parse().unwrap()),
        );
        let windows = winlist::WindowList::new(Arc::new(FakeWins(wins)));
        windows.refresh();
        let (tx, status_ready) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let status = Arc::new(StatusProvider::new(
            StatusStore::new(
                Arc::new(FakeStatus),
                fetch.clone(),
                Arc::new(move || {
                    let _ = tx.lock().unwrap().send(());
                }),
                Duration::ZERO,
            ),
            Arc::new(clipboard::FakeClipboard::default()),
        ));
        let system = Arc::new(SystemProvider::new(Arc::new(FakeControls), launcher.clone()));
        let (browse_tx, browse_ready) = std::sync::mpsc::channel();
        let browse_tx = Mutex::new(browse_tx);
        let links = Arc::new(dirs::testing::FakeLinks::default());
        let browse = Browse::over(
            launcher.clone(),
            Arc::new(move || {
                let _ = browse_tx.lock().unwrap().send(());
            }),
            fs.clone(),
            links.clone(),
            Some(PathBuf::from(r"C:\Users\someone")),
            Some(PathBuf::from(r"C:\Users\someone\Downloads")),
            Some(PathBuf::from(r"C:\Users\someone\Recent")),
            Arc::new(|| std::time::UNIX_EPOCH + Duration::from_secs(1_000_000)),
        );
        let apps = make_apps(launcher.clone());
        apps.set_windows(windows.clone());
        let clip_history = Arc::new(cliphistory::testing::FakeHistory::new());
        let clip_text = Arc::new(clipboard::FakeText::new(Some("hello")));
        let (capture_tx, capture_ready) = std::sync::mpsc::channel();
        let capture_tx = Mutex::new(capture_tx);
        let capture = Capture::over(
            clip_history.clone(),
            clip_text.clone(),
            Arc::new(clipboard::FakeClipboard::default()),
            launcher.clone(),
            Arc::new(|| std::time::UNIX_EPOCH + Duration::from_secs(1_000_000)),
            Arc::new(move || {
                let _ = capture_tx.lock().unwrap().send(());
            }),
            Arc::new(|| 7),
        );
        let bt = Arc::new(devices::testing::FakeBt::new(vec![devices::BtDevice {
            id: "bt-1".into(),
            name: "Headphones".into(),
            connected: false,
        }]));
        let wifi = Arc::new(devices::testing::FakeWifi::new(vec![]));
        let chores = Arc::new(chores::testing::FakeChores::default());
        let (extras_tx, extras_ready) = std::sync::mpsc::channel();
        let extras_tx = Mutex::new(extras_tx);
        let (report_tx, reports) = std::sync::mpsc::channel();
        let report_tx = Mutex::new(report_tx);
        let extras = Extras::over(
            launcher.clone(),
            Arc::new(move || {
                let _ = extras_tx.lock().unwrap().send(());
            }),
            Box::new(|| Ok(())),
            // The reminder thread is never started here: nothing fires.
            Arc::new(|_: &str| {}),
            Arc::new(move |name: &str, message: &str| {
                let _ = report_tx.lock().unwrap().send((name.to_string(), message.to_string()));
            }),
            ExtraSources {
                games: Arc::new(FakeGameSource(vec![hades()])),
                bookmarks: Arc::new(FakeBookmarks(vec![bookmarks::Bookmark {
                    title: "Example Domain".into(),
                    url: "https://www.example.com/".into(),
                }])),
                clipboard: Arc::new(clipboard::FakeClipboard::default()),
                fetch: fetch.clone(),
                bt: bt.clone(),
                wifi,
                chores,
                reminders: dir.path().join("reminders.json"),
                now: Arc::new(|| std::time::SystemTime::from("2026-11-17T14:27:00Z".parse::<jiff::Timestamp>().unwrap())),
                tz: zone::LocalZone::new(jiff::tz::TimeZone::UTC),
            },
        );
        // The fakes answer at once: read them here, as the background threads would.
        extras.games.refresh();
        extras.bookmarks.refresh();
        let providers = Providers {
            refresher: refresh_windows_and_audio(windows.clone(), system.clone(), Arc::new(|| {})),
            windows,
            system,
            status,
            answers,
            weather,
            rates,
            formats,
            apps,
            files: FilesProvider::with_entries(launcher.clone(), files),
            path: browse.path,
            downloads: browse.downloads,
            recent: browse.recent,
            clips: capture.clips,
            qr: capture.qr,
            make: capture.make,
            texttools: capture.texttools,
            snippets: capture.snippets,
            emoji: capture.emoji,
            nowplaying: Arc::new(providers::nowplaying::NowPlayingProvider::new(
                Arc::new(media_session::testing::FakeSessions::default()),
                Arc::new(|_| Ok(())),
                Arc::new(|| {}),
            )),
            shortcuts: ShortcutsProvider::new(launcher.clone(), "Debian"),
            claude: providers::claude::ClaudeProvider::new(launcher.clone()),
            wsl: WslProvider::new(launcher.clone(), "Debian"),
            welcome: WelcomeProvider::new(Box::new(|| 0), Box::new(|| Ok(()))),
            update: UpdateProvider::new(Arc::new(Updates::new(
                Arc::new(updates::tests::FakeSource::default()),
                Arc::new(|| {}),
            ))),
            games: extras.games,
            bookmarks: extras.bookmarks,
            workspaces: extras.workspaces,
            reminders: extras.reminders,
            timers: extras.timers,
            words: extras.words,
            devices: extras.devices,
            chores: extras.chores,
        };
        let power = Arc::new(Mutex::new(Vec::new()));
        let opened = Arc::new(AtomicUsize::new(0));
        let counter = opened.clone();
        let history = Arc::new(History::load(dir.path().join("history.json"), true));
        let engine = Arc::new(build_engine(
            &providers,
            Box::new(RecordingRunner(power.clone())),
            Openers {
                config: Box::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }),
                settings: Box::new(|| Ok(())),
                report: Arc::new(|| Ok(())),
            },
            ranking.clone(),
            history.clone(),
            Arc::new(Pins::load(dir.path().join("pins.json"))),
        ));
        let runner: std::sync::Weak<dyn ItemRunner> = Arc::<Engine>::downgrade(&engine);
        providers.workspaces.set_runner(runner);
        Rig {
            engine,
            providers,
            launcher,
            power,
            opened,
            dir,
            ranking,
            history,
            status_ready,
            browse_ready,
            links,
            clip_history,
            clip_text,
            capture_ready,
            fetch,
            extras_ready,
            reports,
            bt,
        }
    }

    /// Games a scan would find; nothing is read from disk.
    struct FakeGameSource(Vec<games::Game>);

    impl GameSource for FakeGameSource {
        fn scan(&self) -> Vec<games::Game> {
            self.0.clone()
        }
    }

    /// Bookmarks as if read from Firefox; nothing is read from disk.
    struct FakeBookmarks(Vec<bookmarks::Bookmark>);

    impl BookmarkSource for FakeBookmarks {
        fn read(&self) -> Result<Vec<bookmarks::Bookmark>, String> {
            Ok(self.0.clone())
        }
    }

    fn hades() -> games::Game {
        games::Game {
            id: "steam:1145360".into(),
            name: "Hades".into(),
            store: games::Store::Steam,
            start: games::Start::Uri("steam://rungameid/1145360".into()),
            folder: Some(PathBuf::from(r"D:\SteamLibrary\steamapps\common\Hades")),
            icon: "builtin:game".into(),
        }
    }

    fn app(name: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            target: format!(r"C:\definitely\missing\{name}.lnk"),
            kind: AppKind::Shortcut,
            aliases: Vec::new(),
        }
    }

    fn file(path: &str) -> FileEntry {
        FileEntry::new(PathBuf::from(path), false)
    }

    fn shortcut(name: &str, run: &str) -> ShortcutDef {
        ShortcutDef {
            name: name.into(),
            aliases: vec![],
            about: String::new(),
            run: Some(run.into()),
            wsl: None,
            open: None,
            terminal: None,
            admin: false,
            pick: None,
            choices: vec![],
            icon: None,
        }
    }

    fn titles(items: &[provider::ResultItem]) -> Vec<String> {
        items.iter().map(|i| i.title.clone()).collect()
    }

    #[test]
    fn answers_sit_above_an_app_with_the_same_text() {
        let r = rig(vec![app("12*7")], vec![]);
        let res = r.engine.query("12*7", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("answers", "= 84"));
        assert_eq!((res[1].provider, res[1].title.as_str()), ("apps", "12*7"));
        // A bare keyword ranks like a name.
        let r = rig(vec![app("Time")], vec![]);
        assert_eq!(r.engine.query("time", None)[0].provider, "apps");
        assert!(r.launcher.calls().is_empty());
    }

    /// Windows formats as a region may report them.
    struct Region(Option<&'static str>, bool);

    impl Formats for Region {
        fn number(&self, x: f64) -> String {
            x.to_string()
        }
        fn group(&self) -> char {
            ','
        }
        fn date(&self, d: jiff::civil::Date, _long: bool) -> String {
            d.to_string()
        }
        fn time_seconds(&self, t: jiff::civil::Time) -> String {
            t.to_string()
        }
        fn fahrenheit(&self) -> bool {
            self.1
        }
        fn currency(&self) -> Option<String> {
            self.0.map(String::from)
        }
    }

    #[test]
    fn answers_config_fills_defaults_from_the_region() {
        let c = answers_config(&Config::default(), &Region(Some("USD"), true));
        assert_eq!(
            c,
            AnswersConfig {
                online: true,
                weather_city: String::new(),
                currency: "USD".into(),
                fahrenheit: true,
                search_engine: "https://duckduckgo.com/?q={arg}".into(),
            }
        );
        // Not an ECB currency, or none: EUR.
        assert_eq!(answers_config(&Config::default(), &Region(Some("XAF"), false)).currency, "EUR");
        assert_eq!(answers_config(&Config::default(), &Region(Some("BGN"), false)).currency, "EUR");
        assert_eq!(answers_config(&Config::default(), &Region(None, false)).currency, "EUR");
        let set = Config {
            online: false,
            weather_city: " London ".into(),
            currency: "gbp".into(),
            temperature_unit: "c".into(),
            search_engine: "https://www.google.com/search?q={arg}".into(),
            ..Config::default()
        };
        let c = answers_config(&set, &Region(Some("USD"), true));
        assert!(!c.online && !c.fahrenheit);
        assert_eq!((c.weather_city.as_str(), c.currency.as_str()), ("London", "GBP"));
        assert_eq!(c.search_engine, "https://www.google.com/search?q={arg}");
        let f = Config { temperature_unit: "f".into(), ..Config::default() };
        assert!(answers_config(&f, &Region(None, false)).fahrenheit);
    }

    #[test]
    fn engine_with_all_real_providers_answers_bluetooth() {
        let r = rig(vec![], vec![]);
        let results = r.engine.query("bluetooth", None);
        assert_eq!(results[0].provider, "settings");
        assert!(r.power.lock().unwrap().is_empty());
    }

    fn chrome_window() -> WinInfo {
        WinInfo {
            hwnd: 1,
            pid: 20,
            title: "Docs".into(),
            exe: r"C:\Apps\Chrome\chrome.exe".into(),
            app: "Google Chrome".into(),
            elevated: false,
        }
    }

    #[test]
    fn an_open_window_ranks_above_its_app_even_when_learned() {
        let r = rig_with(vec![app("Google Chrome")], vec![], vec![chrome_window()], Default::default());
        let id = r.engine.query("chrome", None).iter().find(|i| i.provider == "apps").unwrap().id.clone();
        for _ in 0..30 {
            r.ranking.record("apps", &id);
        }
        assert_eq!(r.engine.query("chrome", None)[0].provider, "windows");
    }

    /// Waits for a background folder read to finish, then asks again.
    fn query_ready(r: &Rig, text: &str) -> Vec<provider::ResultItem> {
        let first = r.engine.query(text, None);
        if first.iter().any(|i| i.title == "Reading\u{2026}") {
            r.browse_ready.recv_timeout(Duration::from_secs(5)).expect("the folder read finishes");
            return r.engine.query(text, None);
        }
        first
    }

    #[test]
    fn typing_a_path_shows_only_path_rows() {
        let fs = Arc::new(dirs::testing::FakeFs::default());
        fs.add_dir(r"C:\", vec![dirs::testing::folder("Games")]);
        let r = rig_with(vec![], vec![file(r"C:\d\Games.txt")], vec![], fs);
        let first = r.engine.query("C:\\", None);
        assert!(!first.is_empty() && first.iter().all(|i| i.provider == "path"), "{:?}", titles(&first));
        assert_eq!(first[0].title, "Reading\u{2026}");
        let ready = query_ready(&r, "C:\\");
        assert!(ready.iter().all(|i| i.provider == "path"), "{:?}", titles(&ready));
        assert!(titles(&ready).contains(&"Games".to_string()), "{:?}", titles(&ready));
    }

    #[test]
    fn dl_and_recent_are_words() {
        let fs = Arc::new(dirs::testing::FakeFs::default());
        fs.add_dir(r"C:\Users\someone\Downloads", vec![dirs::testing::file("setup.zip", 2048)]);
        fs.add_dir(r"C:\Users\someone\Recent", vec![dirs::testing::file("notes.txt.lnk", 1)]);
        fs.set_kind(r"C:\Users\someone\Documents\notes.txt", Some(false));
        let r = rig_with(vec![], vec![], vec![], fs);
        let lnk = PathBuf::from(r"C:\Users\someone\Recent\notes.txt.lnk");
        r.links.add(&lnk, r"C:\Users\someone\Documents\notes.txt");
        let dl = query_ready(&r, "dl");
        assert!(dl.iter().any(|i| i.provider == "downloads" && i.title == "setup.zip"), "{:?}", titles(&dl));
        assert!(!r.engine.query("dlls", None).iter().any(|i| i.provider == "downloads"));
        let recent = query_ready(&r, "recent");
        assert!(!recent.is_empty() && recent.iter().any(|i| i.provider == "recent"), "{:?}", titles(&recent));
        let empty = r.engine.query("", None);
        assert!(!empty.iter().any(|i| matches!(i.provider, "path" | "downloads" | "recent")));
    }

    #[test]
    fn path_and_list_rows_are_never_recorded() {
        let fs = Arc::new(dirs::testing::FakeFs::default());
        fs.add_dir(r"C:\", vec![dirs::testing::folder("Games")]);
        fs.add_dir(r"C:\Users\someone\Downloads", vec![dirs::testing::file("setup.zip", 2048)]);
        let r = rig_with(vec![], vec![], vec![], fs);
        let path_row = query_ready(&r, "C:\\").into_iter().find(|i| i.title == "Games").unwrap();
        assert_eq!(r.engine.activate("path", &path_row.id, provider::Modifier::None, "C:\\", None), Ok(Outcome::Hide));
        let dl_row = query_ready(&r, "dl").into_iter().find(|i| i.provider == "downloads").unwrap();
        assert_eq!(r.engine.activate("downloads", &dl_row.id, provider::Modifier::None, "dl", None), Ok(Outcome::Hide));
        assert!(!r.dir.path().join("picks.json").exists());
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert_eq!(r.launcher.calls().len(), 2);
    }

    #[test]
    fn a_running_app_offers_close() {
        let r = rig_apps(
            |l| {
                AppsProvider::with_programs(
                    l,
                    vec![app("Google Chrome")],
                    vec![(r"C:\definitely\missing\Google Chrome.lnk", r"C:\Apps\Chrome\chrome.exe")],
                    vec![],
                )
            },
            vec![],
            vec![chrome_window()],
            Default::default(),
        );
        let row = r.engine.query("google chrome", None).into_iter().find(|i| i.provider == "apps").unwrap();
        assert!(row.actions.contains(&provider::Action::Close), "{:?}", row.actions);
        assert_eq!(r.engine.act("apps", &row.id, provider::Action::Close), Ok(Outcome::Hide));
    }

    fn chrome_tab(hwnd: isize, title: &str) -> WinInfo {
        WinInfo { hwnd, title: title.into(), ..chrome_window() }
    }

    #[test]
    fn an_unrelated_window_title_does_not_beat_an_exact_app() {
        let r = rig_with(vec![app("Word")], vec![], vec![chrome_tab(1, "Wordle - Google Chrome")], Default::default());
        let res = r.engine.query("word", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("apps", "Word"));
    }

    #[test]
    fn many_windows_of_one_app_do_not_fill_the_list() {
        let apps = ["Gimp", "Git Bash", "Godot", "Gedit", "Gnome Boxes"].map(app).to_vec();
        let wins = (1..=8).map(|n| chrome_tab(n, &format!("Tab {n}"))).collect();
        let r = rig_with(apps, vec![], wins, Default::default());
        let res = r.engine.query("g", None);
        // The first page of eight, what the bar shows.
        let windows = res[..8].iter().filter(|i| i.provider == "windows").count();
        assert!(windows <= 3, "{windows} window rows");
        assert_eq!(res[..8].iter().filter(|i| i.provider == "apps").count(), 5);
    }

    #[test]
    fn status_answers_sit_on_top() {
        let r = rig(vec![app("Battery")], vec![]);
        assert_eq!(r.engine.query("battery", None)[0].title, "Checking\u{2026}");
        r.status_ready.recv_timeout(Duration::from_secs(2)).expect("sample finished");
        let res = r.engine.query("battery", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("status", "82%"));
    }

    #[test]
    fn help_lists_the_new_commands() {
        let r = rig(vec![], vec![]);
        let help = titles(&r.engine.query("help", None));
        for needle in ["close chrome", "vol 30", "battery"] {
            assert!(help.iter().any(|t| t.contains(needle)), "{needle}: {help:?}");
        }
    }

    #[test]
    fn windows_rows_are_never_recorded() {
        let r = rig_with(vec![], vec![], vec![chrome_window()], Default::default());
        let res = r.engine.query("docs", None);
        let row = res.iter().find(|i| i.provider == "windows").unwrap();
        assert_eq!(r.engine.activate("windows", &row.id, provider::Modifier::None, "docs", None), Ok(Outcome::Hide));
        assert_eq!(r.ranking.boost("windows", &row.id), 0);
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
    }

    #[test]
    fn system_toggles_are_never_recorded() {
        let r = rig(vec![], vec![]);
        for (text, id) in [("wifi off", "radio:wifi:off"), ("dark mode", "theme:dark"), ("mute", "mute")] {
            let res = r.engine.query(text, None);
            assert!(res.iter().any(|i| i.id == id), "{id}");
            assert_eq!(r.engine.activate("system", id, provider::Modifier::None, text, None), Ok(Outcome::Hide));
            assert_eq!(r.ranking.boost("system", id), 0);
        }
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
    }

    #[test]
    fn sleep_ranks_the_power_action_first() {
        let r = rig(vec![], vec![]);
        let res = r.engine.query("sleep", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("power", "Sleep"));
        assert!(r.power.lock().unwrap().is_empty());
    }

    #[test]
    fn help_lists_all_providers_in_order() {
        let r = rig(vec![], vec![]);
        let help = r.engine.query("help", None);
        assert!(help.iter().all(|i| i.provider == engine::HELP));
        assert_eq!(
            titles(&help),
            [
                "12*7",
                "5 km in miles",
                "20 usd in eur",
                "time tokyo",
                "in 45 days",
                "weather london",
                "blender",
                "close chrome / quit all",
                "report.pdf",
                r"C:\ / ~\Documents\",
                "dl",
                "recent",
                "v / v invoice",
                "qr / qr some text",
                "password / password 32",
                "uuid / lorem / hash",
                "json / json min / upper / lower / title",
                "snake / camel / kebab / trim / count",
                "b64 / b64 decode / url / url decode",
                "snip",
                "color",
                "your shortcuts",
                "your snippets",
                ":herz / :heart / :pfeil / emoji thumbs",
                "> htop -d 10",
                "bluetooth",
                "mute / vol 30 / next song / dark mode / wifi off",
                "music / playing",
                "connect headphones",
                "disconnect headphones",
                "wifi <name>",
                "battery / cpu / ram / disk / ip",
                "empty bin",
                "eject / eject E:",
                "flush dns",
                "restart explorer",
                "timer 5m",
                "remind 20m pizza / remind 18:30 call mum",
                "timers",
                "pomodoro / pomodoro 50/10 / pomodoro stop",
                "tr guten Morgen",
                "def serendipity",
                "lock / sleep / restart / shut down / sign out",
                "flick config",
                "settings",
                "report",
                "clear history",
                "help",
                "Esc",
                "Ctrl+P",
                "Up",
                "Tab",
                "Right / Left",
            ]
        );
        let flick = &help[43];
        assert_eq!(flick.subtitle, "open the config file to change the hotkey, file folders and shortcuts");
        assert_eq!(flick.id, "flick config");
    }

    #[test]
    fn help_word_ignores_case() {
        let r = rig(vec![], vec![]);
        assert_eq!(r.engine.query("Help", None).len(), 53);
        let filtered = r.engine.query("HELP fi", None);
        assert!(!filtered.is_empty());
        assert!(filtered.iter().all(|i| i.provider == engine::HELP));
        assert!(titles(&filtered).contains(&"report.pdf".to_string()), "{:?}", titles(&filtered));
    }

    #[test]
    fn greater_than_routes_to_wsl_only() {
        let r = rig(vec![app("Htop")], vec![file(r"C:\d\htop notes.txt")]);
        let res = r.engine.query("> htop -d 10", None);
        assert_eq!(res.len(), 1);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("wsl", "> htop -d 10"));
        assert_eq!(res[0].subtitle, "run in Debian");
        // Without `>` the WSL provider is never asked.
        let plain = r.engine.query("htop", None);
        assert!(!plain.is_empty());
        assert!(plain.iter().all(|i| i.provider != "wsl"));
        // Typed commands are never learned.
        assert_eq!(r.engine.activate("wsl", "htop -d 10", provider::Modifier::None, "", None), Ok(Outcome::Hide));
        assert_eq!(
            r.launcher.calls(),
            ["run_command Wsl(Debian) env=[] keep=true elevated=false cwd=-: htop -d 10"]
        );
        assert!(!r.dir.path().join("picks.json").exists());
    }

    #[test]
    fn shortcut_beats_app_with_same_name() {
        let r = rig(vec![app("hello")], vec![]);
        r.providers.shortcuts.set(vec![shortcut("hello", "notepad")], "Debian", "");
        let res = r.engine.query("hello", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("shortcuts", "hello"));
        assert_eq!((res[1].provider, res[1].title.as_str()), ("apps", "hello"));
    }

    #[test]
    fn file_ranks_below_app_and_setting() {
        let r = rig(
            vec![app("Blender")],
            vec![file(r"C:\d\Blender.txt"), file(r"C:\d\Bluetooth.txt")],
        );
        let res = r.engine.query("blender", None);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("apps", "Blender"));
        assert_eq!((res[1].provider, res[1].title.as_str()), ("files", "Blender.txt"));
        let res = r.engine.query("bluetooth", None);
        assert_eq!(res[0].provider, "settings");
        let file_at = res.iter().position(|i| i.provider == "files").unwrap();
        assert!(res[..file_at]
                .iter()
                .all(|i| i.provider == "settings" || (i.provider == "system" && i.id.starts_with("radio:bt:"))), "{:?}", titles(&res));
    }

    #[test]
    fn calc_finds_the_app_by_alias_above_at_most_five_files() {
        let mut calculatrice = app("Rekenmachine");
        calculatrice.aliases = vec!["calculator".into()];
        // A weak app match (alias substring, 450) that scores below every file.
        let mut weak = app("Math Tool");
        weak.aliases = vec!["scicalc".into()];
        let files = (0..8)
            .map(|i| FileEntry::new(PathBuf::from(format!(r"C:\d\sdk{i}\Calculator")), true).at_depth(5))
            .chain((0..4).map(|i| file(&format!(r"C:\d\calculator {i}.py"))))
            .collect();
        let r = rig(vec![calculatrice, weak], files);
        let all = r.engine.query("calc", None);
        assert!(all.len() >= 8, "{:?}", titles(&all));
        // The first page of eight, what the bar shows.
        let res = &all[..8];
        assert_eq!((res[0].provider, res[0].title.as_str()), ("apps", "Rekenmachine"), "{:?}", titles(res));
        assert!(titles(res).contains(&"Math Tool".to_string()), "{:?}", titles(res));
        // Files hold at most five rows above the last other result; only rows
        // left over after every other result go to further files.
        let last_other = res.iter().rposition(|i| i.provider != "files").unwrap();
        assert!(res[..last_other].iter().filter(|i| i.provider == "files").count() <= 5, "{:?}", titles(res));
        assert!(res.iter().all(|i| i.provider != "files" || i.score < 650));
    }

    #[test]
    fn flick_config_is_findable() {
        let r = rig(vec![], vec![]);
        for text in ["flick config", "edit config", "flick", "config"] {
            let res = r.engine.query(text, None);
            let row = res.iter().find(|i| i.id == "config").unwrap_or_else(|| panic!("{text}"));
            assert_eq!((row.provider, row.title.as_str()), ("flick", "Flick: edit config"), "{text}");
        }
        for text in ["flick config", "edit config"] {
            assert_eq!(r.engine.query(text, None)[0].id, "config", "{text}");
        }
        let id = r.engine.query("flick config", None)[0].id.clone();
        assert_eq!(r.engine.activate("flick", &id, provider::Modifier::None, "", None), Ok(Outcome::Hide));
        assert_eq!(r.opened.load(Ordering::SeqCst), 1);
        assert!(r.launcher.calls().is_empty());
    }

    #[test]
    fn typing_settings_ranks_flick_settings_above_the_windows_app() {
        let r = rig(vec![app("Settings")], vec![]);
        let res = r.engine.query("settings", None);
        assert_eq!((res[0].provider, res[0].id.as_str()), ("flick", "settings"), "{:?}", res.iter().map(|i| &i.title).collect::<Vec<_>>());
        assert!(res.iter().any(|i| i.provider == "apps" && i.title == "Settings"));
        // Even after Windows Settings was launched from the bar many times.
        let app_id = res.iter().find(|i| i.provider == "apps").unwrap().id.clone();
        for _ in 0..30 {
            r.ranking.record("apps", &app_id);
        }
        let res = r.engine.query("settings", None);
        assert_eq!((res[0].provider, res[0].id.as_str()), ("flick", "settings"));
    }

    #[test]
    fn push_config_updates_every_provider() {
        let r = rig(vec![], vec![]);
        let old = Config::default();
        let new = Config {
            wsl_distro: "Ubuntu".into(),
            shortcuts: vec![shortcut("hello", "notepad")],
            ..Config::default()
        };
        assert!(!push_config_now(&r.providers, &old, &new, &WslState::Unknown), "same roots: no rescan");
        assert_eq!(r.engine.query("hello", None)[0].provider, "shortcuts");
        assert_eq!(r.engine.query("> ls", None)[0].subtitle, "run in Ubuntu");
        let moved = Config { file_roots: vec![PathBuf::from(r"C:\definitely\missing")], ..new.clone() };
        assert!(push_config_now(&r.providers, &new, &moved, &WslState::Unknown), "roots changed: rescan");
        assert!(r.launcher.calls().is_empty());
    }

    /// `push_config` with its shortcuts applied at once; whether the roots changed.
    fn push_config_now(p: &Providers, old: &Config, new: &Config, detected: &WslState) -> bool {
        let pushed = push_config(p, old, new, detected);
        p.shortcuts.apply(pushed.shortcuts);
        pushed.roots_changed
    }

    fn push_distro_now(p: &Providers, config: &Config, detected: &WslState) {
        let staged = push_distro(p, config, detected);
        p.shortcuts.apply(staged);
    }

    /// A pick shortcut named `name` over `dir`.
    fn picker(name: &str, dir: &std::path::Path) -> config::ShortcutDef {
        config::ShortcutDef { pick: Some(dir.to_path_buf()), ..shortcut(name, "code {path}") }
    }

    #[test]
    fn a_reload_reads_the_pick_folders_once_and_never_under_the_lock() {
        let r = rig(vec![], vec![]);
        let picks = tempfile::tempdir().unwrap();
        std::fs::create_dir(picks.path().join("alpha")).unwrap();
        let good = Config { shortcuts: vec![picker("proj", picks.path())], ..Config::default() };
        let parsed = config::Loaded { config: good.clone(), error: None, paused: false };
        let broken = config::Loaded { config: good.clone(), error: Some("config.toml: bad".into()), paused: false };
        let loads = providers::shortcuts::pick_loads;

        // Tray Reload, config parses: the new config with the new distro.
        let before = loads();
        let (roots_changed, staged) = push_reload(&r.providers, &Config::default(), &parsed, &ubuntu(), true);
        assert!(!roots_changed);
        assert_eq!(loads(), before, "nothing read while the config lock is held");
        r.providers.shortcuts.apply(staged.expect("pushed"));
        assert_eq!(loads(), before + 1, "read once");
        assert_eq!(r.engine.query("proj", None)[0].provider, "shortcuts");
        assert_eq!(r.engine.query("> ls", None)[0].subtitle, "run in Ubuntu");

        // Tray Reload, config broken: the last good one with the new distro, read once too.
        let before = loads();
        let (_, staged) = push_reload(&r.providers, &good, &broken, &WslState::NoWsl, true);
        r.providers.shortcuts.apply(staged.expect("pushed"));
        assert_eq!(loads(), before + 1);
        assert!(r.engine.query("> ls", None).is_empty(), "the new distro is in");

        // A file-change reload of a broken config pushes nothing.
        let before = loads();
        let (_, staged) = push_reload(&r.providers, &good, &broken, &WslState::NoWsl, false);
        assert!(staged.is_none());
        assert_eq!(loads(), before);
    }

    #[test]
    fn the_last_staged_reload_wins_whichever_applies_first() {
        let r = rig(vec![], vec![]);
        let first = Config { shortcuts: vec![shortcut("first", "notepad")], ..Config::default() };
        let second = Config { shortcuts: vec![shortcut("second", "notepad")], ..Config::default() };
        let older = push_config(&r.providers, &Config::default(), &first, &WslState::Unknown);
        let newer = push_config(&r.providers, &first, &second, &WslState::Unknown);
        r.providers.shortcuts.apply(newer.shortcuts);
        r.providers.shortcuts.apply(older.shortcuts);
        assert!(r.engine.query("first", None).iter().all(|i| i.provider != "shortcuts"));
        assert_eq!(r.engine.query("second", None)[0].provider, "shortcuts");
    }

    fn ubuntu() -> WslState {
        WslState::Present { default: "Ubuntu".into(), distros: vec!["Ubuntu".into(), "Debian".into()] }
    }

    #[test]
    fn config_distro_wins_over_detected() {
        let ubuntu = ubuntu();
        assert_eq!(effective_distro("Debian", &ubuntu), "Debian");
        assert_eq!(effective_distro("", &ubuntu), "Ubuntu");
        assert_eq!(effective_distro("", &WslState::Unknown), "");
    }

    #[test]
    fn no_wsl_beats_a_configured_distro_and_unknown_does_not() {
        assert_eq!(effective_distro("Debian", &WslState::NoWsl), "");
        assert_eq!(effective_distro("", &WslState::NoWsl), "");
        assert_eq!(effective_distro("Debian", &WslState::Unknown), "Debian");
    }

    #[test]
    fn detection_maps_to_state_and_failure_keeps_the_old_one() {
        use wsl_detect::Detection::{Failed, Found};
        let found = wsl_detect::Found { default: "Ubuntu".into(), distros: vec!["Ubuntu".into(), "Debian".into()] };
        assert_eq!(WslState::from_detection(Found(Some(found))), Some(ubuntu()));
        assert_eq!(WslState::from_detection(Found(None)), Some(WslState::NoWsl));
        assert_eq!(WslState::from_detection(Failed), None);
    }

    #[test]
    fn push_config_uses_the_detected_distro_when_none_is_configured() {
        let r = rig(vec![], vec![]);
        let old = Config::default();
        assert!(!push_config_now(&r.providers, &old, &old, &WslState::Unknown));
        assert!(r.engine.query("> ls", None).is_empty(), "no WSL: nothing offered");
        assert!(!push_config_now(&r.providers, &old, &old, &ubuntu()));
        assert_eq!(r.engine.query("> ls", None)[0].subtitle, "run in Ubuntu");
        let set = Config { wsl_distro: "Debian".into(), ..Config::default() };
        push_config_now(&r.providers, &old, &set, &ubuntu());
        assert_eq!(r.engine.query("> ls", None)[0].subtitle, "run in Debian");
    }

    #[test]
    fn push_distro_applies_the_effective_distro_to_wsl_and_shortcuts() {
        let r = rig(vec![], vec![]);
        let config = Config { shortcuts: vec![shortcut("hello", "notepad")], ..Config::default() };
        push_distro_now(&r.providers, &config, &ubuntu());
        assert_eq!(r.engine.query("> ls", None)[0].subtitle, "run in Ubuntu");
        assert_eq!(r.engine.query("hello", None)[0].provider, "shortcuts");
        push_distro_now(&r.providers, &config, &WslState::NoWsl);
        assert!(r.engine.query("> ls", None).is_empty());
    }

    #[test]
    fn a_refused_settings_attempt_is_not_reported_but_a_good_one_is() {
        assert!(reports_hotkey(true, Some("in use")));
        assert!(reports_hotkey(true, None));
        assert!(!reports_hotkey(false, Some("in use")));
        assert!(reports_hotkey(false, None));
    }

    #[test]
    fn picked_power_action_stays_below_equal_tier_app() {
        let r = rig(vec![app("Sleep Timer")], vec![]);
        for _ in 0..20 {
            r.engine.activate("power", "sleep", provider::Modifier::None, "", None).unwrap();
        }
        assert_eq!(r.power.lock().unwrap().len(), 20);
        let titles = titles(&r.engine.query("sleep", None));
        let app = titles.iter().position(|t| t == "Sleep Timer").unwrap();
        let power = titles.iter().position(|t| t == "Sleep").unwrap();
        assert!(app < power, "{titles:?}");
        assert!(!r.dir.path().join("picks.json").exists());
    }

    #[test]
    fn join_errors_keeps_both() {
        assert_eq!(join_errors(None, None), None);
        assert_eq!(join_errors(Some("a".into()), None), Some("a".into()));
        assert_eq!(join_errors(None, Some("b".into())), Some("b".into()));
        assert_eq!(join_errors(Some("a".into()), Some("b".into())), Some("a; b".into()));
    }

    #[test]
    fn hotkey_reapplied_only_when_changed_or_failed() {
        assert!(!hotkey_needs_apply(Some("Alt+Space"), "Alt+Space"));
        assert!(hotkey_needs_apply(Some("Alt+Space"), "Ctrl+Space"));
        assert!(hotkey_needs_apply(None, "Alt+Space"));
    }

    fn clip(id: &str, text: &str, secs_ago: u64) -> cliphistory::Clip {
        cliphistory::Clip {
            id: id.into(),
            text: text.into(),
            copied: std::time::UNIX_EPOCH + Duration::from_secs(1_000_000 - secs_ago),
        }
    }

    /// A rig whose clipboard history holds an invoice, a link and a note.
    fn clip_rig() -> Rig {
        let r = rig(vec![app("VLC media player")], vec![]);
        r.clip_history.set(Ok(cliphistory::History::Items(vec![
            clip("a", "invoice 2026-114", 60),
            clip("b", "https://example.com/vlc", 300),
            clip("c", "meeting notes", 900),
        ])));
        r
    }

    /// Waits for a clipboard (history) read to finish, then asks again.
    fn query_capture(r: &Rig, text: &str) -> Vec<provider::ResultItem> {
        let first = r.engine.query(text, None);
        if first.iter().any(|i| i.title.starts_with("Reading clipboard")) {
            r.capture_ready.recv_timeout(Duration::from_secs(5)).expect("the clipboard read finishes");
            return r.engine.query(text, None);
        }
        first
    }

    fn of<'a>(rows: &'a [provider::ResultItem], provider: &str) -> Vec<&'a str> {
        rows.iter().filter(|i| i.provider == provider).map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn v_is_a_word_route() {
        let r = clip_rig();
        let first = r.engine.query("v", None);
        assert_eq!(titles(&first), ["Reading clipboard history\u{2026}"]);
        let all = query_capture(&r, "v");
        assert!(all.iter().all(|i| i.provider == "clips"), "{:?}", titles(&all));
        assert_eq!(titles(&all), ["invoice 2026-114", "https://example.com/vlc", "meeting notes"]);
        assert_eq!(all[0].subtitle, "1 min ago");
        // A word that only starts with v is a normal search.
        let vlc = r.engine.query("vlc", None);
        assert!(of(&vlc, "clips").is_empty(), "{:?}", titles(&vlc));
        assert_eq!(vlc[0].provider, "apps");
        // Typing after `v ` filters what was read, without reading again.
        let inv = r.engine.query("v inv", None);
        assert_eq!(titles(&inv), ["invoice 2026-114"]);
        assert_eq!(r.clip_history.reads(), 1);
        assert!(r.launcher.calls().is_empty());
    }

    #[test]
    fn clipboard_rows_are_never_recorded() {
        let r = clip_rig();
        let row = query_capture(&r, "v").into_iter().find(|i| i.title == "meeting notes").unwrap();
        assert_eq!(
            r.engine.activate("clips", &row.id, provider::Modifier::None, "v", None),
            Ok(Outcome::HideThen { then: provider::Then::Paste { before: 7 } })
        );
        assert_eq!(r.clip_history.set_calls(), ["c"]);
        assert_eq!(r.ranking.boost("clips", &row.id), 0);
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
        assert!(!r.engine.toggle_pin("clips", &row.id));
        let empty = r.engine.query("", None);
        assert!(of(&empty, "clips").is_empty() && of(&empty, "qr").is_empty(), "{:?}", titles(&empty));
    }

    #[test]
    fn qr_rows_are_never_recorded() {
        let r = rig(vec![], vec![]);
        let res = r.engine.query("qr hi", None);
        assert_eq!(res.len(), 1);
        assert_eq!((res[0].provider, res[0].title.as_str()), ("qr", "hi"));
        assert!(!res[0].panel.is_empty());
        assert_eq!(r.engine.activate("qr", &res[0].id, provider::Modifier::None, "qr hi", None), Ok(Outcome::Hide));
        assert_eq!(r.ranking.boost("qr", &res[0].id), 0);
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
        assert!(!r.engine.toggle_pin("qr", &res[0].id));
        // Bare `qr` shows the clipboard text.
        let bare = query_capture(&r, "qr");
        assert_eq!(titles(&bare), ["hello"]);
        let empty = r.engine.query("", None);
        assert!(of(&empty, "clips").is_empty() && of(&empty, "qr").is_empty(), "{:?}", titles(&empty));
    }

    #[test]
    fn snip_and_color_top_their_words() {
        let r = rig(vec![], vec![]);
        assert_eq!(r.engine.query("snip", None)[0].provider, "snip");
        assert_eq!(r.engine.query("screenshot", None)[0].provider, "snip");
        let color = r.engine.query("color", None);
        assert_eq!(color[0].provider, "color");
        assert!(color.iter().any(|i| i.provider == "settings"), "{:?}", titles(&color));
        assert_eq!(r.engine.query("colour", None)[0].provider, "color");
        assert_eq!(
            r.engine.activate("snip", "snip", provider::Modifier::None, "snip", None),
            Ok(Outcome::HideThen { then: provider::Then::Snip })
        );
        assert_eq!(
            r.engine.activate("color", "color", provider::Modifier::None, "color", None),
            Ok(Outcome::HideThen { then: provider::Then::PickColor })
        );
        assert!(!r.dir.path().join("picks.json").exists());
        assert!(r.history.recents().is_empty());
        assert!(r.launcher.calls().is_empty(), "the snip opens only after the bar hides");
    }

    #[test]
    fn the_start_menu_row_tops_startup_apps_and_taskbar() {
        let r = rig(vec![], vec![]);
        for text in ["start", "start m", "start menu"] {
            let res = r.engine.query(text, None);
            assert_eq!((res[0].provider, res[0].id.as_str()), ("system", "startmenu"), "{text}: {:?}", titles(&res));
            assert!(res.iter().any(|i| i.provider == "settings" && i.title == "Taskbar"), "{text}: {:?}", titles(&res));
        }
        let res = r.engine.query("start", None);
        assert!(res.iter().any(|i| i.title == "Startup apps"), "{:?}", titles(&res));
        // Picking Taskbar often does not lift it above the exact words.
        let taskbar = res.iter().find(|i| i.title == "Taskbar").unwrap().id.clone();
        for _ in 0..30 {
            r.ranking.record("settings", &taskbar);
        }
        assert_eq!(r.engine.query("start menu", None)[0].id, "startmenu");
        // `startup` is still Startup apps.
        assert_eq!(r.engine.query("startup", None)[0].title, "Startup apps");
    }

    #[test]
    fn hiding_the_bar_forgets_what_was_read() {
        let r = clip_rig();
        query_capture(&r, "v");
        query_capture(&r, "qr");
        assert_eq!((r.clip_history.reads(), r.clip_text.calls()), (1, 1));
        r.providers.on_hide();
        assert_eq!(r.clip_history.forgets(), 1);
        assert_eq!(titles(&r.engine.query("v", None)), ["Reading clipboard history\u{2026}"]);
        assert_eq!(titles(&query_capture(&r, "v")).len(), 3);
        assert_eq!(r.clip_history.reads(), 2);
        assert_eq!(titles(&query_capture(&r, "qr")), ["hello"]);
        assert_eq!(r.clip_text.calls(), 2);
    }

    /// Providers whose rows only answer a typed command.
    const TYPED: [&str; 4] = ["timers", "words", "devices", "chores"];

    fn providers_of(rows: &[provider::ResultItem]) -> Vec<&'static str> {
        rows.iter().map(|i| i.provider).collect()
    }

    /// Waits for a device, Recycle Bin or drive read to finish, then asks again.
    fn query_extras(r: &Rig, text: &str) -> Vec<provider::ResultItem> {
        let first = r.engine.query(text, None);
        if first.iter().any(|i| i.title.starts_with("Reading") || i.subtitle == "Recycle Bin") {
            r.extras_ready.recv_timeout(Duration::from_secs(5)).expect("the read finishes");
            return r.engine.query(text, None);
        }
        first
    }

    #[test]
    fn games_and_bookmarks_are_found_by_name() {
        let r = rig(vec![], vec![]);
        let res = r.engine.query("hades", None);
        let game = res.iter().find(|i| i.provider == "games").unwrap_or_else(|| panic!("{:?}", titles(&res)));
        assert_eq!((game.title.as_str(), game.subtitle.as_str()), ("Hades", "Steam"));
        let res = r.engine.query("example", None);
        let mark = res.iter().find(|i| i.provider == "bookmarks").unwrap_or_else(|| panic!("{:?}", titles(&res)));
        assert_eq!((mark.title.as_str(), mark.subtitle.as_str()), ("Example Domain", "example.com"));
        assert!(r.launcher.calls().is_empty());
    }

    #[test]
    fn claimed_words_leave_lookalikes_to_search() {
        let r = rig(vec![app("Timeline"), app("Trello"), app("Connections")], vec![]);
        for text in ["timeline", "trello", "define", "connections", "ejector"] {
            let res = r.engine.query(text, None);
            assert!(!res.iter().any(|i| TYPED.contains(&i.provider)), "{text}: {:?}", providers_of(&res));
        }
        for (text, provider) in [("timer 5m", "timers"), ("tr hi", "words"), ("connect", "devices"), ("eject", "chores")] {
            let res = r.engine.query(text, None);
            assert!(!res.is_empty() && res.iter().all(|i| i.provider == provider), "{text}: {:?}", providers_of(&res));
        }
    }

    #[test]
    fn a_wifi_name_is_claimed_and_never_a_past_search() {
        let r = rig(vec![app("Notepad")], vec![]);
        let res = r.engine.query("wifi home", None);
        assert!(!res.is_empty() && res.iter().all(|i| i.provider == "devices"), "{:?}", providers_of(&res));
        // Claimed text is never a past search (`Engine::searchable`).
        let claimed = |text: &str| r.engine.providers().any(|p| p.claims(text));
        assert!(claimed("wifi home"));
        // The toggles keep their words, unclaimed.
        for text in ["wifi on", "wifi off", "wifi"] {
            assert!(!claimed(text), "{text}");
        }
        for text in ["wifi on", "wifi off"] {
            assert!(r.engine.query(text, None).iter().any(|i| i.provider == "system"), "{text}");
        }
    }

    #[test]
    fn typed_extras_are_never_recorded() {
        let r = rig(vec![], vec![]);
        let res = r.engine.query("timer 5m", None);
        assert_eq!(providers_of(&res), ["timers"]);
        assert_eq!(res[0].title, "Timer 5 min \u{2014} rings at 14:32");
        assert_eq!(r.engine.activate("timers", &res[0].id, provider::Modifier::None, "timer 5m", None), Ok(Outcome::Hide));
        assert!(r.history.recents().is_empty());
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
        assert!(r.dir.path().join("reminders.json").exists(), "a set timer is kept until it rings");
        let pending = r.engine.query("timers", None);
        let row = pending.iter().find(|i| i.confirm).unwrap_or_else(|| panic!("{:?}", titles(&pending)));
        assert_eq!(r.engine.activate("timers", &row.id, provider::Modifier::None, "timers", None), Ok(Outcome::Keep));
        assert!(!r.dir.path().join("reminders.json").exists(), "a cancelled timer leaves the disk");
        assert!(r.history.searches().is_empty());
        assert!(!r.dir.path().join("picks.json").exists());
    }

    fn item_ref(provider: &str, id: &str) -> ItemRef {
        ItemRef { provider: provider.into(), id: id.into(), title: id.into() }
    }

    #[test]
    fn a_workspace_opens_its_items_in_order() {
        // Apps open through the shell itself, not the launcher: the program
        // item here is a game, which opens through the recording launcher.
        let r = rig(vec![], vec![]);
        let game = r.engine.query("hades", None).into_iter().find(|i| i.provider == "games").unwrap();
        let mark = r.engine.query("example", None).into_iter().find(|i| i.provider == "bookmarks").unwrap();
        let work = config::WorkspaceDef {
            name: "work".into(),
            aliases: vec![],
            items: vec![
                item_ref("games", &game.id),
                item_ref("bookmarks", &mark.id),
                item_ref("apps", r"C:\definitely\missing\Gone.lnk"),
            ],
        };
        let old = Config::default();
        let new = Config { workspaces: vec![work], ..Config::default() };
        push_config_now(&r.providers, &old, &new, &WslState::Unknown);
        let row = r.engine.query("work", None).into_iter().find(|i| i.provider == "workspaces").unwrap();
        assert_eq!((row.title.as_str(), row.subtitle.as_str()), ("Open workspace work", "3 items"));
        assert_eq!(r.engine.activate("workspaces", "work", provider::Modifier::None, "work", None), Ok(Outcome::Hide));
        let report = r.reports.recv_timeout(Duration::from_secs(5)).expect("the run reports its failure");
        let calls = r.launcher.calls();
        assert_eq!(report, ("work".to_string(), "1 of 3 could not open".to_string()), "{calls:?}");
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].contains("steam://rungameid/1145360") && calls[1].contains("example.com"), "{calls:?}");
        assert_eq!(r.ranking.boost("games", &game.id), 0);
        assert_eq!(r.ranking.boost("bookmarks", &mark.id), 0);
    }

    #[test]
    fn confirm_chores_and_cancels_need_a_second_enter() {
        let r = rig(vec![], vec![]);
        let first = |text: &str, title: &str| {
            let res = query_extras(&r, text);
            res.into_iter().find(|i| i.title == title).unwrap_or_else(|| panic!("{text}: no {title}"))
        };
        assert!(first("empty bin", "Empty Recycle Bin").confirm);
        assert!(first("restart explorer", "Restart Explorer").confirm);
        assert!(!first("flush dns", "Flush DNS cache").confirm);
        let timer = r.engine.query("timer 5m", None).remove(0);
        r.engine.activate("timers", &timer.id, provider::Modifier::None, "timer 5m", None).unwrap();
        let pending = r.engine.query("timers", None);
        assert!(!pending.is_empty() && pending.iter().all(|i| i.confirm), "{:?}", titles(&pending));
    }

    #[test]
    fn online_off_reaches_tr_and_def() {
        let r = rig(vec![], vec![]);
        let off = Config { online: false, ..Config::default() };
        push_config_now(&r.providers, &Config::default(), &off, &WslState::Unknown);
        assert_eq!(titles(&r.engine.query("tr hallo", None)), ["Online answers are off"]);
        assert_eq!(titles(&r.engine.query("def Haus", None)), ["Online answers are off"]);
        std::thread::sleep(Duration::from_millis(600));
        assert!(r.fetch.urls().is_empty(), "{:?}", r.fetch.urls());
    }

    #[test]
    fn hiding_the_bar_forgets_waiting_lookups() {
        let r = rig(vec![], vec![]);
        assert_eq!(titles(&r.engine.query("tr hallo", None)), ["Translating\u{2026}"]);
        r.providers.on_hide();
        std::thread::sleep(Duration::from_millis(700));
        assert!(r.fetch.urls().is_empty(), "{:?}", r.fetch.urls());
        // A lookup left waiting is sent once the pause has passed.
        assert_eq!(titles(&r.engine.query("def Haus", None)), ["Looking up\u{2026}"]);
        r.extras_ready.recv_timeout(Duration::from_secs(5)).expect("the lookup finishes");
        assert_eq!(r.fetch.urls().len(), 1, "{:?}", r.fetch.urls());
    }

    #[test]
    fn quitting_writes_a_failed_reminder_save_once() {
        let r = rig(vec![], vec![]);
        let path = r.dir.path().join("reminders.json");
        let now = std::time::SystemTime::from("2026-11-17T14:27:00Z".parse::<jiff::Timestamp>().unwrap());
        let first = r.providers.reminders.add(now + Duration::from_secs(600), "first", false).unwrap();
        r.providers.reminders.add(now + Duration::from_secs(1200), "second", false).unwrap();
        // A folder with the file's name: the cancel's save fails.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(r.providers.reminders.cancel(first.id));
        std::fs::remove_dir(&path).unwrap();
        quit_cleanup(Some(&r.providers.reminders));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("second") && !saved.contains("first"), "{saved}");
        // Run again (Quit after the updater's hook): nothing left to write.
        std::fs::remove_file(&path).unwrap();
        quit_cleanup(Some(&r.providers.reminders));
        quit_cleanup(None);
        assert!(!path.exists());
    }

    #[test]
    fn the_item_picker_never_fetches_or_reads() {
        let r = rig(vec![], vec![]);
        // A stored device row resolves before any list was read (a hotkey right after start).
        let standin = r.engine.item("devices", "connect:bt-9").expect("rebuilt from its id");
        assert_eq!((standin.title.as_str(), standin.pinnable), ("Bluetooth audio device", true));
        for text in ["ip", "weather vienna", "20 usd in eur", "tr hallo", "def Haus", "wifi home", "connect", "empty bin", "eject", "v"] {
            let rows = item_search::search(&r.engine, text, false);
            assert!(rows.iter().all(|row| !item_search::PICKER_SKIPS.contains(&row.provider.as_str())), "{text}");
        }
        // Longer than every typing pause (ip, weather, tr/def).
        std::thread::sleep(Duration::from_millis(800));
        assert!(r.fetch.urls().is_empty(), "{:?}", r.fetch.urls());
        assert_eq!(r.clip_history.reads(), 0);
        // What can be stored is found: a game, the empty-bin chore (armed on a
        // hotkey) and, once the list is read, a paired device.
        let found = item_search::search(&r.engine, "hades", false);
        assert_eq!(found.iter().map(|p| p.provider.as_str()).collect::<Vec<_>>(), ["games"]);
        let bin = item_search::search(&r.engine, "empty bin", false);
        let bin = bin.iter().find(|p| p.provider == "chores" && p.title == "Empty Recycle Bin").expect("the empty-bin row");
        assert!(bin.confirm);
        let devices = item_search::search(&r.engine, "connect", false);
        let headphones = devices.iter().find(|p| p.provider == "devices").expect("a device row");
        assert_eq!((headphones.id.as_str(), headphones.title.as_str()), ("connect:bt-1", "Headphones"));
        assert_eq!(r.engine.item("devices", "connect:bt-1").map(|i| i.subtitle), Some("Not connected".to_string()));
        // Once the list is read, a device that is not in it is gone.
        assert!(r.engine.item("devices", "connect:bt-9").is_none());
        assert!(r.bt.calls().iter().all(|c| !c.starts_with("connect")), "{:?}", r.bt.calls());
    }

    /// The global-shortcut plugin's one app-wide map, shared by the bar hotkey
    /// and the direct keys: a combo held by either is taken for the other.
    #[derive(Default)]
    struct SharedKeys {
        held: Mutex<Vec<String>>,
    }

    impl direct_keys::KeyRegistry for SharedKeys {
        fn register(&self, keys: &str) -> Result<(), direct_keys::RegisterError> {
            let mut held = self.held.lock().unwrap();
            if held.iter().any(|k| k == keys) {
                return Err(direct_keys::RegisterError::Taken);
            }
            held.push(keys.to_string());
            Ok(())
        }
        fn unregister(&self, keys: &str) -> bool {
            self.held.lock().unwrap().retain(|k| k != keys);
            true
        }
    }

    fn direct(keys: &str) -> config::DirectHotkeyDef {
        config::DirectHotkeyDef { keys: keys.into(), item: item_ref("apps", r"C:\x\Term.lnk") }
    }

    #[test]
    fn direct_keys_follow_a_bar_hotkey_change() {
        let base = Config { hotkey: "Alt+Space".into(), direct_hotkeys: vec![direct("Ctrl+Alt+T")], ..Config::default() };
        let moved = Config { hotkey: "Ctrl+Alt+T".into(), ..base.clone() };
        let more = Config { direct_hotkeys: vec![direct("Ctrl+Alt+T"), direct("Win+N")], ..base.clone() };
        assert!(direct_keys_need_apply(&base, &moved, true));
        assert!(direct_keys_need_apply(&base, &more, false));
        assert!(!direct_keys_need_apply(&base, &base.clone(), false));

        let registry = Arc::new(SharedKeys::default());
        let keys = DirectKeys::new(registry.clone());
        // The bar first, as in `setup`.
        registry.register(&config::normalize_combo(&base.hotkey)).unwrap();
        keys.apply(&base.hotkey, &base.direct_hotkeys);
        assert_eq!(keys.item_for("Ctrl+Alt+T").map(|i| i.id), Some(r"C:\x\Term.lnk".to_string()));

        // The bar hotkey moves onto the direct key's combo.
        let bar_registry = registry.clone();
        let error = reapply_hotkeys(
            &keys,
            &base,
            &moved,
            true,
            |accel| {
                bar_registry.unregister(&config::normalize_combo(&base.hotkey));
                bar_registry.register(&config::normalize_combo(accel)).err().map(|_| "taken".to_string())
            },
            || moved.hotkey.clone(),
        );
        assert_eq!(error, None, "the direct key let go before the bar registered");
        let states: Vec<direct_keys::KeyState> = keys.status(&|_| true).into_iter().map(|s| s.state).collect();
        assert_eq!(states, [direct_keys::KeyState::Clash]);
        assert_eq!(keys.item_for("Ctrl+Alt+T"), None);
        assert_eq!(*registry.held.lock().unwrap(), ["ctrl+alt+t"], "held once, by the bar");

        // Nothing changed: nothing is released or registered again.
        let untouched = reapply_hotkeys(&keys, &moved, &moved, false, |_| panic!("no bar apply"), || panic!("no direct apply"));
        assert_eq!(untouched, None);
    }

    #[test]
    fn every_route_and_claimed_help_word_is_kept_from_workspace_names() {
        let r = rig(vec![], vec![]);
        let mut checked = 0;
        for p in r.engine.providers() {
            if let Some(route) = p.route() {
                let typed = if route.needs_space { route.prefix.to_string() } else { format!("{}x", route.prefix) };
                assert!(config::is_command_word(&typed), "{} routes {}", p.name(), route.prefix);
                checked += 1;
            }
            for line in p.help() {
                let Some(word) = line.fill.split_whitespace().next() else { continue };
                if p.claims(word) || p.claims(&format!("{word} x")) {
                    assert!(config::is_command_word(word), "{} claims {word}", p.name());
                    checked += 1;
                }
            }
        }
        assert!(checked >= 10, "{checked}");
    }

    #[test]
    fn a_settings_bar_hotkey_change_lets_the_bar_win_and_frees_the_old_clash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "hotkey = \"Alt+Space\"\n").unwrap();
        let defs = vec![direct("Ctrl+Alt+T")];
        let registry = Arc::new(SharedKeys::default());
        let keys = DirectKeys::new(registry.clone());
        let bar = Mutex::new("Alt+Space".to_string());
        registry.register(&config::normalize_combo("Alt+Space")).unwrap();
        keys.apply("Alt+Space", &defs);
        assert!(keys.item_for("Ctrl+Alt+T").is_some());

        // As `change_bar_hotkey` does, with the plugin's one map faked.
        let change = |applied: &str, wanted: &str| {
            settings::set_hotkey(&path, Some(applied), wanted, |h| {
                swap_bar_hotkey(
                    &keys,
                    h,
                    &defs,
                    |accel| {
                        let mut bar = bar.lock().unwrap();
                        registry.unregister(&config::normalize_combo(&bar));
                        match registry.register(&config::normalize_combo(accel)) {
                            Ok(()) => {
                                *bar = accel.to_string();
                                None
                            }
                            Err(_) => {
                                registry.register(&config::normalize_combo(&bar)).unwrap();
                                Some(format!("hotkey \"{accel}\" is in use by another program"))
                            }
                        }
                    },
                    || bar.lock().unwrap().clone(),
                )
                .map_or(Ok(()), Err)
            })
        };
        let states = || keys.status(&|_| true).into_iter().map(|s| s.state).collect::<Vec<_>>();

        // The bar moves onto the direct key's combo: the bar wins.
        change("Alt+Space", "Ctrl+Alt+T").expect("the direct key let go first");
        assert_eq!(*bar.lock().unwrap(), "Ctrl+Alt+T");
        assert_eq!(states(), [direct_keys::KeyState::Clash]);
        assert_eq!(keys.item_for("Ctrl+Alt+T"), None);
        assert_eq!(*registry.held.lock().unwrap(), ["ctrl+alt+t"], "held once, by the bar");
        assert!(std::fs::read_to_string(&path).unwrap().contains("Ctrl+Alt+T"));

        // The bar moves away: the entry that clashed registers now, with no reload.
        change("Ctrl+Alt+T", "Ctrl+Shift+K").unwrap();
        assert_eq!(states(), [direct_keys::KeyState::Ok]);
        assert_eq!(keys.item_for("Ctrl+Alt+T").map(|i| i.id), Some(r"C:\x\Term.lnk".to_string()));
        let mut held = registry.held.lock().unwrap().clone();
        held.sort();
        assert_eq!(held, [config::normalize_combo("Ctrl+Alt+T"), config::normalize_combo("Ctrl+Shift+K")]);
    }

    /// The flags as the running app has them: setting on, bar up, no capture.
    fn win_flags_ready() -> WinKeyFlags {
        let flags = WinKeyFlags::default();
        flags.set_on(true);
        flags.set_bar_ready(true);
        flags
    }

    #[test]
    fn full_screen_leaves_win_to_windows() {
        use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};
        let flags = win_flags_ready();
        flags.note_screen(Some(QUNS_ACCEPTS_NOTIFICATIONS));
        assert!(flags.may_take());
        flags.note_screen(Some(QUNS_RUNNING_D3D_FULL_SCREEN));
        assert!(!flags.may_take(), "an exclusive full-screen game keeps Start");
        // Borderless full-screen is not exclusive: Win still opens Flick.
        flags.note_screen(Some(QUNS_BUSY));
        assert!(flags.may_take());
        flags.note_screen(None);
        assert!(flags.may_take(), "an unreadable state never blocks");
    }

    #[test]
    fn capture_pauses_the_win_key() {
        let flags = win_flags_ready();
        flags.set_paused(true);
        assert!(!flags.may_take(), "Settings is capturing keys: Win is left to Windows");
        flags.set_paused(false);
        assert!(flags.may_take(), "after capture Win opens the bar again");
    }

    #[test]
    fn win_key_waits_for_the_setting_and_the_bar() {
        let flags = WinKeyFlags::default();
        assert!(!flags.may_take(), "off by default");
        flags.set_on(true);
        assert!(!flags.may_take(), "the bar isn't there yet");
        flags.set_bar_ready(true);
        assert!(flags.may_take());
        flags.set_on(false);
        assert!(!flags.may_take(), "switched off before the hook has stopped");
    }

    #[test]
    fn sticky_keys_leave_win_to_windows() {
        let flags = win_flags_ready();
        flags.note_sticky_keys(true);
        assert!(!flags.may_take(), "a tap of Win latches it for the next key");
        flags.note_sticky_keys(false);
        assert!(flags.may_take());
    }

    #[test]
    fn the_helper_is_started_again_but_not_in_a_tight_loop() {
        let s = Duration::from_secs;
        assert!(win_key_start_due(true, false, None), "never tried");
        assert!(!win_key_start_due(true, false, Some(s(3))), "it just failed or ended: wait");
        assert!(win_key_start_due(true, false, Some(WIN_KEY_RETRY)));
        assert!(!win_key_start_due(true, true, Some(s(60))), "it runs");
        assert!(!win_key_start_due(false, false, Some(s(60))), "the setting is off");
    }

    #[test]
    fn a_missing_worker_shows_as_unhealthy() {
        let (tx, _rx) = mpsc::channel();
        let win = WinKey::new(tx);
        assert!(win.healthy(), "nothing asked yet");
        win.no_worker();
        assert!(!win.healthy(), "the status line must show");
    }
}
