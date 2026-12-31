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
    /// `sfz::Needs::fingerprint`, which a song's "Collect anyway" keeps.
    pub(crate) fingerprint: String,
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
static DRUMS: Kept<bool> = LazyLock::new(Default::default);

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
    DRUMS.lock_ignore_poison().retain(|path, _| elsewhere(path));
}

/// Whether the `.sfz` at `path` is a drum kit (`sfz::is_drum_kit`), told from its text alone:
/// a drag asks on every frame.
pub(crate) fn is_drum(path: &Path) -> bool {
    kept(&DRUMS, path, || {
        let parsed = load_guarded(|| sfz::parse_file(path));
        let drum = parsed.is_ok_and(|instrument| {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let sounds = instrument.regions.iter().flat_map(|region| {
                let labels = [&region.region_label, &region.group_label];
                std::iter::once(region.sample.as_str())
                    .chain(labels.into_iter().flatten().map(String::as_str))
            });
            sfz::is_drum_kit(&name, sounds)
        });
        (drum, true)
    })
}

/// Why `path` is refused when another `.sfz` includes it: it is a part of that instrument.
/// Looked for beside it, in the folder above and in that folder's other folders.
pub(crate) fn fragment_reason(path: &Path) -> Option<String> {
    let above = path.parent()?.parent()?;
    let entries = |dir: &Path| crate::polled_cache::read_dir_entries(dir).into_iter();
    let beside = entries(above).flat_map(|(entry, is_dir)| match is_dir {
        true => entries(&entry)
            .filter(|(_, d)| !d)
            .map(|(p, _)| p)
            .collect(),
        false => vec![entry],
    });
    let whole = beside
        .filter(|other| crate::file_kind::is_sound_font(other))
        .find(|other| included_by(other).iter().any(|part| part == path))?;
    let name = |p: &Path| crate::plugin_file_drop::file_name(p);
    Some(crate::texts::fill(
        "soundfont.fragment",
        &[("file", &name(path)), ("other", &name(&whole))],
    ))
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
                fingerprint: needs.fingerprint,
                preview: needs.preview,
            })
        });
        (facts, complete)
    })
}
