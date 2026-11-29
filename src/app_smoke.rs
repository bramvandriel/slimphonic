//! Smoke-play mode: `SLIMPHONIC_SMOKE=1` makes the app build a tiny song
//! in memory (a TriadicSynth track playing a looping two-bar MIDI clip
//! into a bundled Reverb, no files needed), play it for
//! `SLIMPHONIC_SMOKE_SECS` seconds (default 15), print one `[smoke]` line
//! with the dropout counters, and close its window. The close goes
//! through the normal exit path (`on_exit`, `graceful_shutdown_plugins`),
//! so the run also proves shutdown. A window that gets no frames (minimised:
//! eframe then runs none) still ends: a guard thread prints the line from
//! the engine's readings (`SmokeRun::guard`). The window opens without
//! taking the keyboard. The ritual's smoke run
//! (CLAUDE.md, "Before every commit") uses it:
//! `SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release --quiet > FILE 2>&1`: the
//! default 15 s of play, with the rest of the 30 s for cargo, the plugin scan
//! and the shutdown.

use crate::app_state::IdKind;
use crate::ClipKind;
use crate::{clap_host, midi_clip, AnyPluginInfo, InstrumentKind, SlimphonicApp};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

fn bundled_reverb_path() -> std::path::PathBuf {
    crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap")
}
fn bundled_transient_shaper_path() -> std::path::PathBuf {
    crate::plugin_library::bundled_clap("slimphonic_transient_shaper", "transient_shaper.clap")
}
/// How long the song plays before the counters are reset, so start-up
/// hiccups (plugin loads, the first frames) don't count.
const SETTLE: Duration = Duration::from_millis(500);
const DEFAULT_SECS: f64 = 15.0;
/// The smoke track's volume (unity is 100): at unity the song peaked at -0.89 dBFS on the
/// devices, so 78 (-2.2 dB) puts it near -3 dBFS.
const SMOKE_TRACK_VOLUME: f32 = 78.0;
/// How long past the run's end the guard waits for the audio to finish the span.
const FRAME_GRACE: Duration = Duration::from_secs(8);
/// How long the guard, having printed the summary itself, waits for a frame to close the
/// window the normal way before it ends the process.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// How often the guard looks at the engine.
const GUARD_POLL: Duration = Duration::from_millis(20);
/// The guard ends the run only after this long without a frame: while frames come, they do.
const FRAMES_STOPPED: Duration = Duration::from_millis(250);

/// A smoke run: where its frames are, and what it shares with its guard thread.
#[derive(Debug)]
pub(crate) struct SmokeRun {
    stage: Stage,
    shared: Arc<RunShared>,
}

/// Where a smoke run's frames are.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// Nothing built yet (the first frame).
    Pending,
    /// The song is built; Play waits for the next frame, so the rest of the build frame
    /// (`publish_midi_notes`, the routes, the loop range) reaches the engine first and no
    /// block plays the song before its notes are there.
    Built,
    /// Playing; each frame asks `RunShared::finish` whether the span is played.
    Playing,
    /// The window was asked to close.
    Closing,
}

/// What a frame and the guard thread both see. The run ends exactly once: whichever of the two
/// first finds the span played claims `finished` and is the one reader of the peak hold (no one
/// reads it while the song plays: the engine counts only the span's blocks into it).
#[derive(Debug)]
struct RunShared {
    secs: f64,
    created: Instant,
    /// When the latest frame ran, in milliseconds since `created`.
    last_frame_ms: AtomicU64,
    built: AtomicBool,
    /// Frames after the build frame (the one that pressed Play counts).
    frames_since_build: AtomicU64,
    /// Set by the frame that pressed Play.
    play: OnceLock<PlayStart>,
    counters_reset: AtomicBool,
    /// Claimed by whoever ends the run.
    finished: AtomicBool,
    /// The end as printed.
    ending: OnceLock<Ending>,
    /// A frame asked the window to close: from here the main thread owns the ending.
    closing: AtomicBool,
}

#[derive(Debug)]
struct Ending {
    /// The tests compare it at full precision; the line rounds it to 0.1 dB.
    #[cfg_attr(not(test), allow(dead_code))]
    peak_dbfs: f32,
    line: String,
}

