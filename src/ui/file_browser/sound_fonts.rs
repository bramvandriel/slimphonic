//! What the Browser and the preset picker know of an `.sfz`: the files it includes and what it
//! needs, each read once per file and modification time.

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
    pub(crate) preview: Option<PathBuf>,
}

type Kept<T> = LazyLock<Mutex<HashMap<PathBuf, (SystemTime, T)>>>;

/// `read`'s answer for `path`, kept until the file is written again.
fn kept<T: Clone>(map: &Kept<T>, path: &Path, read: impl FnOnce() -> T) -> T {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
        return read();
    };
    if let Some((at, value)) = map.lock_ignore_poison().get(path) {
        if *at == modified {
            return value.clone();
        }
    }
    // Unlocked: a click must not wait for the index's worker.
    let value = read();
    map.lock_ignore_poison()
        .insert(path.to_path_buf(), (modified, value.clone()));
    value
}

/// Every other file `path` includes.
pub(super) fn included_by(path: &Path) -> Arc<[PathBuf]> {
    static KEPT: Kept<Arc<[PathBuf]>> = LazyLock::new(Default::default);
    kept(&KEPT, path, || {
        let mut included = load_guarded(|| Ok(sfz::includes(path))).unwrap_or_default();
        included.retain(|other| other != path);
        included.into()
    })
}

/// What the instrument at `path` needs; `None` when it cannot be read.
pub(crate) fn read_sound_font(path: &Path) -> Option<Arc<SoundFont>> {
    static KEPT: Kept<Option<Arc<SoundFont>>> = LazyLock::new(Default::default);
    kept(&KEPT, path, || {
        let needs = load_guarded(|| sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS)).ok()?;
        let files = needs.texts.iter().chain(&needs.sounds);
        Some(Arc::new(SoundFont {
            size: files.map(|file| file.size).sum(),
            sounds: needs.sounds.len(),
            preview: needs.preview,
        }))
    })
}
