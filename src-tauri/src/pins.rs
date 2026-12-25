//! Pins: items the user pinned, in pin order, persisted to `pins.json`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

use crate::file_ops::{moved_id, same_item};
use crate::ranking::{read_json, save_json_durable};

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Pin {
    provider: String,
    id: String,
}

#[derive(Serialize, Deserialize)]
struct PinsFile {
    version: u32,
    pins: Vec<Pin>,
}

pub struct Pins {
    pins: Mutex<Vec<Pin>>,
    save_lock: Mutex<()>,
    path: PathBuf,
    /// The file is there but could not be read yet.
    unread: AtomicBool,
}

impl Pins {
    /// Missing or corrupt file -> empty (a corrupt one is kept as `.corrupt`).
    pub fn load(path: PathBuf) -> Self {
        let read = read_json::<PinsFile>(&path);
        let unread = AtomicBool::new(read.is_err());
        let pins = read.ok().flatten().map(|f| f.pins).unwrap_or_default();
        Self { pins: Mutex::new(pins), save_lock: Mutex::new(()), path, unread }
    }

    /// Before a change, with `save_lock` held: when the file could not be read
    /// at start, its pins are read now, so that they are not written over.
    /// Pins set meanwhile go after them.
    fn catch_up(&self) {
        if !self.unread.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(read) = read_json::<PinsFile>(&self.path) {
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            let mut all = read.map(|f| f.pins).unwrap_or_default();
            for pin in pins.drain(..) {
                if !all.contains(&pin) {
                    all.push(pin);
                }
            }
            *pins = all;
            self.unread.store(false, Ordering::SeqCst);
        }
    }