struct PlayStart {
    /// `None` without an audio device: the run is then timed on the wall clock.
    engine: Option<crate::audio::EngineWatch>,
    at: Instant,
    /// The engine's play-start count before this run's Play, to tell its start apart.
    play_starts_before: u64,
    /// The measured span in frames since Play (`measured_span`).
    span: (u64, u64),
    backend: String,
}

impl std::fmt::Debug for PlayStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayStart")
            .field("span", &self.span)
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

/// The measured span in frames since Play, `[from, until)`: from the settle to `secs` of
/// audio later.
fn measured_span(sample_rate: u32, secs: f64) -> (u64, u64) {
    let frames = |s: f64| (s * f64::from(sample_rate)).round() as u64;
    let from = frames(SETTLE.as_secs_f64());
    (from, from + frames(secs))
}

/// Frames the engine has played since this run's Play, up to the start of its latest block
/// (every block before that one has been metered); 0 until the Play reached it.
fn frames_played(engine: &crate::audio::EngineWatch, play_starts_before: u64) -> u64 {
    let stamps = engine.transport_stamps();
    if stamps.play_starts > play_starts_before && stamps.latest_playing {
        stamps.latest_frame.saturating_sub(stamps.play_start_frame)
    } else {
        0
    }
}

impl RunShared {
    fn new(secs: f64) -> Self {
        Self {
            secs,
            created: Instant::now(),
            last_frame_ms: AtomicU64::new(0),
            built: AtomicBool::new(false),
            frames_since_build: AtomicU64::new(0),
            play: OnceLock::new(),
            counters_reset: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            ending: OnceLock::new(),
            closing: AtomicBool::new(false),
        }
    }

    /// Resets the counters once the settle is played and, once the span is, claims the end
    /// and returns the `[smoke]` line; `None` before that and to whoever comes second.
    fn finish(&self) -> Option<String> {
        let play = self.play.get()?;
        let done = match &play.engine {
            Some(engine) => {
                let played = frames_played(engine, play.play_starts_before);
                if played >= play.span.0 && !self.counters_reset.swap(true, Ordering::SeqCst) {
                    engine.dropouts().reset();
                }
                played >= play.span.1
            }
            None => play.at.elapsed() >= SETTLE + Duration::from_secs_f64(self.secs),
        };
        if !done || self.finished.swap(true, Ordering::SeqCst) {
            return None;
        }
        let ending = self.ending.get_or_init(|| self.summary(play));
        Some(ending.line.clone())
    }

    /// The one `[smoke]` line: how long it played, whether the transport was still running,
    /// the loudest master peak of the span, and every dropout counter.
    fn summary(&self, play: &PlayStart) -> Ending {
        let Some(engine) = &play.engine else {
            return Ending {
                peak_dbfs: f32::NEG_INFINITY,
                line: format!("[smoke] no audio device; played nothing ({} s)", self.secs),
            };
        };
        let counters = counter_fields(engine.dropouts());
        let peak_dbfs = engine.take_master_peak_hold_dbfs();
        let line = smoke_line(
            self.secs,
            engine.transport_stamps().latest_playing,
            peak_dbfs,
            &play.backend,
            &counters,
        );
        Ending { peak_dbfs, line }
    }

    fn frame_ran(&self) {
        let ms = self.created.elapsed().as_millis() as u64;
        self.last_frame_ms.store(ms, Ordering::SeqCst);
    }

    /// `finish` for the guard: only once frames have stopped for `stopped`.
    fn finish_without_frames(&self, stopped: Duration) -> Option<String> {
        let last = Duration::from_millis(self.last_frame_ms.load(Ordering::SeqCst));
        if self.created.elapsed().saturating_sub(last) < stopped {
            return None;
        }
        self.finish()
    }

    /// Why the run had not ended by its deadline.
    fn deadline_failure(&self) -> String {
        let frames = self.frames_since_build.load(Ordering::SeqCst);
        let played = self.play.get().map(|play| {
            let played = play
                .engine
                .as_ref()
                .map_or(0, |engine| frames_played(engine, play.play_starts_before));
            (played, play.span.1)
        });
        deadline_failure(self.built.load(Ordering::SeqCst), frames, played)
    }
}

