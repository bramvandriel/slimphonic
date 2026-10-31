//! Online libraries: sound services (Splice, BandLab, Freesound) shown as their real
//! websites in a window of their own, with the files their download buttons fetch landing
//! in a folder per service that the Samples tab lists. The design and its decisions:
//! `docs/design-notes.md`, "Online libraries", and `plans/20261029.OnlineLibraries.md`.
//!
//! This module holds the pure rules (no egui, no GTK): the per-site recipes, the file-name
//! rules for downloads and the protocol the app and its web child speak.

pub(crate) mod bench;
pub(crate) mod check;
pub(crate) mod child;
pub(crate) mod downloads;
pub(crate) mod names;
pub(crate) mod preload;
pub(crate) mod protocol;
pub(crate) mod recipe;
pub(crate) mod sign_in;

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod check_tests;
#[cfg(test)]
mod downloads_tests;
#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod preload_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod recipe_tests;
#[cfg(test)]
mod sign_in_tests;

use std::path::PathBuf;

/// Where the web child keeps its logins, site data and cache:
/// `$XDG_DATA_HOME/slimphonic/online` (`~/.local/share/slimphonic/online`).
pub(crate) fn default_data_dir() -> PathBuf {
    if cfg!(test) {
        return test_root().join("data");
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("slimphonic/online")
}

/// Where downloads go by default: `~/Samples/Online`, a folder per service in it.
pub(crate) fn default_download_root() -> PathBuf {
    if cfg!(test) {
        return test_root().join("Online");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Samples/Online")
}

/// Where a test app keeps its online folders: never the user's own downloads or logins.
fn test_root() -> PathBuf {
    std::env::temp_dir().join(format!("slimphonic-online-test-{}", std::process::id()))
}

/// The folder a download is written to until it is complete, inside the download root
/// (same filesystem, so the final rename is atomic) but outside every service's folder,
/// so a half file never lists as a sample.
pub(crate) const INCOMING_DIR: &str = ".incoming";
