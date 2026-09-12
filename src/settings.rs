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
    /// The MIDI input port name last selected — by the user via the top
    /// bar's device dropdown, or by hotplug auto-selection when a device
    /// just appeared (`MidiManager::select_port` is the one path both go
    /// through, and the one place this gets written). Read back at
    /// startup (`MidiManager::auto_connect`) so a controller the user was
    /// actually using last session gets reconnected automatically if
    /// it's plugged back in, ahead of the generic "first real-looking
    /// port" heuristic that otherwise applies.
    #[serde(default)]
    last_midi_port: Option<String>,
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

/// A settings directory tests can point `settings_dir()` at instead of
/// the real `XDG_CONFIG_HOME`/`HOME` — see `settings_dir`'s own comment
/// for why this exists rather than the more obvious `std::env::set_var`
/// sandbox this replaced.
#[cfg(test)]
static TEST_SETTINGS_DIR_OVERRIDE: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> = std::sync::OnceLock::new();

fn settings_dir() -> Option<PathBuf> {
    // Tests sandbox this by setting `TEST_SETTINGS_DIR_OVERRIDE`
    // (`tests::with_temp_config_home`) rather than actually mutating
    // `XDG_CONFIG_HOME` via `std::env::set_var`, the way this used to
    // work: `SlimphonyApp::new` (constructed by dozens of unrelated
    // tests all over the binary, running concurrently with these)
    // reads that same real env var on every construction, and
    // `std::env::set_var`/`var` racing across threads — even for
    // completely unrelated variable names — is a genuine data race at
    // the libc `environ` level, not just a logical one (it's why
    // `set_var` needs `unsafe` in newer Rust editions). That was
    // observed live here: this settings file's own writes occasionally
    // went missing under a full `cargo test` run (never under `cargo
    // test settings::`, i.e. only once those unrelated concurrent
    // `SlimphonyApp::new` calls were actually in the mix) despite this
    // module's own `ENV_LOCK` correctly serializing its own test
    // bodies against each other — that lock was never able to
    // serialize against callers it doesn't know about. A private
    // static only this module's own code touches sidesteps the shared
    // OS env block entirely.
    #[cfg(test)]
    {
        if let Some(dir) = TEST_SETTINGS_DIR_OVERRIDE.get_or_init(|| std::sync::Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Some(dir.join("slimphony"));
        }
    }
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

/// Reads the settings file as it currently stands on disk — an empty
/// (default) one if it doesn't exist yet (first run) or fails to parse
/// (corrupted by hand, or from some future version); never an error the
/// caller has to handle, since "nothing configured yet" is exactly how
/// a fresh install should behave anyway.
fn read_settings_file() -> SettingsFile {
    let Some(path) = settings_path() else { return SettingsFile::default() };
    let Ok(text) = std::fs::read_to_string(&path) else { return SettingsFile::default() };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Writes the settings file, creating the settings directory if needed.
/// Every save goes through `read_settings_file` first and changes only
/// its own field (see `save_sample_libraries`/`save_last_midi_port`) —
/// this itself just serializes whatever `file` it's handed, so it's the
/// read-modify-write pairing at each call site that keeps one setting's
/// save from clobbering another's already on disk.
fn write_settings_file(file: &SettingsFile) -> Result<(), String> {
    let dir = settings_dir().ok_or("No home directory found — can't save settings.".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("settings.json"), text).map_err(|e| e.to_string())
}

/// Loads the configured sample libraries — see `read_settings_file` for
/// what an unreadable/missing file falls back to.
pub(crate) fn load_sample_libraries() -> Vec<SampleLibraryEntry> {
    read_settings_file().sample_libraries.into_iter().map(|d| SampleLibraryEntry { name: d.name, path: PathBuf::from(d.path) }).collect()
}

/// Writes the given sample libraries to disk, leaving every other
/// setting (e.g. `last_midi_port`) untouched. Silently returns `Err`
/// with a status-message-ready reason on failure — a settings-save
/// failure shouldn't be any more disruptive than that (unlike a project
/// save, there's no user work at risk of being lost).
pub(crate) fn save_sample_libraries(libraries: &[SampleLibraryEntry]) -> Result<(), String> {
    let mut file = read_settings_file();
    file.sample_libraries = libraries.iter().map(|e| SampleLibraryData { name: e.name.clone(), path: e.path.display().to_string() }).collect();
    write_settings_file(&file)
}

/// Loads the MIDI input port last selected (by the user, or by hotplug
/// auto-select) — `None` if nothing's ever been selected yet, or the
/// settings file doesn't exist/fails to parse.
pub(crate) fn load_last_midi_port() -> Option<String> {
    read_settings_file().last_midi_port
}

/// Records `port_name` as the last-selected MIDI input port, leaving
/// every other setting untouched. Same best-effort failure handling as
/// `save_sample_libraries` — see its own doc comment.
pub(crate) fn save_last_midi_port(port_name: &str) -> Result<(), String> {
    let mut file = read_settings_file();
    file.last_midi_port = Some(port_name.to_string());
    write_settings_file(&file)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// `cargo test` runs every test in this binary in parallel by
    /// default, and `with_temp_config_home` below can only be used by
    /// one test at a time (it points the shared `TEST_SETTINGS_DIR_
    /// OVERRIDE` at its own temp dir for the duration of `f`) — one
    /// process-wide lock, held for the whole sandboxed section,
    /// serializes the tests in this module against each other. See
    /// `settings_dir`'s own comment for why the override itself is a
    /// private static rather than the real `XDG_CONFIG_HOME` env var
    /// this used to mutate directly — that raced against unrelated
    /// tests elsewhere in the binary in a way this lock alone couldn't
    /// fix, since it only ever serialized this module's own callers.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Points `settings_dir()` at a fresh temp dir for the duration of
    /// `f`, then restores whatever override (if any) was there before.
    fn with_temp_config_home<T>(f: impl FnOnce() -> T) -> T {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("slimphony_settings_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let slot = TEST_SETTINGS_DIR_OVERRIDE.get_or_init(|| Mutex::new(None));
        let prev = slot.lock().unwrap_or_else(|e| e.into_inner()).replace(dir.clone());
        let result = f();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = prev;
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

    #[test]
    fn missing_last_midi_port_loads_as_none() {
        with_temp_config_home(|| {
            assert_eq!(load_last_midi_port(), None);
        });
    }

    #[test]
    fn last_midi_port_round_trips_through_save_and_load() {
        with_temp_config_home(|| {
            save_last_midi_port("Arturia KeyLab Essential").expect("save should succeed");
            assert_eq!(load_last_midi_port(), Some("Arturia KeyLab Essential".to_string()));
        });
    }

    /// Saving one setting must not clobber the other — both live in the
    /// same `settings.json`, and `save_sample_libraries`/`save_last_midi_
    /// port` each get called independently of the other (e.g. connecting
    /// a MIDI device doesn't touch sample libraries, and vice versa).
    #[test]
    fn saving_sample_libraries_and_last_midi_port_dont_clobber_each_other() {
        with_temp_config_home(|| {
            save_last_midi_port("Keyboard A").expect("save should succeed");
            save_sample_libraries(&[SampleLibraryEntry { name: "Drums".to_string(), path: PathBuf::from("/home/user/Samples/Drums") }]).expect("save should succeed");
            assert_eq!(load_last_midi_port(), Some("Keyboard A".to_string()), "saving sample libraries shouldn't have erased the previously saved MIDI port");

            save_last_midi_port("Keyboard B").expect("save should succeed");
            let loaded = load_sample_libraries();
            assert_eq!(loaded.len(), 1, "saving the MIDI port shouldn't have erased the previously saved sample libraries");
            assert_eq!(loaded[0].name, "Drums");
        });
    }
}