/// The deadline's message: no frame came (to build the song, or after the build to press
/// Play), or the audio played `played.0` of the `played.1` frames the span wants.
fn deadline_failure(built: bool, frames_since_build: u64, played: Option<(u64, u64)>) -> String {
    match played {
        _ if !built => {
            "[smoke] FAILED: no frame came to build the song (window not drawn?)".to_string()
        }
        _ if frames_since_build == 0 => {
            "[smoke] FAILED: no frame came after the build to press Play (window not drawn?)"
                .to_string()
        }
        Some((played, wanted)) => format!(
            "[smoke] FAILED: the audio played {played} of the {wanted} frames the run wants \
             by its deadline ({frames_since_build} GUI frames since the build)"
        ),
        None => format!(
            "[smoke] FAILED: Play was never pressed ({frames_since_build} GUI frames since the \
             build)"
        ),
    }
}

impl SmokeRun {
    /// `Some` when `SLIMPHONIC_SMOKE` is set (to anything but `0`).
    pub(crate) fn from_env() -> Option<Self> {
        requested().then(|| {
            Self::new(parse_secs(
                std::env::var("SLIMPHONIC_SMOKE_SECS").ok().as_deref(),
            ))
        })
    }

    fn new(secs: f64) -> Self {
        Self {
            stage: Stage::Pending,
            shared: Arc::new(RunShared::new(secs)),
        }
    }

    /// The last line, from `on_exit`; a window closed before the run ended (by the user or the
    /// window manager) says so first, as no summary came.
    pub(crate) fn report_shutdown(&self) {
        if !self.shared.finished.load(Ordering::SeqCst) && self.stage != Stage::Closing {
            eprintln!("[smoke] FAILED: the window was closed before the run ended");
        }
        eprintln!("[smoke] shutdown done");
    }

    /// Starts the thread that ends the run when frames stop: a window that is minimised or
    /// hidden gets none, while the audio plays on. It ends the run from the engine's readings
    /// once the span is played, or fails it at the deadline with the reason.
    pub(crate) fn guard(&self, ctx: egui::Context) {
        let shared = self.shared.clone();
        let deadline = Instant::now() + SETTLE + Duration::from_secs_f64(shared.secs) + FRAME_GRACE;
        // no settings on this thread: a release smoke-run guard
        let spawned = std::thread::Builder::new()
            .name("smoke-guard".to_string())
            .spawn(move || loop {
                std::thread::sleep(GUARD_POLL);
                if shared.closing.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(line) = shared.finish_without_frames(FRAMES_STOPPED) {
                    eprintln!("{line}");
                    eprintln!(
                        "[smoke] frames had stopped, so the guard ended the run ({} GUI frames \
                         since the build)",
                        shared.frames_since_build.load(Ordering::SeqCst)
                    );
                    end_without_frames(&shared, &ctx);
                    return;
                }
                if Instant::now() >= deadline {
                    eprintln!("{}", shared.deadline_failure());
                    std::process::exit(1);
                }
            });
        if let Err(e) = spawned {
            eprintln!("[smoke] the guard thread did not start: {e}");
        }
    }
}

/// The guard printed the summary: a frame that still comes closes the window the normal way
/// (`on_exit`); when none comes, the process ends here, the summary already out.
fn end_without_frames(shared: &RunShared, ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    ctx.request_repaint();
    let until = Instant::now() + CLOSE_GRACE;
    while Instant::now() < until {
        if shared.closing.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(GUARD_POLL);
    }
    eprintln!("[smoke] shutdown done without a frame (the window got none; plugins not torn down)");
    crate::platform::signals::mark_run_ended();
    crate::app_session_marker::remove_own_marker();
    std::process::exit(0);
}

/// Whether `SLIMPHONIC_SMOKE` is set (to anything but `0`): readable before the app exists.
pub(crate) fn requested() -> bool {
    crate::env_switch::read_off_by_default("SLIMPHONIC_SMOKE")
}

/// `SLIMPHONIC_SMOKE_SECS`, falling back to the default when unset or not
/// a positive number.
fn parse_secs(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(DEFAULT_SECS)
}

