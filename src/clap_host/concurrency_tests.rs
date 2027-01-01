//! Every committed `plugins/*/*.clap`, loaded from disk the way a host
//! loads it, runs `clap_test_host`'s shared concurrency test: `process`
//! on one thread while the main thread saves and loads state, reads every
//! param and the latency, and services `on_main_thread`. The Sampler and
//! Drum Kit also get their sample loads (raw PCM through `clap.state`, a
//! file through the drum-pad extension) in the same loop.
//!
//! It checks the binaries that actually ship rather than a fresh build
//! of their source.

use super::contract_tests::{bundled_plugin_files, installed_vital, mask_vital_samples};
use super::*;
use std::time::Duration;

const SAMPLER_ID: &str = "com.slimphonic.sampler";
const DRUMKIT_ID: &str = "com.slimphonic.drumkit";
const TRIADIC_SYNTH_ID: &str = "com.slimphonic.triadic_synth";

/// A Sampler `clap.state` blob carrying raw PCM (the host's own
/// `load_sample` format: a frame count, then interleaved stereo `f32`): a
/// short ramp whose length varies by round.
fn sampler_raw_pcm(round: u32) -> Vec<u8> {
    let frames = 1_000 + round % 500;
    let mut bytes = Vec::with_capacity(8 + frames as usize * 8);
    bytes.extend_from_slice(&CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes());
    bytes.extend_from_slice(&frames.to_le_bytes());
    for i in 0..frames {
        let s = (i as f32 / frames as f32 * 0.5).to_le_bytes();
        bytes.extend_from_slice(&s);
        bytes.extend_from_slice(&s);
    }
    bytes
}

/// Loads `info`'s file the way the host does, runs `body` with its entry, then deinits it.
pub(super) fn with_entry<R>(info: &ClapPluginInfo, body: impl FnOnce(&ClapPluginEntry) -> R) -> R {
    let lib = unsafe { libloading::Library::new(&info.path) }
        .unwrap_or_else(|e| panic!("{}: {e}", info.path.display()));
    let entry: &ClapPluginEntry = unsafe {
        let symbol: libloading::Symbol<*const ClapPluginEntry> =
            lib.get(b"clap_entry\0").expect("clap_entry");
        &**symbol
    };
    let path = CString::new(info.path.to_string_lossy().as_bytes()).unwrap();
    {
        // Entry calls are serialized process-wide, as for the host's own
        // loads (other tests load these same files concurrently).
        let _entry = crate::plugin_library::lock_module_entry();
        assert!(
            unsafe { (entry.init)(path.as_ptr()) },
            "{}: init",
            info.plugin_id
        );
    }
    let result = body(entry);
    let _entry = crate::plugin_library::lock_module_entry();
    unsafe { (entry.deinit)() };
    // Never `dlclose`d, like the host's own `LeakedLibrary`.
    std::mem::forget(lib);
    result
}

/// One plugin's run, with its own main-thread extras; the final state
/// check compares `normalize`d states.
fn run(info: &ClapPluginInfo, pad_wav: &std::path::Path, normalize: fn(&[u8]) -> Vec<u8>) {
    let id = CString::new(info.plugin_id.as_str()).unwrap();
    let pad_path = pad_wav.to_string_lossy().into_owned();
    let duration = Duration::from_secs(1);
    with_entry(info, |entry| {
        clap_test_host::process_while_main_thread_runs_normalized(
            entry,
            &id,
            info.kind() == crate::HostedKind::Instrument,
            duration,
            normalize,
            |plugin, round| match info.plugin_id.as_str() {
                SAMPLER_ID => assert!(plugin.load(&sampler_raw_pcm(round)), "sample load"),
                DRUMKIT_ID => unsafe {
                    let ext = plugin
                        .extension::<ClapPluginDrumkit>(CLAP_EXT_DRUMKIT)
                        .expect("kit extension");
                    let pad = ClapDrumkitPadData {
                        key: -1,
                        source: CLAP_DRUMKIT_SOURCE_FILE,
                        path: pad_path.as_ptr(),
                        path_len: pad_path.len() as u32,
                        name: std::ptr::null(),
                        name_len: 0,
                    };
                    assert!((ext.set_pad)(plugin.ptr(), round % 16, &pad), "pad load");
                },
                _ => {}
            },
        );
    });
}

#[test]
fn every_bundled_plugin_processes_safely_while_the_main_thread_calls_in() {
    let dir = std::env::temp_dir().join(format!("slim_concurrency_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pad_wav = dir.join("pad.wav");
    let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let interleaved: Vec<f32> = tone.iter().flat_map(|&s| [s, s]).collect();
    wav_writer::write_wav_f32(&pad_wav, 2, 48_000, &interleaved).unwrap();

    let plugins: Vec<ClapPluginInfo> = bundled_plugin_files()
        .iter()
        .flat_map(|file| plugins_in_file(file).unwrap_or_default())
        .collect();
    assert!(plugins.len() >= 13, "expected every bundled plugin");
    for id in [SAMPLER_ID, DRUMKIT_ID, TRIADIC_SYNTH_ID] {
        assert!(
            plugins.iter().any(|p| p.plugin_id == id),
            "{id} must be among the bundled plugins"
        );
    }
    // All at once: one second in total, and more cross-plugin contention
    // than running them one by one.
    let failed: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = plugins
            .iter()
            .map(|info| {
                let pad_wav = &pad_wav;
                (
                    &info.plugin_id,
                    std::thread::Builder::new()
                        .name(info.plugin_id.clone())
                        .spawn_scoped(scope, move || run(info, pad_wav, <[u8]>::to_vec))
                        .unwrap(),
                )
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|(id, h)| h.join().is_err().then(|| id.clone()))
            .collect()
    });
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// The same run for Vital (`~/.clap/Vital.clap`, skipped if absent): the
/// heaviest third-party plugin hosted here, with its own threads.
#[test]
#[ignore = "needs Vital"]
fn vital_processes_safely_while_the_main_thread_calls_in() {
    let Some(vital) = installed_vital() else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    // Unused: only the Drum Kit loads a pad file.
    run(&vital, std::path::Path::new(""), mask_vital_samples);
}
