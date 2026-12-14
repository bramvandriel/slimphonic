//! `slimphonic --self-test`: what a freshly installed package runs to know it works. Headless:
//! no window, no sound device, no foreign plugins, nothing left on the machine. Checks that every
//! bundled plugin loads, then renders the smoke song offline and prints `[self-test]` lines
//! (exit 0 on success, 1 on failure).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::app_command_line::CommandLine;
use crate::audio::{AudioEngine, RenderJob, TailMode};
use crate::audio_backend::offline::HeadlessBackend;
use crate::plugin_library::BUNDLED;
use crate::SlimphonicApp;

/// A render that has not ended after this long has hung.
const RENDER_DEADLINE: Duration = Duration::from_secs(60);

/// The whole run for `main`: isolates the process from the user's folders, runs, prints,
/// removes its folder and returns the exit code.
pub(crate) fn run_and_report() -> i32 {
    let scratch = std::env::temp_dir().join(format!("slimphonic-self-test-{}", std::process::id()));
    // `create_dir`, not `_all`: an existing folder or link of that name is a failure, and only
    // a folder this run made is removed again.
    let outcome = std::fs::create_dir(&scratch)
        .map_err(|e| format!("cannot make {}: {e}", scratch.display()))
        .and_then(|()| {
            isolate_from_the_user(&scratch);
            let outcome = std::panic::catch_unwind(|| run(&scratch))
                .unwrap_or_else(|_| Err("the self-test panicked".to_string()));
            let _ = std::fs::remove_dir_all(&scratch);
            outcome
        });
    match outcome {
        Ok((plugins, seconds, peak_db)) => {
            eprintln!(
                "[self-test] plugins: {plugins} of {plugins} loaded\n[self-test] rendered {seconds:.1} s offline, peak {peak_db:.1} dBFS\n[self-test] OK"
            );
            0
        }
        Err(why) => {
            eprintln!("[self-test] FAILED: {why}");
            1
        }
    }
}

/// Every folder the app reads or writes by environment (settings, state, data, cache, and the
/// `~/.clap`-style plugin folders) now lives in `home`. Single-threaded: called first in `main`.
// WINDOWS: the `dirs` crate uses Known Folders there and ignores `HOME`; isolate another way.
fn isolate_from_the_user(home: &Path) {
    std::env::set_var("HOME", home);
    for var in [
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
    ] {
        std::env::remove_var(var);
    }
}

/// The checks, `scratch` holding the render: (plugins loaded, seconds rendered, peak in dBFS).
pub(crate) fn run(scratch: &Path) -> Result<(usize, f64, f64), String> {
    let files: Vec<PathBuf> = BUNDLED.iter().map(|plugin| plugin.path()).collect();
    let plugins = load_all(&files)?;
    let (seconds, peak_db) = render_song(scratch)?;
    if peak_db < -60.0 {
        return Err(format!(
            "the rendered song is silent (peak {peak_db:.1} dBFS)"
        ));
    }
    Ok((plugins, seconds, peak_db))
}

/// How many of `files` load and hold a plugin; the first that does not is the error.
pub(crate) fn load_all(files: &[PathBuf]) -> Result<usize, String> {
    for file in files {
        match crate::clap_host::plugins_in_file(file) {
            Ok(found) if !found.is_empty() => {}
            Ok(_) => return Err(format!("no plugin in {}", file.display())),
            Err(e) => return Err(format!("{} does not load: {e}", file.display())),
        }
    }
    Ok(files.len())
}

/// The smoke song rendered offline on an app with no window and no device; its length in
/// seconds and its sample peak.
fn render_song(scratch: &Path) -> Result<(f64, f64), String> {
    let engine = AudioEngine::with_backend(Box::new(HeadlessBackend))?;
    let mut app = SlimphonicApp::new_with(
        egui::Context::default(),
        Some(engine),
        None,
        CommandLine {
            self_test: true,
            ..Default::default()
        },
    );
    app.build_smoke_song()?;
    // What the per-frame pass hands the engine, which this run has none of.
    app.sync_routes_to_engine();
    app.push_mutes_to_engine();
    app.publish_midi_notes(app.bar_beats());
    let job = RenderJob {
        start_beats: 0.0,
        end_beats: (app.loop_length_bars() * app.bar_beats()) as f64,
        tail: TailMode::Cut,
        temp_dir: scratch.join("render"),
        master: true,
        stems: Vec::new(),
        stems_through_master: false,
        paced_by: None,
    };
    app.begin_render_on_project_map(|audio| audio.begin_render(job))
        .ok_or("there is no audio engine to render with")??;
    let deadline = Instant::now() + RENDER_DEADLINE;
    let end = loop {
        let audio = app.audio.as_mut().ok_or("the audio engine vanished")?;
        if let Some(ended) = audio.end_render() {
            break audio.reopen_after_render(ended);
        }
        if Instant::now() >= deadline {
            // Dropping the app would join the render thread, which may be stuck in a plugin.
            std::mem::forget(app);
            return Err(format!(
                "the render had not finished after {} s",
                RENDER_DEADLINE.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let rendered = end
        .result
        .map_err(|e| format!("the render failed: {e:?}"))?;
    let master = rendered.master.ok_or("the render has no master file")?;
    let audio = audio_decode::decode_audio_file(&master)?;
    let peak = audio.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    Ok((
        rendered.frames as f64 / rendered.sample_rate as f64,
        decibel::gain_to_db(peak) as f64,
    ))
}