/// The smoke song's clip: two bars at 4/4, a chord per bar (Am, F) under
/// an eighth-note arpeggio, so voices start, overlap and release.
pub(crate) fn smoke_clip(id: u64) -> midi_clip::MidiClip {
    let mut clip = midi_clip::MidiClip::new(id, "Smoke".to_string());
    clip.show_piano_roll = false;
    let chords: [[u8; 3]; 2] = [[57, 60, 64], [53, 57, 60]];
    let mut notes = Vec::new();
    for (bar, chord) in chords.iter().enumerate() {
        let bar_start = bar as f32 * 4.0;
        for &note in chord {
            notes.push((note - 12, bar_start, 4.0, 80));
        }
        for step in 0..8 {
            let note = chord[step % 3] + 12;
            notes.push((note, bar_start + step as f32 * 0.5, 0.45, 100));
        }
    }
    for (note, start_beat, length_beats, velocity) in notes {
        let id = clip.next_note_id;
        clip.next_note_id += 1;
        clip.notes_mut().push(midi_clip::MidiNote {
            id,
            note,
            start_beat,
            length_beats,
            velocity,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }
    clip
}

impl SlimphonicApp {
    /// Adds the smoke song to the session: a TriadicSynth track, a Reverb
    /// on its chain and the `smoke_clip` placed at beat 0. Errors name
    /// what failed to load.
    pub(crate) fn build_smoke_song(&mut self) -> Result<(), String> {
        let idx = self.add_track(InstrumentKind::TriadicSynth);
        if !matches!(self.tracks[idx].slot, crate::InstrumentSlot::Plugin(_)) {
            return Err(format!(
                "TriadicSynth didn't load: {:?}",
                self.status.text()
            ));
        }
        let reverb_path = bundled_reverb_path();
        let reverb = clap_host::plugins_in_file(&reverb_path)
            .map_err(|e| format!("{}: {e}", reverb_path.display()))?
            .into_iter()
            .next()
            .ok_or_else(|| format!("no plugin in {}", reverb_path.display()))?;
        let handle = self.tracks[idx].track.clone();
        self.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(reverb)));
        if handle.effects.snapshot().is_empty() {
            return Err(format!("Reverb didn't load: {:?}", self.status.text()));
        }
        // The Reverb's modulation runs from activation, not from Play, so with any depth the
        // peak would depend on how many idle blocks came before the downbeat.
        let reverb_slot = handle.effects.snapshot();
        let mod_depth = reverb_slot[0]
            .controls
            .iter()
            .find(|c| c.has_name("Mod Depth"))
            .ok_or_else(|| "the Reverb has no Mod Depth control".to_string())?;
        mod_depth.value.set(0.0);
        // Behind the Reverb, with its lookahead delay and Transient gain up, so the run covers a
        // latency-reporting effect on the chain.
        let shaper_path = bundled_transient_shaper_path();
        let shaper = clap_host::plugins_in_file(&shaper_path)
            .map_err(|e| format!("{}: {e}", shaper_path.display()))?
            .into_iter()
            .next()
            .ok_or_else(|| format!("no plugin in {}", shaper_path.display()))?;
        self.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(shaper)));
        let slots = handle.effects.snapshot();
        let attack = slots
            .iter()
            .flat_map(|slot| slot.controls.iter())
            .find(|c| c.has_name("Transient gain") && c.max() > 50.0 && c.min() < -50.0)
            .ok_or_else(|| format!("Transient Shaper didn't load: {:?}", self.status.text()))?;
        attack.value.set(50.0);
        // Headroom: the song peaks near -3 dBFS, clear of the master hard clip.
        handle.set_output_gain(SMOKE_TRACK_VOLUME);
        let clip_id = self.ids.fresh(IdKind::Clip(ClipKind::Midi));
        self.midi_library.push(smoke_clip(clip_id));
        self.create_midi_instance(idx, clip_id, 0.0);
        // An Init Schrittmacher beside it, so the run exercises the generator path.
        let kind = crate::midi_generator::GeneratorKind::Schrittmacher;
        let generator_id = self.create_generator_clip_from(kind, kind.init());
        self.create_midi_instance(idx, generator_id, 0.0);
        self.metronome_enabled = false;
        // `add_track` opens the new instrument's editor; the smoke run
        // only plays.
        self.close_editor();
        Ok(())
    }

    /// Drives a smoke run, once per frame from `update()`.
    pub(crate) fn drive_smoke_run(&mut self, ctx: &egui::Context) {
        let Some(mut run) = self.smoke.take() else {
            return;
        };
        ctx.request_repaint();
        let shared = run.shared.clone();
        shared.frame_ran();
        if run.stage != Stage::Pending {
            shared.frames_since_build.fetch_add(1, Ordering::SeqCst);
        }
        if run.stage != Stage::Closing && ctx.input(|i| i.viewport().close_requested()) {
            eprintln!("[smoke] the window manager asked the window to close (closed by hand?)");
        }
        run.stage = match run.stage {
            Stage::Pending => match self.build_smoke_song() {
                Ok(()) => {
                    shared.built.store(true, Ordering::SeqCst);
                    Stage::Built
                }
                Err(e) => {
                    eprintln!("[smoke] FAILED to build the song: {e}");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    Stage::Closing
                }
            },
            Stage::Built => {
                let mut play = PlayStart {
                    engine: None,
                    at: Instant::now(),
                    play_starts_before: 0,
                    span: (0, 0),
                    backend: String::new(),
                };
                if let Some(audio) = &self.audio {
                    let (from, until) = measured_span(audio.sample_rate, shared.secs);
                    audio.set_master_peak_span(from, until);
                    play.engine = Some(audio.watch());
                    play.play_starts_before = audio.transport_stamps().play_starts;
                    play.span = (from, until);
                    play.backend = audio.backend_report().backend;
                }
                self.toggle_playback();
                let _ = shared.play.set(play);
                eprintln!("[smoke] song built; playing {} s", shared.secs);
                Stage::Playing
            }
            Stage::Playing => {
                if let Some(line) = shared.finish() {
                    eprintln!("{line}");
                }
                if shared.finished.load(Ordering::SeqCst) {
                    // Printed here or by the guard: either way this frame closes the normal way.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    Stage::Closing
                } else {
                    Stage::Playing
                }
            }
            Stage::Closing => Stage::Closing,
        };
        if run.stage == Stage::Closing {
            shared.closing.store(true, Ordering::SeqCst);
        }
        self.smoke = Some(run);
    }
}

