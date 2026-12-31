use std::collections::{BTreeMap, BTreeSet};

type Reader = Box<dyn FnOnce() -> Result<Vec<u8>, String>>;

pub const DEFAULT_OVERLAY_QUOTA: usize = 256 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayChange {
    Created(String),
    Modified(String),
    Deleted(String),
    DirCreated(String),
}

const READ_AHEAD: u32 = 2 << 20;
const WINDOW_BUDGET: usize = 16 << 20;

struct ReadWindow {
    path: String,
    offset: u32,
    bytes: Vec<u8>,
}

pub struct Vfs {
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    base: BTreeMap<String, Vec<u8>>,
    pending: BTreeMap<String, Reader>,
    pub(crate) cwd: String,
    deferred: BTreeSet<String>,
    sizes: BTreeMap<String, u64>,
    requested: Option<String>,
    range_reads: bool,
    requested_range: Option<(u32, u32)>,
    windows: Vec<ReadWindow>,
    pub(crate) changed: BTreeSet<String>,
    overlay: BTreeSet<String>,
    tombstones: BTreeSet<String>,
    dirs: BTreeSet<String>,
    display_names: BTreeMap<String, String>,
    overlay_bytes: usize,
    quota: usize,
}

impl Default for Vfs {
    fn default() -> Self {
        Self {
            files: BTreeMap::new(),
            base: BTreeMap::new(),
            pending: BTreeMap::new(),
            cwd: String::new(),
            deferred: BTreeSet::new(),
            sizes: BTreeMap::new(),
            requested: None,
            range_reads: false,
            requested_range: None,
            windows: Vec::new(),
            changed: BTreeSet::new(),
            overlay: BTreeSet::new(),
            tombstones: BTreeSet::new(),
            dirs: BTreeSet::new(),
            display_names: BTreeMap::new(),
            overlay_bytes: 0,
            quota: DEFAULT_OVERLAY_QUOTA,
        }
    }
}

pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    let (drive, rest) = if path.as_bytes().get(1) == Some(&b':') {
        path.split_at(2)
    } else {
        ("c:", path.as_str())
    };
    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    format!("{drive}/{}", parts.join("/"))
}

fn raw_basename(name: &str) -> Option<String> {
    let trimmed = name.trim_end_matches(['\\', '/']);
    let base = trimmed.rsplit(['\\', '/']).next()?;
    if base.is_empty() || base == "." || base == ".." || base.ends_with(':') {
        None
    } else {
        Some(base.to_string())
    }
}

impl Vfs {
    pub fn set_quota(&mut self, bytes: usize) {
        self.quota = bytes;
    }

    pub fn overlay_bytes(&self) -> usize {
        self.overlay_bytes
    }

    pub fn mount(&mut self, name: &str, data: Vec<u8>) {
        let key = normalize(name);
        if let Some(base) = raw_basename(name) {
            self.display_names.insert(key.clone(), base);
        }
        self.deferred.remove(&key);
        self.sizes.remove(&key);
        self.tombstones.remove(&key);
        if self.requested.as_ref() == Some(&key) {
            self.requested = None;
            self.requested_range = None;
        }
        self.pending.remove(&key);
        self.files.insert(key, data);
    }

    /// Mount an immutable base file that survives `discard_overlay()` and is never modified in place.
    pub fn mount_readonly(&mut self, name: &str, data: Vec<u8>) {
        let key = normalize(name);
        if let Some(base_name) = raw_basename(name) {
            self.display_names.insert(key.clone(), base_name);
        }
        self.deferred.remove(&key);
        self.sizes.remove(&key);
        self.pending.remove(&key);
        self.tombstones.remove(&key);
        self.overlay.remove(&key);
        self.base.insert(key.clone(), data.clone());
        self.files.insert(key, data);
    }

    pub fn mount_lazy(
        &mut self,
        name: &str,
        read: impl FnOnce() -> Result<Vec<u8>, String> + 'static,
    ) {
        let key = normalize(name);
        if let Some(base_name) = raw_basename(name) {
            self.display_names.insert(key.clone(), base_name);
        }
        self.tombstones.remove(&key);
        self.sizes.remove(&key);
        self.pending.insert(key, Box::new(read));
    }

