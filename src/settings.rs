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

use std::path::{Path, PathBuf};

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
    /// Every project folder ever opened or saved, most-recently-
    /// remembered first, capped at [`RECENT_PROJECTS_MAX`] — the File
    /// menu's own "Recent" list (`ui/top_bar.rs`) reads this. Deliberately
    /// just a bare list of paths, not a list of (path, timestamp) pairs —
    /// display order comes from each project's own `project.json` mtime
    /// at load time (`load_recent_projects`), not from anything this
    /// file tracks itself, so a project saved from a different machine/
    /// session still sorts correctly without this file knowing about it.
    #[serde(default)]
    recent_projects: Vec<String>,
}

/// The File menu's own "Recent" list never shows more than this many —
/// also the cap `remember_recent_project` truncates the stored list to,
/// so the file itself never grows past what's ever actually shown.
const RECENT_PROJECTS_MAX: usize = 16;

/// One entry in the File menu's "Recent" list — a remembered project
/// folder, its display name (just the folder's own name, same as the
/// New/Open folder picker's own listing), and its `project.json`'s
/// current mtime (`None` if the folder or that file no longer exists —
/// see `load_recent_projects`'s own doc comment for what happens then).
pub(crate) struct RecentProject {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) last_saved: Option<std::time::SystemTime>,
}

