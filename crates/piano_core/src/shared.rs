//! The process-wide cache of loaded sound sets every sampled plugin (the Slim Piano, the Slim
//! Winds) keeps its sets in, and where their `sounds/` folder lies.
//!
//! The cache holds only a `Weak` per canonical set folder: while any instance holds the set the
//! next one shares it, when the last goes the memory is freed (on the caller's thread) and the
//! next asker decodes again. A failed load is never cached. Two threads asking for one folder
//! decode it once.

use crate::manifest::Manifest;
use crate::{SetKind, SoundSet};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

/// Why a set did not load: its folder, and the reason for the log.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadFailure {
    pub path: PathBuf,
    pub reason: String,
    /// The kind of a set that is there but is not one this plugin plays.
    pub refused: Option<SetKind>,
}

impl LoadFailure {
    /// The line the Status bar shows (the host prefixes the plugin's name).
    pub fn status(&self) -> String {
        let path = self.path.display();
        match self.refused {
            Some(SetKind::Wind) => format!("A wind sound set, not a piano set: {path}"),
            Some(_) => format!("Not a wind sound set: {path}"),
            None => format!("Sound files missing: {path}"),
        }
    }
}

/// What one folder's cache entry holds; the `Mutex` is held while the folder decodes, so a
/// second asker waits for the first.
#[derive(Default)]
struct Slot {
    set: Weak<SoundSet>,
    /// Decodes tried for this folder, failed ones included.
    decodes: usize,
}

static SLOTS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Slot>>>>> = LazyLock::new(Default::default);

fn slot_of(canonical: &Path) -> Arc<Mutex<Slot>> {
    let mut slots = SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
    slots.entry(canonical.to_path_buf()).or_default().clone()
}

/// The set in `dir`, shared with every live holder, decoded when none has it. The flag says
/// this call decoded. `accepts`: the kinds the plugin plays; a set of another kind fails like a
/// missing one (read from the manifest, before any audio is decoded), the engines would
/// otherwise assert on it.
pub fn load_counted(dir: &Path, accepts: &[SetKind]) -> Result<(Arc<SoundSet>, bool), LoadFailure> {
    let fail = |reason: String| LoadFailure {
        path: dir.to_path_buf(),
        reason,
        refused: None,
    };
    let check = |kind: SetKind| {
        if accepts.contains(&kind) {
            return Ok(());
        }
        Err(LoadFailure {
            reason: format!("a {kind} set, which this plugin does not play"),
            refused: Some(kind),
            ..fail(String::new())
        })
    };
    let canonical = std::fs::canonicalize(dir).map_err(|e| fail(e.to_string()))?;
    let slot = slot_of(&canonical);
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(set) = slot.set.upgrade() {
        check(set.kind)?;
        return Ok((set, false));
    }
    let manifest = Manifest::read(&canonical.join("manifest.json")).map_err(fail)?;
    check(manifest.kind)?;
    slot.decodes += 1;
    let set = Arc::new(SoundSet::load(&canonical).map_err(|e| fail(e.to_string()))?);
    slot.set = Arc::downgrade(&set);
    Ok((set, true))
}

/// [`load_counted`] without the flag.
pub fn load(dir: &Path, accepts: &[SetKind]) -> Result<Arc<SoundSet>, LoadFailure> {
    load_counted(dir, accepts).map(|(set, _)| set)
}

/// How many decodes of `dir` were tried in this process (tests).
pub fn decode_count(dir: &Path) -> usize {
    let canonical = std::fs::canonicalize(dir).expect("the folder exists");
    slot_of(&canonical)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .decodes
}

/// The sets of one plugin instance, in the order of its folder list; each is loaded or says why not.
pub struct Loaded<const N: usize> {
    pub sets: [Result<Arc<SoundSet>, LoadFailure>; N],
    /// The one log line (sets, ms, MB) when this call decoded anything.
    pub timing: Option<String>,
}

impl<const N: usize> Loaded<N> {
    /// Every set failed with `failure` (no folder to look in).
    pub fn all_failed(failure: &LoadFailure) -> Self {
        Self {
            sets: std::array::from_fn(|_| Err(failure.clone())),
            timing: None,
        }
    }

    /// Loads the sets of `dirs` under `sounds`, each on a thread of its own; `plugin` names the
    /// timing line; `accepts` as for [`load_counted`].
    pub fn load_in(plugin: &str, sounds: &Path, dirs: [&str; N], accepts: &[SetKind]) -> Self {
        let start = std::time::Instant::now();
        let loaded: [_; N] = std::thread::scope(|s| {
            let threads =
                dirs.map(|name| s.spawn(move || load_counted(&sounds.join(name), accepts)));
            let mut names = dirs.into_iter();
            threads.map(|handle| {
                let name = names.next().unwrap_or_default();
                handle.join().unwrap_or_else(|_| {
                    Err(LoadFailure {
                        path: sounds.join(name),
                        reason: "the decode thread panicked".into(),
                        refused: None,
                    })
                })
            })
        });
        let decoded: Vec<_> = dirs
            .iter()
            .zip(&loaded)
            .filter_map(|(name, r)| match r {
                Ok((set, true)) => Some((*name, set.bytes)),
                _ => None,
            })
            .collect();
        let timing = (!decoded.is_empty()).then(|| {
            let names: Vec<_> = decoded.iter().map(|d| d.0).collect();
            let bytes: usize = decoded.iter().map(|d| d.1).sum();
            format!(
                "{plugin}: {} playable in {} ms, {:.1} MB",
                names.join("+"),
                start.elapsed().as_millis(),
                bytes as f64 / 1e6
            )
        });
        Self {
            sets: loaded.map(|r| r.map(|(set, _)| set)),
            timing,
        }
    }
}

/// `<real folder of the .clap>/../sounds`, or `None` when the path cannot be resolved. The
/// `.clap` path is canonicalised first, so a `~/.clap` symlink finds the repository's folder.
pub fn sounds_dir(clap: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(clap).ok()?;
    Some(real.parent()?.parent()?.join("sounds"))
}
