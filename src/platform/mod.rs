//! The one place operating-system calls live. Real-time scheduling is
//! behind `rt`: Linux, Windows, a stub elsewhere, so the audio and pool code
//! name no OS API. Keeping the system from suspending is `suspend`.

#[allow(dead_code)] // until tutorial mode draws the picture
pub(crate) mod camera;
pub(crate) mod channel;
pub(crate) mod clock;
pub(crate) mod cpu;
pub(crate) mod doorbell;
pub(crate) mod dylib;
pub(crate) mod fd;
pub(crate) mod fs;
pub(crate) mod gui_thread;
pub(crate) mod memory;
#[cfg(windows)]
pub(crate) mod open_url;
pub(crate) mod os;
pub(crate) mod pressure;
pub(crate) mod process;
pub(crate) mod rt;
pub(crate) mod shm;
pub(crate) mod signals;
pub(crate) mod sleep;
pub(crate) mod stdout;
pub(crate) mod suspend;
#[cfg(all(test, windows))]
mod test_stack;
#[cfg(all(test, target_os = "linux"))]
mod test_tmp;
pub(crate) mod trash;

/// p99 of an ordinary thread's wake from `park` to its first instruction,
/// ns (`bench_worker_wake_latency`, Ryzen 7 6800HS, balanced profile,
/// 2026-10-26): what the graph's worker count deducts per thread.
pub(crate) const WAKE_P99_NS: u64 = 349_801;

/// The share of a block's real-time budget the mixer aims to use; more
/// workers are woken only while the serial render would exceed it. Low, so
/// a cost spike in the next block still fits.
pub(crate) const GRAPH_TARGET_SHARE: f64 = 0.25;

/// `pressure::cpu_some_avg10` above this (percent) gives one graph worker
/// back: other programs are waiting for the cores. Provisional, until a live
/// run under `stress -c 8` confirms it.
pub(crate) const PSI_BACKOFF_AVG10: f32 = 20.0;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !crate::source_audit::is_test_module_file(&path)
            {
                out.push(path);
            }
        }
    }

    /// Files (or directories, ending in `/`) under `src/` allowed to name the OS, each with why.
    /// Test modules are exempt everywhere (`production_lines`).
    const ALLOWED: [(&str, &str); 10] = [
        ("platform/", "the seams themselves"),
        (
            "fd_waker.rs",
            "its epoll arm is cfg-gated Linux with a non-Linux arm; may move later",
        ),
        (
            "embedded_gui.rs",
            "X11 embedding: the fd source sits in its cfg-gated Linux arm",
        ),
        (
            "embedded_gui/",
            "the X11 relay's uri-list reader keeps a path's raw bytes (Unix `OsString`)",
        ),
        (
            "ui/native_gui_live_tests.rs",
            "a test module declared by `#[path]`, which the scan cannot see",
        ),
        ("audio_backend/jack/", "JACK is Linux by definition"),
        (
            "online_libraries/child/",
            "the GTK child, cfg-gated to Linux",
        ),
        (
            "web_catalog/manifest.rs",
            "archive names in the catalogue (`.so` files in a tarball)",
        ),
        (
            "plugin_library.rs",
            "the `Contents/x86_64-linux` bundle table",
        ),
        (
            "audio_backend/pulse",
            "libpulse bindings: pulse_input and pulse_volume, Linux only",
        ),
    ];

    /// The whole of `src/` reaches the OS only through `platform` (test modules and the
    /// `ALLOWED` files excepted).
    #[test]
    fn only_platform_names_os_scheduling_calls() {
        // Built in pieces so this file does not contain the literals itself.
        let needles = [
            format!("{}::", "libc"),
            "zb".to_string() + "us",
            format!("{}_", "RLIMIT"),
            format!("std::os::{}", "unix"),
            format!("std::os::{}", "fd"),
            format!("std::os::{}", "linux"),
            format!("{}::", "libloading::os"),
            format!("\"/{}", "proc"),
            format!("\"/{}", "sys"),
            format!("\"/{}", "tmp"),
            format!("Contents/x86_64-{}", "linux"),
            format!("{}\"", ".so"),
        ];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        assert!(files.len() > 100, "found the source tree");
        let mut checked = 0;
        let mut hits = Vec::new();
        for file in files {
            let rel = crate::source_audit::rel_slash(&file, &src);
            if ALLOWED.iter().any(|(prefix, _)| rel.starts_with(prefix)) {
                continue;
            }
            checked += 1;
            let text = std::fs::read_to_string(&file).unwrap();
            for (n, line) in crate::source_audit::production_lines(&text) {
                let code = line.split("//").next().unwrap();
                for needle in &needles {
                    if code.contains(needle.as_str()) {
                        hits.push(format!("{rel}:{n} names `{needle}`"));
                    }
                }
            }
        }
        assert!(
            hits.is_empty(),
            "OS calls belong in src/platform:\n{}",
            hits.join("\n")
        );
        assert!(checked > 100, "the allow-list is not the whole tree");
    }

    /// The Top menu's memory readout reaches the OS through `platform::memory`.
    #[test]
    fn process_memory_mb_lives_in_platform() {
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/top_bar.rs"),
        )
        .unwrap();
        let production: String = crate::source_audit::production_lines(&text)
            .iter()
            .map(|l| format!("{}\n", l.1))
            .collect();
        let needles = [format!("{}::", "libc"), format!("/{}/self", "proc")];
        for needle in &needles {
            assert!(
                !production.contains(needle.as_str()),
                "top_bar.rs names `{needle}`"
            );
        }
        assert!(crate::platform::memory::process_memory_mb().is_some_and(|mb| mb > 0.0));
    }
}