    pub(crate) fn resolve(&self, name: &str) -> String {
        if name.starts_with(['\\', '/']) || name.as_bytes().get(1) == Some(&b':') {
            normalize(name)
        } else {
            normalize(&format!("{}/{}", self.cwd, name))
        }
    }

    /// Metadata is supplied by the host for an existing lazy mount only.
    /// A size hint cannot add a readable path or override a materialized file.
    pub fn note_file_size(&mut self, name: &str, size: u64) {
        let key = normalize(name);
        if self.deferred.contains(&key) || self.pending.contains_key(&key) {
            self.sizes.insert(key, size);
        }
    }
    pub(crate) fn file_size(&self, key: &str) -> Option<u64> {
        if self.tombstones.contains(key) {
            return None;
        }
        if let Some(data) = self.files.get(key) {
            return Some(data.len() as u64);
        }
        if self.deferred.contains(key) || self.pending.contains_key(key) {
            return self.sizes.get(key).copied();
        }
        None
    }

    // Mounted trees can contain thousands of assets. Use sorted prefix
    // ranges, including implicit directories, without cloning the whole VFS.
    fn names_under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a String> {
        use std::ops::Bound::{Included, Unbounded};
        let range = (Included(prefix), Unbounded);
        self.files
            .range::<str, _>(range)
            .map(|(k, _)| k)
            .take_while(move |k| k.starts_with(prefix))
            .chain(
                self.pending
                    .range::<str, _>(range)
                    .map(|(k, _)| k)
                    .take_while(move |k| k.starts_with(prefix)),
            )
            .chain(
                self.deferred
                    .range::<str, _>(range)
                    .take_while(move |k| k.starts_with(prefix)),
            )
            .filter(|k| !self.tombstones.contains(*k))
            .chain(
                self.dirs
                    .range::<str, _>(range)
                    .take_while(move |k| k.starts_with(prefix)),
            )
    }

    fn has_entries(&self, prefix: &str) -> bool {
        self.names_under(prefix).next().is_some()
    }

    pub(crate) fn entries(&self, dir: &str) -> Vec<FindEntry> {
        let mut result = BTreeMap::new();
        for key in self.names_under(dir) {
            let rest = &key[dir.len()..];
            let part = rest.split('/').next().unwrap_or_default();
            if part.is_empty() || result.contains_key(part) {
                continue;
            }
            let path = format!("{dir}{part}");
            let directory = part.len() != rest.len() || self.dirs.contains(key);
            result.insert(
                part.to_owned(),
                FindEntry {
                    name: self.display_name(&path),
                    size: if directory {
                        0
                    } else {
                        self.file_size(key).unwrap_or(0)
                    },
                    directory,
                },
            );
        }
        result.into_values().collect()
    }

    pub(crate) fn has_deferred(&self) -> bool {
        !self.deferred.is_empty()
    }

    pub(crate) fn has_pending(&self, path: &str) -> bool {
        !self.tombstones.contains(path) && self.pending.contains_key(path)
    }

    pub fn exists(&self, path: &str) -> bool {
        let key = normalize(path);
        !self.tombstones.contains(&key)
            && (self.files.contains_key(&key)
                || self.pending.contains_key(&key)
                || self.deferred.contains(&key))
    }

    pub fn is_dir(&self, path: &str) -> bool {
        let key = normalize(path).trim_end_matches('/').to_string();
        if key.is_empty() || key == "c:" {
            return true;
        }
        if self.dirs.contains(&key) {
            return true;
        }
        let prefix = format!("{key}/");
        self.has_entries(&prefix)
    }

    pub fn display_name(&self, normalized_path: &str) -> String {
        if let Some(name) = self.display_names.get(normalized_path) {
            return name.clone();
        }
        normalized_path
            .rsplit('/')
            .next()
            .unwrap_or(normalized_path)
            .to_string()
    }

