//! The files index: a compact, query-friendly layout, and the folder walk that fills it.
//!
//! Names live in two string arenas (as shown, and normalised) and each entry
//! points at its parent folder by number, so a million entries cost a few
//! allocations instead of three per entry, and a query scans contiguous memory.

use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::fuzzy;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Folders never walked (compared without case). Names starting with `.` are
/// skipped everywhere.
/// Package caches, build output and Python distributions (whose `pkgs` and
/// `envs` hold whole copies of Python), whose names would flood the results.
const JUNK_DIRS: [&str; 18] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    "venv",
    ".venv",
    "AppData",
    "$RECYCLE.BIN",
    "vendor",
    "site-packages",
    "Pods",
    "bower_components",
    "obj",
    "miniconda3",
    "anaconda3",
    "miniforge3",
    "mambaforge",
];

pub(super) fn skip_by_attributes(attrs: u32) -> bool {
    attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
}

/// Whether two paths name the same folder (no disk access): equal without
/// case, `/` and `\` alike, ignoring a trailing separator.
fn same_folder(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', r"\").trim_end_matches('\\').to_ascii_lowercase();
    norm(a) == norm(b)
}

pub(super) fn is_junk_dir(name: &str) -> bool {
    JUNK_DIRS.iter().any(|j| j.eq_ignore_ascii_case(name))
}

/// One bit per char class: `a`-`z`, `0`-`9`, other ASCII folded into 27
/// buckets, everything else in the last bit. A needle can only match a name
/// whose mask holds all of the needle's bits.
pub(super) fn char_bit(c: char) -> u64 {
    let b = match c {
        'a'..='z' => c as u32 - 'a' as u32,
        '0'..='9' => 26 + (c as u32 - '0' as u32),
        c if c.is_ascii() => 36 + (c as u32 % 27),
        _ => 63,
    };
    1 << b
}

pub(super) struct Slot {
    norm: (u32, u32),
    name: (u32, u32),
    pub parent: u32,
    pub is_dir: bool,
    /// [`char_bit`]s of every char of the normalised name except word breaks.
    pub chars: u64,
    /// [`char_bit`]s of the first char of each word of the normalised name.
    pub initials: u64,
}

#[derive(Default)]
pub(super) struct Index {
    /// Folders that entries live in, by number.
    dirs: Vec<PathBuf>,
    /// Levels below its root, parallel to `dirs`: a root is 0, so an entry
    /// directly in a root has depth 1.
    depths: Vec<u8>,
    names: String,
    norms: String,
    pub slots: Vec<Slot>,
}

/// What an index holds, by count: the hint for sizing the next scan.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sizes {
    pub slots: usize,
    pub names: usize,
    pub norms: usize,
    pub dirs: usize,
}

/// Heap bytes of an index: `used` by its contents, `reserved` by its
/// allocations (capacities), and the bytes of the `norms` arena alone, which
/// duplicates the names in lower case (part of `used`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Memory {
    pub used: usize,
    pub reserved: usize,
    pub norms: usize,
}

/// Room a scan keeps beyond the previous index's size: a small margin so a few
/// new entries do not regrow the vector.
fn with_margin(n: usize) -> usize {
    if n == 0 {
        0
    } else {
        n + n / 50 + 64
    }
}

/// Whether `cap` exceeds `len` by more than 5 %: only then is shrinking worth a reallocation.
fn wasteful(len: usize, cap: usize) -> bool {
    cap > len + len / 20
}

impl Index {
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn sizes(&self) -> Sizes {
        Sizes { slots: self.slots.len(), names: self.names.len(), norms: self.norms.len(), dirs: self.dirs.len() }
    }

    /// Bytes on the heap, from lengths and capacities (no allocation walk).
    pub fn memory(&self) -> Memory {
        use std::mem::size_of;
        let dir_bytes = |cap: bool| -> usize {
            self.dirs.iter().map(|d| if cap { d.capacity() } else { d.as_os_str().len() }).sum()
        };
        let used = self.slots.len() * size_of::<Slot>()
            + self.names.len()
            + self.norms.len()
            + self.dirs.len() * size_of::<PathBuf>()
            + dir_bytes(false)
            + self.depths.len();
        let reserved = self.slots.capacity() * size_of::<Slot>()
            + self.names.capacity()
            + self.norms.capacity()
            + self.dirs.capacity() * size_of::<PathBuf>()
            + dir_bytes(true)
            + self.depths.capacity();
        Memory { used, reserved, norms: self.norms.len() }
    }

