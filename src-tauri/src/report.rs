//! What a problem report carries besides the friend's own words: a small,
//! always-on events log (`events.log` next to the config), the last searches
//! (in memory only, never written), and a crash catcher.
//!
//! Nothing here leaves the PC. A report is built from it only when the user
//! opens the Report page, and sent only when they press "Open on GitHub".
//! Never logged: typed text, clipboard contents, window titles, file
//! contents. Paths have the user folder and OneDrive roots replaced, so a
//! public issue never shows the Windows user name.
//!
//! Writing never blocks the caller: lines go to a writer thread. The panic
//! hook writes directly (best effort) since the writer may be the thread that
//! panicked.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

/// Lines the log keeps.
pub const KEEP: usize = 500;
/// Searches kept in memory.
pub const SEARCHES: usize = 20;
const LOG_FILE: &str = "events.log";
const MARK_FILE: &str = "crashed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Start,
    Stop,
    Update,
    Action,
    Error,
    Crash,
    Slow,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Start => "start",
            Kind::Stop => "stop",
            Kind::Update => "update",
            Kind::Action => "action",
            Kind::Error => "error",
            Kind::Crash => "crash",
            Kind::Slow => "slow",
        }
    }
}

struct Log {
    dir: PathBuf,
    tx: Mutex<Sender<String>>,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Starts the log in `dir` (Flick's data folder): trims `events.log` to the
/// last [`KEEP`] lines and starts the writer. Later calls do nothing.
pub fn init(dir: &Path) {
    if LOG.get().is_some() {
        return;
    }
    let path = dir.join(LOG_FILE);
    trim_file(&path, KEEP);
    let (tx, rx) = channel::<String>();
    let writer_path = path.clone();
    let spawned = std::thread::Builder::new().name("report-log".into()).spawn(move || {
        let mut written = 0usize;
        for line in rx {
            append_line(&writer_path, &line);
            written += 1;
            // Trim now and then, so a long session can't grow the file.
            if written.is_multiple_of(KEEP) {
                trim_file(&writer_path, KEEP);
            }
        }
    });
    if spawned.is_ok() {
        let _ = LOG.set(Log { dir: dir.to_path_buf(), tx: Mutex::new(tx) });
    }
}

/// As [`event`], written before returning: for the last words before the
/// process ends (quit, installing an update), which the writer thread might
/// not get to. Lines still queued may land after it.
pub fn event_now(kind: Kind, text: &str) {
    let Some(log) = LOG.get() else { return };
    append_line(&log.dir.join(LOG_FILE), &line(kind, &scrub(text, &user_roots())));
}

/// Logs one event; the text is scrubbed first. Does nothing before [`init`].
pub fn event(kind: Kind, text: &str) {
    let Some(log) = LOG.get() else { return };
    let line = line(kind, &scrub(text, &user_roots()));
    if let Ok(tx) = log.tx.lock() {
        let _ = tx.send(line);
    }
}

fn line(kind: Kind, text: &str) -> String {
    // One line per event: newlines in a message would break the ring.
    let text = text.replace(['\r', '\n'], " ");
    format!("{} {} {}", now_text(), kind.word(), text.trim())
}

fn now_text() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// The last [`KEEP`] lines of the log (lines still on their way may be missing).
pub fn recent() -> Vec<String> {
    let Some(log) = LOG.get() else { return Vec::new() };
    read_last(&log.dir.join(LOG_FILE), KEEP)
}

fn read_last(path: &Path, keep: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(keep)..].iter().map(|l| l.to_string()).collect()
}

fn append_line(path: &Path, line: &str) -> bool {
    let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) else { return false };
    writeln!(f, "{line}").is_ok()
}

/// Keeps only the last `keep` lines of `path`; a missing file stays missing.
fn trim_file(path: &Path, keep: usize) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= keep {
        return;
    }
    let mut out = lines[lines.len() - keep..].join("\n");
    out.push('\n');
    // Written beside it and swapped in, so a reader never sees a half-written
    // log. A line appended between the read and the swap is lost (rare).
    let tmp = path.with_extension("log.tmp");
    if std::fs::write(&tmp, out).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The user's own folders, longest first, with what replaces them.