    pub(crate) fn materialize(&mut self, path: &str) -> Result<(), String> {
        if self.tombstones.contains(path) {
            return Ok(());
        }
        if let Some(reader) = self.pending.remove(path) {
            let data = reader()?;
            self.sizes.remove(path);
            self.base.entry(path.into()).or_insert_with(|| data.clone());
            self.files.insert(path.into(), data);
        }
        Ok(())
    }

    fn charge_delta(&mut self, key: &str, old_len: usize, new_len: usize) -> Result<(), String> {
        let already = if self.overlay.contains(key) {
            old_len
        } else {
            0
        };
        let next = self
            .overlay_bytes
            .saturating_sub(already)
            .checked_add(new_len)
            .ok_or_else(|| "overlay quota exceeded".to_string())?;
        if next > self.quota {
            return Err("overlay quota exceeded".into());
        }
        self.overlay_bytes = next;
        Ok(())
    }

    pub fn write_overlay(&mut self, path: &str, data: Vec<u8>) -> Result<(), String> {
        let key = normalize(path);
        let old_len = self.files.get(&key).map_or(0, Vec::len);
        self.charge_delta(&key, old_len, data.len())?;
        if let Some(base_name) = raw_basename(path) {
            self.display_names.entry(key.clone()).or_insert(base_name);
        }
        self.tombstones.remove(&key);
        self.deferred.remove(&key);
        self.sizes.remove(&key);
        self.pending.remove(&key);
        self.overlay.insert(key.clone());
        self.changed.insert(key.clone());
        self.files.insert(key, data);
        Ok(())
    }

    pub fn write_slice(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), String> {
        let key = normalize(path);
        if self.tombstones.contains(&key) {
            return Err("file not found".into());
        }
        self.materialize(&key)?;
        let old_len = self.files.get(&key).map_or(0, Vec::len);
        let end = offset
            .checked_add(data.len())
            .ok_or_else(|| "overlay quota exceeded".to_string())?;
        let new_len = old_len.max(end);
        self.charge_delta(&key, old_len, new_len)?;
        let buf = self.files.entry(key.clone()).or_default();
        if !data.is_empty() {
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[offset..end].copy_from_slice(data);
        }
        self.overlay.insert(key.clone());
        self.changed.insert(key);
        Ok(())
    }

    pub fn truncate_overlay(&mut self, path: &str, new_len: usize) -> Result<(), String> {
        let key = normalize(path);
        if self.tombstones.contains(&key) {
            return Err("file not found".into());
        }
        self.materialize(&key)?;
        let old_len = self.files.get(&key).map_or(0, Vec::len);
        self.charge_delta(&key, old_len, new_len)?;
        let buf = self.files.entry(key.clone()).or_default();
        buf.resize(new_len, 0);
        self.overlay.insert(key.clone());
        self.changed.insert(key);
        Ok(())
    }

    pub fn remove_overlay(&mut self, path: &str) -> bool {
        let key = normalize(path);
        if self.tombstones.contains(&key) {
            return false;
        }
        let in_base = self.base.contains_key(&key);
        let in_pending = self.pending.remove(&key).is_some();
        let in_deferred = self.deferred.remove(&key);
        self.sizes.remove(&key);
        let removed = self.files.remove(&key);
        if removed.is_none() && !in_base && !in_pending && !in_deferred {
            return false;
        }
        if self.overlay.remove(&key) {
            if let Some(bytes) = &removed {
                self.overlay_bytes = self.overlay_bytes.saturating_sub(bytes.len());
            }
        }
        if in_base || in_pending || in_deferred {
            self.tombstones.insert(key.clone());
        }
        self.changed.insert(key);
        true
    }