    fn with_capacity(hint: Sizes) -> Self {
        Index {
            dirs: Vec::with_capacity(with_margin(hint.dirs)),
            depths: Vec::with_capacity(with_margin(hint.dirs)),
            names: String::with_capacity(with_margin(hint.names)),
            norms: String::with_capacity(with_margin(hint.norms)),
            slots: Vec::with_capacity(with_margin(hint.slots)),
        }
    }

    /// Gives back capacity beyond 5 % of what is used, per allocation.
    fn trim(&mut self) {
        if wasteful(self.slots.len(), self.slots.capacity()) {
            self.slots.shrink_to_fit();
        }
        if wasteful(self.names.len(), self.names.capacity()) {
            self.names.shrink_to_fit();
        }
        if wasteful(self.norms.len(), self.norms.capacity()) {
            self.norms.shrink_to_fit();
        }
        if wasteful(self.depths.len(), self.depths.capacity()) {
            self.depths.shrink_to_fit();
        }
        if wasteful(self.dirs.len(), self.dirs.capacity()) {
            self.dirs.shrink_to_fit();
        }
        let (len, cap) = self.dirs.iter().fold((0, 0), |(l, c), d| (l + d.as_os_str().len(), c + d.capacity()));
        if wasteful(len, cap) {
            for d in &mut self.dirs {
                d.shrink_to_fit();
            }
        }
    }

    pub fn name(&self, s: &Slot) -> &str {
        &self.names[s.name.0 as usize..s.name.1 as usize]
    }

    pub fn norm(&self, s: &Slot) -> &str {
        &self.norms[s.norm.0 as usize..s.norm.1 as usize]
    }

    pub fn dir(&self, s: &Slot) -> &Path {
        &self.dirs[s.parent as usize]
    }

    /// Levels below its root: 1 for an entry directly in a root.
    pub fn depth(&self, s: &Slot) -> u8 {
        self.depths[s.parent as usize].saturating_add(1)
    }

    pub fn path(&self, s: &Slot) -> PathBuf {
        self.dir(s).join(self.name(s))
    }