/// The `[smoke]` line; the backend leads the counters.
/// Every dropout counter as `name=value`, the line's tail.
fn counter_fields(dropouts: &crate::audio::DropoutCounters) -> Vec<String> {
    dropouts
        .snapshot()
        .iter()
        .map(|(counter, value)| format!("{}={value}", counter.name))
        .collect()
}

fn smoke_line(
    secs: f64,
    playing: bool,
    peak_dbfs: f32,
    backend: &str,
    counters: &[String],
) -> String {
    format!(
        "[smoke] {secs} s playing={playing} peak_dbfs={peak_dbfs:.1} backend={backend} {}",
        counters.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smoke_line_names_the_backend() {
        let line = smoke_line(20.0, true, -6.0, "fake", &["late=0".to_string()]);
        assert!(line.contains("backend=fake late=0"), "{line}");
    }

    #[test]
    fn the_smoke_line_lists_the_plugin_bad_audio_counter() {
        let counters = crate::audio::DropoutCounters::default();
        counters.plugin_bad_audio.store(3, Ordering::Relaxed);
        let line = smoke_line(20.0, true, -6.0, "fake", &counter_fields(&counters));
        assert!(line.contains("plugin_bad_audio=3"), "{line}");
    }

    #[test]
    fn smoke_secs_defaults_when_unset_or_invalid() {
        assert_eq!(parse_secs(None), DEFAULT_SECS);
        assert_eq!(parse_secs(Some("abc")), DEFAULT_SECS);
        assert_eq!(parse_secs(Some("0")), DEFAULT_SECS);
        assert_eq!(parse_secs(Some("-3")), DEFAULT_SECS);
        assert_eq!(parse_secs(Some(" 4.5 ")), 4.5);
    }

    #[test]
    fn the_smoke_clip_is_two_bars_of_valid_notes() {
        let clip = smoke_clip(7);
        assert_eq!(clip.id, 7);
        assert!(!clip.notes.is_empty());
        assert!(clip
            .notes
            .iter()
            .all(|n| n.note < 128 && n.velocity > 0 && n.length_beats > 0.0));
        let end = clip
            .notes
            .iter()
            .map(|n| n.start_beat + n.length_beats)
            .fold(0.0f32, f32::max);
        assert_eq!(end, 8.0);
        let mut ids: Vec<u64> = clip.notes.iter().map(|n| n.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), clip.notes.len(), "note ids are unique");
    }

    /// Headless, no audio device: the song builds from bundled plugins
    /// alone, loops over its two bars, and its Reverb does not modulate.
    #[test]
    fn the_smoke_song_builds_a_synth_track_with_a_still_reverb_a_shaper_and_a_placed_clip() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.build_smoke_song().expect("smoke song builds");
        assert_eq!(app.tracks.len(), 1);
        let track = &app.tracks[0];
        let crate::InstrumentSlot::Plugin(handle) = &track.slot else {
            panic!("a CLAP instrument");
        };
        assert_eq!(handle.plugin_id(), crate::BUNDLED_TRIADIC_SYNTH_ID);
        let effects = track.track.effects.snapshot();
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[0].display_name, "Reverb");
        assert_eq!(effects[1].display_name, "Transient Shaper");
        let attack = effects[1]
            .controls
            .iter()
            .find(|c| c.has_name("Transient gain"));
        assert_eq!(attack.map(|c| c.value.get()), Some(50.0));
        let mod_depth = effects[0].controls.iter().find(|c| c.has_name("Mod Depth"));
        assert_eq!(mod_depth.map(|c| c.value.get()), Some(0.0));
        assert_eq!(track.track.output_gain(), SMOKE_TRACK_VOLUME);
        assert_eq!(track.midi_instances.len(), 2, "the song and a generator");
        let clip_id = track.midi_instances[0].midi_id;
        assert!(app.midi_library.iter().any(|c| c.id == clip_id));
        let generator_id = track.midi_instances[1].midi_id;
        assert!(app
            .midi_library
            .iter()
            .any(|c| c.id == generator_id && c.generator.is_some()));
        assert_eq!(app.loop_length_bars(), 2.0);
        assert!(!app.metronome_enabled);
    }

    use crate::audio_backend::fake::{FakeBackend, FakeDriver};

    const BLOCK: usize = 512;

    fn app_on_fake() -> (SlimphonicApp, FakeDriver) {
        app_on_fake_at(48_000)
    }

    fn app_on_fake_at(rate: u32) -> (SlimphonicApp, FakeDriver) {
        let (backend, driver) = FakeBackend::new((rate, rate));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        (
            SlimphonicApp::new(egui::Context::default(), Some(engine), None),
            driver,
        )
    }

    /// Long enough to hold the first loop pass and two whole ones after the settle.
    const TEST_SECS: f64 = 8.5;

    /// One GUI frame as far as the engine hears it: the smoke step, then what the frame's tail
    /// pushes every frame (the song end and loop range, the notes). Without the loop push the
    /// engine plays the two bars once into its default song length and never loops them.
    fn frame(app: &mut SlimphonicApp, ctx: &egui::Context) {
        app.drive_smoke_run(ctx);
        if let Some(audio) = &app.audio {
            app.push_song_loop(audio);
        }
        app.publish_midi_notes(app.bar_beats());
    }

    fn stage(app: &SlimphonicApp) -> Stage {
        app.smoke.as_ref().expect("a smoke run").stage
    }

    /// What a run reported, and what the span's blocks really peaked at.
    struct Measured {
        peak_dbfs: f32,
        truth_dbfs: f32,
    }

    /// A smoke run on the fake backend: `idle_before_build` blocks before the frame that builds
    /// the song, `idle_before_play` before the one that presses Play, then a GUI frame every
    /// `blocks_per_frame` blocks; with `frames_after_play` false no frame comes after Play and
    /// the guard's step ends the run. Returns the reported peak and the true peak of the blocks
    /// that start inside the measured span.
    fn smoke_run(
        idle_before_build: usize,
        idle_before_play: usize,
        blocks_per_frame: usize,
        frames_after_play: bool,
    ) -> Measured {
        smoke_run_at(
            48_000,
            BLOCK,
            idle_before_build,
            idle_before_play,
            blocks_per_frame,
            frames_after_play,
        )
    }

    fn smoke_run_at(
        rate: u32,
        block: usize,
        idle_before_build: usize,
        idle_before_play: usize,
        blocks_per_frame: usize,
        frames_after_play: bool,
    ) -> Measured {
        let (mut app, driver) = app_on_fake_at(rate);
        let ctx = egui::Context::default();
        app.smoke = Some(SmokeRun::new(TEST_SECS));
        let shared = app.smoke.as_ref().unwrap().shared.clone();
        driver.pump_blocks(idle_before_build, block);
        frame(&mut app, &ctx);
        assert_eq!(stage(&app), Stage::Built);
        driver.pump_blocks(idle_before_play, block);
        frame(&mut app, &ctx);
        assert!(app.playing);
        let (from, until) = measured_span(rate, TEST_SECS);
        let (mut played, mut truth, mut blocks) = (0u64, 0.0f32, 0usize);
        while !shared.finished.load(Ordering::SeqCst) {
            assert!(driver.pump(block));
            if (from..until).contains(&played) {
                truth = truth.max(crate::metering::linear_peak(&driver.output()));
            }
            played += block as u64;
            blocks += 1;
            if blocks % blocks_per_frame == 0 {
                if frames_after_play {
                    frame(&mut app, &ctx);
                } else {
                    shared.finish_without_frames(Duration::ZERO);
                }
            }
            assert!(played < until + 200 * block as u64, "the run never ended");
        }
        let ending = shared.ending.get().expect("the run ended with a summary");
        assert!(ending.line.contains("playing=true"), "{}", ending.line);
        assert!(ending.peak_dbfs > -40.0, "audible: {}", ending.line);
        if frames_after_play {
            assert_eq!(stage(&app), Stage::Closing, "printed and closing");
        } else {
            assert_eq!(stage(&app), Stage::Playing, "no frame came");
        }
        Measured {
            peak_dbfs: ending.peak_dbfs,
            truth_dbfs: decibel::gain_to_db(truth),
        }
    }

    /// Prints the smoke song's peak per block size and rate (run by hand).
    #[test]
    #[ignore]
    fn print_the_smoke_peak_by_block_size_and_rate() {
        for rate in [44_100u32, 48_000] {
            for block in [256usize, 512, 1024] {
                let m = smoke_run_at(rate, block, 0, 0, 1, true);
                println!(
                    "PEAK rate={rate} block={block} peak={:.2} truth={:.2}",
                    m.peak_dbfs, m.truth_dbfs
                );
            }
        }
    }

    #[test]
    fn a_smoke_run_with_one_frame_a_second_measures_the_same_audio_as_one_with_a_frame_per_block() {
        // 94 blocks of 512 frames at 48 kHz: one frame a second.
        let sparse = smoke_run(0, 0, 94, true);
        let dense = smoke_run(0, 0, 1, true);
        assert_eq!(
            sparse.peak_dbfs, sparse.truth_dbfs,
            "the span's blocks, no more, no fewer"
        );
        assert_eq!(dense.peak_dbfs, dense.truth_dbfs);
        assert_eq!(sparse.peak_dbfs, dense.peak_dbfs);
    }

    #[test]
    fn a_smoke_run_whose_window_gets_no_frame_after_play_ends_from_the_engine_with_the_same_peak() {
        let without = smoke_run(0, 0, 1, false);
        let with = smoke_run(0, 0, 1, true);
        assert_eq!(without.peak_dbfs, without.truth_dbfs);
        assert_eq!(without.peak_dbfs, with.peak_dbfs);
    }

    #[test]
    fn the_smoke_peak_does_not_depend_on_how_many_idle_blocks_came_before_the_build_or_play() {
        // 1500 blocks is 16 s: every plugin of the song has gone to sleep and woken again.
        // Other free-running state still moves the peak by about 0.002 dB, far under the
        // line's 0.1 dB; a modulating Reverb moved it by 0.2 dB here and 1.5 dB on a device.
        let gaps = [0, 7, 60, 300, 1500];
        let mut peaks: Vec<(usize, usize, f32)> = Vec::new();
        for idle in gaps {
            peaks.push((idle, 0, smoke_run(idle, 0, 1, true).peak_dbfs));
            peaks.push((0, idle, smoke_run(0, idle, 1, true).peak_dbfs));
        }
        let first = peaks[0].2;
        assert!(
            peaks.iter().all(|&(_, _, p)| (p - first).abs() < 0.01),
            "(before build, before play, peak): {peaks:?}"
        );
    }

    #[test]
    fn the_smoke_song_peaks_clear_of_the_master_clip_and_loops_its_two_bars() {
        let peak = smoke_run(0, 0, 1, true).peak_dbfs;
        // The second pass, over the first's reverb tail, is the loud one: the devices print
        // -3.0, and a song that plays its two bars only once measured -4.4.
        assert!(peak < -2.0 && peak > -3.5, "{peak} dBFS");
    }

    #[test]
    fn a_frame_after_the_guard_ended_the_run_closes_the_window_without_a_second_summary() {
        let (mut app, driver) = app_on_fake();
        let ctx = egui::Context::default();
        app.smoke = Some(SmokeRun::new(0.5));
        let shared = app.smoke.as_ref().unwrap().shared.clone();
        frame(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert_eq!(stage(&app), Stage::Playing);
        let mut line = None;
        while line.is_none() {
            assert!(driver.pump(BLOCK));
            assert!(
                shared
                    .finish_without_frames(Duration::from_secs(3600))
                    .is_none(),
                "frames still come: the guard leaves the end to them"
            );
            line = shared.finish_without_frames(Duration::ZERO);
        }
        assert!(shared.finish().is_none(), "the end is claimed once");
        frame(&mut app, &ctx);
        assert_eq!(stage(&app), Stage::Closing);
        assert!(shared.closing.load(Ordering::SeqCst));
        assert!(shared.finish().is_none());
    }

    #[test]
    fn the_deadline_says_no_frame_came_only_when_none_came_after_the_build() {
        let unbuilt = deadline_failure(false, 0, None);
        assert!(
            unbuilt.contains("no frame came to build the song"),
            "{unbuilt}"
        );
        let built = deadline_failure(true, 0, None);
        assert!(built.contains("no frame came after the build"), "{built}");
        let short = deadline_failure(true, 412, Some((96_256, 744_000)));
        assert!(!short.contains("no frame came"), "{short}");
        assert!(
            short.contains("played 96256 of the 744000 frames")
                && short.contains("412 GUI frames since the build"),
            "{short}"
        );
    }

    #[test]
    fn the_guards_deadline_reports_the_frames_played_against_the_span() {
        let (mut app, driver) = app_on_fake();
        let ctx = egui::Context::default();
        app.smoke = Some(SmokeRun::new(TEST_SECS));
        let shared = app.smoke.as_ref().unwrap().shared.clone();
        assert!(shared.deadline_failure().contains("no frame came to build"));
        frame(&mut app, &ctx);
        assert!(shared
            .deadline_failure()
            .contains("no frame came after the build"));
        frame(&mut app, &ctx);
        driver.pump_blocks(10, BLOCK);
        let (_, until) = measured_span(48_000, TEST_SECS);
        let message = shared.deadline_failure();
        assert!(
            message.contains(&format!("of the {until} frames"))
                && message.contains("1 GUI frames since the build"),
            "{message}"
        );
    }

    /// One audio block; the first one after Play must already sound the beat-0 chord.
    fn pump_checking_the_first_played_block(
        app: &SlimphonicApp,
        driver: &FakeDriver,
        first_played: &mut bool,
    ) {
        assert!(driver.pump(BLOCK));
        if app.playing && !*first_played {
            *first_played = true;
            let peak = crate::metering::dbfs_peak(&driver.output());
            assert!(
                peak > -60.0,
                "the first block after Play is silent: {peak} dBFS"
            );
        }
    }

    #[test]
    fn the_first_audio_block_after_the_smoke_runs_play_already_holds_the_beat_0_notes() {
        // Each bit puts an audio block at one point of the first two frames: after the first
        // frame's smoke step, after its note publish, after the second frame's smoke step.
        for points in 0u8..8 {
            for _ in 0..2 {
                let (mut app, driver) = app_on_fake();
                let ctx = egui::Context::default();
                app.smoke = Some(SmokeRun::new(3600.0));
                let mut first_played = false;
                let mut maybe_pump = |app: &SlimphonicApp, point: u8| {
                    if points & (1 << point) != 0 {
                        pump_checking_the_first_played_block(app, &driver, &mut first_played);
                    }
                };
                app.drive_smoke_run(&ctx);
                maybe_pump(&app, 0);
                app.publish_midi_notes(app.bar_beats());
                maybe_pump(&app, 1);
                app.drive_smoke_run(&ctx);
                maybe_pump(&app, 2);
                pump_checking_the_first_played_block(&app, &driver, &mut first_played);
                assert!(app.playing && first_played, "points {points:03b}");
            }
        }
    }
}
