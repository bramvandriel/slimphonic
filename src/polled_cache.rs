//! `PolledCache`: values read from files or folders, kept until a periodic sweep sees the
//! files they came from change. A caller reads through the cache every frame at no
//! filesystem cost; only the sweep stats, every `SWEEP_INTERVAL_SECS`, and only the entries
//! used since the previous sweep. The app's own writes call `invalidate`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How often a sweep actually stats. Four seconds: a file changed outside the app shows
/// within that, and a screenful of watched folders costs a few `stat`s per interval.
pub(crate) const SWEEP_INTERVAL_SECS: f64 = 4.0;

/// Modified time and length of a watched path, `None` when it is missing; the length
/// catches a rewrite inside the filesystem's timestamp granularity.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct Entry<V> {
    value: V,
    /// What the value was read from, with each path's stamp at the read.
    watched: Vec<(PathBuf, Stamp)>,
    /// Read since the last sweep; anything else is evicted there.
    used: bool,
}

/// The entries of a folder with whether each is a directory (a symlink to one counts).
pub(crate) type DirEntries = Vec<(PathBuf, bool)>;

/// One real read of `dir`, hidden entries left out (`platform::fs::is_hidden`): the one way
/// any browser or picker lists a folder for the user. `dir` itself may be hidden. The type
/// comes free with the entry on most filesystems; only a symlink needs the extra `stat`.
pub(crate) fn read_dir_entries(dir: &Path) -> DirEntries {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !crate::platform::fs::is_hidden(e))
        .map(|e| {
            let path = e.path();
            let is_dir = match e.file_type() {
                Ok(t) if t.is_symlink() => path.is_dir(),
                Ok(t) => t.is_dir(),
                Err(_) => path.is_dir(),
            };
            (path, is_dir)
        })
        .collect()
}

pub(crate) struct PolledCache<V> {
    entries: HashMap<PathBuf, Entry<V>>,
    /// Time of the last sweep that ran.
    last_sweep: f64,
}

impl<V> Default for PolledCache<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            last_sweep: 0.0,
        }
    }
}

impl<V> PolledCache<V> {
    /// The value for `path`, read by `load` on first use; the cache watches `path` itself.
    pub(crate) fn get_or_load(&mut self, path: &Path, load: impl FnOnce() -> V) -> &V {
        self.get_or_load_watching(path, || vec![path.to_path_buf()], load)
    }

    /// The value under `key`, read by `load` on first use and re-read once any path `watch`
    /// names changes (a value built from several files). `watch` and `load` run on a miss
    /// only, the stamps between them, so a change during the read shows at the next sweep.
    pub(crate) fn get_or_load_watching(
        &mut self,
        key: &Path,
        watch: impl FnOnce() -> Vec<PathBuf>,
        load: impl FnOnce() -> V,
    ) -> &V {
        let entry = self.entries.entry(key.to_path_buf()).or_insert_with(|| {
            let watched = watch()
                .into_iter()
                .map(|p| {
                    let s = stamp(&p);
                    (p, s)
                })
                .collect();
            Entry {
                value: load(),
                watched,
                used: false,
            }
        });
        entry.used = true;
        &entry.value
    }

    /// The cached value, without marking it used or reading anything.
    pub(crate) fn peek(&self, key: &Path) -> Option<&V> {
        self.entries.get(key).map(|e| &e.value)
    }

    /// Every `SWEEP_INTERVAL_SECS`: forgets the entries not read since the previous sweep and
    /// those whose watched paths changed (or vanished); the next read loads them again.
    /// Returns the keys of the changed ones, so a caller can bump its own version. Call once
    /// per frame with the frame time.
    pub(crate) fn sweep(&mut self, now: f64) -> Vec<PathBuf> {
        if now - self.last_sweep < SWEEP_INTERVAL_SECS {
            return Vec::new();
        }
        self.last_sweep = now;
        self.entries.retain(|_, e| std::mem::take(&mut e.used));
        let mut changed = Vec::new();
        self.entries.retain(|key, e| {
            let same = e.watched.iter().all(|(p, s)| stamp(p) == *s);
            if !same {
                changed.push(key.clone());
            }
            same
        });
        changed
    }

    /// The app wrote under `path` itself: forget what is cached at or below it.
    pub(crate) fn invalidate(&mut self, path: &Path) {
        self.entries.retain(|key, _| !key.starts_with(path));
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests;
