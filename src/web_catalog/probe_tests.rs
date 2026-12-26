use std::path::{Path, PathBuf};
use test_tmp::TestDir;

use super::probe::*;

/// The child half of the end-to-end tests. `probe()` re-executes the running executable, which
/// here is the test binary, with `SLIMPHONIC_PROBE` set and this test as its only filter (see
/// `child_args`); `main()` is not involved. With the variable unset (every normal run) this
/// does nothing; with it set it does the child's work, prints the JSON line and exits before
/// the harness prints anything else.
#[test]
fn probe_child_entry() {
    if std::env::var_os(super::probe::PROBE_ENV).is_some() {
        // The crash fixture aborts this child on purpose.
        crate::platform::process::no_core_dumps();
    }
    if let Some(code) = child_mode_entry() {
        std::process::exit(code);
    }
}

use crate::platform::os::Os;

fn bundled_claps() -> Vec<PathBuf> {
    let root = crate::plugin_library::bundled_plugins_root();
    let mut found = Vec::new();
    for dir in std::fs::read_dir(&root).unwrap().flatten() {
        let Ok(files) = std::fs::read_dir(dir.path().join(Os::CURRENT.target_folder())) else {
            continue;
        };
        for file in files.flatten() {
            let p = file.path();
            if p.extension().and_then(|e| e.to_str()) == Some("clap") && p.is_file() {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn every_bundled_clap_probes_ok_in_process() {
    let claps = bundled_claps();
    assert!(claps.len() >= 10, "found the committed plugins");
    for path in claps {
        let doc: serde_json::Value = serde_json::from_str(&run_child(&path)).unwrap();
        assert_eq!(doc["ok"], true, "{}: {doc}", path.display());
        let plugins = doc["plugins"].as_array().unwrap();
        assert!(!plugins.is_empty(), "{}", path.display());
        let id = plugins[0]["id"].as_str().unwrap();
        assert!(id.starts_with("com.slimphonic."), "{id}");
    }
}

#[cfg(windows)]
#[test]
fn the_probe_child_is_told_the_usual_windows_folders() {
    let child = invocation("slimphonic.exe".into(), Path::new("a.clap"));
    for name in ["TEMP", "APPDATA", "ProgramFiles(x86)"] {
        let passed = child.env.iter().find(|(key, _)| key == name);
        assert_eq!(passed.map(|(_, v)| v.clone()), std::env::var_os(name));
    }
}

#[test]
fn a_non_library_is_rejected_with_a_reason() {
    let dir = TestDir::new("probe_notlib");
    for name in ["junk.clap", "junk.so", "junk.txt"] {
        let file = dir.join(name);
        std::fs::write(&file, b"this is not an ELF file").unwrap();
        let doc: serde_json::Value = serde_json::from_str(&run_child(&file)).unwrap();
        assert_eq!(doc["ok"], false, "{name}");
        assert!(!doc["error"].as_str().unwrap().is_empty(), "{name}");
    }
}

#[test]
fn the_parent_probes_a_bundled_plugin_through_a_child_process() {
    let path = bundled_claps().remove(0);
    match probe(&path) {
        ProbeResult::Ok(plugins) => {
            assert!(!plugins.is_empty());
            assert!(plugins[0].id.starts_with("com.slimphonic."), "{plugins:?}");
            assert!(!plugins[0].name.is_empty());
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

#[test]
fn the_parent_reports_a_non_library_as_rejected() {
    let dir = TestDir::new("probe_rejected");
    let file = dir.join("junk.clap");
    std::fs::write(&file, b"not a library").unwrap();
    assert!(matches!(probe(&file), ProbeResult::Rejected(why) if !why.is_empty()));
}

const CRASHING_ENTRY: &str = r#"
#include <stdint.h>
#include <stdlib.h>
typedef struct { uint32_t major, minor, revision; } version_t;
typedef struct {
    version_t clap_version;
    int (*init)(const char *plugin_path);
    void (*deinit)(void);
    const void *(*get_factory)(const char *factory_id);
} entry_t;
static int init(const char *p) { (void)p; abort(); }
static void deinit(void) {}
static const void *get_factory(const char *id) { (void)id; return 0; }
const entry_t clap_entry = { {1, 2, 0}, init, deinit, get_factory };
"#;

#[cfg(target_os = "linux")]
#[test]
fn a_plugin_that_aborts_in_init_is_reported_crashed_and_we_survive() {
    let dir = TestDir::new("probe_crash");
    let source = dir.join("crash.c");
    let library = dir.join("crash.clap");
    std::fs::write(&source, CRASHING_ENTRY).unwrap();
    let cc = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join("cc"))
        .find(|c| c.is_file())
        .expect("a C compiler (`cc`) is required for the crash-fixture test");
    let build = super::tools::Invocation::for_program(
        cc,
        [
            "-shared".as_ref(),
            "-fPIC".as_ref(),
            "-o".as_ref(),
            library.as_os_str(),
            source.as_os_str(),
        ] as [&std::ffi::OsStr; 5],
    )
    .with_timeout(std::time::Duration::from_secs(60));
    super::tools::run(build).expect("compiling the crash fixture");

    match probe(&library) {
        ProbeResult::Crashed { signal_or_code } => {
            assert!(signal_or_code.is_some());
            assert!(ProbeResult::Crashed { signal_or_code }
                .to_string()
                .contains("crashed while loading"));
        }
        other => panic!("expected Crashed, got {other:?}"),
    }
}

#[test]
fn the_quarantine_marker_round_trips() {
    let dir = TestDir::new("probe_quarantine");
    let q = Quarantine::new(dir.join("quarantine"));
    let a = Path::new("/home/x/.clap/Some Plugin.clap");
    let b = Path::new("/home/x/.clap/Other.clap");

    assert!(q.pending().is_empty());
    let guard = q.arm(a).unwrap();
    assert_eq!(q.pending(), vec![a.to_path_buf()]);
    drop(guard);
    assert!(
        q.pending().is_empty(),
        "the finished load removes its marker"
    );

    // A crash leaves the marker behind: simulate it by leaking the guard.
    std::mem::forget(q.arm(a).unwrap());
    std::mem::forget(q.arm(b).unwrap());
    assert_eq!(q.pending().len(), 2);
    q.clear(a);
    assert_eq!(q.pending(), vec![b.to_path_buf()]);
    q.clear(b);
    assert!(q.pending().is_empty());
}

fn marker_files(q_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(q_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_quarantine_marker_is_named_by_a_hash_that_never_changes() {
    let base = TestDir::new("probe_marker_name");
    let dir = base.join("quarantine");
    let q = Quarantine::new(dir.clone());
    std::mem::forget(q.arm(Path::new("/home/x/.clap/Some Plugin.clap")).unwrap());
    assert_eq!(
        marker_files(&dir),
        vec!["Some_Plugin.clap-467ff9025611245b.json"]
    );
}

#[test]
fn a_marker_from_a_previous_run_is_found_reported_and_released() {
    let base = TestDir::new("probe_marker_restart");
    let dir = base.join("quarantine");
    let a = PathBuf::from("/home/x/.clap/Some Plugin.clap");
    std::mem::forget(Quarantine::new(dir.clone()).arm(&a).unwrap());

    let q = Quarantine::new(dir.clone());
    assert_eq!(q.unreported(), vec![a.clone()]);
    q.mark_reported(std::slice::from_ref(&a));
    assert!(Quarantine::new(dir.clone()).unreported().is_empty());
    assert_eq!(Quarantine::new(dir.clone()).pending(), vec![a.clone()]);
    Quarantine::new(dir.clone()).clear(&a);
    assert!(q.pending().is_empty());
    assert!(marker_files(&dir).is_empty());
}

#[test]
fn a_marker_under_an_old_style_name_is_dropped_not_kept_forever() {
    let base = TestDir::new("probe_marker_old");
    let dir = base.join("quarantine");
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("Old.clap-0123456789abcdef.json");
    std::fs::write(&old, r#"{"path":"/home/x/.clap/Old.clap","written_at":1}"#).unwrap();
    let q = Quarantine::new(dir.clone());
    assert!(q.pending().is_empty());
    assert!(q.unreported().is_empty());
    assert!(q.pending_editors().is_empty());
    assert!(!old.exists(), "an unreleasable marker is deleted");
}

#[test]
fn display_texts_are_status_bar_ready() {
    assert_eq!(
        ProbeResult::Crashed {
            signal_or_code: None
        }
        .to_string(),
        "crashed while loading"
    );
    assert!(ProbeResult::TimedOut.to_string().contains("20 seconds"));
}

/// A scan root with a plain web-installed `.clap`, a web-installed `.clap` bundle directory
/// (Cardinal's layout) and a plugin the user brought: (folder holding `clap/` and the
/// quarantine, root, watched files, the user's file).
fn scan_rig(tag: &str) -> (TestDir, PathBuf, Vec<PathBuf>, PathBuf) {
    let base = TestDir::new(&format!("probe_{tag}"));
    let root = base.join("clap");
    let plugin = |dir: &str, file: &str| crate::plugin_library::bundled_clap(dir, file);
    std::fs::create_dir_all(root.join("Bundle.clap")).unwrap();
    std::fs::copy(
        plugin("slimphonic_gate", "gate.clap"),
        root.join("Gate.clap"),
    )
    .unwrap();
    std::fs::copy(
        plugin("slimphonic_delay", "delay.clap"),
        root.join("Bundle.clap").join("Delay.clap"),
    )
    .unwrap();
    std::fs::copy(
        plugin("slimphonic_reverb", "reverb.clap"),
        root.join("Own.clap"),
    )
    .unwrap();
    let watched = vec![root.join("Gate.clap"), root.join("Bundle.clap")];
    let own = root.join("Own.clap");
    (base, root, watched, own)
}

/// Each file's marker exists only while that file loads: when one is armed no other marker is
/// on disk, a web-installed bundle's binary arms its bundle, and the user's own plugin arms its
/// own path. A finished scan leaves no marker.
#[test]
fn a_scan_arms_each_library_only_around_its_own_load() {
    let (_base, root, watched, own) = scan_rig("scan_arms");
    let q = Quarantine::new(root.with_file_name("quarantine"));
    let watch = QuarantineWatch::new(&q, watched.clone());
    let armed = std::cell::RefCell::new(Vec::new());
    let arm = |library: &Path| {
        assert!(
            q.pending().is_empty(),
            "another marker is live at {library:?}"
        );
        let guard = watch.arm(library);
        armed
            .borrow_mut()
            .push((library.to_path_buf(), q.pending()));
        guard
    };
    let safety = crate::plugin_library::ScanSafety {
        skip: &[],
        arm: &arm,
    };
    let found = crate::clap_host::scan_dirs(std::slice::from_ref(&root), &safety);
    assert_eq!(found.len(), 3);
    assert!(q.pending().is_empty(), "the scan left a marker behind");
    let mut armed = armed.into_inner();
    armed.sort();
    assert_eq!(
        armed,
        vec![
            (
                root.join("Bundle.clap").join("Delay.clap"),
                vec![watched[1].clone()]
            ),
            (root.join("Gate.clap"), vec![watched[0].clone()]),
            (own.clone(), vec![own]),
        ]
    );
}

/// A load that never returns (simulated by leaking that one guard, as a crash would) leaves
/// the marker of that file alone: the next start quarantines the culprit, not every
/// web-installed plugin.
#[test]
fn a_crash_while_scanning_marks_only_the_file_it_happened_in() {
    let (_base, root, watched, _) = scan_rig("scan_crash");
    let q = Quarantine::new(root.with_file_name("quarantine"));
    let watch = QuarantineWatch::new(&q, watched.clone());
    let culprit = root.join("Bundle.clap").join("Delay.clap");
    let arm = |library: &Path| {
        let guard = watch.arm(library);
        if library == culprit {
            std::mem::forget(guard);
            return None;
        }
        guard
    };
    let safety = crate::plugin_library::ScanSafety {
        skip: &[],
        arm: &arm,
    };
    crate::clap_host::scan_dirs(std::slice::from_ref(&root), &safety);
    assert_eq!(q.pending(), vec![watched[1].clone()]);
}

/// A bundled plugin is never watched: a crash in our own binary is not the user's library to
/// skip.
#[test]
fn a_bundled_plugin_is_never_watched() {
    let q = Quarantine::new(std::env::temp_dir().join("slimphonic_never_created_quarantine"));
    let watch = QuarantineWatch::new(&q, Vec::new());
    let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    assert!(watch.arm(&gate).is_none());
    assert!(q.pending().is_empty());
}

/// A crash while a library the user brought is scanned leaves that library's marker, so the
/// next automated scan skips it; a scan that returns leaves nothing.
#[test]
fn a_crash_in_the_users_own_library_leaves_its_marker() {
    let (_base, root, _, own) = scan_rig("own_crash");
    let q = Quarantine::new(root.with_file_name("quarantine"));
    let watch = QuarantineWatch::new(&q, Vec::new());
    let arm = |library: &Path| {
        let guard = watch.arm(library);
        if library == own {
            std::mem::forget(guard);
            return None;
        }
        guard
    };
    let safety = crate::plugin_library::ScanSafety {
        skip: &[],
        arm: &arm,
    };
    crate::clap_host::scan_dirs(std::slice::from_ref(&root), &safety);
    assert_eq!(q.pending(), vec![own.clone()]);
    // The next scan skips it, and the crash cannot repeat.
    let skip = [own];
    let safety = crate::plugin_library::ScanSafety {
        skip: &skip,
        arm: &|_: &Path| None,
    };
    let found = crate::clap_host::scan_dirs(std::slice::from_ref(&root), &safety);
    assert_eq!(found.len(), 2);
}

/// A user VST3 is marked by its bundle folder, so the Status line and the skip name the bundle.
#[test]
fn a_users_vst3_is_marked_by_its_bundle() {
    let base = TestDir::new("probe_vst3_bundle");
    let q = Quarantine::new(base.join("quarantine"));
    let watch = QuarantineWatch::new(&q, Vec::new());
    let bundle = Path::new("/x/Own.vst3");
    std::mem::forget(watch.arm(&bundle.join("Contents/x86_64-linux/Own.so")));
    assert_eq!(q.pending(), vec![bundle.to_path_buf()]);
}
