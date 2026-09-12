//! App-level settings that persist across restarts, independent of any
//! one project — today, just the list of configured sample-library
//! roots (`ui::SampleLibrary`, the "Manage sample libraries" dialog on
//! the Samples tab). Same hand-written-schema-via-`serde_json` approach
//! `project.rs` uses for the project file, kept as its own small file
//! rather than folded into `project.rs` since this data is explicitly
//! *not* part of any project — it should still be there the next time
//! the app opens a completely different (or no) project.
//!
//! Lives at `$XDG_CONFIG_HOME/slimphony/settings.json`, falling back to
//! `$HOME/.config/slimphony/settings.json` (the same fallback ALSA/most
//! Linux desktop apps use when `XDG_CONFIG_HOME` itself isn't set) —
//! hand-rolled rather than pulling in a directories/dirs crate, in
//! keeping with the project's own minimal-dependency goal.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
struct SettingsFile {
    #[serde(default)]
    sample_libraries: Vec<SampleLibraryData>,
}

#[derive(Serialize, Deserialize)]
struct SampleLibraryData {
    name: String,
    path: String,
}

/// One configured sample-library root, as loaded from (or about to be
/// written to) disk — pure data, no transient browsing state. `ui::
/// SampleLibrary` wraps one of these with the Samples tab's own
/// per-library navigation state (which subfolder it's currently
/// showing).
pub(crate) struct SampleLibraryEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
}

fn settings_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("slimphony"));
        }
    }
    std::env::var("HOME").ok().map(|home| PathBuf::from(home).join(".config").join("slimphony"))
}

fn settings_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("settings.json"))
}

/// Loads the configured sample libraries — an empty list if the
/// settings file doesn't exist yet (first run) or fails to parse
/// (corrupted by hand, or from some future version); never an error the
/// caller has to handle, since "no libraries configured yet" is exactly
/// how a fresh install should behave anyway.
pub(crate) fn load_sample_libraries() -> Vec<SampleLibraryEntry> {
    let Some(path) = settings_path() else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let Ok(file) = serde_json::from_str::<SettingsFile>(&text) else { return Vec::new() };
    file.sample_libraries.into_iter().map(|d| SampleLibraryEntry { name: d.name, path: PathBuf::from(d.path) }).collect()
}

/// Writes the given sample libraries to disk, creating the settings
/// directory if needed. Silently returns `Err` with a status-message-
/// ready reason on failure — a settings-save failure shouldn't be any
/// more disruptive than that (unlike a project save, there's no user
/// work at risk of being lost).
pub(crate) fn save_sample_libraries(libraries: &[SampleLibraryEntry]) -> Result<(), String> {
    let dir = settings_dir().ok_or("No home directory found — can't save settings.".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = SettingsFile { sample_libraries: libraries.iter().map(|e| SampleLibraryData { name: e.name.clone(), path: e.path.display().to_string() }).collect() };
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("settings.json"), text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// `std::env::set_var` mutates process-wide state, but `cargo test`
    /// runs every test in this binary in parallel by default — without
    /// this, the three tests below race on the same `XDG_CONFIG_HOME`
    /// var and intermittently see each other's temp dir (caught live:
    /// flaky failures once other unrelated tests elsewhere in the
    /// binary changed how these got scheduled). One process-wide lock,
    /// held for the whole sandboxed section, serializes them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Points `XDG_CONFIG_HOME` at a fresh temp dir for the duration of
    /// `f`, then restores whatever was there before — the settings
    /// module reads this env var fresh on every call, so tests can
    /// safely sandbox it without touching the real user config.
    fn with_temp_config_home<T>(f: impl FnOnce() -> T) -> T {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("slimphony_settings_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let prev = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        let result = f();
        match prev {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        std::fs::remove_dir_all(&dir).ok();
        result
    }

    #[test]
    fn missing_settings_file_loads_as_empty_not_an_error() {
        with_temp_config_home(|| {
            assert!(load_sample_libraries().is_empty());
        });
    }

    #[test]
    fn sample_libraries_round_trip_through_save_and_load() {
        with_temp_config_home(|| {
            let libs = vec![
                SampleLibraryEntry { name: "Drums".to_string(), path: PathBuf::from("/home/user/Samples/Drums") },
                SampleLibraryEntry { name: "Vocals".to_string(), path: PathBuf::from("/home/user/Samples/Vocals") },
            ];
            save_sample_libraries(&libs).expect("save should succeed");

            let loaded = load_sample_libraries();
            assert_eq!(loaded.len(), 2);
            assert_eq!(loaded[0].name, "Drums");
            assert_eq!(loaded[0].path, PathBuf::from("/home/user/Samples/Drums"));
            assert_eq!(loaded[1].name, "Vocals");
        });
    }

    #[test]
    fn corrupted_settings_file_loads_as_empty_rather_than_panicking() {
        with_temp_config_home(|| {
            let dir = settings_dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), "not valid json").unwrap();
            assert!(load_sample_libraries().is_empty());
        });
    }
}