    pub fn rename_overlay(&mut self, src: &str, dst: &str) -> Result<bool, String> {
        let src_key = normalize(src);
        let dst_key = normalize(dst);
        if self.tombstones.contains(&src_key) {
            return Ok(false);
        }
        self.materialize(&src_key)?;
        let Some(data) = self.files.get(&src_key).cloned() else {
            return Ok(false);
        };
        if src_key == dst_key {
            return Ok(true);
        }
        let old_dst_len = self.files.get(&dst_key).map_or(0, Vec::len);
        let src_overlay_len = if self.overlay.contains(&src_key) {
            data.len()
        } else {
            0
        };
        let dst_overlay_len = if self.overlay.contains(&dst_key) {
            old_dst_len
        } else {
            0
        };
        let projected = self
            .overlay_bytes
            .saturating_sub(src_overlay_len)
            .saturating_sub(dst_overlay_len)
            .checked_add(data.len())
            .ok_or_else(|| "overlay quota exceeded".to_string())?;
        if projected > self.quota {
            return Err("overlay quota exceeded".into());
        }
        let display = raw_basename(dst).unwrap_or_else(|| self.display_name(&dst_key));
        self.remove_overlay(&src_key);
        self.tombstones.remove(&dst_key);
        self.pending.remove(&dst_key);
        self.deferred.remove(&dst_key);
        self.sizes.remove(&dst_key);
        self.files.insert(dst_key.clone(), data);
        self.overlay.insert(dst_key.clone());
        self.display_names.insert(dst_key.clone(), display);
        self.overlay_bytes = projected;
        self.changed.insert(src_key);
        self.changed.insert(dst_key);
        Ok(true)
    }

    pub fn copy_overlay(
        &mut self,
        src: &str,
        dst: &str,
        fail_if_exists: bool,
    ) -> Result<Option<u32>, String> {
        let src_key = normalize(src);
        let dst_key = normalize(dst);
        if fail_if_exists && self.exists(&dst_key) {
            return Ok(Some(80)); // ERROR_FILE_EXISTS
        }
        if self.tombstones.contains(&src_key) {
            return Ok(Some(2)); // ERROR_FILE_NOT_FOUND
        }
        self.materialize(&src_key)?;
        let Some(data) = self.files.get(&src_key).cloned() else {
            return Ok(Some(2));
        };
        self.write_overlay(dst, data)?;
        Ok(None)
    }

    pub fn create_dir(&mut self, path: &str) -> bool {
        let key = normalize(path).trim_end_matches('/').to_string();
        if key.is_empty() || key == "c:" {
            return false;
        }
        if self.exists(&key) || self.is_dir(&key) {
            return false;
        }
        self.dirs.insert(key)
    }

    pub fn remove_dir(&mut self, path: &str) -> Result<(), u32> {
        let key = normalize(path).trim_end_matches('/').to_string();
        if !self.is_dir(&key) || key == "c:" {
            return Err(2); // ERROR_FILE_NOT_FOUND
        }
        let prefix = format!("{key}/");
        if self.has_entries(&prefix) {
            return Err(145); // ERROR_DIR_NOT_EMPTY
        }
        if self.dirs.remove(&key) {
            Ok(())
        } else {
            Err(2)
        }
    }

    pub fn overlay_changes(&self) -> Vec<OverlayChange> {
        let mut out = Vec::new();
        for d in &self.dirs {
            out.push(OverlayChange::DirCreated(d.clone()));
        }
        for k in &self.overlay {
            if self.base.contains_key(k) {
                out.push(OverlayChange::Modified(k.clone()));
            } else {
                out.push(OverlayChange::Created(k.clone()));
            }
        }
        for k in &self.tombstones {
            out.push(OverlayChange::Deleted(k.clone()));
        }
        out
    }

    pub fn discard_overlay(&mut self) {
        self.files = self.base.clone();
        self.overlay.clear();
        self.tombstones.clear();
        self.dirs.clear();
        self.changed.clear();
        self.overlay_bytes = 0;
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        let key = normalize(name);
        if self.tombstones.contains(&key) {
            return None;
        }
        self.files.get(&key).map(Vec::as_slice)
    }

    pub fn defer(&mut self, name: &str) {
        let key = normalize(name);
        self.windows.retain(|w| w.path != key);
        if let Some(base_name) = raw_basename(name) {
            self.display_names.insert(key.clone(), base_name);
        }
        self.tombstones.remove(&key);
        self.sizes.remove(&key);
        self.deferred.insert(key);
    }