fn user_roots() -> Vec<(String, &'static str)> {
    let mut roots: Vec<(String, &'static str)> = Vec::new();
    for (var, label) in [
        ("OneDriveCommercial", "%OneDrive%"),
        ("OneDriveConsumer", "%OneDrive%"),
        ("OneDrive", "%OneDrive%"),
        ("USERPROFILE", "%USERPROFILE%"),
    ] {
        if let Some(v) = std::env::var_os(var).and_then(|v| v.into_string().ok()) {
            let v = v.trim_end_matches(['\\', '/']).to_string();
            // Windows' 8.3 short form too (common in temp paths): it still
            // shows part of the user name.
            let short = short_path(&v);
            for form in [Some(v), short].into_iter().flatten() {
                if form.len() > 3 && !roots.iter().any(|(r, _)| r.eq_ignore_ascii_case(&form)) {
                    roots.push((form, label));
                }
            }
        }
    }
    roots.sort_by_key(|(r, _)| std::cmp::Reverse(r.len()));
    roots
}

/// The 8.3 short form of `path`, when Windows has one that differs.
fn short_path(path: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide = HSTRING::from(path);
    let mut buf = [0u16; 520];
    // SAFETY: a valid wide path and a buffer of its stated size.
    let n = unsafe { GetShortPathNameW(&wide, Some(&mut buf)) } as usize;
    let short = String::from_utf16(buf.get(..n)?).ok()?;
    (n > 0 && !short.eq_ignore_ascii_case(path)).then_some(short)
}

/// `text` with every root replaced by its label, in any case and with either
/// slash. Roots must come longest first.
pub fn scrub(text: &str, roots: &[(String, &'static str)]) -> String {
    let mut out = text.to_string();
    for (root, label) in roots {
        for form in [root.clone(), root.replace('\\', "/")] {
            out = replace_ignore_case(&out, &form, label);
        }
    }
    out
}

fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let lower = text.to_lowercase();
    let needle_lower = needle.to_lowercase();
    // Lowercasing can change byte lengths for some letters: fall back to the
    // text unchanged rather than cut in the wrong place.
    if lower.len() != text.len() {
        return text.replace(needle, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(&needle_lower) {
        let start = at + found;
        out.push_str(&text[at..start]);
        out.push_str(with);
        at = start + needle.len();
    }
    out.push_str(&text[at..]);
    out
}

/// The last searches, newest last. Typing a search letter by letter keeps one
/// entry: a text that extends the last one (or that the last one extends)
/// replaces it.
#[derive(Default)]
pub struct Searches(Mutex<VecDeque<String>>);

impl Searches {
    pub fn note(&self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let Ok(mut list) = self.0.lock() else { return };
        if let Some(last) = list.back_mut() {
            if last == text {
                return;
            }
            if text.starts_with(last.as_str()) || last.starts_with(text) {
                // Keep the longer of the two: backspacing then retyping
                // doesn't add a new entry.
                if text.len() > last.len() {
                    *last = text.to_string();
                }
                return;
            }
        }
        list.push_back(text.to_string());
        while list.len() > SEARCHES {
            list.pop_front();
        }
    }

    pub fn list(&self) -> Vec<String> {
        self.0.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default()
    }
}

static SEARCH_LIST: OnceLock<Searches> = OnceLock::new();

fn search_list() -> &'static Searches {
    SEARCH_LIST.get_or_init(Searches::default)
}

/// Remembers a typed search (memory only).
pub fn note_search(text: &str) {
    search_list().note(text);
}

/// The last searches, newest last.
pub fn searches() -> Vec<String> {
    search_list().list()
}

/// Logs any panic as a `crash` event and sets the crash mark, then runs the
/// hook that was there before (Rust's message on stderr).
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(log) = LOG.get() {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".into());
            let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
            record_panic(&log.dir, &message, &at, &thread);
        }
        previous(info);
    }));
}