    /// The entry whose full path is `path`, compared exactly. The folder is
    /// looked up first (far fewer than entries), so the pass over every entry
    /// compares numbers, not names.
    pub fn find(&self, path: &Path) -> Option<&Slot> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
            return None;
        };
        let parents: Vec<u32> = (0..self.dirs.len() as u32).filter(|&i| self.dirs[i as usize] == dir).collect();
        if parents.is_empty() {
            return None;
        }
        self.slots.iter().find(|s| parents.contains(&s.parent) && self.name(s) == name)
    }

    /// A copy of the index after `old` (and what is below it) moved to `new`,
    /// or, with `None`, was removed; `None` when nothing in the index is `old`
    /// or below it (the caller keeps the live index). Built beside the live
    /// one: the caller swaps it in. Names are compared without regard to case.
    /// Untouched entries are copied with their normalised names and masks; only
    /// a renamed entry is normalised again.
    pub fn patched(&self, old: &Path, new: Option<&Path>) -> Option<Index> {
        let key = |p: &Path| p.to_string_lossy().replace('/', r"\").trim_end_matches('\\').to_lowercase();
        let old_key = key(old);
        let old_parent = old.parent().map(key);
        // Per folder: is it `old` or below it, and does it hold `old`.
        let (below, beside): (Vec<bool>, Vec<bool>) = self
            .dirs
            .iter()
            .map(|d| {
                let k = key(d);
                let below = k == old_key || k.strip_prefix(&old_key).is_some_and(|rest| rest.starts_with('\\'));
                (below, Some(k) == old_parent)
            })
            .unzip();
        let old_name = old.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let is_old = |s: &Slot| beside[s.parent as usize] && self.name(s).to_lowercase() == old_name;
        if !below.contains(&true) && !self.slots.iter().any(&is_old) {
            return None;
        }
        let mut out = Index::with_capacity(self.sizes());
        out.dirs = self
            .dirs
            .iter()
            .zip(&below)
            .map(|(d, &below)| match new {
                Some(new) if below => {
                    let rest = d.to_string_lossy().get(old.to_string_lossy().trim_end_matches('\\').len()..).unwrap_or("").to_string();
                    PathBuf::from(format!("{}{rest}", new.to_string_lossy().trim_end_matches('\\')))
                }
                _ => d.clone(),
            })
            .collect();
        out.depths = self.depths.clone();
        for s in &self.slots {
            if is_old(s) {
                // The entry itself: dropped, or under its new name (folder unchanged).
                if let Some(new) = new {
                    let name = new.file_name().and_then(|n| n.to_str()).unwrap_or_else(|| self.name(s));
                    out.push(s.parent, name, s.is_dir);
                }
            } else if new.is_some() || !below[s.parent as usize] {
                out.push_copy(self, s, s.parent);
            }
        }
        out.trim();
        Some(out)
    }

    /// `s` of `from`, now in folder number `parent`: name, normalised name and
    /// masks are copied.
    fn push_copy(&mut self, from: &Index, s: &Slot, parent: u32) {
        let name_at = self.names.len() as u32;
        self.names.push_str(from.name(s));
        let norm_at = self.norms.len() as u32;
        self.norms.push_str(from.norm(s));
        self.slots.push(Slot {
            norm: (norm_at, self.norms.len() as u32),
            name: (name_at, self.names.len() as u32),
            parent,
            is_dir: s.is_dir,
            chars: s.chars,
            initials: s.initials,
        });
    }

    fn add_dir(&mut self, path: PathBuf, depth: u8) -> u32 {
        self.dirs.push(path);
        self.depths.push(depth);
        (self.dirs.len() - 1) as u32
    }

    fn push(&mut self, parent: u32, name: &str, is_dir: bool) {
        let norm = fuzzy::normalize(name);
        let chars = norm.chars().filter(|&c| !fuzzy::is_word_break(c)).fold(0, |m, c| m | char_bit(c));
        let initials = fuzzy::words_iter(&norm).filter_map(|w| w.chars().next()).fold(0, |m, c| m | char_bit(c));
        let name_at = self.names.len() as u32;
        self.names.push_str(name);
        let norm_at = self.norms.len() as u32;
        self.norms.push_str(&norm);
        self.slots.push(Slot {
            norm: (norm_at, self.norms.len() as u32),
            name: (name_at, self.names.len() as u32),
            parent,
            is_dir,
            chars,
            initials,
        });
    }

    /// Entries in the order given; their folders are shared (a folder takes
    /// its depth from the first entry in it). `name_norm` is recomputed from
    /// `name`. Entries without a parent or a UTF-8 name are dropped.
    #[cfg(test)]
    pub fn from_entries(entries: Vec<super::files::FileEntry>) -> Self {
        let mut ix = Index::default();
        let mut dir_ids: std::collections::HashMap<PathBuf, u32> = Default::default();
        for e in entries {
            let Some(parent) = e.path.parent() else { continue };
            let id = match dir_ids.get(parent) {
                Some(&id) => id,
                None => {
                    let id = ix.add_dir(parent.to_path_buf(), e.depth.saturating_sub(1));
                    dir_ids.insert(parent.to_path_buf(), id);
                    id
                }
            };
            ix.push(id, &e.name, e.is_dir);
        }
        ix.trim();
        ix
    }

    #[cfg(test)]
    pub fn entries(&self) -> Vec<super::files::FileEntry> {
        self.slots
            .iter()
            .map(|s| super::files::FileEntry {
                path: self.path(s),
                name: self.name(s).to_string(),
                name_norm: self.norm(s).to_string(),
                is_dir: s.is_dir,
                depth: self.depth(s),
            })
            .collect()
    }
}

