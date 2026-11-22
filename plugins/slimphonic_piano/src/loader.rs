//! Where the plugin gets its sound sets, and the process-wide cache they live in.
//!
//! Layout: the sets sit in `sounds/grand/`, `sounds/upright/` and `sounds/electric/` one level above the folder
//! holding the `.clap` (`plugins/slimphonic_piano/x86_64-unknown-linux-gnu/piano.clap` finds
//! `plugins/slimphonic_piano/sounds/`). The `.clap` path the host gave `init` is canonicalised
//! first, so a `~/.clap` symlink (what `tools/install_clap_plugins.sh` makes) resolves to the
//! repository's real folder.
//!
//! The first instance in a process decodes the sets, on the main thread inside `init`, so
//! every note it plays is there from the first block; later instances share the same `Arc`.
//! The cache holds only a `Weak` per canonical set folder: when the last instance goes the
//! memory is freed (on the main thread, in `destroy`), and the next first instance decodes
//! again. A failed load is never cached. Two threads asking for one folder decode it once.

use clap_abi::{ClapHost, ClapHostLog, CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_INFO};
use piano_core::SoundSet;
use std::collections::HashMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Instant;

/// Why a set did not load: its folder, and the reason for the log.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadFailure {
    pub path: PathBuf,
    pub reason: String,
}

impl LoadFailure {
    /// The line the Status bar shows (the host prefixes the plugin's name).
    pub(crate) fn status(&self) -> String {
        format!("Sound files missing: {}", self.path.display())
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

/// The set in `dir`, shared with every live instance that has it, decoded when none has.
/// The flag says this call decoded.
pub(crate) fn load_counted(dir: &Path) -> Result<(Arc<SoundSet>, bool), LoadFailure> {
    let fail = |reason: String| LoadFailure {
        path: dir.to_path_buf(),
        reason,
    };
    let canonical = std::fs::canonicalize(dir).map_err(|e| fail(e.to_string()))?;
    let slot = slot_of(&canonical);
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(set) = slot.set.upgrade() {
        return Ok((set, false));
    }
    slot.decodes += 1;
    let set = Arc::new(SoundSet::load(&canonical).map_err(|e| fail(e.to_string()))?);
    slot.set = Arc::downgrade(&set);
    Ok((set, true))
}

/// [`load_counted`] without the flag: the plain function the tests call.
#[cfg(test)]
pub(crate) fn load(dir: &Path) -> Result<Arc<SoundSet>, LoadFailure> {
    load_counted(dir).map(|(set, _)| set)
}

/// How many decodes of `dir` were tried in this process (tests).
#[cfg(test)]
pub(crate) fn decode_count(dir: &Path) -> usize {
    let canonical = std::fs::canonicalize(dir).expect("the folder exists");
    slot_of(&canonical)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .decodes
}

/// `<real folder of the .clap>/../sounds`, or `None` when the path cannot be resolved.
pub(crate) fn sounds_dir(clap: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(clap).ok()?;
    Some(real.parent()?.parent()?.join("sounds"))
}

/// The sets' folders under `sounds/`, in the order of the Sound parameter's values.
pub(crate) const SET_DIRS: [&str; 3] = ["grand", "upright", "electric"];

/// The three sets of one instance; each is loaded or says why not.
pub(crate) struct Sets {
    pub grand: Result<Arc<SoundSet>, LoadFailure>,
    pub upright: Result<Arc<SoundSet>, LoadFailure>,
    pub electric: Result<Arc<SoundSet>, LoadFailure>,
    /// The one log line (sets, ms, MB) when this call decoded anything.
    pub timing: Option<String>,
}

impl Sets {
    /// The three results in `SET_DIRS` order.
    pub(crate) fn results(&self) -> [&Result<Arc<SoundSet>, LoadFailure>; 3] {
        [&self.grand, &self.upright, &self.electric]
    }

    /// Every set failed with `failure` (no folder to look in).
    pub(crate) fn all_failed(failure: &LoadFailure) -> Self {
        Self {
            grand: Err(failure.clone()),
            upright: Err(failure.clone()),
            electric: Err(failure.clone()),
            timing: None,
        }
    }
}

/// Loads the three sets of `sounds`, the upright and the electric on threads of their own.
pub(crate) fn load_sets_in(sounds: &Path) -> Sets {
    let start = Instant::now();
    let join = |name: &str, handle: std::thread::ScopedJoinHandle<'_, _>| {
        handle.join().unwrap_or_else(|_| {
            Err(LoadFailure {
                path: sounds.join(name),
                reason: "the decode thread panicked".into(),
            })
        })
    };
    let (grand, upright, electric) = std::thread::scope(|s| {
        let upright = s.spawn(|| load_counted(&sounds.join("upright")));
        let electric = s.spawn(|| load_counted(&sounds.join("electric")));
        let grand = load_counted(&sounds.join("grand"));
        (grand, join("upright", upright), join("electric", electric))
    });
    let mut names = Vec::new();
    let mut bytes = 0;
    for (name, result) in SET_DIRS.iter().zip([&grand, &upright, &electric]) {
        if let Ok((set, true)) = result {
            names.push(*name);
            bytes += set.bytes;
        }
    }
    let timing = (!names.is_empty()).then(|| {
        format!(
            "Slim Piano: {} playable in {} ms, {:.1} MB",
            names.join("+"),
            start.elapsed().as_millis(),
            bytes as f64 / 1e6
        )
    });
    let keep = |r: Result<(Arc<SoundSet>, bool), LoadFailure>| r.map(|(set, _)| set);
    Sets {
        grand: keep(grand),
        upright: keep(upright),
        electric: keep(electric),
        timing,
    }
}

/// The sets this instance plays: beside the `.clap` for real, the synthetic set in tests.
pub(crate) fn load_sets() -> Sets {
    #[cfg(test)]
    {
        crate::test_set::shared_sets()
    }
    #[cfg(not(test))]
    {
        let missing = |reason: &str| LoadFailure {
            path: PathBuf::from("sounds"),
            reason: reason.into(),
        };
        match clap_plugin_support::plugin_path().and_then(sounds_dir) {
            Some(dir) => load_sets_in(&dir),
            None => Sets::all_failed(&missing("the host gave no usable plugin path")),
        }
    }
}

/// Main thread: the timing line and each failure go to stderr, each failure to the host's
/// `clap.log` as an error (the app shows it on the Status bar), and a load where all three sets are
/// playable says so at INFO (the panel's failure line ends on it, and the Status bar ignores
/// INFO). Nothing without the host extension; never a panic.
///
/// # Safety
/// `host` is null or the plugin's host, which outlives the plugin.
pub(crate) unsafe fn report(sets: &Sets, host: *const ClapHost) {
    if let Some(line) = &sets.timing {
        eprintln!("{line}");
    }
    let log = clap_plugin_support::host_extension::<ClapHostLog>(host, CLAP_EXT_LOG);
    for failure in sets.results().into_iter().filter_map(|r| r.as_ref().err()) {
        eprintln!("Slim Piano: {} ({})", failure.status(), failure.reason);
        if let Some(log) = log {
            let text = CString::new(failure.status().replace('\0', "")).unwrap_or_default();
            (log.log)(host, CLAP_LOG_ERROR, text.as_ptr());
        }
    }
    if let (Some(log), true) = (log, sets.results().iter().all(|r| r.is_ok())) {
        (log.log)(host, CLAP_LOG_INFO, c"Sounds loaded".as_ptr());
    }
}
