//! The user's own shortcuts from the config: plain commands, commands that
//! take what is typed after the name (`{arg}`), and commands that pick from a
//! list (`pick` folder or `choices`, bound to `{name}` / `{path}`).
//!
//! Values never become shell text: `run` commands get references to
//! environment variables (`bind_windows`), `wsl` scripts get a leading
//! single-quoted assignment (`bind_bash`), `open` targets get the plain text.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::config::ShortcutDef;
use crate::providers::answers::DUCKDUCKGO;
use crate::fuzzy;
use crate::launch::{bind_bash, bind_windows, check_windows_value, to_wsl_path, valid_distro, Launcher, Shell};
use crate::provider::{own_name_score, HelpLine, Modifier, Outcome, Provider, Query, ResultItem};

/// Most pick entries one query returns (the engine caps scoped results at 50).
const MAX_ENTRIES: usize = 50;
/// Shortcuts beat an equal match from another provider.
const BONUS: u32 = 50;
/// Highest score of a built-in search's name row: below any app prefix match.
const BUILTIN_MAX: u32 = 100;
const GONE: &str = "shortcut no longer exists";
const CHOICE_GONE: &str = "choice no longer exists";

/// The Claude desktop app's link for a new chat that starts with the typed text.
const CLAUDE_APP_LINK: &str = "claude://claude.ai/new?q={arg}";
/// The same in the browser, for a PC without the app.
const CLAUDE_WEB_LINK: &str = "https://claude.ai/new?q={arg}";
/// The Store app whose icon the `claude` row shows. A Claude installed some
/// other way has no such app: the row then shows the built-in link icon.
const CLAUDE_APP_ICON: &str = r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude";

/// The shortcuts every install has: the web searches `?` (the configured
/// engine, or DuckDuckGo when `search_engine` is empty), `g`, `yt` and `gh`,
/// and `claude`, which asks Claude in its app when this PC opens `claude:`
/// links (`claude_app`), else in the browser.
pub fn builtin_shortcuts(search_engine: &str, claude_app: bool) -> Vec<ShortcutDef> {
    let engine = if search_engine.is_empty() { DUCKDUCKGO } else { search_engine };
    let web = |name: &str, about: &str, url: &str| ShortcutDef {
        name: name.into(),
        aliases: vec![],
        about: about.into(),
        run: None,
        wsl: None,
        open: Some(url.into()),
        terminal: None,
        admin: false,
        pick: None,
        choices: vec![],
        icon: None,
    };
    vec![
        web("?", "Web search", engine),
        web("g", "Search Google", "https://www.google.com/search?q={arg}"),
        web("yt", "Search YouTube", "https://www.youtube.com/results?search_query={arg}"),
        web("gh", "Search GitHub", "https://github.com/search?q={arg}"),
        if claude_app {
            ShortcutDef { icon: Some(CLAUDE_APP_ICON.into()), ..web("claude", "Ask Claude", CLAUDE_APP_LINK) }
        } else {
            web("claude", "Ask Claude", CLAUDE_WEB_LINK)
        },
    ]
}

/// The built-in web search's name.
const SEARCH: &str = "?";

/// The address to open when what follows `?` is a web link rather than
/// something to search for: one word starting `http://`, `https://` or
/// `www.` (which gets `https://`). Nothing else is ever opened this way.
pub fn web_link(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) || text.contains(char::is_control) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let host_of = |rest: &str| rest.split(['/', '?', '#']).next().is_some_and(|h| h.len() > 2 && h.contains('.'));
    if let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")) {
        return host_of(rest).then(|| text.to_string());
    }
    if let Some(rest) = lower.strip_prefix("www.") {
        return host_of(rest).then(|| format!("https://{text}"));
    }
    None
}

/// `defs` plus the built-in searches whose name no definition uses as a name or alias.
fn with_builtins(
    mut defs: Vec<ShortcutDef>,
    search_engine: &str,
    claude_app: bool,
) -> (Vec<ShortcutDef>, HashSet<String>) {
    let taken: HashSet<String> =
        defs.iter().flat_map(|d| std::iter::once(&d.name).chain(&d.aliases)).map(|w| w.to_lowercase()).collect();
    let added: Vec<ShortcutDef> =
        builtin_shortcuts(search_engine, claude_app).into_iter().filter(|b| !taken.contains(&b.name.to_lowercase())).collect();
    let names = added.iter().map(|b| b.name.to_lowercase()).collect();
    defs.extend(added);
    (defs, names)
}

/// Values for a shortcut's placeholders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Substitution {
    pub arg: Option<String>,
    pub name: Option<String>,
    pub path: Option<String>,
}

/// What to start for a shortcut, with its values bound. `cwd`: the picked
/// folder's Windows path for a `pick` shortcut (the folder to start in),
/// else `None`.
#[derive(Clone, Debug, PartialEq)]
pub enum Prepared {
    Run { command: String, env: Vec<(String, String)>, keep_open: bool, admin: bool, cwd: Option<String> },
    Wsl { script: String, keep_open: bool, cwd: Option<String> },
    Open { target: String, admin: bool },
}

const PLACEHOLDERS: [&str; 3] = ["arg", "name", "path"];

/// The `run`, `wsl` or `open` text of a shortcut.
fn template(def: &ShortcutDef) -> &str {
    def.run.as_deref().or(def.wsl.as_deref()).or(def.open.as_deref()).unwrap_or("")
}