    /// Opt in only on hosts that can fulfill a request with a file slice.
    pub fn enable_range_reads(&mut self) {
        self.range_reads = true;
    }

    pub(crate) fn can_stream(&self, path: &str) -> bool {
        self.range_reads
            && self.deferred.contains(path)
            && !self.files.contains_key(path)
            && self
                .file_size(path)
                .is_some_and(|n| (64 << 20..=u32::MAX as u64).contains(&n))
    }

    pub fn requested_range(&self) -> Option<(u32, u32)> {
        self.requested_range
    }

    pub fn supply_range(&mut self, path: &str, offset: u32, bytes: Vec<u8>) -> Result<(), String> {
        if self.request() != Some(path)
            || self.requested_range
                != Some((
                    offset,
                    bytes.len().try_into().map_err(|_| "file slice too large")?,
                ))
            || !self.can_stream(path)
        {
            return Err("unexpected file slice".into());
        }
        self.windows.push(ReadWindow {
            path: path.to_owned(),
            offset,
            bytes,
        });
        self.requested = None;
        self.requested_range = None;
        Ok(())
    }

    // Games interleave reads from several large archives. Keep recent slices
    // across files and handles without advancing the file pointer on a miss.
    pub(crate) fn request_read(&mut self, path: &str, offset: u32, count: u32) -> bool {
        if !self.can_stream(path) {
            return false;
        }
        let remaining = (self.file_size(path).unwrap() as u32).saturating_sub(offset);
        let needed = count.min(remaining);
        if needed == 0 {
            return false;
        }
        if let Some(index) = self.windows.iter().rposition(|w| {
            w.path == path
                && offset >= w.offset
                && (offset - w.offset) as usize + needed as usize <= w.bytes.len()
        }) {
            self.windows[index..].rotate_left(1);
            return false;
        }
        let size = needed.max(READ_AHEAD).min(remaining);
        // Evict before asking the host for memory. A single oversized read
        // may use the cache alone. Bound tiny EOF entries as well.
        let mut budget = WINDOW_BUDGET.saturating_sub(size as usize);
        let mut keep = 0;
        for w in self.windows.iter().rev().take(7) {
            if w.bytes.len() > budget {
                break;
            }
            budget -= w.bytes.len();
            keep += 1;
        }
        self.windows.drain(..self.windows.len() - keep);
        self.requested = Some(path.to_owned());
        self.requested_range = Some((offset, size));
        true
    }

    pub(crate) fn read_at(&self, path: &str, offset: u32) -> Option<&[u8]> {
        if let Some(file) = self.files.get(path) {
            return Some(file.get(offset as usize..).unwrap_or_default());
        }
        if u64::from(offset) >= self.file_size(path)? {
            return Some(&[]);
        }
        self.windows
            .iter()
            .rev()
            .filter(|w| w.path == path)
            .filter_map(|w| w.bytes.get(offset.checked_sub(w.offset)? as usize..))
            .max_by_key(|b| b.len())
    }

    pub fn request(&self) -> Option<&str> {
        self.requested.as_deref()
    }

    pub fn request_if_deferred(&mut self, name: &str) -> bool {
        let key = self.resolve(name);
        if self.tombstones.contains(&key) || !self.deferred.contains(&key) {
            return false;
        }
        self.requested_range = None;
        self.requested = Some(key);
        true
    }

    pub fn take_change(&mut self) -> Option<String> {
        self.changed.pop_first()
    }
}

#[derive(Clone)]
pub(crate) struct FindEntry {
    pub name: String,
    pub size: u64,
    pub directory: bool,
}

#[derive(Clone)]
pub(crate) enum Handle {
    Registry(String),
    Mutex(String),
    Semaphore(String),
    Event {
        manual: bool,
        signaled: bool,
        name: Option<String>,
    },
    Process(u32),
    Thread(u32),
    Mapping {
        path: String,
        size: u32,
        writable: bool,
        ipc_id: u32,
        name: Option<String>,
    },
    Find {
        entries: Vec<FindEntry>,
        index: usize,
    },
    Stdin,
    Stdout,
    Stderr,
    File {
        path: String,
        offset: u32,
        readable: bool,
        writable: bool,
    },
}

