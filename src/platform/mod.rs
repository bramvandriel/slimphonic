//! The one place operating-system calls live. Real-time scheduling is
//! behind `rt`: Linux today, a stub elsewhere, so the audio and pool code
//! name no OS API.

pub(crate) mod clock;
pub(crate) mod cpu;
pub(crate) mod dylib;
pub(crate) mod fd;
pub(crate) mod fs;
pub(crate) mod memory;
pub(crate) mod os;
pub(crate) mod pressure;
pub(crate) mod process;
pub(crate) mod rt;
pub(crate) mod sleep;
pub(crate) mod stdout;
#[cfg(all(test, target_os = "linux"))]
mod test_tmp;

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

    /// The audio and pool code reaches the OS only through `platform` (test modules excepted).
    #[test]
    fn only_platform_names_os_scheduling_calls() {
        // Built in pieces so this file does not contain the literals itself.
        let needles = [
            format!("{}::", "libc"),
            "zb".to_string() + "us",
            format!("{}_", "RLIMIT"),
            format!("/{}/", "proc"),
            format!("\"/{}", "proc"),
            format!("/{}/", "sys"),
            format!("{}::", "libloading::os"),
        ];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![
            src.join("thread_pool.rs"),
            src.join("audio.rs"),
            src.join("live_events.rs"),
            src.join("audio_backend/cpal.rs"),
            src.join("rt_priority.rs"),
            src.join("clap_host/host_ext.rs"),
            src.join("midi_sync/sender.rs"),
            src.join("plugin_library.rs"),
            src.join("vst3_host/module.rs"),
            src.join("ladspa.rs"),
            src.join("sndfile.rs"),
            src.join("plugin_run_loop.rs"),
            src.join("web_catalog/install.rs"),
            src.join("web_catalog/data_folder.rs"),
            src.join("web_catalog/tools.rs"),
            src.join("web_catalog/probe.rs"),
        ];
        rust_files(&src.join("audio"), &mut files);
        assert!(files.len() > 5, "found the audio directory");
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            // Test modules (a bench reading the power profile) may name the OS.
            for (n, line) in crate::source_audit::production_lines(&text) {
                let code = line.split("//").next().unwrap();
                for needle in &needles {
                    assert!(
                        !code.contains(needle.as_str()),
                        "{}:{} names `{needle}`; OS calls belong in src/platform",
                        file.display(),
                        n
                    );
                }
            }
        }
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
