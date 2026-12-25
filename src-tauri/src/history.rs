//! History: past searches and recent launches, persisted to `history.json`.
//! When disabled it records nothing and the file is deleted.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use serde::{Deserialize, Serialize};

use crate::file_ops::{moved_id, same_item};
use crate::ranking::{read_json, save_json};

const MAX_SEARCHES: usize = 50;
const MAX_RECENTS: usize = 5;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Recent {
    provider: String,
    id: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct HistoryFile {
    version: u32,
    searches: Vec<String>,
    recents: Vec<Recent>,
}

struct State {
    enabled: bool,
    /// Off for now, with the file not read and not deleted.
    paused: bool,
    data: HistoryFile,
}

pub struct History {
    state: Mutex<State>,
    save_lock: Mutex<()>,
    path: PathBuf,
}

impl History {
    /// Missing or corrupt file -> empty (a corrupt one is kept as `.corrupt`);
    /// one that can't be read now -> [`History::paused`]. Disabled: starts empty and deletes the file.
    pub fn load(path: PathBuf, enabled: bool) -> Self {
        let data = if enabled {
            match read_json::<HistoryFile>(&path) {
                Ok(read) => read.unwrap_or_default(),
                Err(_) => return Self::paused(path),
            }
        } else {
            let _ = std::fs::remove_file(&path);
            HistoryFile::default()
        };
        Self { state: Mutex::new(State { enabled, paused: false, data }), save_lock: Mutex::new(()), path }
    }

    /// Off until [`History::set_enabled`] says what the user wants: nothing is
    /// recorded, and the file stays.
    pub fn paused(path: PathBuf) -> Self {
        let state = State { enabled: false, paused: true, data: HistoryFile::default() };
        Self { state: Mutex::new(state), save_lock: Mutex::new(()), path }
    }

    /// A launch (provider and id), the search it came from, or both, in one save.
    pub fn record(&self, launch: Option<(&str, &str)>, search: Option<&str>) {
        let search = search.map(str::trim).filter(|s| !s.is_empty());
        if launch.is_none() && search.is_none() {
            return;
        }
        self.change(|data| {
            if let Some((provider, id)) = launch {
                let r = Recent { provider: provider.into(), id: id.into() };
                data.recents.retain(|x| *x != r);
                data.recents.insert(0, r);
                data.recents.truncate(MAX_RECENTS);
            }
            if let Some(text) = search {
                data.searches.retain(|s| s != text);
                data.searches.insert(0, text.to_string());
                data.searches.truncate(MAX_SEARCHES);
            }
        });
    }

    #[cfg(test)]
    pub fn record_search(&self, text: &str) {
        self.record(None, Some(text));
    }

    #[cfg(test)]
    pub fn record_launch(&self, provider: &str, id: &str) {
        self.record(Some((provider, id)), None);
    }

    /// Newest first.
    pub fn searches(&self) -> Vec<String> {
        self.lock_state().data.searches.clone()
    }

    /// `(provider, id)` pairs, newest first.
    pub fn recents(&self) -> Vec<(String, String)> {
        let state = self.lock_state();
        state.data.recents.iter().map(|r| (r.provider.clone(), r.id.clone())).collect()
    }

    pub fn forget_launch(&self, provider: &str, id: &str) {
        self.change(|data| {
            data.recents.retain(|r| !(r.provider == provider && r.id == id));
        });
    }

    /// The item `old` (and anything below it, for a folder) is now at `new`:
    /// its recent launches, of every provider, keep their places. One that
    /// lands on another already there is dropped.
    pub fn rename(&self, old: &str, new: &str) {
        self.change(|data| {
            let mut kept: Vec<Recent> = Vec::with_capacity(data.recents.len());
            for mut r in data.recents.drain(..) {
                if let Some(id) = moved_id(&r.id, old, new) {
                    r.id = id;
                }
                if !kept.contains(&r) {
                    kept.push(r);
                }
            }
            data.recents = kept;
        });
    }

    /// Drops the recent launches of the item `id`, of every provider.
    pub fn forget(&self, id: &str) {
        self.change(|data| data.recents.retain(|r| !same_item(&r.id, id)));
    }

    /// Drops the pairs from memory now and saves on a spawned thread, for the
    /// query path, which must not touch the disk. The thread saves the state as
    /// it is when it gets the save lock, so an older snapshot never overwrites
    /// a newer one.
    pub fn forget_launches(self: &Arc<Self>, pairs: &[(String, String)]) {
        let changed = {
            let mut state = self.lock_state();
            if !state.enabled {
                return;
            }
            let before = state.data.recents.len();
            state.data.recents.retain(|r| !pairs.iter().any(|(p, i)| r.provider == *p && r.id == *i));
            state.data.recents.len() != before
        };
        if changed {
            let this = Arc::clone(self);
            std::thread::spawn(move || this.save_current());
        }
    }

    /// Saves the current state (no-op while disabled), serialised with writers.
    fn save_current(&self) {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = {
            let mut state = self.lock_state();
            if !state.enabled {
                return;
            }
            state.data.version = 1;
            state.data.clone()
        };
        let _ = save_json(&self.path, &snapshot);
    }

    pub fn clear(&self) {
        {
            let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
            if self.is_paused() {
                let _ = std::fs::remove_file(&self.path);
                return;
            }
        }
        self.change(|data| {
            data.searches.clear();
            data.recents.clear();
        });
    }

    pub fn is_enabled(&self) -> bool {
        self.lock_state().enabled
    }

    pub fn is_paused(&self) -> bool {
        self.lock_state().paused
    }

    /// Ends the pause with what the file holds; false when it can't be read
    /// now, and the pause goes on. With `save_lock` held.
    fn resume(&self) -> bool {
        let Ok(read) = read_json::<HistoryFile>(&self.path) else { return false };
        *self.lock_state() = State { enabled: true, paused: false, data: read.unwrap_or_default() };
        true
    }

    /// For a history that is on but still paused, because its file could not
    /// be read: tries again in the background until it can, or until it is
    /// switched off.
    pub fn resume_later(self: &Arc<Self>) {
        if !self.is_paused() {
            return;
        }
        let this = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(crate::ranking::UNREAD_RETRY);
            let _saving = this.save_lock.lock().unwrap_or_else(|e| e.into_inner());
            if !this.is_paused() || this.resume() {
                return;
            }
        });
    }

    /// Off: empties the lists and deletes the file; records become no-ops.
    /// On after a pause: the file is read now ([`History::resume_later`] when
    /// that fails).
    pub fn set_enabled(&self, on: bool) {
        // Serialised with writers so a late save cannot recreate the file.
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        if on && self.is_paused() {
            self.resume();
            return;
        }
        {
            let mut state = self.lock_state();
            state.enabled = on;
            state.paused = false;
            if !on {
                state.data = HistoryFile::default();
            }
        }
        if !on {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Applies `edit` and saves. No-op while disabled. The state lock is released
    /// before the disk write so readers never wait on it; writers are serialised.
    fn change(&self, edit: impl FnOnce(&mut HistoryFile)) {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = {
            let mut state = self.lock_state();
            if !state.enabled {
                return;
            }
            edit(&mut state.data);
            state.data.version = 1;
            state.data.clone()
        };
        let _ = save_json(&self.path, &snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(p: &str, i: &str) -> (String, String) {
        (p.to_string(), i.to_string())
    }

    fn history_in(dir: &tempfile::TempDir) -> History {
        History::load(dir.path().join("history.json"), true)
    }

    #[test]
    fn paused_records_nothing_and_leaves_the_file_for_later() {
        let dir = tempfile::tempdir().unwrap();
        history_in(&dir).record_launch("apps", "a");
        let h = History::paused(dir.path().join("history.json"));
        h.record_launch("apps", "b");
        assert!(h.recents().is_empty());
        h.set_enabled(true);
        assert_eq!(recent_ids(&h), ["a"]);
        let off = History::paused(dir.path().join("history.json"));
        off.set_enabled(false);
        assert!(!dir.path().join("history.json").exists(), "really off: deleted");
    }

    #[test]
    fn clearing_a_paused_history_deletes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        history_in(&dir).record_launch("apps", "a");
        let h = History::paused(dir.path().join("history.json"));
        h.clear();
        h.set_enabled(true);
        assert!(h.is_enabled() && h.recents().is_empty());
    }

    #[test]
    fn a_history_that_cant_be_read_stays_paused_and_is_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        history_in(&dir).record_launch("apps", "a");
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let h = history_in(&dir);
        assert!(h.is_paused());
        h.set_enabled(true);
        assert!(h.is_paused(), "still held");
        h.record_launch("apps", "b");
        drop(held);
        h.set_enabled(true);
        assert_eq!(recent_ids(&h), ["a"]);
    }

    fn recent_ids(h: &History) -> Vec<String> {
        h.recents().into_iter().map(|(_, i)| i).collect()
    }

    #[test]
    fn history_keeps_50_newest_searches_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        h.record_search("a");
        h.record_search("b");
        h.record_search("a");
        assert_eq!(h.searches(), vec!["a", "b"]);
        for i in 0..60 {
            h.record_search(&format!("q{i}"));
        }
        let s = h.searches();
        assert_eq!(s.len(), 50);
        assert_eq!(s[0], "q59");
        assert_eq!(s[49], "q10");
    }

    #[test]
    fn history_keeps_5_recent_launches() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        for i in 0..7 {
            h.record_launch("apps", &format!("id{i}"));
        }
        assert_eq!(recent_ids(&h), vec!["id6", "id5", "id4", "id3", "id2"]);
        h.record_launch("apps", "id2");
        assert_eq!(recent_ids(&h), vec!["id2", "id6", "id5", "id4", "id3"]);
    }

    #[test]
    fn forget_launches_drops_from_memory_and_saves_off_thread() {
        let dir = tempfile::tempdir().unwrap();
        let h = Arc::new(history_in(&dir));
        h.record_launch("apps", "a");
        h.record_launch("apps", "b");
        h.forget_launches(&[pair("apps", "a"), pair("nowhere", "z")]);
        assert_eq!(recent_ids(&h), vec!["b"]);
        let path = dir.path().join("history.json");
        let saved = |p: &std::path::Path| std::fs::read_to_string(p).is_ok_and(|t| !t.contains("\"a\""));
        for _ in 0..200 {
            if saved(&path) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(saved(&path));
        assert!(History::load(path, true).recents().iter().all(|(_, i)| i == "b"));
    }

    #[test]
    fn history_ignores_blank_searches() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        h.record_search("  ");
        assert!(h.searches().is_empty());
        assert!(!dir.path().join("history.json").exists());
    }

    #[test]
    fn history_trims_searches() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        h.record_search(" a ");
        h.record_search("a");
        assert_eq!(h.searches(), vec!["a"]);
    }

    #[test]
    fn history_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        h.record_search("a");
        h.record_search("b");
        h.record_launch("apps", "x");
        h.record_launch("files", "y");
        drop(h);
        let h = history_in(&dir);
        assert_eq!(h.searches(), vec!["b", "a"]);
        assert_eq!(h.recents(), vec![pair("files", "y"), pair("apps", "x")]);
    }

    #[test]
    fn corrupt_or_empty_files_load_as_empty() {
        for content in ["{not json", ""] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("history.json");
            std::fs::write(&path, content).unwrap();
            let h = History::load(path.clone(), true);
            assert!(h.searches().is_empty());
            assert!(h.recents().is_empty());
            h.record_search("a");
            assert_eq!(History::load(path, true).searches(), vec!["a"]);
        }
    }

    #[test]
    fn disabled_history_records_nothing_and_deletes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        std::fs::write(&path, r#"{"version":1,"searches":["a"],"recents":[]}"#).unwrap();
        let h = History::load(path.clone(), false);
        assert!(!path.exists());
        h.record_search("b");
        h.record_launch("apps", "x");
        assert!(h.searches().is_empty());
        assert!(h.recents().is_empty());
        assert!(!path.exists());

        let h = history_in(&dir);
        h.record_search("a");
        assert!(path.exists());
        h.set_enabled(false);
        assert!(!path.exists());
        assert!(h.searches().is_empty());
        h.record_search("c");
        assert!(!path.exists());
        h.set_enabled(true);
        h.record_search("d");
        assert_eq!(h.searches(), vec!["d"]);
    }

    #[test]
    fn clear_empties_searches_and_recents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let h = History::load(path.clone(), true);
        h.record_search("a");
        h.record_launch("apps", "x");
        h.clear();
        assert!(h.searches().is_empty());
        assert!(h.recents().is_empty());
        let h = History::load(path, true);
        assert!(h.searches().is_empty());
        assert!(h.recents().is_empty());
    }

    #[test]
    fn forget_launch_removes_one_recent() {
        let dir = tempfile::tempdir().unwrap();
        let h = history_in(&dir);
        h.record_launch("apps", "x");
        h.record_launch("apps", "y");
        h.forget_launch("apps", "x");
        assert_eq!(h.recents(), vec![pair("apps", "y")]);
    }
}
