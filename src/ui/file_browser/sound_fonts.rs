//! What the Browser and the preset picker know of an `.sfz`: the files it includes and what it
//! needs, each kept per file and modification time.

use crate::load_safety::load_guarded;
use crate::lock::LockIgnorePoison;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// What one instrument needs, for its row.
pub(crate) struct SoundFont {
    /// The bytes of its texts and sounds.
    pub(crate) size: u64,
    pub(crate) sounds: usize,
    /// The sound a click plays.
    preview: Option<PathBuf>,
}

impl SoundFont {
    /// The sound a click plays, or why there is none.
    pub(crate) fn sound(&self) -> Result<PathBuf, String> {
        let none = || "it has no playable sound".to_string();
        self.preview.clone().ok_or_else(none)
    }
}

type Kept<T> = LazyLock<Mutex<HashMap<PathBuf, (SystemTime, T)>>>;

static INCLUDES: Kept<Arc<[PathBuf]>> = LazyLock::new(Default::default);
static FACTS: Kept<Result<Arc<SoundFont>, String>> = LazyLock::new(Default::default);

/// `read`'s answer for `path`, kept until the file is written again when `read` says it may be.
fn kept<T: Clone>(map: &Kept<T>, path: &Path, read: impl FnOnce() -> (T, bool)) -> T {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Some((at, value)) = map.lock_ignore_poison().get(path) {
        if Some(*at) == modified {
            return value.clone();
        }
    }
    // Unlocked: a click must not wait for the index's worker.
    let (value, keep) = read();
    if let Some(modified) = modified.filter(|_| keep) {
        map.lock_ignore_poison()
            .insert(path.to_path_buf(), (modified, value.clone()));
    }
    value
}

/// Forgets what is kept of the files under `root`.
pub(super) fn forget_under(root: &Path) {
    let elsewhere = |path: &PathBuf| !path.starts_with(root);
    INCLUDES
        .lock_ignore_poison()
        .retain(|path, _| elsewhere(path));
    FACTS.lock_ignore_poison().retain(|path, _| elsewhere(path));
}

/// Every other file `path` includes.
pub(super) fn included_by(path: &Path) -> Arc<[PathBuf]> {
    kept(&INCLUDES, path, || {
        let mut included = load_guarded(|| Ok(sfz::includes(path))).unwrap_or_default();
        included.retain(|other| other != path);
        (included.into(), true)
    })
}

/// What the instrument at `path` needs, or why it cannot be read.
pub(crate) fn read_sound_font(path: &Path) -> Result<Arc<SoundFont>, String> {
    kept(&FACTS, path, || {
        let needs = load_guarded(|| sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS));
        // A sound may still arrive: only a complete instrument is kept.
        let complete = needs.as_ref().is_ok_and(|needs| needs.missing.is_empty());
        let facts = needs.map(|needs| {
            let files = needs.texts.iter().chain(&needs.sounds);
            Arc::new(SoundFont {
                size: files.map(|file| file.size).sum(),
                sounds: needs.sounds.len(),
                preview: needs.preview,
            })
        });
        (facts, complete)
    })
}
