//! Where the plugin gets its sound sets: `sounds/<instrument>/` beside the folder holding the
//! `.clap` (`piano_core::shared` has the cache, the folder rule and the failure type). A missing
//! set silences that instrument only and is reported.

use crate::params::INSTRUMENT_COUNT;
use clap_abi::{ClapHost, ClapHostLog, CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_INFO};
pub(crate) use piano_core::shared::LoadFailure;
use piano_core::shared::Loaded;
use std::ffi::CString;
use std::path::Path;

/// The sets' folders under `sounds/`, in the order of the Instrument parameter's values.
pub(crate) const SET_DIRS: [&str; INSTRUMENT_COUNT] = ["trumpet", "tenor_sax"];

pub(crate) type Sets = Loaded<INSTRUMENT_COUNT>;

pub(crate) fn load_sets_in(sounds: &Path) -> Sets {
    Loaded::load_in("Slim Wind Instruments", sounds, SET_DIRS)
}

/// The sets this instance plays: beside the `.clap` for real, the synthetic ones in tests.
pub(crate) fn load_sets() -> Sets {
    #[cfg(test)]
    {
        crate::test_set::shared_sets()
    }
    #[cfg(not(test))]
    match clap_plugin_support::plugin_path().and_then(piano_core::shared::sounds_dir) {
        Some(dir) => load_sets_in(&dir),
        None => Sets::all_failed(&LoadFailure {
            path: "sounds".into(),
            reason: "the host gave no usable plugin path".into(),
        }),
    }
}

/// Main thread: the timing line and each failure go to stderr, each failure to the host's
/// `clap.log` as an error (the Status bar shows it), and a load where every set is playable says
/// so at INFO. Nothing without the host extension; never a panic.
///
/// # Safety
/// `host` is null or the plugin's host, which outlives the plugin.
pub(crate) unsafe fn report(sets: &Sets, host: *const ClapHost) {
    if let Some(line) = &sets.timing {
        eprintln!("{line}");
    }
    let log = clap_plugin_support::host_extension::<ClapHostLog>(host, CLAP_EXT_LOG);
    for failure in sets.sets.iter().filter_map(|r| r.as_ref().err()) {
        eprintln!(
            "Slim Wind Instruments: {} ({})",
            failure.status(),
            failure.reason
        );
        if let Some(log) = log {
            let text = CString::new(failure.status().replace('\0', "")).unwrap_or_default();
            (log.log)(host, CLAP_LOG_ERROR, text.as_ptr());
        }
    }
    if let (Some(log), true) = (log, sets.sets.iter().all(|r| r.is_ok())) {
        (log.log)(host, CLAP_LOG_INFO, c"Sounds loaded".as_ptr());
    }
}
