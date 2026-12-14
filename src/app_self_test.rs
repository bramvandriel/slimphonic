//! `slimphonic --self-test`: what a freshly installed package runs to know it works. Headless:
//! no window, no sound device, no foreign plugins, nothing left on the machine. Checks that every
//! bundled plugin loads, then renders the smoke song offline through the app's own render and
//! export measuring, and prints `[self-test]` lines (exit 0 on success, 1 on failure).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::app_command_line::CommandLine;
use crate::audio::{AudioEngine, RenderJob, TailMode};
use crate::audio_backend::offline::HeadlessBackend;
use crate::export_pipeline::{DitherMode, ExportInputs, ExportJob, ExportRequest, Normalise};
use crate::plugin_library::BUNDLED;
use crate::SlimphonicApp;

/// A render that has not ended after this long has hung.
const RENDER_DEADLINE: Duration = Duration::from_secs(60);
/// Quieter than this the song is silent.
const SILENCE_DBFS: f64 = -60.0;
/// The smoke song's two bars at 4/4.
const SONG_BEATS: f64 = 8.0;

pub(crate) struct SelfTestReport {
    pub(crate) plugins_loaded: usize,
    pub(crate) seconds: f64,
    pub(crate) peak_db: f64,
}

/// The whole run for `main`: isolates the process from the user's folders, runs, prints,
/// removes its folder and returns the exit code.
pub(crate) fn run_and_report() -> i32 {
    let scratch = std::env::temp_dir().join(format!("slimphonic-self-test-{}", std::process::id()));
    let outcome = std::fs::create_dir_all(&scratch)
        .map_err(|e| format!("cannot make {}: {e}", scratch.display()))
        .and_then(|()| {
            isolate_from_the_user(&scratch);
            run(&scratch)
        });
    let _ = std::fs::remove_dir_all(&scratch);
    match outcome {
        Ok(report) => {
            eprintln!(
                "[self-test] plugins: {0} of {0} loaded",
                report.plugins_loaded
            );
            eprintln!(
                "[self-test] rendered {:.1} s offline, peak {:.1} dBFS",
                report.seconds, report.peak_db
            );
            eprintln!("[self-test] OK");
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

/// The checks; `scratch` holds the render and is the caller's to delete.
pub(crate) fn run(scratch: &Path) -> Result<SelfTestReport, String> {
    let files: Vec<PathBuf> = BUNDLED.iter().map(|plugin| plugin.path()).collect();
    let plugins_loaded = load_all(&files)?;
    let (seconds, peak_db) = render_song(scratch)?;
    if peak_db < SILENCE_DBFS {
        return Err(format!(
            "the rendered song is silent (peak {peak_db:.1} dBFS)"
        ));
    }
    Ok(SelfTestReport {
        plugins_loaded,
        seconds,
        peak_db,
    })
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
        end_beats: SONG_BEATS,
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
    let audio = app.audio.as_mut().ok_or("the audio engine vanished")?;
    let end = loop {
        if let Some(ended) = audio.end_render() {
            break audio.reopen_after_render(ended);
        }
        if Instant::now() >= deadline {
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
    if rendered.frames < rendered.range_frames {
        return Err(format!(
            "the render is {} frames, the song {}",
            rendered.frames, rendered.range_frames
        ));
    }
    // The export's own check: measured, nothing written.
    let request = ExportRequest {
        formats: Vec::new(),
        sample_rate: rendered.sample_rate,
        dither: DitherMode::Off,
        normalise: Normalise::Off,
        tags: Default::default(),
        out_dir: scratch.join("check"),
        name: "self-test".to_string(),
        master: true,
        stems: Vec::new(),
    };
    let result = ExportJob::start(request, ExportInputs::from(&rendered))
        .wait()
        .ok_or("the measuring stopped unexpectedly")?;
    rendered.remove_files();
    if let Some(e) = result.error {
        return Err(e);
    }
    let measured = result.measured.ok_or("the render was not measured")?;
    Ok((
        rendered.frames as f64 / rendered.sample_rate as f64,
        measured.sample_peak_db,
    ))
}