/// Walk each root breadth-first (so shallow entries win when its share is
/// hit), down to `max_depth` levels below it. Each root may add at most
/// `max_entries / roots.len()` entries, so one huge root cannot crowd out the
/// others (a root that uses less does not donate the rest), and one directory
/// listing adds at most `max_per_folder` (the rest of that listing is skipped;
/// sub-folders already read from it are still walked). Skips hidden and system
/// entries, dot-names and [`JUNK_DIRS`]; never descends into symlinks or
/// junctions. Missing or unreadable folders are skipped.
///
/// `profile` is the user folder: when it is one of the roots, the ranking
/// depth of its entries counts from its sub-folders (as if Desktop, Documents
/// and the like were roots themselves), so their results rank as before. The
/// walk limits still count from the root.
///
/// `hint` is the size of the previous index (`Sizes::default()` the first
/// time): the vectors start with that plus a small margin, and give back what
/// is left over beyond 5 % at the end.
pub(super) fn scan_index(
    roots: &[PathBuf],
    profile: Option<&Path>,
    max_entries: usize,
    max_depth: usize,
    max_per_folder: usize,
    hint: Sizes,
) -> Index {
    if roots.is_empty() {
        return Index::default();
    }
    let mut ix = Index::with_capacity(hint);
    let share = max_entries / roots.len();
    for root in roots {
        let id = ix.add_dir(root.clone(), 0);
        let limits = Limits { max_entries: ix.len() + share, max_depth, max_per_folder };
        walk(&mut ix, id, 1, rank_shift(profile, root), &limits);
    }
    ix.trim();
    ix
}

/// How far a walk may go: up to this many entries in the whole index, this
/// many levels below a root, this many entries per folder.
pub(super) struct Limits {
    pub max_entries: usize,
    pub max_depth: usize,
    pub max_per_folder: usize,
}

fn rank_shift(profile: Option<&Path>, root: &Path) -> usize {
    usize::from(profile.is_some_and(|p| same_folder(p, root)))
}

/// What the index keeps of a file or folder called `name`: `None` when it is
/// skipped, else whether it is a folder and whether it is walked. Symlinks and
/// junctions (name-surrogate reparse points) are listed but not walked. Other
/// reparse points, such as OneDrive placeholder folders, are walked.
fn kept(name: &str, meta: &std::fs::Metadata) -> Option<(bool, bool)> {
    let attrs = meta.file_attributes();
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    if name.starts_with('.') || skip_by_attributes(attrs) || (is_dir && is_junk_dir(name)) {
        return None;
    }
    Some((is_dir, meta.file_type().is_dir()))
}

