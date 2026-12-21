//! Where the plugin gets its sound sets.
//!
//! Layout: the sets sit in the `sounds/<set>/` folders of `SET_DIRS`, one level above the folder
//! holding the `.clap` (`plugins/slimphonic_piano/x86_64-unknown-linux-gnu/piano.clap` finds
//! `plugins/slimphonic_piano/sounds/`). The process-wide cache of loaded sets, the folder rule
//! and the failure type are `piano_core::shared`: the first instance in a process decodes the
//! sets, on the main thread inside `init`, so every note it plays is there from the first
//! block; later instances share the same `Arc`.

use crate::params::SOUND_COUNT;
use clap_abi::{ClapHost, ClapHostLog, CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_INFO};
#[cfg(test)]
pub(crate) use piano_core::shared::load_counted;
#[cfg(test)]
pub(crate) use piano_core::shared::{decode_count, load};
pub(crate) use piano_core::shared::{sounds_dir, LoadFailure, Loaded};
use std::ffi::CString;
use std::path::Path;

/// The kinds of set the piano plays (the manifest's `kind`); a wind set is the Winds'.
pub(crate) const KINDS: [piano_core::SetKind; 3] = [
    piano_core::SetKind::Grand,
    piano_core::SetKind::Electric,
    piano_core::SetKind::Harpsichord,
];

/// The sets' folders under `sounds/`, in the order of the Sound parameter's values.
pub(crate) const SET_DIRS: [&str; SOUND_COUNT] = ["grand", "upright", "electric", "harpsichord"];

/// The sets of one instance in `SET_DIRS` order; each is loaded or says why not.
pub(crate) type Sets = Loaded<SOUND_COUNT>;

/// Loads the sets of `sounds`, each on a thread of its own.
pub(crate) fn load_sets_in(sounds: &Path) -> Sets {
    Loaded::load_in("Slim Piano", sounds, SET_DIRS, &KINDS)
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
            path: std::path::PathBuf::from("sounds"),
            reason: reason.into(),
            refused: None,
        };
        match clap_plugin_support::plugin_path().and_then(sounds_dir) {
            Some(dir) => load_sets_in(&dir),
            None => Sets::all_failed(&missing("the host gave no usable plugin path")),
        }
    }
}

/// Main thread: the timing line and each failure go to stderr, each failure to the host's
/// `clap.log` as an error (the app shows it on the Status bar), and a load where every set is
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
    for failure in sets.sets.iter().filter_map(|r| r.as_ref().err()) {
        eprintln!("Slim Piano: {} ({})", failure.status(), failure.reason);
        if let Some(log) = log {
            let text = CString::new(failure.status().replace('\0', "")).unwrap_or_default();
            (log.log)(host, CLAP_LOG_ERROR, text.as_ptr());
        }
    }
    if let (Some(log), true) = (log, sets.sets.iter().all(|r| r.is_ok())) {
        (log.log)(host, CLAP_LOG_INFO, c"Sounds loaded".as_ptr());
    }
}