pub(crate) struct Handles {
    pub table: BTreeMap<u32, Handle>,
    next: u32,
}

impl Handles {
    pub fn new() -> Self {
        Self {
            table: BTreeMap::from([
                (4, Handle::Stdin),
                (8, Handle::Stdout),
                (12, Handle::Stderr),
            ]),
            next: 16,
        }
    }
    pub fn insert(&mut self, handle: Handle) -> u32 {
        let key = self.next;
        self.next += 4;
        self.table.insert(key, handle);
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_archive_reads_reuse_slices_and_redefer_invalidates_them() {
        let mut v = Vfs::default();
        v.enable_range_reads();
        for path in ["c:/a.gcf", "c:/b.gcf"] {
            v.defer(path);
            v.note_file_size(path, 128 << 20);
            assert!(v.request_read(path, 0, 4));
            v.supply_range(path, 0, vec![path.as_bytes()[3]; READ_AHEAD as usize])
                .unwrap();
        }
        assert!(!v.request_read("c:/a.gcf", 40, 4));
        assert_eq!(v.read_at("c:/a.gcf", 40).unwrap()[0], b'a');
        assert!(!v.request_read("c:/b.gcf", 40, 4));
        assert_eq!(v.read_at("c:/b.gcf", 40).unwrap()[0], b'b');
        v.defer("c:/a.gcf");
        v.note_file_size("c:/a.gcf", 128 << 20);
        assert!(v.request_read("c:/a.gcf", 40, 4));
    }

    #[test]
    fn overlay_preserves_base_and_tracks_changes() {
        let mut vfs = Vfs::default();
        vfs.mount_readonly("C:\\ReadOnly\\Readme.TXT", b"orig".to_vec());
        assert_eq!(vfs.display_name("c:/readonly/readme.txt"), "Readme.TXT");
        assert!(vfs.exists("c:\\readonly\\readme.txt"));
        assert!(vfs.is_dir("c:\\readonly"));
        assert!(!vfs.is_dir("c:\\missing"));
        assert_eq!(vfs.get("c:/readonly/readme.txt"), Some(b"orig".as_slice()));

        // Overwrite goes to overlay only, never mutates base.
        vfs.write_slice("c:/readonly/readme.txt", 2, b"IG!")
            .unwrap();
        assert_eq!(vfs.get("c:/readonly/readme.txt"), Some(b"orIG!".as_slice()));
        assert_eq!(vfs.overlay_bytes(), 5);
        assert!(vfs
            .overlay_changes()
            .contains(&OverlayChange::Modified("c:/readonly/readme.txt".into())));

        // Create and delete overlay-only file.
        vfs.write_overlay("c:/Temp/New.bin", vec![1, 2, 3]).unwrap();
        assert_eq!(vfs.overlay_bytes(), 8);
        assert!(vfs
            .overlay_changes()
            .contains(&OverlayChange::Created("c:/temp/new.bin".into())));
        assert!(vfs.remove_overlay("c:/temp/new.bin"));
        assert_eq!(vfs.overlay_bytes(), 5);
        assert!(!vfs.exists("c:/temp/new.bin"));
        assert!(!vfs.remove_overlay("c:/temp/new.bin"));

        // Deleting base file sets tombstone, hiding it from exists/names_under/get.
        assert!(vfs.remove_overlay("c:/readonly/readme.txt"));
        assert!(!vfs.exists("c:/readonly/readme.txt"));
        assert_eq!(vfs.get("c:/readonly/readme.txt"), None);
        assert!(vfs.names_under("").next().is_none());
        assert!(vfs
            .overlay_changes()
            .contains(&OverlayChange::Deleted("c:/readonly/readme.txt".into())));

        // Discard restores immutable base verbatim.
        vfs.discard_overlay();
        assert_eq!(vfs.overlay_bytes(), 0);
        assert!(vfs.exists("c:/readonly/readme.txt"));
        assert_eq!(vfs.get("c:/readonly/readme.txt"), Some(b"orig".as_slice()));
        assert!(vfs.overlay_changes().is_empty());
    }

    #[test]
    fn overlay_deferred_tombstones_rename_copy_dirs_and_quota() {
        let mut vfs = Vfs::default();
        vfs.defer("C:\\Game\\Data.PAK");
        assert!(vfs.names_under("c:/game/").any(|k| k == "c:/game/data.pak"));
        assert!(vfs.exists("c:/game/data.pak"));
        assert!(vfs.is_dir("c:/game"));
        assert_eq!(vfs.display_name("c:/game/data.pak"), "Data.PAK");
        assert!(vfs.request_if_deferred("C:\\game\\data.pak"));
        assert_eq!(vfs.request(), Some("c:/game/data.pak"));

        // Deleting a deferred file hides it and prevents re-requesting.
        assert!(vfs.remove_overlay("c:/game/data.pak"));
        assert!(!vfs.exists("c:/game/data.pak"));
        assert!(!vfs.names_under("c:/game/").any(|k| k == "c:/game/data.pak"));
        assert!(!vfs.request_if_deferred("c:/game/data.pak"));

        // Quota enforcement leaves existing state untouched on failure.
        vfs.set_quota(10);
        vfs.write_overlay("c:/a.bin", vec![0; 6]).unwrap();
        assert!(vfs.write_overlay("c:/b.bin", vec![0; 5]).is_err());
        assert!(!vfs.exists("c:/b.bin"));
        assert_eq!(vfs.overlay_bytes(), 6);
        assert!(vfs.truncate_overlay("c:/a.bin", 12).is_err());
        assert_eq!(vfs.get("c:/a.bin").unwrap().len(), 6);
        vfs.truncate_overlay("c:/a.bin", 4).unwrap();
        assert_eq!(vfs.overlay_bytes(), 4);

        // Copy respects fail_if_exists and quota.
        assert_eq!(
            vfs.copy_overlay("c:/a.bin", "c:/a.bin", true).unwrap(),
            Some(80)
        );
        assert_eq!(
            vfs.copy_overlay("c:/nope.bin", "c:/x.bin", false).unwrap(),
            Some(2)
        );
        assert_eq!(
            vfs.copy_overlay("c:/a.bin", "c:/c.bin", true).unwrap(),
            None
        );
        assert_eq!(vfs.overlay_bytes(), 8);
        assert!(vfs.copy_overlay("c:/a.bin", "c:/d.bin", true).is_err());
        assert!(!vfs.exists("c:/d.bin"));

        // Rename is atomic and updates quota cleanly without double-charging.
        assert!(vfs.rename_overlay("c:/c.bin", "c:/Renamed.BIN").unwrap());
        assert!(!vfs.exists("c:/c.bin"));
        assert!(vfs.exists("c:/renamed.bin"));
        assert_eq!(vfs.display_name("c:/renamed.bin"), "Renamed.BIN");
        assert_eq!(vfs.overlay_bytes(), 8);
        assert!(!vfs.rename_overlay("c:/missing.bin", "c:/z.bin").unwrap());

        // Directories enforce non-empty removal.
        assert!(vfs.create_dir("c:/newdir"));
        assert!(vfs.is_dir("c:/newdir"));
        vfs.write_overlay("c:/newdir/f", vec![1]).unwrap();
        assert_eq!(vfs.remove_dir("c:/newdir"), Err(145));
        assert!(vfs.remove_overlay("c:/newdir/f"));
        assert_eq!(vfs.remove_dir("c:/newdir"), Ok(()));
        assert!(!vfs.is_dir("c:/newdir"));
        assert_eq!(vfs.remove_dir("c:/newdir"), Err(2));
    }

    #[test]
    fn normalize_handles_slashes_dots_and_drives() {
        assert_eq!(normalize("C:\\A\\..\\B\\.\\File.TXT"), "c:/b/file.txt");
        assert_eq!(normalize("sub/dir/../item"), "c:/sub/item");
        assert_eq!(normalize("d:\\x\\y"), "d:/x/y");
    }
}