/// Writes the crash line and the mark straight to `dir`; false when nothing
/// could be written. It runs inside the panic hook, where a second panic
/// aborts the process, so everything here only returns errors and never
/// panics (no unwraps, no indexing).
fn record_panic(dir: &Path, message: &str, at: &str, thread: &str) -> bool {
    let text = scrub(&format!("{message} at {at} (thread {thread})"), &user_roots());
    let logged = append_line(&dir.join(LOG_FILE), &line(Kind::Crash, &text));
    logged && std::fs::write(dir.join(MARK_FILE), b"1").is_ok()
}

/// Flick panicked since the crash was last reported or dismissed.
pub fn crashed() -> bool {
    LOG.get().is_some_and(|log| log.dir.join(MARK_FILE).exists())
}

/// The crash was reported or dismissed.
pub fn clear_crash() {
    if let Some(log) = LOG.get() {
        let _ = std::fs::remove_file(log.dir.join(MARK_FILE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<(String, &'static str)> {
        let mut r = vec![
            (r"C:\Users\Paul".to_string(), "%USERPROFILE%"),
            (r"C:\Users\Paul\OneDrive".to_string(), "%OneDrive%"),
        ];
        r.sort_by_key(|(r, _)| std::cmp::Reverse(r.len()));
        r
    }

    #[test]
    fn scrub_replaces_user_roots_in_any_case() {
        let r = roots();
        assert_eq!(scrub(r"couldn't open C:\Users\Paul\Doc\a.pdf", &r), r"couldn't open %USERPROFILE%\Doc\a.pdf");
        assert_eq!(scrub(r"c:\users\paul\x", &r), r"%USERPROFILE%\x");
        assert_eq!(scrub("C:/Users/Paul/y", &r), "%USERPROFILE%/y");
        assert_eq!(scrub(r"C:\Users\Paul\OneDrive\z", &r), r"%OneDrive%\z");
        assert_eq!(scrub(r"D:\Games\x.exe", &r), r"D:\Games\x.exe");
        assert_eq!(scrub("Ä ü C:\\Users\\Paul\\ß", &r), "Ä ü %USERPROFILE%\\ß");
    }

    #[test]
    fn one_line_per_event() {
        let l = line(Kind::Error, "first\nsecond\r\n");
        assert!(l.ends_with(" error first second"), "{l}");
        assert!(!l.contains('\n'));
    }

    #[test]
    fn ring_keeps_the_last_500() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOG_FILE);
        for i in 0..520 {
            assert!(append_line(&path, &format!("line {i}")));
        }
        trim_file(&path, KEEP);
        let lines = read_last(&path, KEEP);
        assert_eq!(lines.len(), 500);
        assert_eq!(lines[0], "line 20");
        assert_eq!(lines[499], "line 519");
        assert!(read_last(&dir.path().join("missing"), KEEP).is_empty());
    }

    #[test]
    fn searches_collapse_typing() {
        let s = Searches::default();
        for t in ["c", "cm", "cmd"] {
            s.note(t);
        }
        assert_eq!(s.list(), ["cmd"]);
        s.note("cm");
        s.note("cmd");
        s.note("  ");
        assert_eq!(s.list(), ["cmd"]);
        s.note("docker");
        assert_eq!(s.list(), ["cmd", "docker"]);
        for i in 0..25 {
            s.note(&format!("q{i} x"));
        }
        let list = s.list();
        assert_eq!(list.len(), SEARCHES);
        assert_eq!(list.last().unwrap(), "q24 x");
    }

    #[test]
    fn hook_writes_crash_and_mark() {
        let dir = tempfile::tempdir().unwrap();
        assert!(record_panic(dir.path(), "boom", "src/x.rs:3", "main"));
        let lines = read_last(&dir.path().join(LOG_FILE), KEEP);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(" crash boom at src/x.rs:3 (thread main)"), "{}", lines[0]);
        assert!(dir.path().join(MARK_FILE).exists());
        // A folder that isn't there: nothing written, no second panic.
        assert!(!record_panic(&dir.path().join("gone"), "boom", "x", "t"));
    }
}
