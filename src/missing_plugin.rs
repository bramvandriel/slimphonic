//! A plugin that could not be found or failed to start, kept in its slot.
//!
//! The slot keeps the plugin's identity, saved parameters and state, and
//! connections, and saves them back unchanged, so a project opened where
//! the plugin is not installed loses nothing. An instrument slot is silent
//! (`InstrumentSlot::Missing`); an effect slot is a pass-through
//! (`EffectSlot::new_missing`).

use crate::app_undo::RemovedEffect;
use crate::plugin_source::PluginSource;
use crate::texts;

/// Why the plugin is not running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MissingReason {
    /// Its library file is not where the project says.
    NotFound { path: std::path::PathBuf },
    /// The file is there but the plugin did not start.
    FailedToStart { why: String },
    /// The project was opened with `--safe-mode`: nothing is loaded, everything is kept.
    SafeMode,
}

/// The "error" a loader returns in safe mode; `of_failure` turns it into `SafeMode`.
pub(crate) const SAFE_MODE_ERROR: &str = "safe mode";

impl MissingReason {
    /// The reason for `source` failing to load with `error`.
    pub fn of_failure(source: &PluginSource, error: String) -> Self {
        let path = source.path();
        if error == SAFE_MODE_ERROR {
            MissingReason::SafeMode
        } else if path.exists() {
            MissingReason::FailedToStart { why: error }
        } else {
            MissingReason::NotFound {
                path: path.to_path_buf(),
            }
        }
    }

    /// The hover text.
    pub fn describe(&self) -> String {
        match self {
            MissingReason::NotFound { path } => {
                texts::fill("plugin.not_found", &[("path", &path.display())])
            }
            MissingReason::FailedToStart { why } => {
                texts::fill("plugin.failed_to_start", &[("why", why)])
            }
            MissingReason::SafeMode => texts::text("plugin.safe_mode").to_string(),
        }
    }
}

/// A plugin that is not running, with everything that brings it back.
#[derive(Clone)]
pub(crate) struct MissingPlugin {
    pub source: PluginSource,
    pub display_name: String,
    /// Its parameter values and state as last saved, written back as they
    /// are.
    pub saved: RemovedEffect,
    pub reason: MissingReason,
}

impl MissingPlugin {
    /// A placeholder for `source` that failed to load with `error`.
    pub fn failed(
        source: &PluginSource,
        display_name: &str,
        saved: RemovedEffect,
        error: String,
    ) -> Self {
        MissingPlugin {
            reason: MissingReason::of_failure(source, error),
            source: source.clone(),
            display_name: display_name.to_string(),
            saved,
        }
    }
}