/// Adds what lies in folder number `start` and below it, breadth-first. Its
/// entries are `level` levels below their root.
fn walk(ix: &mut Index, start: u32, level: usize, rank_shift: usize, limits: &Limits) {
    let mut queue: VecDeque<(u32, usize)> = VecDeque::from([(start, level)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(&ix.dirs[dir as usize]) else { continue };
        let mut from_this_folder = 0;
        for entry in read.flatten() {
            if ix.len() >= limits.max_entries {
                return;
            }
            if from_this_folder >= limits.max_per_folder {
                break;
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else { continue };
            // On Windows this comes from the directory listing itself: no extra disk access.
            let Ok(meta) = entry.metadata() else { continue };
            let Some((is_dir, walked)) = kept(name, &meta) else { continue };
            ix.push(dir, name, is_dir);
            from_this_folder += 1;
            if walked && depth < limits.max_depth {
                let path = ix.dirs[dir as usize].join(name);
                let id = ix.add_dir(path, u8::try_from(depth - rank_shift).unwrap_or(u8::MAX));
                queue.push_back((id, depth + 1));
            }
        }
    }
}

/// What [`Index::updated`] made of a batch of changes.
pub(super) enum Updated {
    /// The index already says what the disk says.
    Same,
    New(Index),
    /// Not to be settled path by path: scan everything.
    Rescan,
}

/// The text two paths are compared by: `\` separators, no trailing one, no case.
fn key(p: &Path) -> String {
    p.to_string_lossy().replace('/', r"\").trim_end_matches('\\').to_lowercase()
}

/// Whether `name` could be the short (8.3) form of a longer one, which the
/// watcher reports when a program used it: `PROGRA~1`.
fn may_be_short(name: &str) -> bool {
    name.split_once('~').is_some_and(|(before, after)| before.len() <= 6 && after.starts_with(|c: char| c.is_ascii_digit()))
}

/// The name of the file or folder at `path` in the case it really has.
fn name_on_disk(path: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    let mut found = WIN32_FIND_DATAW::default();
    // SAFETY: `found` outlives the call and the handle is closed at once. A
    // file name holds no wildcards.
    unsafe { FindClose(FindFirstFileW(&windows::core::HSTRING::from(path.as_os_str()), &mut found).ok()?).ok()? };
    let end = found.cFileName.iter().position(|&c| c == 0)?;
    String::from_utf16(&found.cFileName[..end]).ok()
}

impl Index {
    /// Whether some root has its whole share of the entries.
    fn at_limit(&self, roots: &[PathBuf], limits: &Limits) -> bool {
        let share = limits.max_entries / roots.len().max(1);
        // Almost always settled by the total; else counted per root.
        self.len() >= share && {
            let root_of: Vec<Option<usize>> = self.dirs.iter().map(|d| roots.iter().position(|r| d.starts_with(r))).collect();
            let mut held = vec![0; roots.len()];
            for s in &self.slots {
                if let Some(root) = root_of[s.parent as usize] {
                    held[root] += 1;
                }
            }
            held.iter().any(|&n| n >= share)
        }
    }

    /// The index after the changes at `changes`, each looked up on the disk as
    /// it is now, so the order and kind of the events behind them do not
    /// matter. The flag says that the name itself came, went or was renamed: a
    /// folder is then walked again; without it (a write, an attribute) only a
    /// path that appeared or disappeared counts. Built beside this index,
    /// which keeps answering.
    ///
    /// The result holds what a full scan would find, in another order (new
    /// entries come last).
    pub fn updated(&self, changes: &HashMap<PathBuf, bool>, roots: &[PathBuf], profile: Option<&Path>, limits: &Limits) -> Updated {
        // At its limit, what is in the index depends on the walk's order.
        if self.at_limit(roots, limits) {
            // A write changes no name: the hourly scan is soon enough for what it may have shown or hidden.
            return if changes.values().any(|&named| named) { Updated::Rescan } else { Updated::Same };
        }
        let dir_keys: Vec<String> = self.dirs.iter().map(|d| key(d)).collect();
        let dir_ids: HashMap<&str, u32> = dir_keys.iter().enumerate().map(|(i, k)| (k.as_str(), i as u32)).collect();

        // What is asked about, by folder number and name; folders the index
        // does not hold are skipped ones, or new ones listed as a change themselves.
        struct Asked<'a> {
            path: &'a Path,
            name: std::borrow::Cow<'a, str>,
            key: String,
            named: bool,
            slot: Option<usize>,
        }
        let mut asked: HashMap<(u32, String), Asked> = HashMap::new();
        let root_keys: Vec<String> = roots.iter().map(|r| key(r)).collect();
        // An index made for other roots says nothing about these.
        if root_keys.iter().any(|r| !dir_ids.contains_key(r.as_str())) {
            return Updated::Rescan;
        }
        for (path, &named) in changes {
            let whole = key(path);
            if root_keys.contains(&whole) {
                // A write below it touches a root; its name changing is another matter.
                if named {
                    return Updated::Rescan;
                }
                continue;
            }
            let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { continue };
            let Some(&dir) = dir_ids.get(key(parent).as_str()) else { continue };
            if may_be_short(name) {
                return Updated::Rescan;
            }
            let entry = asked.entry((dir, name.to_lowercase())).or_insert(Asked { path, name: name.into(), key: whole, named, slot: None });
            entry.named |= named;
            // Two spellings of one name (only its case was changed): the disk knows which holds.
            if entry.name != name {
                if let Some(real) = name_on_disk(path) {
                    entry.name = real.into();
                }
            }
        }
        if asked.is_empty() {
            return Updated::Same;
        }
        let parents: HashSet<u32> = asked.keys().map(|(dir, _)| *dir).collect();
        let mut held: HashMap<u32, usize> = HashMap::new();
        for (i, s) in self.slots.iter().enumerate().filter(|(_, s)| parents.contains(&s.parent)) {
            *held.entry(s.parent).or_default() += 1;
            if let Some(a) = asked.get_mut(&(s.parent, self.name(s).to_lowercase())) {
                a.slot = Some(i);
            }
        }

        // Outer folders first: what lies in one that goes or is walked again is settled with it.
        let mut asked: Vec<((u32, String), Asked)> = asked.into_iter().collect();
        asked.sort_by(|a, b| a.1.key.len().cmp(&b.1.key.len()).then_with(|| a.1.key.cmp(&b.1.key)));
        let mut gone_slots: HashSet<usize> = HashSet::new();
        let mut gone_dirs: Vec<String> = Vec::new();
        let mut added: Vec<(u32, String, bool, bool)> = Vec::new();
        let inside = |k: &str, dirs: &[String]| dirs.iter().any(|d| k.strip_prefix(d.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\')));
        for ((dir, _), a) in &asked {
            if inside(&a.key, &gone_dirs) {
                continue;
            }
            let now = match std::fs::symlink_metadata(a.path) {
                Ok(meta) => kept(&a.name, &meta),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => None,
                // Locked or refused: nothing is known, nothing changes.
                Err(_) => continue,
            };
            let slot = a.slot.map(|i| &self.slots[i]);
            let same = match (slot, now) {
                (None, None) => true,
                (Some(s), Some((is_dir, walked))) => s.is_dir == is_dir && self.name(s) == a.name && !(a.named && walked),
                _ => false,
            };
            if same {
                continue;
            }
            if let (Some(i), Some(s)) = (a.slot, slot) {
                gone_slots.insert(i);
                if s.is_dir {
                    gone_dirs.push(a.key.clone());
                }
            }
            if let Some((is_dir, walked)) = now {
                if held.get(dir).copied().unwrap_or(0) + added.len() >= limits.max_per_folder {
                    return Updated::Rescan;
                }
                added.push((*dir, a.name.to_string(), is_dir, walked));
                // Its own changes are found by the walk.
                if walked && slot.is_none() {
                    gone_dirs.push(a.key.clone());
                }
            }
        }
        if gone_slots.is_empty() && added.is_empty() {
            return Updated::Same;
        }

        let mut out = Index::with_capacity(self.sizes());
        // The folders that stay, numbered afresh.
        let new_ids: Vec<Option<u32>> = dir_keys
            .iter()
            .enumerate()
            .map(|(i, k)| (!inside(k, &gone_dirs)).then(|| out.add_dir(self.dirs[i].clone(), self.depths[i])))
            .collect();
        for (i, s) in self.slots.iter().enumerate() {
            if let (false, Some(parent)) = (gone_slots.contains(&i), new_ids[s.parent as usize]) {
                out.push_copy(self, s, parent);
            }
        }
        for (dir, name, is_dir, walked) in added {
            let Some(parent) = new_ids[dir as usize] else { continue };
            out.push(parent, &name, is_dir);
            let path = out.dirs[parent as usize].join(&name);
            let Some((root, rel)) = roots.iter().find_map(|r| path.strip_prefix(r).ok().map(|rel| (r, rel))) else { return Updated::Rescan };
            let level = rel.components().count();
            if walked && level < limits.max_depth {
                let shift = rank_shift(profile, root);
                let id = out.add_dir(path.clone(), u8::try_from(level - shift).unwrap_or(u8::MAX));
                walk(&mut out, id, level + 1, shift, limits);
            }
        }
        if out.at_limit(roots, limits) {
            return Updated::Rescan;
        }
        out.trim();
        Updated::New(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn set_attributes(path: &Path, attrs: u32) {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
        unsafe { SetFileAttributesW(&HSTRING::from(path.as_os_str()), FILE_FLAGS_AND_ATTRIBUTES(attrs)) }.unwrap();
    }

    const LIMITS: Limits = Limits { max_entries: 10_000, max_depth: 4, max_per_folder: 500 };

    fn full(root: &Path) -> Index {
        scan_index(&[root.to_path_buf()], Some(root), LIMITS.max_entries, LIMITS.max_depth, LIMITS.max_per_folder, Sizes::default())
    }

    /// Every entry as text with its depth, sorted: the order differs.
    fn listed(ix: &Index) -> Vec<(String, bool, u8)> {
        let mut out: Vec<_> = ix.slots.iter().map(|s| (ix.path(s).display().to_string(), s.is_dir, ix.depth(s))).collect();
        out.sort();
        out
    }

    fn update(ix: &Index, root: &Path, changes: &[(&Path, bool)]) -> Updated {
        let changes = changes.iter().map(|(p, named)| (p.to_path_buf(), *named)).collect();
        ix.updated(&changes, &[root.to_path_buf()], Some(root), &LIMITS)
    }

    fn expect_new(u: Updated) -> Index {
        match u {
            Updated::New(ix) => ix,
            Updated::Same => panic!("nothing changed"),
            Updated::Rescan => panic!("gave up"),
        }
    }

    #[test]
    fn single_changes_are_applied_without_a_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(r"Docs\Tax")).unwrap();
        std::fs::write(root.join(r"Docs\Tax\a.pdf"), "").unwrap();
        let ix = full(root);

        // A new file, and a write to one already known.
        let new = root.join(r"Docs\new.txt");
        std::fs::write(&new, "").unwrap();
        let ix = expect_new(update(&ix, root, &[(&new, true)]));
        assert_eq!(listed(&ix), listed(&full(root)));
        assert!(matches!(update(&ix, root, &[(&new, false), (&root.join("Docs"), false), (root, false)]), Updated::Same));
        // A folder renamed with what is in it.
        std::fs::rename(root.join("Docs"), root.join("Papers")).unwrap();
        let ix = expect_new(update(&ix, root, &[(&root.join("Docs"), true), (&root.join("Papers"), true)]));
        assert_eq!(listed(&ix), listed(&full(root)));
        // Hidden, then shown again: only an attribute changed.
        let papers = root.join("Papers");
        set_attributes(&papers, 0x2);
        let ix = expect_new(update(&ix, root, &[(&papers, false)]));
        assert_eq!(ix.len(), 0);
        set_attributes(&papers, 0x80);
        let ix = expect_new(update(&ix, root, &[(&papers, false)]));
        assert_eq!(listed(&ix), listed(&full(root)));
        assert_eq!(ix.len(), 4);
        // Only the case of a name, in whichever order the two spellings are
        // looked at (a map's order differs from run to run).
        let mut ix = ix;
        for i in 0..20 {
            let (old, new) = if i % 2 == 0 { ("new.txt", "NEW.txt") } else { ("NEW.txt", "new.txt") };
            let (old, new) = (root.join("Papers").join(old), root.join("Papers").join(new));
            std::fs::rename(&old, &new).unwrap();
            ix = expect_new(update(&ix, root, &[(&old, true), (&new, true)]));
            assert_eq!(listed(&ix), listed(&full(root)));
        }
        // Skipped names and places never come in.
        std::fs::create_dir_all(root.join(r"node_modules\x")).unwrap();
        std::fs::write(root.join(".env"), "").unwrap();
        assert!(matches!(update(&ix, root, &[(&root.join("node_modules"), true), (&root.join(r"node_modules\x"), true), (&root.join(".env"), true)]), Updated::Same));
    }

    #[test]
    fn what_cannot_be_settled_path_by_path_asks_for_a_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.txt"), "").unwrap();
        let ix = full(root);
        assert!(matches!(update(&ix, root, &[(root, true)]), Updated::Rescan), "the root itself");
        assert!(matches!(update(&ix, root, &[(&root.join("LONGNA~1.TXT"), true)]), Updated::Rescan), "a short name");
        let tight = Limits { max_entries: 1, ..LIMITS };
        let changes = HashMap::from([(root.join("a.txt"), true)]);
        assert!(matches!(ix.updated(&changes, &[root.to_path_buf()], None, &tight), Updated::Rescan), "at the limit");
        let written = HashMap::from([(root.join("a.txt"), false)]);
        assert!(matches!(ix.updated(&written, &[root.to_path_buf()], None, &tight), Updated::Same), "a write asks for no scan");
        // Two roots, each under its own share though together they hold more than one.
        let roots = [root.join("one"), root.join("two")];
        for r in &roots {
            std::fs::create_dir(r).unwrap();
            std::fs::write(r.join("x.txt"), "").unwrap();
            std::fs::write(r.join("y.txt"), "").unwrap();
        }
        let two = Limits { max_entries: 8, ..LIMITS };
        let ix = scan_index(&roots, None, two.max_entries, two.max_depth, two.max_per_folder, Sizes::default());
        std::fs::remove_file(roots[0].join("x.txt")).unwrap();
        let changes = HashMap::from([(roots[0].join("x.txt"), true)]);
        assert_eq!(expect_new(ix.updated(&changes, &roots, None, &two)).len(), 3);
    }

    #[test]
    fn any_batch_of_changes_ends_where_a_full_scan_does() {
        // Random but repeatable (xorshift): creates, writes, deletes, renames,
        // moves and hiding, in batches, some undone within the same batch.
        for seed in 1..=6u64 {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = |n: usize| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng % n as u64) as usize
            };
            let names = ["Alpha", "beta.txt", "Gamma", "delta.md", "build", ".git", "Übung"];
            let mut ix = full(&root);
            for batch in 0..25 {
                let mut changes: HashMap<PathBuf, bool> = HashMap::new();
                for _ in 0..1 + roll(6) {
                    let mut folders: Vec<PathBuf> = vec![root.clone()];
                    let mut at = 0;
                    while at < folders.len() {
                        for e in std::fs::read_dir(&folders[at]).unwrap().flatten() {
                            if e.path().is_dir() {
                                folders.push(e.path());
                            }
                        }
                        at += 1;
                    }
                    let from = folders[roll(folders.len())].join(names[roll(names.len())]);
                    let to = folders[roll(folders.len())].join(names[roll(names.len())]);
                    match roll(6) {
                        0 | 1 if !from.exists() => {
                            if from.extension().is_some() {
                                std::fs::write(&from, "").unwrap();
                            } else {
                                std::fs::create_dir(&from).unwrap();
                            }
                            changes.insert(from, true);
                        }
                        2 if from.is_dir() => {
                            std::fs::remove_dir_all(&from).unwrap();
                            changes.insert(from, true);
                        }
                        2 | 3 if from.is_file() => {
                            std::fs::remove_file(&from).unwrap();
                            changes.insert(from, true);
                        }
                        4 if from.exists() && !to.exists() && !to.starts_with(&from) => {
                            std::fs::rename(&from, &to).unwrap();
                            changes.insert(from, true);
                            changes.insert(to, true);
                        }
                        5 if from.exists() => {
                            set_attributes(&from, [0x2, 0x80][roll(2)]);
                            changes.entry(from).or_insert(false);
                        }
                        _ => {}
                    }
                }
                match ix.updated(&changes, std::slice::from_ref(&root), Some(&root), &LIMITS) {
                    Updated::New(new) => ix = new,
                    Updated::Same => {}
                    Updated::Rescan => panic!("seed {seed}, batch {batch}: gave up"),
                }
                assert_eq!(listed(&ix), listed(&full(&root)), "seed {seed}, batch {batch}: {changes:?}");
            }
        }
    }

    #[test]
    fn same_folder_ignores_separator_case_and_trailing_slash() {
        assert!(same_folder(Path::new("C:/Users/x"), Path::new(r"C:\Users\x")));
        assert!(same_folder(Path::new(r"c:\users\X\"), Path::new("C:/Users/x")));
        assert!(!same_folder(Path::new(r"C:\Users\x"), Path::new(r"C:\Users\y")));
    }
}