/// `template` with each `{x}` in `values` replaced by its value, in one pass
/// (an inserted value is never scanned again).
fn insert_plain(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    'scan: while !rest.is_empty() {
        for (name, value) in values {
            if let Some(after) = rest.strip_prefix(&format!("{{{name}}}")) {
                out.push_str(value);
                rest = after;
                continue 'scan;
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Percent-encode `v` (its UTF-8 bytes) for a URL: only the unreserved
/// characters `A-Z a-z 0-9 - . _ ~` stay as they are; a space is `%20`.
pub(crate) fn encode_url_component(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A link: a scheme (a letter, then letters, digits, `+`, `-` or `.`) followed
/// by `://`, such as `https://…` or `claude://…`. A path (`C:\x`) or a
/// scheme without `//` (`mailto:x`) is not one.
fn is_link(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once("://") else { return false };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Bind the values of `sub` into `def`'s command. Pure: starts nothing.
/// - `run`: placeholders become `!FLICK_X!` references, values go in `env`;
/// - `wsl`: `{path}` is converted to `/mnt/...`, values go in a leading
///   assignment of the script;
/// - `open`: values are inserted as text (no shell), percent-encoded when the
///   target is a link (`https://…`, `claude://…`).
///
/// `run` and `open` with `admin` take no values. A placeholder with no value
/// (config validation prevents this) is an error.
pub fn prepare(def: &ShortcutDef, sub: &Substitution, distro: &str) -> Result<Prepared, String> {
    let template = template(def);
    let cwd = if def.pick.is_some() { sub.path.clone() } else { None };
    let mut values: Vec<(&str, String)> = Vec::new();
    for (name, value) in PLACEHOLDERS.into_iter().zip([&sub.arg, &sub.name, &sub.path]) {
        if template.contains(&format!("{{{name}}}")) {
            let value = value.clone().ok_or_else(|| format!("nothing to put in {{{name}}}"))?;
            values.push((name, value));
        }
    }

    if let Some(command) = &def.run {
        let keep_open = def.terminal.unwrap_or(false);
        if values.is_empty() {
            return Ok(Prepared::Run { command: command.clone(), env: vec![], keep_open, admin: def.admin, cwd });
        }
        if def.admin {
            return Err("admin commands cannot take arguments".into());
        }
        for (_, value) in &values {
            check_windows_value(value)?;
        }
        let names: Vec<&str> = values.iter().map(|(n, _)| *n).collect();
        let command = bind_windows(command, &names)?;
        let env = values
            .into_iter()
            .map(|(n, v)| Ok((crate::quote::variable(n)?, v)))
            .collect::<Result<_, String>>()?;
        return Ok(Prepared::Run { command, env, keep_open, admin: false, cwd });
    }

    if let Some(script) = &def.wsl {
        if distro.is_empty() {
            return Err(NO_WSL.into());
        }
        if !valid_distro(distro) {
            return Err("invalid wsl distro name".into());
        }
        for (name, value) in &mut values {
            if *name == "path" {
                *value = to_wsl_path(value).ok_or("cannot use this folder in wsl")?;
            }
        }
        let keep_open = def.terminal.unwrap_or(true);
        if values.is_empty() {
            return Ok(Prepared::Wsl { script: script.clone(), keep_open, cwd });
        }
        let pairs: Vec<(&str, &str)> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
        return Ok(Prepared::Wsl { script: bind_bash(script, &pairs)?, keep_open, cwd });
    }

    if def.open.is_some() {
        if def.admin && !values.is_empty() {
            return Err("admin commands cannot take arguments".into());
        }
        if is_link(template) {
            for (_, value) in &mut values {
                *value = encode_url_component(value);
            }
        }
        return Ok(Prepared::Open { target: insert_plain(template, &values), admin: def.admin });
    }
    Err("shortcut has no command".into())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Arg,
    Pick,
}

fn kind(def: &ShortcutDef) -> Kind {
    if def.pick.is_some() || !def.choices.is_empty() {
        Kind::Pick
    } else if template(def).contains("{arg}") {
        Kind::Arg
    } else {
        Kind::Plain
    }
}

/// One choice of a pick shortcut: a sub-folder (with its full path) or a
/// `choices` text (no path).
#[derive(Clone)]
struct Entry {
    name: String,
    path: Option<String>,
}

/// Pick entries per shortcut name, or why they could not be read.
type Entries = HashMap<String, Result<Vec<Entry>, String>>;

#[derive(Default)]
struct State {
    defs: Vec<ShortcutDef>,
    distro: String,
    entries: Entries,
    /// Bumped by `set`, so a refresh that read older definitions is dropped.
    generation: u64,
    /// Names of the built-in searches in `defs` (lowercase), as opposed to the config's own.
    builtin: HashSet<String>,
    /// How many shortcuts the config itself defines.
    own: usize,
    /// The [`Staged::ticket`] these definitions came with (0: none yet).
    ticket: u64,
}

/// New definitions, taken in order by [`ShortcutsProvider::stage`] but not
/// read from disk yet: [`ShortcutsProvider::apply`] reads their pick folders.
pub struct Staged {
    defs: Vec<ShortcutDef>,
    distro: String,
    builtin: HashSet<String>,
    own: usize,
    /// Order of staging: a set staged later always wins.
    ticket: u64,
}

/// Sub-folders of `dir`, sorted case-insensitively. Reads the disk.
fn read_folders(dir: &Path) -> Result<Vec<Entry>, String> {
    let list = std::fs::read_dir(dir).map_err(|_| format!("folder not found: {}", dir.display()))?;
    let mut out: Vec<Entry> = list
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            path: Some(e.path().to_string_lossy().into_owned()),
        })
        .collect();
    out.sort_by_cached_key(|e| e.name.to_lowercase());
    Ok(out)
}

#[cfg(test)]
thread_local! {
    /// Calls of `load_entries` on this thread (tests).
    static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How often this thread has read the pick folders (tests).
#[cfg(test)]
pub(crate) fn pick_loads() -> usize {
    LOADS.with(|n| n.get())
}

/// The entries of every pick shortcut in `defs`. Reads the disk.
fn load_entries(defs: &[ShortcutDef]) -> Entries {
    #[cfg(test)]
    LOADS.with(|n| n.set(n.get() + 1));
    defs.iter()
        .filter(|d| kind(d) == Kind::Pick)
        .map(|d| {
            let entries = match &d.pick {
                Some(dir) => read_folders(dir),
                None => {
                    let mut list: Vec<Entry> =
                        d.choices.iter().map(|c| Entry { name: c.clone(), path: None }).collect();
                    list.sort_by_cached_key(|e| e.name.to_lowercase());
                    Ok(list)
                }
            };
            (d.name.clone(), entries)
        })
        .collect()
}

/// Re-read the pick folders of the current definitions (off the lock), then
/// swap them in unless `set` replaced the definitions meanwhile.
fn refresh_state(state: &RwLock<State>) {
    let (defs, generation) = {
        let st = state.read().unwrap_or_else(|e| e.into_inner());
        (st.defs.clone(), st.generation)
    };
    let entries = load_entries(&defs);
    let mut st = state.write().unwrap_or_else(|e| e.into_inner());
    if st.generation == generation {
        st.entries = entries;
    }
}

pub struct ShortcutsProvider {
    launcher: Arc<dyn Launcher>,
    state: Arc<RwLock<State>>,
    /// A background refresh is running (at most one at a time).
    refreshing: Arc<AtomicBool>,
    /// The last [`Staged::ticket`] handed out.
    tickets: AtomicU64,
    /// This PC opens `claude:` links: the built-in `claude` uses the app.
    claude_app: AtomicBool,
}

/// Clears the in-flight flag when the background refresh ends, even by panic.
struct InFlight(Arc<AtomicBool>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ShortcutsProvider {
    pub fn new(launcher: Arc<dyn Launcher>, distro: &str) -> Arc<Self> {
        let state = State { distro: distro.to_string(), ..Default::default() };
        Arc::new(Self {
            launcher,
            state: Arc::new(RwLock::new(state)),
            refreshing: Arc::default(),
            tickets: AtomicU64::new(0),
            claude_app: AtomicBool::new(false),
        })
    }

    /// Whether this PC opens `claude:` links (the Claude app is installed).
    /// Counts for definitions staged from now on: set it before the first.
    pub fn set_claude_app(&self, installed: bool) {
        self.claude_app.store(installed, Ordering::SeqCst);
    }

    /// New definitions from the config (reload thread), with the built-in web
    /// searches added under them (`search_engine` is the config's, "" = the
    /// default). Reads the pick folders before swapping, so queries never see
    /// a half-built list. The app stages and applies in two steps (tests).
    #[cfg(test)]
    pub fn set(&self, defs: Vec<ShortcutDef>, distro: &str, search_engine: &str) {
        self.apply(self.stage(defs, distro, search_engine));
    }

    /// The first half of [`set`](Self::set), with no disk access: takes the
    /// definitions in order. Stage under the lock that orders the configs,
    /// then [`apply`](Self::apply) with that lock released.
    pub fn stage(&self, defs: Vec<ShortcutDef>, distro: &str, search_engine: &str) -> Staged {
        let own = defs.len();
        let (defs, builtin) = with_builtins(defs, search_engine, self.claude_app.load(Ordering::SeqCst));
        let ticket = self.tickets.fetch_add(1, Ordering::SeqCst) + 1;
        Staged { defs, distro: distro.to_string(), builtin, own, ticket }
    }

    /// The second half of [`set`](Self::set): reads the pick folders (no lock
    /// held), then swaps the definitions in, unless a set staged later was
    /// applied meanwhile (the last staged wins, whichever applies first).
    pub fn apply(&self, staged: Staged) {
        let entries = load_entries(&staged.defs);
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if staged.ticket < st.ticket {
            return;
        }
        let Staged { defs, distro, builtin, own, ticket } = staged;
        let generation = st.generation + 1;
        *st = State { defs, distro, entries, generation, builtin, own, ticket };
    }

    /// Re-read the pick folders (timer, and after a pick shortcut is chosen).
    pub fn refresh(&self) {
        refresh_state(&self.state);
    }

    /// Refresh on a background thread unless one is already running. True
    /// when a thread was started.
    fn spawn_refresh(&self) -> bool {
        if self.refreshing.swap(true, Ordering::AcqRel) {
            return false;
        }
        let (state, guard) = (self.state.clone(), InFlight(self.refreshing.clone()));
        std::thread::spawn(move || {
            let _guard = guard;
            refresh_state(&state);
        });
        true
    }

    fn run(&self, def: &ShortcutDef, sub: &Substitution, distro: &str) -> Result<Outcome, String> {
        match prepare(def, sub, distro)? {
            Prepared::Run { command, env, keep_open, admin, cwd } => {
                self.launcher.run_command(&Shell::Windows, &command, &env, keep_open, admin, cwd.as_deref())?
            }
            Prepared::Wsl { script, keep_open, cwd } => {
                let shell = Shell::Wsl { distro: distro.to_string() };
                self.launcher.run_command(&shell, &script, &[], keep_open, false, cwd.as_deref())?
            }
            Prepared::Open { target, admin: true } => self.launcher.open_with(&target, "", true)?,
            Prepared::Open { target, admin: false } => self.launcher.open(&target)?,
        }
        Ok(Outcome::Hide)
    }
}

/// The definition named `name` when it is of kind `want`.
fn find<'a>(defs: &'a [ShortcutDef], name: &str, want: Kind) -> Option<&'a ShortcutDef> {
    defs.iter().find(|d| d.name == name && kind(d) == want)
}

/// Shown for a `wsl` shortcut when there is no WSL to run it in.
const NO_WSL: &str = "WSL is not installed";

/// `about`, or the command when there is none.
fn describe(def: &ShortcutDef) -> String {
    if def.about.is_empty() {
        template(def).to_string()
    } else {
        def.about.clone()
    }
}

/// The row's icon key: the shortcut's own `icon` (served by the icon server;
/// the page falls back to a built-in one when it can't be read), else the
/// built-in icon of its kind.
fn icon(def: &ShortcutDef) -> String {
    if let Some(own) = def.icon.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
        return format!("file:{own}");
    }
    if def.open.is_some() {
        "builtin:web"
    } else if def.wsl.is_some() {
        "builtin:wsl"
    } else {
        "builtin:shortcut"
    }
    .to_string()
}

/// Only rows that carry no typed text or picked value can be pinned.
fn item(def: &ShortcutDef, id: String, title: String, subtitle: String, score: u32) -> ResultItem {
    let pinnable = matches!(id.split_once(':'), Some(("run" | "need" | "step", _)));
    ResultItem {
        id,
        provider: "shortcuts",
        title,
        subtitle,
        score,
        icon: icon(def),
        pinnable,
        ..Default::default()
    }
}

/// Id and subtitle of the row a shortcut shows for its own name.
fn head(def: &ShortcutDef, distro: &str) -> (String, String) {
    let n = &def.name;
    let no_wsl = def.wsl.is_some() && distro.is_empty();
    let about = || if no_wsl { NO_WSL.to_string() } else { describe(def) };
    match kind(def) {
        Kind::Plain => (format!("run:{n}"), about()),
        Kind::Arg if no_wsl => (format!("need:{n}"), about()),
        Kind::Arg => (format!("need:{n}"), format!("type: {n} <argument>")),
        Kind::Pick if no_wsl => (format!("step:{n}"), about()),
        Kind::Pick => (format!("step:{n}"), "choose…".to_string()),
    }
}

/// Entries matching `text`, best first, at most `MAX_ENTRIES`, with their
/// fuzzy score.
fn matching<'a>(entries: &'a [Entry], text: &str) -> Vec<(&'a Entry, u32)> {
    let mut found: Vec<(&Entry, u32)> =
        entries.iter().filter_map(|e| fuzzy::score(text, &e.name).map(|s| (e, s))).collect();
    found.sort_by(|(a, sa), (b, sb)| sb.cmp(sa).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    found.truncate(MAX_ENTRIES);
    found
}

impl Provider for ShortcutsProvider {
    fn name(&self) -> &'static str {
        "shortcuts"
    }

    /// The config's definitions are in (their folders are read first).
    fn ready(&self) -> bool {
        self.state.read().unwrap_or_else(|e| e.into_inner()).ticket > 0
    }

    /// `shortcut:<name>` of a pick shortcut that is currently defined.
    fn owns_scope(&self, scope: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        scope.strip_prefix("shortcut:").is_some_and(|name| find(&st.defs, name, Kind::Pick).is_some())
    }

    /// From memory only: pick entries come from the cache filled by `set`
    /// and `refresh`.
    fn query(&self, q: &Query) -> Vec<ResultItem> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let text = q.text.trim();

        if let Some(scope) = &q.scope {
            let Some(def) = scope.strip_prefix("shortcut:").and_then(|n| find(&st.defs, n, Kind::Pick)) else {
                return Vec::new();
            };
            let Some(Ok(entries)) = st.entries.get(&def.name) else { return Vec::new() };
            let entry = |e: &Entry, score: u32| {
                let id = format!("pick:{}:{}", def.name, e.name);
                // Every entry sits directly in the pick folder: no subtitle.
                item(def, id, e.name.clone(), String::new(), score)
            };
            if text.is_empty() {
                // Descending scores keep the alphabetical order through the engine's sort.
                return entries.iter().take(MAX_ENTRIES).zip(0..).map(|(e, i)| entry(e, 1000 - i)).collect();
            }
            return matching(entries, text).into_iter().map(|(e, s)| entry(e, s)).collect();
        }

        if text.is_empty() {
            return Vec::new();
        }
        // `?rust` is `? rust`: the one name that needs no space.
        let spaced;
        let text = match text.strip_prefix('?') {
            Some(rest) if !rest.is_empty() && !rest.starts_with(char::is_whitespace) => {
                spaced = format!("? {rest}");
                spaced.as_str()
            }
            _ => text,
        };
        let (first, rest) = match text.split_once(char::is_whitespace) {
            Some((first, rest)) => (first, rest.trim()),
            None => (text, ""),
        };
        let first = first.to_lowercase();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |item: ResultItem| {
            if seen.insert(item.id.clone()) {
                out.push(item);
            }
        };
        for def in &st.defs {
            let words = || std::iter::once(&def.name).chain(&def.aliases);
            let n = &def.name;
            let k = kind(def);
            // The user's own shortcut stays listed and says why it cannot run.
            let no_wsl = def.wsl.is_some() && st.distro.is_empty();
            let about = || if no_wsl { NO_WSL.to_string() } else { describe(def) };

            if let Some(score) = words().filter_map(|w| fuzzy::score(text, w)).max() {
                let (id, subtitle) = head(def, &st.distro);
                // A built-in search never outranks an app on a short prefix (`g` is Gimp, not Google).
                let score = if st.builtin.contains(&n.to_lowercase()) { score.min(BUILTIN_MAX) } else { own_name_score(score) };
                push(item(def, id, n.clone(), subtitle, score));
            }

            if rest.is_empty() || !words().any(|w| w.to_lowercase() == first) {
                continue;
            }
            match k {
                Kind::Plain => {}
                Kind::Arg => {
                    // A link after the built-in `?` is opened, not searched for.
                    let link = n == SEARCH && st.builtin.contains(SEARCH) && web_link(rest).is_some();
                    let subtitle = if link { "Open link".to_string() } else { about() };
                    push(item(def, format!("arg:{n}:{rest}"), format!("{n} {rest}"), subtitle, 1000 + BONUS))
                }
                Kind::Pick => {
                    if let Some(Ok(entries)) = st.entries.get(n) {
                        for (e, score) in matching(entries, rest) {
                            push(item(
                                def,
                                format!("pick:{n}:{}", e.name),
                                format!("{n} › {}", e.name),
                                about(),
                                score + BONUS,
                            ));
                        }
                    }
                }
            }
        }
        out
    }

    /// Only the shortcut's own rows; never one that carries typed or picked text.
    fn item(&self, id: &str) -> Option<ResultItem> {
        let (prefix, name) = id.split_once(':')?;
        let want = match prefix {
            "run" => Kind::Plain,
            "need" => Kind::Arg,
            "step" => Kind::Pick,
            _ => return None,
        };
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let def = find(&st.defs, name, want)?;
        let (id, subtitle) = head(def, &st.distro);
        Some(item(def, id, def.name.clone(), subtitle, 0))
    }

    fn activate(&self, id: &str, _modifier: Modifier) -> Result<Outcome, String> {
        let gone = || Err(GONE.to_string());
        let Some((prefix, rest)) = id.split_once(':') else { return gone() };
        // Names cannot contain `:` (config validation), so the name ends at
        // the first `:` of `rest`; the value may contain more.
        let (name, value) = match prefix {
            "run" | "need" | "step" => (rest, None),
            "arg" | "pick" => match rest.split_once(':') {
                Some((name, value)) => (name, Some(value)),
                None => return gone(),
            },
            _ => return gone(),
        };
        let want = match prefix {
            "run" => Kind::Plain,
            "need" | "arg" => Kind::Arg,
            _ => Kind::Pick,
        };
        // Copy only this shortcut (and, for a pick, its one entry), then drop
        // the lock before starting anything: a launch can block (UAC prompt)
        // while the config reloads.
        let (def, distro, entry) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let Some(def) = find(&st.defs, name, want) else { return gone() };
            // A link after the built-in `?`: open it instead of searching for it.
            let link = (prefix == "arg" && name == SEARCH && st.builtin.contains(SEARCH))
                .then(|| value.and_then(web_link))
                .flatten();
            if let Some(link) = link {
                drop(st);
                self.launcher.open(&link)?;
                return Ok(Outcome::Hide);
            }
            let entry: Option<Result<Option<Entry>, String>> = st.entries.get(name).map(|r| match r {
                Ok(list) => Ok(value.and_then(|v| list.iter().find(|e| e.name == v).cloned())),
                Err(e) => Err(e.clone()),
            });
            (def.clone(), st.distro.clone(), entry)
        };

        match prefix {
            "run" => self.run(&def, &Substitution::default(), &distro),
            "need" => Ok(Outcome::Fill { text: format!("{} ", def.name) }),
            "arg" => {
                let sub = Substitution { arg: value.map(str::to_string), ..Default::default() };
                self.run(&def, &sub, &distro)
            }
            "step" => {
                // Folders may have changed since the last refresh.
                self.spawn_refresh();
                if let Some(Err(e)) = entry {
                    return Err(e);
                }
                Ok(Outcome::Step { prompt: def.name.clone(), scope: format!("shortcut:{}", def.name) })
            }
            _ => {
                let entry = match entry {
                    Some(Ok(Some(entry))) => entry,
                    Some(Ok(None)) => return Err(CHOICE_GONE.into()),
                    Some(Err(e)) => return Err(e),
                    None => return gone(),
                };
                // The cached list can be up to one refresh old.
                if entry.path.as_deref().is_some_and(|p| !Path::new(p).is_dir()) {
                    self.spawn_refresh();
                    return Err(CHOICE_GONE.into());
                }
                let sub = Substitution { name: Some(entry.name), path: entry.path, arg: None };
                self.run(&def, &sub, &distro)
            }
        }
    }

    /// The shortcut's name, plus the entry for picks. Typed arguments are
    /// never part of the key.
    fn rank_key(&self, id: &str) -> Option<String> {
        let (prefix, rest) = id.split_once(':')?;
        let key = match prefix {
            "run" | "need" | "step" => rest.to_string(),
            "arg" => rest.split_once(':')?.0.to_string(),
            "pick" => {
                let (name, entry) = rest.split_once(':')?;
                format!("{name}/{entry}")
            }
            _ => return None,
        };
        (!key.is_empty()).then_some(key)
    }

    fn help(&self) -> Vec<HelpLine> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let own_line = HelpLine {
            example: "your shortcuts".into(),
            about: "define your own commands in the config (type: flick config)".into(),
            fill: "flick config".into(),
        };
        // The line stays until the config defines a shortcut of its own.
        (st.own == 0)
            .then_some(own_line)
            .into_iter()
            .chain(st.defs.iter().map(|def| {
                let n = &def.name;
                let example = match kind(def) {
                    Kind::Plain => n.clone(),
                    Kind::Arg => format!("{n} <argument>"),
                    Kind::Pick => format!("{n} …"),
                };
                HelpLine { example, about: describe(def), fill: format!("{n} ") }
            }))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::testing::RecordingLauncher;

    // ---- helpers -----------------------------------------------------------

    fn base(name: &str) -> ShortcutDef {
        ShortcutDef {
            name: name.into(),
            aliases: vec![],
            about: String::new(),
            run: None,
            wsl: None,
            open: None,
            terminal: None,
            admin: false,
            pick: None,
            choices: vec![],
            icon: None,
        }
    }

    fn run(name: &str, cmd: &str) -> ShortcutDef {
        ShortcutDef { run: Some(cmd.into()), ..base(name) }
    }

    fn wsl(name: &str, cmd: &str) -> ShortcutDef {
        ShortcutDef { wsl: Some(cmd.into()), ..base(name) }
    }

    fn open(name: &str, target: &str) -> ShortcutDef {
        ShortcutDef { open: Some(target.into()), ..base(name) }
    }

    fn picker(def: ShortcutDef, dir: &Path) -> ShortcutDef {
        ShortcutDef { pick: Some(dir.to_path_buf()), ..def }
    }

    fn setup(defs: Vec<ShortcutDef>) -> (Arc<ShortcutsProvider>, Arc<RecordingLauncher>) {
        let rec = Arc::new(RecordingLauncher::default());
        let p = ShortcutsProvider::new(rec.clone(), "Debian");
        p.set(defs, "Debian", "");
        (p, rec)
    }

    fn q(text: &str) -> Query {
        Query { text: text.into(), scope: None }
    }

    fn scoped(scope: &str, text: &str) -> Query {
        Query { text: text.into(), scope: Some(scope.into()) }
    }

    fn ids(items: &[ResultItem]) -> Vec<String> {
        items.iter().map(|i| i.id.clone()).collect()
    }

    fn titles(items: &[ResultItem]) -> Vec<String> {
        items.iter().map(|i| i.title.clone()).collect()
    }

    /// Sub-folders `Alpha`, `beta`, `gamma` and a file that is not a choice.
    fn projects() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for d in ["beta", "Alpha", "gamma"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        dir
    }

    fn full(dir: &Path, entry: &str) -> String {
        dir.join(entry).to_string_lossy().into_owned()
    }

    fn sub_name(v: &str) -> Substitution {
        Substitution { name: Some(v.into()), ..Default::default() }
    }

    #[test]
    fn item_never_rebuilds_typed_text() {
        let dir = projects();
        let (p, _) = setup(vec![
            run("hello", "notepad"),
            ShortcutDef { run: Some("x {arg}".into()), ..base("search") },
            picker(run("proj", "code"), dir.path()),
            open("web", "https://example.com"),
        ]);
        let r = p.item("run:hello").unwrap();
        assert_eq!((r.title.as_str(), r.icon.as_str(), r.pinnable, r.score), ("hello", "builtin:shortcut", true, 0));
        assert_eq!(p.item("run:web").unwrap().icon, "builtin:web");
        assert_eq!(p.item("need:search").unwrap().subtitle, "type: search <argument>");
        assert!(p.item("step:proj").is_some());
        assert!(p.item("arg:search:secret").is_none());
        assert!(p.item("pick:proj:x").is_none());
        assert!(p.item("run:search").is_none());
        // Rows with typed or picked text are not pinnable.
        assert!(!p.query(&q("search secret")).iter().find(|r| r.id.starts_with("arg:")).unwrap().pinnable);
    }

    // ---- plain ---------------------------------------------------------------

    #[test]
    fn plain_shortcut_runs_its_command() {
        let (p, rec) = setup(vec![ShortcutDef { about: "say hi".into(), ..run("hello", "notepad") }]);
        assert_eq!(p.name(), "shortcuts");
        let r = p.query(&q("hel"));
        assert_eq!(ids(&r), vec!["run:hello"]);
        assert_eq!(r[0].title, "hello");
        assert_eq!(r[0].subtitle, "say hi");
        assert_eq!(r[0].provider, "shortcuts");
        assert!(!r[0].confirm);
        assert_eq!(p.activate("run:hello", Modifier::None), Ok(Outcome::Hide));
        assert_eq!(rec.calls(), vec!["run_command Windows env=[] keep=false elevated=false cwd=-: notepad"]);
    }

    #[test]
    fn subtitle_falls_back_to_the_command() {
        let (p, _) = setup(vec![run("hello", "notepad")]);
        assert_eq!(p.query(&q("hello"))[0].subtitle, "notepad");
    }

    #[test]
    fn plain_command_is_passed_unchanged_with_terminal_and_admin() {
        let def = ShortcutDef { terminal: Some(true), admin: true, ..run("x", "echo hi! & dir") };
        assert_eq!(
            prepare(&def, &Substitution::default(), "Debian"),
            Ok(Prepared::Run { command: "echo hi! & dir".into(), env: vec![], keep_open: true, admin: true, cwd: None })
        );
        let (p, rec) = setup(vec![def]);
        p.activate("run:x", Modifier::None).unwrap();
        assert_eq!(rec.calls(), vec!["run_command Windows env=[] keep=true elevated=true cwd=-: echo hi! & dir"]);
    }

    #[test]
    fn empty_text_gives_nothing() {
        let (p, _) = setup(vec![run("hello", "notepad")]);
        assert!(p.query(&q("")).is_empty());
        assert!(p.query(&q("   ")).is_empty());
    }

    #[test]
    fn its_whole_name_puts_the_shortcut_above_an_open_window_that_starts_with_it() {
        // `todo` against a ToDo Planer window: a prefix match with the window
        // bonus and the most a learned pick can add.
        let (p, _) = setup(vec![ShortcutDef { aliases: vec!["td".into()], ..run("todo", "notepad") }]);
        let window = fuzzy::score("todo", "ToDo Planer").unwrap() + crate::providers::windows::WINDOW_BONUS + 300;
        assert!(p.query(&q("todo"))[0].score > window);
        assert!(p.query(&q("td"))[0].score > window, "an alias in full too");
        // Only part of the name: just above an equal match elsewhere, as before.
        assert_eq!(p.query(&q("tod"))[0].score, 900 + 50);
    }

    #[test]
    fn alias_finds_the_shortcut() {
        let (p, _) = setup(vec![ShortcutDef { aliases: vec!["np".into()], ..run("notepad", "notepad") }]);
        let r = p.query(&q("np"));
        assert_eq!(ids(&r), vec!["run:notepad"]);
        assert_eq!(r[0].title, "notepad");
        assert!(r[0].score > 1000 + crate::providers::windows::WINDOW_BONUS + 300);
    }

    #[test]
    fn shortcut_outscores_equal_app_match() {
        let (p, _) = setup(vec![run("hello", "notepad")]);
        let r = p.query(&q("hel"));
        assert_eq!(r[0].score, fuzzy::score("hel", "hello").unwrap() + 50);
    }

    #[test]
    fn launcher_error_is_returned_unchanged() {
        let (p, rec) = setup(vec![run("hello", "notepad")]);
        rec.fail_next("file not found");
        assert_eq!(p.activate("run:hello", Modifier::None), Err("file not found".to_string()));
    }

    // ---- arg -----------------------------------------------------------------

    #[test]
    fn arg_shortcut_without_text_fills_the_name() {
        let (p, rec) = setup(vec![run("search", "prog {arg}")]);
        let r = p.query(&q("search"));
        assert_eq!(ids(&r), vec!["need:search"]);
        assert_eq!(r[0].title, "search");
        assert_eq!(r[0].subtitle, "type: search <argument>");
        assert_eq!(
            p.activate("need:search", Modifier::None),
            Ok(Outcome::Fill { text: "search ".into() })
        );
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn arg_shortcut_runs_with_bound_argument() {
        let (p, rec) = setup(vec![ShortcutDef { aliases: vec!["s".into()], ..run("search", "prog {arg}") }]);
        let r = p.query(&q("S a & b"));
        assert_eq!(ids(&r), vec!["arg:search:a & b"]);
        assert_eq!(r[0].title, "search a & b");
        assert_eq!(r[0].subtitle, "prog {arg}");
        assert_eq!(r[0].score, 1050);
        assert_eq!(p.activate("arg:search:a & b", Modifier::None), Ok(Outcome::Hide));
        assert_eq!(
            rec.calls(),
            vec![r#"run_command Windows env=[FLICK_ARG=a & b] keep=false elevated=false cwd=-: prog "!FLICK_ARG!""#]
        );
    }

    #[test]
    fn argument_with_a_quote_is_refused_and_nothing_runs() {
        let (p, rec) = setup(vec![run("search", "prog {arg}")]);
        let id = r#"arg:search:x" & calc & ""#;
        assert_eq!(ids(&p.query(&q(r#"search x" & calc & ""#))), vec![id]);
        assert_eq!(
            p.activate(id, Modifier::None),
            Err(r#"cannot pass text containing " or % to this command"#.to_string())
        );
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn argument_may_contain_colons() {
        let (p, rec) = setup(vec![run("search", "prog {arg}")]);
        p.activate("arg:search:a:b:c", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec![r#"run_command Windows env=[FLICK_ARG=a:b:c] keep=false elevated=false cwd=-: prog "!FLICK_ARG!""#]
        );
    }

    #[test]
    fn admin_with_a_value_is_refused_by_prepare() {
        let def = ShortcutDef { admin: true, ..run("x", "prog {arg}") };
        let sub = Substitution { arg: Some("a".into()), ..Default::default() };
        assert_eq!(prepare(&def, &sub, "Debian"), Err("admin commands cannot take arguments".to_string()));
    }

    // ---- pick ----------------------------------------------------------------

    #[test]
    fn pick_shortcut_steps_into_its_scope() {
        let dir = projects();
        let (p, rec) = setup(vec![picker(run("proj", "code {path}"), dir.path()), run("search", "p {arg}")]);
        let r = p.query(&q("proj"));
        assert_eq!(ids(&r), vec!["step:proj"]);
        assert_eq!(r[0].subtitle, "choose…");
        assert_eq!(
            p.activate("step:proj", Modifier::None),
            Ok(Outcome::Step { prompt: "proj".into(), scope: "shortcut:proj".into() })
        );
        assert!(p.owns_scope("shortcut:proj"));
        assert!(!p.owns_scope("shortcut:search"));
        assert!(!p.owns_scope("shortcut:other"));
        assert!(!p.owns_scope("proj"));
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn scope_lists_subfolders_alphabetically() {
        let dir = projects();
        let (p, _) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        let r = p.query(&scoped("shortcut:proj", ""));
        assert_eq!(titles(&r), vec!["Alpha", "beta", "gamma"]);
        assert_eq!(ids(&r), vec!["pick:proj:Alpha", "pick:proj:beta", "pick:proj:gamma"]);
        // Every entry sits directly in the pick folder: its path adds nothing.
        assert!(r.iter().all(|i| i.subtitle.is_empty()), "{r:?}");
        // The engine sorts by score: keep the alphabetical order.
        assert!(r[0].score > r[1].score && r[1].score > r[2].score);
    }

    #[test]
    fn scope_filters_by_text() {
        let dir = projects();
        let (p, _) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        assert_eq!(titles(&p.query(&scoped("shortcut:proj", "gam"))), vec!["gamma"]);
        assert!(p.query(&scoped("shortcut:proj", "zzz")).is_empty());
        assert!(p.query(&scoped("shortcut:other", "")).is_empty());
    }

    #[test]
    fn scope_returns_at_most_50_entries_best_first() {
        let choices: Vec<String> = (0..80).map(|i| format!("item{i:02}")).collect();
        let mut def = run("c", "echo {name}");
        def.choices = choices;
        def.choices.push("best".into());
        let (p, _) = setup(vec![def]);
        assert_eq!(p.query(&scoped("shortcut:c", "")).len(), 50);
        let r = p.query(&scoped("shortcut:c", "item"));
        assert_eq!(r.len(), 50);
        let r = p.query(&scoped("shortcut:c", "best"));
        assert_eq!(titles(&r)[0], "best");
    }

    #[test]
    fn choices_are_entries_without_a_path() {
        let mut def = run("c", "echo {name}");
        def.choices = vec!["zeta".into(), "Eta".into()];
        let (p, rec) = setup(vec![def]);
        let r = p.query(&scoped("shortcut:c", ""));
        assert_eq!(titles(&r), vec!["Eta", "zeta"]);
        assert_eq!(r[0].subtitle, "");
        p.activate("pick:c:zeta", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec![r#"run_command Windows env=[FLICK_NAME=zeta] keep=false elevated=false cwd=-: echo "!FLICK_NAME!""#]
        );
    }

    #[test]
    fn inline_pick_lists_matches_after_the_name() {
        let dir = projects();
        let (p, rec) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        let r = p.query(&q("proj be"));
        assert_eq!(ids(&r), vec!["pick:proj:beta"]);
        assert_eq!(r[0].title, "proj › beta");
        assert_eq!(r[0].subtitle, "code {path}");
        assert_eq!(r[0].score, fuzzy::score("be", "beta").unwrap() + 50);
        assert_eq!(p.activate("pick:proj:beta", Modifier::None), Ok(Outcome::Hide));
        assert_eq!(
            rec.calls(),
            vec![format!(
                r#"run_command Windows env=[FLICK_PATH={beta}] keep=false elevated=false cwd={beta}: code "!FLICK_PATH!""#,
                beta = full(dir.path(), "beta")
            )]
        );
    }

    #[test]
    fn ids_are_never_duplicated() {
        // The whole text matches the shortcut and its first word names it.
        let mut def = ShortcutDef { aliases: vec!["pr".into()], ..run("proj", "echo {name}") };
        def.choices = vec!["proj".into(), "other".into()];
        let (p, _) = setup(vec![def]);
        let r = p.query(&q("proj proj"));
        assert_eq!(ids(&r), vec!["step:proj", "pick:proj:proj"]);
        let unique: HashSet<String> = ids(&r).into_iter().collect();
        assert_eq!(unique.len(), r.len());
    }

    #[test]
    fn picked_folder_with_spaces_and_umlauts_is_passed_intact() {
        let dir = tempfile::tempdir().unwrap();
        let name = "Résumé & more";
        std::fs::create_dir(dir.path().join(name)).unwrap();
        let path = full(dir.path(), name);
        let sub = Substitution { name: Some(name.into()), path: Some(path.clone()), arg: None };

        let win = picker(run("code", "code {path}"), dir.path());
        assert_eq!(
            prepare(&win, &sub, "Debian"),
            Ok(Prepared::Run {
                command: r#"code "!FLICK_PATH!""#.into(),
                env: vec![("FLICK_PATH".into(), path.clone())],
                keep_open: false,
                admin: false,
                cwd: Some(path.clone()),
            })
        );

        let lin = picker(wsl("ls", "ls {path}"), dir.path());
        let Ok(Prepared::Wsl { script, keep_open: true, cwd }) = prepare(&lin, &sub, "Debian") else {
            panic!("not a wsl script")
        };
        // The Windows path: wsl.exe translates its own working directory.
        assert_eq!(cwd.as_deref(), Some(path.as_str()));
        let wsl_path = to_wsl_path(&path).unwrap();
        assert!(wsl_path.starts_with("/mnt/") && wsl_path.ends_with("/Résumé & more"), "{wsl_path}");
        let assignment = format!("FLICK_PATH='{wsl_path}'; ");
        assert!(script.starts_with(&assignment), "{script}");
        assert_eq!(&script[assignment.len()..], r#"ls "${FLICK_PATH}""#);

        // The same through the provider.
        let (p, rec) = setup(vec![win, ShortcutDef { name: "lsw".into(), ..lin }]);
        p.activate(&format!("pick:code:{name}"), Modifier::None).unwrap();
        p.activate(&format!("pick:lsw:{name}"), Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec![
                format!(r#"run_command Windows env=[FLICK_PATH={path}] keep=false elevated=false cwd={path}: code "!FLICK_PATH!""#),
                format!(r#"run_command Wsl(Debian) env=[] keep=true elevated=false cwd={path}: {script}"#),
            ]
        );
    }

    #[test]
    fn pick_shortcut_starts_in_the_picked_folder_others_in_the_default() {
        let dir = projects();
        let beta = full(dir.path(), "beta");
        let mut choice = run("c", "echo {name}");
        choice.choices = vec!["zeta".into()];
        let (p, rec) = setup(vec![
            picker(run("here", "echo %CD%"), dir.path()),
            picker(wsl("lsw", "pwd"), dir.path()),
            choice,
            run("plain", "notepad"),
        ]);
        p.activate("pick:here:beta", Modifier::None).unwrap();
        p.activate("pick:lsw:beta", Modifier::None).unwrap();
        p.activate("pick:c:zeta", Modifier::None).unwrap();
        p.activate("run:plain", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec![
                format!("run_command Windows env=[] keep=false elevated=false cwd={beta}: echo %CD%"),
                format!("run_command Wsl(Debian) env=[] keep=true elevated=false cwd={beta}: pwd"),
                r#"run_command Windows env=[FLICK_NAME=zeta] keep=false elevated=false cwd=-: echo "!FLICK_NAME!""#
                    .to_string(),
                "run_command Windows env=[] keep=false elevated=false cwd=-: notepad".to_string(),
            ]
        );
    }

    #[test]
    fn user_quoted_placeholder_keeps_one_pair_of_quotes() {
        let def = picker(run("code", r#"code "{path}""#), Path::new("C:/p"));
        let sub = Substitution { path: Some(r"C:\p\a b".into()), ..Default::default() };
        let Ok(Prepared::Run { command, .. }) = prepare(&def, &sub, "Debian") else { panic!() };
        assert_eq!(command, r#"code "!FLICK_PATH!""#);
    }

    #[test]
    fn folder_outside_a_drive_cannot_be_used_in_wsl() {
        let def = picker(wsl("ls", "ls {path}"), Path::new(r"\\server\share"));
        let sub = Substitution { path: Some(r"\\server\share\x".into()), ..Default::default() };
        assert_eq!(prepare(&def, &sub, "Debian"), Err("cannot use this folder in wsl".to_string()));
    }

    #[test]
    fn missing_pick_folder_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        let (p, rec) = setup(vec![picker(run("proj", "code {path}"), &missing)]);
        assert_eq!(ids(&p.query(&q("proj"))), vec!["step:proj"]);
        assert!(p.query(&q("proj x")).is_empty());
        assert!(p.query(&scoped("shortcut:proj", "")).is_empty());
        assert_eq!(
            p.activate("step:proj", Modifier::None),
            Err(format!("folder not found: {}", missing.display()))
        );
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn entry_no_longer_in_the_list_is_an_error() {
        let dir = projects();
        let (p, rec) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        assert_eq!(p.activate("pick:proj:..", Modifier::None), Err("choice no longer exists".to_string()));
        assert_eq!(p.activate("pick:proj:delta", Modifier::None), Err("choice no longer exists".to_string()));
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn no_disk_access_in_query() {
        let dir = projects();
        let root = dir.path().to_path_buf();
        let (p, _) = setup(vec![picker(run("proj", "code {path}"), &root)]);
        p.refresh();
        drop(dir); // deletes the folder
        assert!(!root.exists());
        assert_eq!(titles(&p.query(&scoped("shortcut:proj", ""))), vec!["Alpha", "beta", "gamma"]);
        assert_eq!(ids(&p.query(&q("proj al"))), vec!["pick:proj:Alpha"]);
        // A refresh then picks up the change.
        p.refresh();
        assert!(p.query(&scoped("shortcut:proj", "")).is_empty());
    }

    #[test]
    fn refresh_picks_up_new_folders() {
        let dir = projects();
        let (p, _) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        std::fs::create_dir(dir.path().join("delta")).unwrap();
        assert_eq!(p.query(&scoped("shortcut:proj", "")).len(), 3);
        p.refresh();
        assert_eq!(p.query(&scoped("shortcut:proj", "")).len(), 4);
    }

    #[test]
    fn stage_reads_nothing_and_apply_reads_the_folders_once() {
        let dir = projects();
        let (p, _) = setup(vec![]);
        let before = pick_loads();
        let staged = p.stage(vec![picker(run("proj", "code {path}"), dir.path())], "Debian", "");
        assert_eq!(pick_loads(), before);
        // Read at apply time: a folder made after staging is listed.
        std::fs::create_dir(dir.path().join("delta")).unwrap();
        p.apply(staged);
        assert_eq!(pick_loads(), before + 1);
        assert_eq!(p.query(&scoped("shortcut:proj", "")).len(), 4);
    }

    #[test]
    fn a_later_staged_set_wins_even_when_applied_first() {
        let (p, _) = setup(vec![]);
        let older = p.stage(vec![run("old", "notepad")], "Debian", "");
        let newer = p.stage(vec![run("new", "notepad")], "Debian", "");
        p.apply(newer);
        p.apply(older);
        assert!(p.query(&q("old")).is_empty());
        assert_eq!(ids(&p.query(&q("new"))), vec!["run:new"]);
        // A refresh keeps them.
        p.refresh();
        assert_eq!(ids(&p.query(&q("new"))), vec!["run:new"]);
    }

    // ---- wsl / open ------------------------------------------------------

    #[test]
    fn wsl_shortcut_defaults_to_open_terminal() {
        let (p, rec) = setup(vec![
            wsl("upgrade", "sudo apt upgrade"),
            ShortcutDef { terminal: Some(false), ..wsl("up", "apt update") },
        ]);
        p.activate("run:upgrade", Modifier::None).unwrap();
        p.activate("run:up", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec![
                "run_command Wsl(Debian) env=[] keep=true elevated=false cwd=-: sudo apt upgrade",
                "run_command Wsl(Debian) env=[] keep=false elevated=false cwd=-: apt update",
            ]
        );
    }

    #[test]
    fn wsl_shortcut_without_wsl_says_so() {
        assert_eq!(
            prepare(&wsl("v", "x"), &Substitution::default(), ""),
            Err("WSL is not installed".to_string())
        );
    }

    #[test]
    fn wsl_shortcut_is_listed_but_explains_itself_without_wsl() {
        let (p, rec) = setup(vec![wsl("upgrade", "x"), run("calc", "calc.exe")]);
        p.set(vec![wsl("upgrade", "x"), run("calc", "calc.exe")], "", "");
        assert_eq!(p.query(&Query { text: "upgrade".into(), scope: None })[0].subtitle, "WSL is not installed");
        assert_eq!(p.query(&Query { text: "calc".into(), scope: None })[0].subtitle, "calc.exe");
        assert_eq!(p.help().len(), 2 + builtin_shortcuts("", false).len());
        assert_eq!(p.activate("run:upgrade", Modifier::None), Err("WSL is not installed".to_string()));
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn set_changes_the_distro() {
        let (p, rec) = setup(vec![wsl("upgrade", "x")]);
        p.set(vec![wsl("upgrade", "x")], "Ubuntu", "");
        p.activate("run:upgrade", Modifier::None).unwrap();
        assert_eq!(rec.calls(), vec!["run_command Wsl(Ubuntu) env=[] keep=true elevated=false cwd=-: x"]);
        assert_eq!(prepare(&wsl("v", "x"), &Substitution::default(), "a b"), Err("invalid wsl distro name".to_string()));
    }

    #[test]
    fn wsl_shortcut_value_never_appears_outside_its_assignment() {
        let value = "$(echo INJECTED)";
        let mut def = wsl("w", r#"echo "$(basename "{name}")""#);
        def.choices = vec![value.into()];
        let Ok(Prepared::Wsl { script, .. }) = prepare(&def, &sub_name(value), "Debian") else { panic!() };
        let assignment = "FLICK_NAME='$(echo INJECTED)'; ";
        assert!(script.starts_with(assignment), "{script}");
        assert_eq!(script.matches(value).count(), 1, "{script}");
        assert_eq!(&script[assignment.len()..], r#"echo "$(basename "${FLICK_NAME}")""#);

        let (p, rec) = setup(vec![def]);
        p.activate(&format!("pick:w:{value}"), Modifier::None).unwrap();
        assert_eq!(rec.calls(), vec![format!("run_command Wsl(Debian) env=[] keep=true elevated=false cwd=-: {script}")]);
    }

    #[test]
    fn url_components_are_percent_encoded() {
        assert_eq!(encode_url_component("a b"), "a%20b");
        assert_eq!(encode_url_component("c++"), "c%2B%2B");
        assert_eq!(encode_url_component("a&b=c"), "a%26b%3Dc");
        assert_eq!(encode_url_component("#x"), "%23x");
        assert_eq!(encode_url_component("Résumé"), "R%C3%A9sum%C3%A9");
        assert_eq!(encode_url_component("AZaz09-._~"), "AZaz09-._~");
        assert_eq!(encode_url_component("/?%"), "%2F%3F%25");
        assert_eq!(encode_url_component(""), "");
    }

    #[test]
    fn open_url_shortcut_encodes_values() {
        let (p, rec) = setup(vec![
            open("web", "https://example.com/search?q={arg}"),
            open("old", "HTTP://example.com/{arg}"),
        ]);
        p.activate("arg:web:a b", Modifier::None).unwrap();
        p.activate("arg:old:c++ & #x", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec!["open https://example.com/search?q=a%20b", "open HTTP://example.com/c%2B%2B%20%26%20%23x"]
        );
    }

    #[test]
    fn open_path_shortcut_inserts_values_as_plain_text() {
        let (p, rec) = setup(vec![
            open("note", "C:/notes/{arg}.txt"),
            open("mail", "mailto:{arg}"),
            ShortcutDef { admin: true, ..open("adm", "C:/tools/x.exe") },
        ]);
        p.activate("arg:note:a b & c", Modifier::None).unwrap();
        p.activate("arg:mail:x y", Modifier::None).unwrap();
        p.activate("run:adm", Modifier::None).unwrap();
        assert_eq!(
            rec.calls(),
            vec!["open C:/notes/a b & c.txt", "open mailto:x y", "open_with C:/tools/x.exe elevated=true: "]
        );
        // One pass: a value that looks like a placeholder stays as it is.
        let def = picker(open("o", "x/{name}/{path}"), Path::new("C:/p"));
        let sub = Substitution { name: Some("{path}".into()), path: Some("P".into()), arg: None };
        assert_eq!(prepare(&def, &sub, "Debian"), Ok(Prepared::Open { target: "x/{path}/P".into(), admin: false }));
    }

    #[test]
    fn admin_open_with_a_value_is_refused_by_prepare() {
        let def = ShortcutDef { admin: true, ..open("x", "https://e.com/{arg}") };
        let sub = Substitution { arg: Some("a".into()), ..Default::default() };
        assert_eq!(prepare(&def, &sub, "Debian"), Err("admin commands cannot take arguments".to_string()));
    }

    #[test]
    fn picked_folder_removed_since_refresh_is_an_error_and_refreshes() {
        let dir = projects();
        let (p, rec) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        std::fs::remove_dir(dir.path().join("beta")).unwrap();
        assert_eq!(p.activate("pick:proj:beta", Modifier::None), Err("choice no longer exists".to_string()));
        assert!(rec.calls().is_empty());
        // The background refresh drops it from the list.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while p.query(&scoped("shortcut:proj", "")).len() != 2 {
            assert!(std::time::Instant::now() < deadline, "no refresh");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn at_most_one_background_refresh_runs() {
        let dir = projects();
        let (p, _) = setup(vec![picker(run("proj", "code {path}"), dir.path())]);
        {
            // Hold the state so the first refresh cannot finish.
            let _held = p.state.write().unwrap();
            assert!(p.spawn_refresh());
            assert!(!p.spawn_refresh());
            assert!(!p.spawn_refresh());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !p.spawn_refresh() {
            assert!(std::time::Instant::now() < deadline, "refresh never finished");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn missing_value_is_an_error() {
        let mut def = run("c", "echo {path}");
        def.choices = vec!["a".into()];
        assert_eq!(prepare(&def, &sub_name("a"), "Debian"), Err("nothing to put in {path}".to_string()));
    }

    // ---- ids, ranking, help ------------------------------------------------

    #[test]
    fn removed_shortcut_id_is_an_error() {
        let dir = projects();
        let (p, rec) = setup(vec![
            run("hello", "notepad"),
            run("search", "p {arg}"),
            picker(run("proj", "code {path}"), dir.path()),
        ]);
        p.set(vec![], "Debian", "");
        let gone = Err(GONE.to_string());
        for id in ["run:hello", "need:search", "arg:search:x", "step:proj", "pick:proj:beta", "garbage", "", "run:"] {
            assert_eq!(p.activate(id, Modifier::None), gone, "{id}");
        }
        assert!(!p.owns_scope("shortcut:proj"));
        // An id of the wrong kind for the current definition is gone too.
        p.set(vec![run("hello", "p {arg}")], "Debian", "");
        assert_eq!(p.activate("run:hello", Modifier::None), gone);
        assert_eq!(p.activate("step:hello", Modifier::None), gone);
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn rank_keys_never_contain_typed_text() {
        let (p, _) = setup(vec![]);
        assert_eq!(p.rank_key("run:hello").as_deref(), Some("hello"));
        assert_eq!(p.rank_key("need:search").as_deref(), Some("search"));
        assert_eq!(p.rank_key("step:proj").as_deref(), Some("proj"));
        assert_eq!(p.rank_key("arg:search:my secret text").as_deref(), Some("search"));
        assert_eq!(p.rank_key("arg:search:a:b").as_deref(), Some("search"));
        assert_eq!(p.rank_key("pick:proj:beta").as_deref(), Some("proj/beta"));
        assert_eq!(p.rank_key("garbage"), None);
    }

    #[test]
    fn help_lists_each_shortcut() {
        let dir = projects();
        let (p, _) = setup(vec![
            ShortcutDef { about: "say hi".into(), ..run("hello", "notepad") },
            run("search", "p {arg}"),
            picker(run("proj", "code {path}"), dir.path()),
        ]);
        let line = |e: &str, a: &str, f: &str| HelpLine { example: e.into(), about: a.into(), fill: f.into() };
        assert_eq!(
            p.help(),
            vec![
                line("hello", "say hi", "hello "),
                line("search <argument>", "p {arg}", "search "),
                line("proj …", "code {path}", "proj "),
                line("? <argument>", "Web search", "? "),
                line("g <argument>", "Search Google", "g "),
                line("yt <argument>", "Search YouTube", "yt "),
                line("gh <argument>", "Search GitHub", "gh "),
                line("claude <argument>", "Ask Claude", "claude "),
            ]
        );
    }

    fn opened(rec: &RecordingLauncher) -> Vec<String> {
        rec.calls()
    }

    fn open_row(p: &ShortcutsProvider, text: &str) -> ResultItem {
        p.query(&q(text)).into_iter().find(|i| i.id.starts_with("arg:")).expect("an argument row")
    }

    #[test]
    fn a_link_after_the_search_mark_is_opened_not_searched_for() {
        assert_eq!(web_link("https://example.com/a?b=c#d").as_deref(), Some("https://example.com/a?b=c#d"));
        assert_eq!(web_link(" HTTP://Example.com ").as_deref(), Some("HTTP://Example.com"));
        assert_eq!(web_link("www.example.com/x").as_deref(), Some("https://www.example.com/x"));
        for not in ["rust lang", "https://example.com and more", "example.com", "node.js", "https://", "https://x", "file:///C:/x", "javascript:alert(1)", "www.", ""] {
            assert_eq!(web_link(not), None, "{not}");
        }
        let (p, rec) = setup(vec![]);
        for text in ["? https://example.com/page?x=1", "?https://example.com/page?x=1"] {
            let row = open_row(&p, text);
            assert_eq!(row.subtitle, "Open link");
            assert_eq!(p.activate(&row.id, Modifier::None), Ok(Outcome::Hide));
        }
        p.activate(&open_row(&p, "? www.example.com").id, Modifier::None).unwrap();
        let calls = opened(&rec).join("
");
        assert_eq!(calls.matches("https://example.com/page?x=1").count(), 2, "{calls}");
        assert!(calls.contains("https://www.example.com"), "{calls}");
        assert!(!calls.contains("duckduckgo"), "{calls}");
        // Words are still searched for, and the other searches search for a link too.
        assert_eq!(open_row(&p, "? example").subtitle, "Web search");
        p.activate(&open_row(&p, "g https://example.com").id, Modifier::None).unwrap();
        assert!(opened(&rec).join("
").contains("google.com/search?q=https%3A%2F%2Fexample.com"));
        // Your own shortcut named `?` does what you wrote.
        let (p, rec) = setup(vec![open("?", "https://mine.example/find?q={arg}")]);
        p.activate(&open_row(&p, "? https://example.com").id, Modifier::None).unwrap();
        assert!(opened(&rec).join("
").contains("mine.example/find?q=https%3A%2F%2Fexample.com"));
    }

    #[test]
    fn builtin_search_shortcuts() {
        let (p, rec) = setup(vec![]);
        for text in ["? rust lang", "?rust lang"] {
            let row = open_row(&p, text);
            assert_eq!(row.id, "arg:?:rust lang");
            assert_eq!(p.rank_key(&row.id).as_deref(), Some("?"));
            assert!(!row.pinnable);
            p.activate(&row.id, Modifier::None).unwrap();
        }
        p.activate(&open_row(&p, "g cats").id, Modifier::None).unwrap();
        p.activate(&open_row(&p, "yt a b").id, Modifier::None).unwrap();
        p.activate(&open_row(&p, "gh x/y").id, Modifier::None).unwrap();
        let calls = opened(&rec).join("\n");
        assert_eq!(calls.matches("https://duckduckgo.com/?q=rust%20lang").count(), 2, "{calls}");
        assert!(calls.contains("https://www.google.com/search?q=cats"), "{calls}");
        assert!(calls.contains("https://www.youtube.com/results?search_query=a%20b"), "{calls}");
        assert!(calls.contains("https://github.com/search?q=x%2Fy"), "{calls}");
        // `?` alone steps nowhere: the name row asks for an argument.
        assert_eq!(p.query(&q("?"))[0].id, "need:?");
        // Only `?` needs no space.
        assert!(p.query(&q("grust")).iter().all(|i| !i.id.starts_with("arg:")));
    }

    #[test]
    fn a_shortcut_with_an_icon_shows_it_and_others_keep_the_builtin() {
        let own = ShortcutDef { icon: Some(r"C:\icons\docs.png".into()), ..open("docs", "https://example.com") };
        let app = ShortcutDef { icon: Some(r" shell:AppsFolder\A!b ".into()), ..run("tool", "tool.exe") };
        let blank = ShortcutDef { icon: Some("  ".into()), ..open("web", "https://example.com") };
        let (p, _) = setup(vec![own, app, blank, wsl("lin", "ls")]);
        assert_eq!(p.item("run:docs").unwrap().icon, r"file:C:\icons\docs.png");
        assert_eq!(p.item("run:tool").unwrap().icon, r"file:shell:AppsFolder\A!b");
        assert_eq!(p.item("run:web").unwrap().icon, "builtin:web", "a blank icon is no icon");
        assert_eq!(p.item("run:lin").unwrap().icon, "builtin:wsl");
    }

    #[test]
    fn any_scheme_with_two_slashes_is_a_link() {
        for link in ["https://e.com", "HTTP://e.com", "claude://claude.ai/new", "obsidian://open", "a+b-c.d://x"] {
            assert!(is_link(link), "{link}");
        }
        for not in [r"C:\x\y", "mailto:a@b.c", "spotify:track:1", "://x", "1a://x", "a b://x", "notes", ""] {
            assert!(!is_link(not), "{not}");
        }
    }

    #[test]
    fn typed_text_is_encoded_for_an_app_link_but_not_for_a_path() {
        let sub = Substitution { arg: Some("a b & c#d é".into()), ..Default::default() };
        let link = open("ask", "claude://claude.ai/new?q={arg}");
        assert_eq!(
            prepare(&link, &sub, ""),
            Ok(Prepared::Open { target: "claude://claude.ai/new?q=a%20b%20%26%20c%23d%20%C3%A9".into(), admin: false })
        );
        let path = open("note", r"C:\notes\{arg}.txt");
        assert_eq!(
            prepare(&path, &sub, ""),
            Ok(Prepared::Open { target: r"C:\notes\a b & c#d é.txt".into(), admin: false })
        );
    }

    #[test]
    fn claude_opens_the_app_when_installed_and_the_browser_otherwise() {
        let target = |defs: &[ShortcutDef]| defs.iter().find(|d| d.name == "claude").map(|d| (d.open.clone(), d.icon.clone()));
        assert_eq!(
            target(&builtin_shortcuts("", true)),
            Some((Some("claude://claude.ai/new?q={arg}".into()), Some(CLAUDE_APP_ICON.into())))
        );
        assert_eq!(target(&builtin_shortcuts("", false)), Some((Some("https://claude.ai/new?q={arg}".into()), None)));

        let (p, rec) = setup(vec![]);
        p.set_claude_app(true);
        p.set(vec![], "Debian", "");
        let row = p.item("need:claude").unwrap();
        assert_eq!((row.subtitle.as_str(), row.icon.as_str()), ("type: claude <argument>", r"file:shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude"));
        let rows = p.query(&q("claude what is a monad?"));
        p.activate(&rows[0].id, Modifier::None).unwrap();
        assert!(rec.calls().join("\n").contains("claude://claude.ai/new?q=what%20is%20a%20monad%3F"), "{:?}", rec.calls());
    }

    #[test]
    fn a_config_shortcut_named_or_aliased_claude_replaces_the_builtin() {
        for def in [open("claude", "https://example.com/?q={arg}"), ShortcutDef { aliases: vec!["Claude".into()], ..open("ai", "https://example.com/?q={arg}") }] {
            let (p, _) = setup(vec![]);
            p.set_claude_app(true);
            p.set(vec![def], "Debian", "");
            let (defs, builtin) = with_builtins(vec![open("claude", "x")], "", true);
            assert!(!builtin.contains("claude") && defs.iter().filter(|d| d.name == "claude").count() == 1);
            assert!(p.help().iter().all(|h| !h.about.contains("Ask Claude")), "the built-in is gone");
        }
    }

    #[test]
    fn config_shortcut_replaces_a_builtin() {
        let (p, rec) = setup(vec![open("g", "https://example.com/?q={arg}")]);
        p.activate(&open_row(&p, "g cats").id, Modifier::None).unwrap();
        let calls = opened(&rec).join("\n");
        assert!(calls.contains("https://example.com/?q=cats") && !calls.contains("google"), "{calls}");
        // An alias counts too.
        let def = ShortcutDef { aliases: vec!["yt".into()], ..open("video", "https://example.org/?q={arg}") };
        p.set(vec![def], "Debian", "");
        let row = open_row(&p, "yt cats");
        assert_eq!(row.id, "arg:video:cats");
        assert_eq!(p.query(&q("yt cats")).iter().filter(|i| i.id.starts_with("arg:")).count(), 1);
    }

    #[test]
    fn search_engine_config_changes_question_mark() {
        let (p, rec) = setup(vec![]);
        p.set(vec![], "Debian", "https://www.startpage.com/do/search?q={arg}");
        p.activate(&open_row(&p, "? x").id, Modifier::None).unwrap();
        let calls = opened(&rec).join("\n");
        assert!(calls.contains("https://www.startpage.com/do/search?q=x"), "{calls}");
    }

    #[test]
    fn builtin_names_rank_below_an_app_prefix_match() {
        let (p, _) = setup(vec![run("gx", "x")]);
        let app = fuzzy::score("g", "Gimp").unwrap();
        for text in ["g", "gh", "yt", "?"] {
            let rows = p.query(&q(text));
            let row = rows.iter().find(|r| r.title == text).unwrap();
            assert!(row.score < fuzzy::score(text, "Gimp").unwrap_or(app), "{text}: {}", row.score);
        }
        // Argument rows keep the bonus; a user's own shortcut name row too.
        assert!(open_row(&p, "g cats").score >= 1000);
        assert!(p.query(&q("gx"))[0].score > 1000 + crate::providers::windows::WINDOW_BONUS + 300);
    }

    #[test]
    fn question_mark_rewrite_is_not_applied_inside_a_scope() {
        let def = ShortcutDef { choices: vec!["?x".into()], ..run("pk", "p {name}") };
        let (p, _) = setup(vec![def]);
        let rows = p.query(&scoped("shortcut:pk", "?x"));
        assert_eq!(titles(&rows), vec!["?x".to_string()]);
        assert_eq!(rows[0].score, fuzzy::score("?x", "?x").unwrap());
    }

    #[test]
    fn help_keeps_the_your_shortcuts_line_until_the_config_has_one() {
        let (p, _) = setup(vec![]);
        let h = p.help();
        assert_eq!(h[0].example, "your shortcuts");
        assert_eq!(h.len(), 1 + builtin_shortcuts("", false).len());
        p.set(vec![run("hello", "x")], "Debian", "");
        assert!(p.help().iter().all(|l| l.example != "your shortcuts"));
    }
}