    /// When the file could not be read at start: tries again in the
    /// background until it can.
    pub fn read_later(self: &Arc<Self>) {
        if !self.unread.load(Ordering::SeqCst) {
            return;
        }
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            while this.unread.load(Ordering::SeqCst) {
                std::thread::sleep(crate::ranking::UNREAD_RETRY);
                let _saving = this.save_lock.lock().unwrap_or_else(|e| e.into_inner());
                this.catch_up();
                let pins = this.pins.lock().unwrap_or_else(|e| e.into_inner()).clone();
                this.save(pins);
            }
        });
    }

    /// A failed save is ignored: the in-memory state is kept.
    fn save(&self, pins: Vec<Pin>) {
        if !self.unread.load(Ordering::SeqCst) {
            let _ = save_json_durable(&self.path, &PinsFile { version: 1, pins });
        }
    }

    /// Pins or unpins; returns the new pinned state. New pins go last.
    /// A failed save is ignored: the in-memory state is kept. The lock is
    /// released before the disk write; writers are serialised.
    pub fn toggle(&self, provider: &str, id: &str) -> bool {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        // What the user saw and wants changed, before the file is caught up with.
        let pin_it = !self.is_pinned(provider, id);
        self.catch_up();
        let snapshot = {
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            let pin = Pin { provider: provider.into(), id: id.into() };
            if !pin_it {
                pins.retain(|p| *p != pin);
            } else if !pins.contains(&pin) {
                pins.push(pin);
            }
            pins.clone()
        };
        self.save(snapshot);
        pin_it
    }

    /// Moves a pin one place up or down; a no-op at the ends or for an unknown
    /// pin. Saved like `toggle`.
    pub fn move_pin(&self, provider: &str, id: &str, up: bool) {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.catch_up();
        let snapshot = {
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            let Some(i) = pins.iter().position(|p| p.provider == provider && p.id == id) else {
                return;
            };
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < pins.len()) };
            let Some(j) = j else { return };
            pins.swap(i, j);
            pins.clone()
        };
        self.save(snapshot);
    }

    /// The item `old` (and anything below it, for a folder) is now at `new`:
    /// its pins, of every provider, keep their places. A pin that lands on
    /// one already there is dropped. Saved like `toggle`.
    pub fn rename(&self, old: &str, new: &str) {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.catch_up();
        let snapshot = {
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            let mut changed = false;
            for pin in pins.iter_mut() {
                if let Some(id) = moved_id(&pin.id, old, new) {
                    pin.id = id;
                    changed = true;
                }
            }
            if !changed {
                return;
            }
            let mut seen: Vec<Pin> = Vec::with_capacity(pins.len());
            for pin in pins.drain(..) {
                if !seen.contains(&pin) {
                    seen.push(pin);
                }
            }
            *pins = seen;
            pins.clone()
        };
        self.save(snapshot);
    }

    /// Unpins the item `id`, of every provider. Saved like `toggle`.
    pub fn forget(&self, id: &str) {
        let _saving = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.catch_up();
        let snapshot = {
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            let before = pins.len();
            pins.retain(|p| !same_item(&p.id, id));
            if pins.len() == before {
                return;
            }
            pins.clone()
        };
        self.save(snapshot);
    }

    pub fn is_pinned(&self, provider: &str, id: &str) -> bool {
        let pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.iter().any(|p| p.provider == provider && p.id == id)
    }

    /// `(provider, id)` pairs in pin order.
    pub fn list(&self) -> Vec<(String, String)> {
        let pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.iter().map(|p| (p.provider.clone(), p.id.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(p: &str, i: &str) -> (String, String) {
        (p.to_string(), i.to_string())
    }

    #[test]
    fn pins_that_could_not_be_read_are_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.json");
        Pins::load(path.clone()).toggle("apps", "a");
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let p = Pins::load(path.clone());
        assert!(p.list().is_empty());
        p.toggle("apps", "b"); // still held: not saved
        drop(held);
        assert_eq!(Pins::load(path.clone()).list(), [pair("apps", "a")]);
        assert!(p.toggle("apps", "a"), "it looked unpinned: pinned, not taken away");
        assert_eq!(Pins::load(path).list(), [pair("apps", "a"), pair("apps", "b")]);
    }

    #[test]
    fn pins_toggle_keeps_pin_order() {
        let dir = tempfile::tempdir().unwrap();
        let p = Pins::load(dir.path().join("pins.json"));
        assert!(p.toggle("apps", "a"));
        assert!(p.toggle("apps", "b"));
        assert!(p.toggle("apps", "c"));
        assert!(!p.toggle("apps", "b"));
        assert_eq!(p.list(), vec![pair("apps", "a"), pair("apps", "c")]);
        assert!(p.is_pinned("apps", "a"));
        assert!(!p.is_pinned("apps", "b"));
    }

    #[test]
    fn pins_move_up_and_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.json");
        let p = Pins::load(path.clone());
        for id in ["a", "b", "c"] {
            p.toggle("apps", id);
        }
        p.move_pin("apps", "b", true);
        assert_eq!(p.list(), vec![pair("apps", "b"), pair("apps", "a"), pair("apps", "c")]);
        p.move_pin("apps", "b", true); // first: no-op
        p.move_pin("apps", "c", false); // last: no-op
        p.move_pin("apps", "zzz", true); // unknown: no-op
        assert_eq!(p.list(), vec![pair("apps", "b"), pair("apps", "a"), pair("apps", "c")]);
        p.move_pin("apps", "b", false);
        assert_eq!(p.list(), vec![pair("apps", "a"), pair("apps", "b"), pair("apps", "c")]);
        assert_eq!(Pins::load(path).list(), vec![pair("apps", "a"), pair("apps", "b"), pair("apps", "c")]);
    }

    #[test]
    fn pins_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.json");
        let p = Pins::load(path.clone());
        p.toggle("apps", "a");
        p.toggle("files", "b");
        drop(p);
        assert_eq!(Pins::load(path).list(), vec![pair("apps", "a"), pair("files", "b")]);
    }

    #[test]
    fn corrupt_or_empty_pins_file_loads_empty_and_rewrites() {
        for content in ["{not json", ""] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pins.json");
            std::fs::write(&path, content).unwrap();
            let p = Pins::load(path.clone());
            assert!(p.list().is_empty());
            p.toggle("apps", "a");
            assert_eq!(Pins::load(path).list(), vec![pair("apps", "a")]);
        }
    }
}
