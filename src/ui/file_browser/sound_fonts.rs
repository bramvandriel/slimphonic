//! What the Browser and the preset picker know of a SoundFont: the files an `.sfz` includes and
//! what it needs, an `.sf2`'s presets, each kept per file and modification time.

use crate::file_kind::{has_extension, preset_path, sf2_preset, sound_font_file};
use crate::load_safety::load_guarded;
use crate::lock::LockIgnorePoison;
use std::collections::{BTreeSet, HashMap};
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
    /// The deepest folder that holds all it needs (`sfz::Needs::top`).
    pub(crate) top: PathBuf,
    /// Its texts and sounds; none for an `.sf2`, which holds everything itself.
    files: BTreeSet<PathBuf>,
}

/// The `top` of an instrument read before whose `.sfz` lies outside `path` while a file it
/// needs is `path` or lies under it: moving `path` would part them. Reads no file. Only a
/// complete instrument is remembered, so one with a sound missing stays unprotected.
pub(crate) fn top_reaching(path: &Path) -> Option<PathBuf> {
    let facts = FACTS.lock_ignore_poison();
    facts.iter().find_map(|(sfz, (_, read))| {
        let font = read.as_ref().ok().filter(|_| !sfz.starts_with(path))?;
        // One whose `.sfz` is gone needs nothing any more.
        (font.files.iter().any(|f| f.starts_with(path)) && sfz.exists()).then(|| font.top.clone())
    })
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
static PRESETS: Kept<Arc<[PathBuf]>> = LazyLock::new(Default::default);

/// `read`'s answer for `path`, kept until the file is written again when `read` says it may be.
fn kept<T: Clone>(map: &Kept<T>, path: &Path, read: impl FnOnce() -> (T, bool)) -> T {
    let meta = std::fs::metadata(crate::file_kind::sound_font_file(path));
    let modified = meta.and_then(|m| m.modified()).ok();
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
    PRESETS
        .lock_ignore_poison()
        .retain(|path, _| elsewhere(path));
}

/// Whether the `.sfz` at `path` is a drum kit (`sfz::is_drum_kit`), told from its text alone:
/// a drag asks on every frame.
pub(crate) fn is_drum(path: &Path) -> bool {
    // An `.sf2` is the player's.
    if !has_extension(path, &["sfz"]) {
        return false;
    }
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
/// Looked for beside it and in the folder above.
pub(crate) fn fragment_reason(path: &Path) -> Option<String> {
    let beside = path.parent()?;
    let dirs = [Some(beside), beside.parent()].into_iter().flatten();
    let whole = dirs
        .flat_map(crate::polled_cache::read_dir_entries)
        .map(|(entry, _)| entry)
        .find(|other| included_by(other).iter().any(|part| part == path))?;
    let name = |p: &Path| crate::plugin_file_drop::file_name(p);
    Some(crate::texts::fill(
        "soundfont.fragment",
        &[("file", &name(path)), ("other", &name(&whole))],
    ))
}

/// Every other file the `.sfz` at `path` includes.
pub(super) fn included_by(path: &Path) -> Arc<[PathBuf]> {
    if !has_extension(path, &["sfz"]) {
        return Arc::default();
    }
    kept(&INCLUDES, path, || {
        let mut included = load_guarded(|| Ok(sfz::includes(path))).unwrap_or_default();
        included.retain(|other| other != path);
        (included.into(), true)
    })
}

/// The presets of the `.sf2` at `file`, by bank and program; none when it cannot be read.
pub(crate) fn sf2_presets(file: &Path) -> Arc<[PathBuf]> {
    kept(&PRESETS, file, || {
        let read = load_guarded(|| sf2::Sf2::open(file));
        let presets = read.as_ref().map_or_else(
            |_| Vec::new(),
            |sf2| {
                let paths = sf2.presets().iter();
                paths
                    .map(|p| preset_path(file, &p.name, p.number()))
                    .collect()
            },
        );
        (presets.into(), read.is_ok())
    })
}

/// `path`, an `.sf2` standing for its first preset.
pub(crate) fn first_preset(path: &Path) -> PathBuf {
    let first = has_extension(path, &["sf2"]).then(|| sf2_presets(path).first().cloned());
    first.flatten().unwrap_or_else(|| path.to_path_buf())
}

/// The facts of an `.sf2` or of one preset of it: the whole file's, and the preset as what a
/// click plays.
fn read_sf2(file: &Path, preset: u32) -> Result<SoundFont, String> {
    let mut sf2 = sf2::Sf2::open(file)?;
    let index = sf2.find(preset).ok_or("it has no such preset")?;
    let header = &sf2.presets()[index];
    let preview = preset_path(file, &header.name, header.number());
    Ok(SoundFont {
        size: std::fs::metadata(file).map_err(|e| e.to_string())?.len(),
        sounds: sf2.samples().len(),
        fingerprint: sf2.fingerprint()?,
        preview: Some(preview),
        top: file.parent().map(Path::to_path_buf).unwrap_or_default(),
        files: BTreeSet::new(),
    })
}

/// What the instrument at `path` needs, or why it cannot be read.
pub(crate) fn read_sound_font(path: &Path) -> Result<Arc<SoundFont>, String> {
    kept(&FACTS, path, || {
        let file = sound_font_file(path);
        if has_extension(file, &["sf2"]) {
            let preset = sf2_preset(path).map_or(sf2::FIRST, |(_, number)| number);
            let facts = load_guarded(|| read_sf2(file, preset)).map(Arc::new);
            let complete = facts.is_ok();
            return (facts, complete);
        }
        let needs = load_guarded(|| sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS));
        // A sound may still arrive: only a complete instrument is kept.
        let complete = needs.as_ref().is_ok_and(|needs| needs.missing.is_empty());
        let facts = needs.map(|needs| {
            let files = needs.texts.iter().chain(&needs.sounds);
            Arc::new(SoundFont {
                files: files.clone().map(|file| file.path.clone()).collect(),
                size: files.map(|file| file.size).sum(),
                sounds: needs.sounds.len(),
                fingerprint: needs.fingerprint,
                preview: needs.preview,
                top: needs.top,
            })
        });
        (facts, complete)
    })
}
