//! Test builds only: one temporary root per test run. Before `main`, the test binary makes
//! `<temp>/slimphonic-test-<pid>`, points `TMPDIR` at it (so every `std::env::temp_dir()`,
//! ours, a hosted plugin's or a child process's, lands inside) and removes it when the run
//! exits. A run that died before its exit (a crash, a kill) leaves its root behind; the next
//! run removes every root whose process is gone. Tests that leaked folders straight into
//! `/tmp` once filled it with 2.7 GB in a day.

use std::path::{Path, PathBuf};

const ROOT_PREFIX: &str = "slimphonic-test-";

/// The run's root, set once before `main`.
static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Whether `name` is a test root whose process no longer runs.
fn is_stale_root(name: &str, alive: impl Fn(u32) -> bool) -> bool {
    name.strip_prefix(ROOT_PREFIX)
        .and_then(|pid| pid.parse::<u32>().ok())
        .is_some_and(|pid| !alive(pid))
}

fn process_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

/// Removes the roots of earlier runs that ended without removing their own.
fn sweep_stale_roots(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_stale_root(&name.to_string_lossy(), process_alive) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

extern "C" fn remove_root() {
    if let Some(root) = ROOT.get() {
        let _ = std::fs::remove_dir_all(root);
    }
}

/// Runs before `main` in a test binary (an `.init_array` entry): single-threaded, so setting
/// `TMPDIR` races nothing.
extern "C" fn set_up_root() {
    let parent = std::env::temp_dir();
    sweep_stale_roots(&parent);
    let root = parent.join(format!("{ROOT_PREFIX}{}", std::process::id()));
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    std::env::set_var("TMPDIR", &root);
    let _ = ROOT.set(root);
    // SAFETY: registers a plain `extern "C" fn()`, as `atexit` takes.
    unsafe { libc::atexit(remove_root) };
}

#[used]
#[link_section = ".init_array"]
static SET_UP_ROOT: extern "C" fn() = set_up_root;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_temp_dir_of_a_test_run_is_inside_its_own_root() {
        let root = ROOT.get().expect("set before main");
        assert_eq!(std::env::temp_dir(), *root);
        assert!(root.is_dir());
        let name = root.file_name().unwrap().to_string_lossy();
        assert_eq!(name, format!("{ROOT_PREFIX}{}", std::process::id()));
    }

    #[test]
    fn only_a_root_whose_process_is_gone_is_stale() {
        let alive = |pid: u32| pid == 42;
        assert!(is_stale_root("slimphonic-test-41", alive));
        assert!(!is_stale_root("slimphonic-test-42", alive));
        assert!(!is_stale_root("slimphonic-test-x", alive));
        assert!(!is_stale_root("slimphonic-frozen-41-3", alive));
        assert!(process_alive(std::process::id()));
    }
}