/// Descending by `last_saved`; entries with no readable mtime (the
/// project's folder or `project.json` went missing since it was last
/// remembered — renamed or deleted outside the app) sort to the end,
/// keeping their existing relative order rather than being dropped —
/// per this feature's own spec, a renamed/deleted project stays in the
/// list until the user actually tries to open it (`draw_top_bar`'s own
/// File-menu click handler is what surfaces that as an error).
fn sort_recent_by_last_saved(mut entries: Vec<RecentProject>) -> Vec<RecentProject> {
    entries.sort_by(|a, b| match (a.last_saved, b.last_saved) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    entries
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
static TEST_SETTINGS_DIR_OVERRIDE: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> =
    std::sync::OnceLock::new();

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
        if let Some(dir) = TEST_SETTINGS_DIR_OVERRIDE
            .get_or_init(|| std::sync::Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(dir.join("slimphony"));
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("slimphony"));
        }
    }
    std::env::var("HOME")
        .ok()
        .map(|home| PathBuf::from(home).join(".config").join("slimphony"))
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
    let Some(path) = settings_path() else {
        return SettingsFile::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return SettingsFile::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Writes the settings file, creating the settings directory if needed.
/// Every save goes through `read_settings_file` first and changes only
/// its own field (see `save_sample_libraries`/`save_last_midi_port`) —
/// this itself just serializes whatever `file` it's handed, so it's the
/// read-modify-write pairing at each call site that keeps one setting's
/// save from clobbering another's already on disk *when writes don't
/// overlap in time*.
///
/// Written to a uniquely-named temp file first, then renamed over the
/// real one — a plain `std::fs::write` straight to `settings.json`
/// (truncate, then write) leaves a real window where a reader sees a
/// half-written file; if that ever happens to land on the exact moment
/// another process/thread is also mid-write (two `SlimphonyApp`s open,
/// or several tests racing each other, since each of those does this
/// same read-modify-write independently), the result is invalid JSON —
/// and `read_settings_file` treats *any* parse failure as "nothing
/// configured yet," so the next save after that silently overwrites the
/// real file with empty defaults. A `rename()` within the same
/// directory is a single atomic filesystem operation on Linux, so
/// `settings.json` itself is always either the previous complete
/// version or this call's own complete version, never a torn mix of
/// both — the temp filename is unique per call (not a fixed `.tmp`
/// name) so two concurrent writers never corrupt *each other's* temp
/// file before either gets to rename it in; the two writes still race
/// for which one's content ends up on disk (last rename wins), but
/// "last full write wins" is a completely different, far less
/// dangerous failure mode than "the file is unreadable and everything
/// in it gets silently replaced with nothing."
fn write_settings_file(file: &SettingsFile) -> Result<(), String> {
    let dir = settings_dir().ok_or("No home directory found — can't save settings.".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_path = dir.join(format!("settings.json.{unique}.tmp"));
    std::fs::write(&tmp_path, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp_path, dir.join("settings.json")).map_err(|e| e.to_string())
}

/// Loads the configured sample libraries — see `read_settings_file` for
/// what an unreadable/missing file falls back to.
pub(crate) fn load_sample_libraries() -> Vec<SampleLibraryEntry> {
    read_settings_file()
        .sample_libraries
        .into_iter()
        .map(|d| SampleLibraryEntry {
            name: d.name,
            path: PathBuf::from(d.path),
        })
        .collect()
}

/// Writes the given sample libraries to disk, leaving every other
/// setting (e.g. `last_midi_port`) untouched. Silently returns `Err`
/// with a status-message-ready reason on failure — a settings-save
/// failure shouldn't be any more disruptive than that (unlike a project
/// save, there's no user work at risk of being lost).
pub(crate) fn save_sample_libraries(libraries: &[SampleLibraryEntry]) -> Result<(), String> {
    let mut file = read_settings_file();
    file.sample_libraries = libraries
        .iter()
        .map(|e| SampleLibraryData {
            name: e.name.clone(),
            path: e.path.display().to_string(),
        })
        .collect();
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

/// The File menu's "Recent" list, ordered by each project's own
/// `project.json` mtime (most recently saved first) — see
/// `sort_recent_by_last_saved`. A folder that's been renamed or deleted
/// since it was last remembered still appears (with `last_saved: None`,
/// sorted last) rather than being silently dropped from the list.
pub(crate) fn load_recent_projects() -> Vec<RecentProject> {
    let mapped = read_settings_file()
        .recent_projects
        .into_iter()
        .map(|p| {
            let path = PathBuf::from(p);
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            let last_saved = std::fs::metadata(path.join("project.json"))
                .and_then(|m| m.modified())
                .ok();
            RecentProject {
                path,
                name,
                last_saved,
            }
        })
        .collect();
    sort_recent_by_last_saved(mapped)
}

/// Records `dir` as the most recently opened/saved project, leaving
/// every other setting untouched — called from `app_project_io.rs`'s
/// `open_project`/`save_project` on success. Re-remembering an already-
/// present folder (comparing canonicalized paths, so `.`-relative vs.
/// absolute doesn't produce a duplicate) moves it to the front rather
/// than adding a second entry; the list is then capped at
/// [`RECENT_PROJECTS_MAX`], oldest-remembered dropped first.
pub(crate) fn remember_recent_project(dir: &Path) -> Result<(), String> {
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut file = read_settings_file();
    file.recent_projects.retain(|p| {
        std::fs::canonicalize(PathBuf::from(p)).unwrap_or_else(|_| PathBuf::from(p)) != canonical
    });
    file.recent_projects
        .insert(0, canonical.display().to_string());
    file.recent_projects.truncate(RECENT_PROJECTS_MAX);
    write_settings_file(&file)
}

/// `cargo test` runs every test in this binary in parallel by default,
/// and `with_temp_config_home` below can only be used by one test at a
/// time (it points the shared `TEST_SETTINGS_DIR_OVERRIDE` at its own
/// temp dir for the duration of `f`) — one process-wide lock, held for
/// the whole sandboxed section, serializes every caller against each
/// other. See `settings_dir`'s own comment for why the override itself
/// is a private static rather than the real `XDG_CONFIG_HOME` env var
/// this used to mutate directly — that raced against unrelated tests
/// elsewhere in the binary in a way this lock alone couldn't fix, since
/// it only ever serialized this module's own callers.
///
/// `pub(crate)`, not test-module-private: any test anywhere in this
/// binary that exercises a real `SlimphonyApp::save_project`/
/// `open_project` (`app_automation.rs`/`app_samples.rs`/`app_midi.rs`
/// all have several) must wrap itself in this too, not just this
/// module's own tests — both of those functions call `remember_
/// recent_project` on success, which writes the *real* settings file
/// exactly the same way `save_sample_libraries` does. A test that
/// skips this sandbox doesn't just risk a flaky assertion — it
/// overwrites the user's own real `~/.config/slimphony/settings.json`
/// with test data, observed live: a real run left `recent_projects`
/// full of `/tmp/slimphony_..._<pid>` scratch paths and silently wiped
/// the user's own configured `sample_libraries` down to empty, with no
/// error anywhere (see `read_settings_file`'s own "never an error the
/// caller has to handle" doc comment — that's exactly what let this
/// through unnoticed).
#[cfg(test)]
pub(crate) fn with_temp_config_home<T>(f: impl FnOnce() -> T) -> T {
    use std::sync::Mutex;
    static ENV_LOCK: Mutex<()> = Mutex::new(());
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("slimphony_settings_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let slot = TEST_SETTINGS_DIR_OVERRIDE.get_or_init(|| Mutex::new(None));
    let prev = slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(dir.clone());
    let result = f();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = prev;
    std::fs::remove_dir_all(&dir).ok();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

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
                SampleLibraryEntry {
                    name: "Drums".to_string(),
                    path: PathBuf::from("/home/user/Samples/Drums"),
                },
                SampleLibraryEntry {
                    name: "Vocals".to_string(),
                    path: PathBuf::from("/home/user/Samples/Vocals"),
                },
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
            assert_eq!(
                load_last_midi_port(),
                Some("Arturia KeyLab Essential".to_string())
            );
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
            save_sample_libraries(&[SampleLibraryEntry {
                name: "Drums".to_string(),
                path: PathBuf::from("/home/user/Samples/Drums"),
            }])
            .expect("save should succeed");
            assert_eq!(
                load_last_midi_port(),
                Some("Keyboard A".to_string()),
                "saving sample libraries shouldn't have erased the previously saved MIDI port"
            );

            save_last_midi_port("Keyboard B").expect("save should succeed");
            let loaded = load_sample_libraries();
            assert_eq!(
                loaded.len(),
                1,
                "saving the MIDI port shouldn't have erased the previously saved sample libraries"
            );
            assert_eq!(loaded[0].name, "Drums");
        });
    }

    /// Pure ordering logic, no filesystem/timing involved — real mtimes
    /// (`missing_project_json_still_appears_...` below) would make a
    /// descending-order assertion flaky if two temp files happened to
    /// land on the same mtime tick.
    #[test]
    fn sort_recent_by_last_saved_puts_newest_first_and_missing_mtimes_last() {
        let now = std::time::SystemTime::now();
        let older = now - std::time::Duration::from_secs(60);
        let entries = vec![
            RecentProject {
                path: PathBuf::from("/a"),
                name: "a".to_string(),
                last_saved: Some(older),
            },
            RecentProject {
                path: PathBuf::from("/b"),
                name: "b".to_string(),
                last_saved: None,
            },
            RecentProject {
                path: PathBuf::from("/c"),
                name: "c".to_string(),
                last_saved: Some(now),
            },
        ];
        let sorted = sort_recent_by_last_saved(entries);
        assert_eq!(
            sorted.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["c", "a", "b"]
        );
    }

    fn temp_project_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphony_recent_projects_test_{}_{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("project.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn missing_recent_projects_loads_as_empty() {
        with_temp_config_home(|| {
            assert!(load_recent_projects().is_empty());
        });
    }

    #[test]
    fn remembering_a_project_makes_it_load_back() {
        with_temp_config_home(|| {
            let dir = temp_project_dir("solo");
            remember_recent_project(&dir).expect("remember should succeed");
            let loaded = load_recent_projects();
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].path, std::fs::canonicalize(&dir).unwrap());
            assert!(loaded[0].last_saved.is_some());
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn remembering_an_already_present_project_moves_it_to_front_without_duplicating() {
        with_temp_config_home(|| {
            let a = temp_project_dir("a");
            let b = temp_project_dir("b");
            remember_recent_project(&a).expect("remember should succeed");
            remember_recent_project(&b).expect("remember should succeed");
            remember_recent_project(&a).expect("remember should succeed");
            let stored = read_settings_file().recent_projects;
            assert_eq!(
                stored.len(),
                2,
                "re-remembering `a` shouldn't add a second entry for it"
            );
            assert_eq!(
                stored[0],
                std::fs::canonicalize(&a).unwrap().display().to_string()
            );
            std::fs::remove_dir_all(&a).ok();
            std::fs::remove_dir_all(&b).ok();
        });
    }

    #[test]
    fn recent_projects_capped_at_max() {
        with_temp_config_home(|| {
            let dirs: Vec<PathBuf> = (0..RECENT_PROJECTS_MAX + 4)
                .map(|i| temp_project_dir(&format!("cap{i}")))
                .collect();
            for dir in &dirs {
                remember_recent_project(dir).expect("remember should succeed");
            }
            assert_eq!(load_recent_projects().len(), RECENT_PROJECTS_MAX);
            for dir in &dirs {
                std::fs::remove_dir_all(dir).ok();
            }
        });
    }

    #[test]
    fn missing_project_json_still_appears_in_the_list_with_no_last_saved_time() {
        with_temp_config_home(|| {
            let dir = temp_project_dir("vanishes");
            remember_recent_project(&dir).expect("remember should succeed");
            std::fs::remove_dir_all(&dir).unwrap();

            let loaded = load_recent_projects();
            assert_eq!(
                loaded.len(),
                1,
                "a renamed/deleted project should stay in the list, not be silently dropped"
            );
            assert_eq!(loaded[0].last_saved, None);
        });
    }
}
