//! Smoke-play mode: `SLIMPHONIC_SMOKE=1` makes the app build a tiny song
//! in memory (a TriadicSynth track playing a looping two-bar MIDI clip
//! into a bundled Reverb, no files needed), play it for
//! `SLIMPHONIC_SMOKE_SECS` seconds (default 15), print one `[smoke]` line
//! with the dropout counters, and close its window. The close goes
//! through the normal exit path (`on_exit`, `graceful_shutdown_plugins`),
//! so the run also proves shutdown. The ritual's smoke run
//! (CLAUDE.md, "Before every commit") uses it:
//! `SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release --quiet > FILE 2>&1`: the
//! default 15 s of play, with the rest of the 30 s for cargo, the plugin scan
//! and the shutdown.

use crate::{clap_host, midi_clip, AnyPluginInfo, InstrumentKind, SlimphonicApp};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
/// devices, so 78 (-2.2 dB) puts it near -3 dBFS (-4.4 on the fake backend).
const SMOKE_TRACK_VOLUME: f32 = 78.0;
/// How long past the run's end the process waits for the frame that closes it.
pub(crate) const FRAME_GRACE: Duration = Duration::from_secs(8);

/// Set once the run asked its window to close.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// A window that gets no frames never advances the run (it never builds the song or reads the
/// clock), so a thread gives up `FRAME_GRACE` after the run should have ended.
pub(crate) fn guard_deadline(secs: f64, grace: Duration, give_up: impl FnOnce() + Send + 'static) {
    crate::frame_watchdog::after_unless(
        SETTLE + Duration::from_secs_f64(secs) + grace,
        || CLOSING.load(Ordering::SeqCst),
        give_up,
    );
}

/// The run got no frame to end in: a failure for the ritual, not a hang.
pub(crate) fn exit_without_a_frame() {
    eprintln!("[smoke] FAILED: no frame came to end the run (window not drawn?)");
    std::process::exit(1);
}

/// Where a smoke run is.
#[derive(Debug)]
pub(crate) enum SmokeRun {
    /// Nothing built yet (the first frame).
    Pending { secs: f64 },
    /// The song is built; Play waits for the next frame, so the rest of the build frame
    /// (`publish_midi_notes`, the routes, the loop range) reaches the engine first and no
    /// block plays the song before its notes are there.
    Built { secs: f64 },
    /// Playing since `started`. With an engine the run is measured in played audio: the
    /// counters reset `SETTLE` into the song and the run ends `secs` of audio later, at any
    /// frame rate; without one, on the wall clock.
    Playing {
        secs: f64,
        started: Instant,
        /// The engine's play-start count before this run's Play, to tell its start apart.
        play_starts_before: u64,
        counters_reset: bool,
        /// The loudest master peak over the measured span, so the summary shows the song was
        /// actually audible.
        peak_dbfs: f32,
    },
    /// The span is played and metered; the next frame prints the `[smoke]` line with this
    /// peak and closes.
    Measured { secs: f64, peak_dbfs: f32 },
    /// The `[smoke]` line is out and the window was asked to close.
    Closing,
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
fn frames_played(audio: &crate::audio::AudioEngine, play_starts_before: u64) -> u64 {
    let stamps = audio.transport_stamps();
    if stamps.play_starts > play_starts_before && stamps.latest_playing {
        stamps.latest_frame.saturating_sub(stamps.play_start_frame)
    } else {
        0
    }
}

impl SmokeRun {
    /// `Some` when `SLIMPHONIC_SMOKE` is set (to anything but `0`).
    pub(crate) fn from_env() -> Option<Self> {
        requested().then(|| SmokeRun::Pending {
            secs: parse_secs(std::env::var("SLIMPHONIC_SMOKE_SECS").ok().as_deref()),
        })
    }
}

/// Whether `SLIMPHONIC_SMOKE` is set (to anything but `0`): readable before the app exists.
pub(crate) fn requested() -> bool {
    std::env::var("SLIMPHONIC_SMOKE").is_ok_and(|v| v != "0" && !v.is_empty())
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
        let clip_id = self.ids.fresh_midi_clip();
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
        let Some(run) = self.smoke.take() else { return };
        ctx.request_repaint();
        let run = match run {
            SmokeRun::Pending { secs } => match self.build_smoke_song() {
                Ok(()) => SmokeRun::Built { secs },
                Err(e) => {
                    eprintln!("[smoke] FAILED to build the song: {e}");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    SmokeRun::Closing
                }
            },
            SmokeRun::Built { secs } => {
                let mut play_starts_before = 0;
                if let Some(audio) = &self.audio {
                    let (from, until) = measured_span(audio.sample_rate, secs);
                    audio.set_master_peak_span(from, until);
                    play_starts_before = audio.transport_stamps().play_starts;
                }
                self.toggle_playback();
                eprintln!("[smoke] song built; playing {secs} s");
                SmokeRun::Playing {
                    secs,
                    started: Instant::now(),
                    play_starts_before,
                    counters_reset: false,
                    peak_dbfs: f32::NEG_INFINITY,
                }
            }
            SmokeRun::Playing {
                secs,
                started,
                play_starts_before,
                mut counters_reset,
                mut peak_dbfs,
            } => {
                let done = match &self.audio {
                    Some(audio) => {
                        // The hold counts only the measured span's blocks, whenever it is read.
                        peak_dbfs = peak_dbfs.max(audio.take_master_peak_hold_dbfs());
                        let (from, until) = measured_span(audio.sample_rate, secs);
                        let played = frames_played(audio, play_starts_before);
                        if !counters_reset && played >= from {
                            audio.dropouts().reset();
                            counters_reset = true;
                        }
                        played >= until
                    }
                    None => started.elapsed() >= SETTLE + Duration::from_secs_f64(secs),
                };
                if done {
                    // Blocks metered after the last read but inside the span.
                    if let Some(audio) = &self.audio {
                        peak_dbfs = peak_dbfs.max(audio.take_master_peak_hold_dbfs());
                    }
                    SmokeRun::Measured { secs, peak_dbfs }
                } else {
                    SmokeRun::Playing {
                        secs,
                        started,
                        play_starts_before,
                        counters_reset,
                        peak_dbfs,
                    }
                }
            }
            SmokeRun::Measured { secs, peak_dbfs } => {
                eprintln!("{}", self.smoke_summary(secs, peak_dbfs));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                SmokeRun::Closing
            }
            SmokeRun::Closing => SmokeRun::Closing,
        };
        if matches!(run, SmokeRun::Closing) {
            CLOSING.store(true, Ordering::SeqCst);
        }
        self.smoke = Some(run);
    }

    /// The one `[smoke]` line: how long it played, whether the transport
    /// was still running, the loudest master peak, and every dropout
    /// counter.
    fn smoke_summary(&self, secs: f64, peak_dbfs: f32) -> String {
        let Some(audio) = &self.audio else {
            return format!("[smoke] no audio device; played nothing ({secs} s)");
        };
        let counters: Vec<String> = audio
            .dropouts()
            .snapshot()
            .iter()
            .map(|(counter, value)| format!("{}={value}", counter.name))
            .collect();
        smoke_line(
            secs,
            self.playing,
            peak_dbfs,
            &audio.backend_report().backend,
            &counters,
        )
    }
}

/// The `[smoke]` line; the backend leads the counters.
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
    fn the_smoke_run_ends_without_a_frame() {
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        guard_deadline(0.01, Duration::from_millis(10), move || {
            flag.store(true, Ordering::SeqCst)
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !ended.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ended.load(Ordering::SeqCst), "no frame was pumped");
    }

    #[test]
    fn the_smoke_line_names_the_backend() {
        let line = smoke_line(20.0, true, -6.0, "fake", &["late=0".to_string()]);
        assert!(line.contains("backend=fake late=0"), "{line}");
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
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        (
            SlimphonicApp::new(egui::Context::default(), Some(engine), None),
            driver,
        )
    }

    /// Long enough to hold the first loop pass and two whole ones after the settle.
    const TEST_SECS: f64 = 8.5;

    /// A smoke run on the fake backend from the built song: `idle_blocks` audio blocks before
    /// the frame that presses Play, then one GUI frame every `blocks_per_frame` blocks until
    /// the run closes. Returns the reported peak and the true peak of the blocks that start
    /// inside the measured span.
    fn smoke_run(idle_blocks: usize, blocks_per_frame: usize) -> (f32, f32) {
        let (mut app, driver) = app_on_fake();
        let ctx = egui::Context::default();
        app.build_smoke_song().expect("smoke song builds");
        app.publish_midi_notes(app.bar_beats());
        app.smoke = Some(SmokeRun::Built { secs: TEST_SECS });
        driver.pump_blocks(idle_blocks, BLOCK);
        app.drive_smoke_run(&ctx);
        assert!(app.playing);
        let (from, until) = measured_span(48_000, TEST_SECS);
        let (mut played, mut truth, mut blocks) = (0u64, 0.0f32, 0usize);
        while !matches!(app.smoke, Some(SmokeRun::Measured { .. })) {
            assert!(driver.pump(BLOCK));
            if (from..until).contains(&played) {
                truth = truth.max(crate::metering::linear_peak(&driver.output()));
            }
            played += BLOCK as u64;
            blocks += 1;
            if blocks % blocks_per_frame == 0 {
                app.drive_smoke_run(&ctx);
            }
            assert!(played < until + 200 * BLOCK as u64, "the run never ended");
        }
        let Some(SmokeRun::Measured { peak_dbfs, .. }) = app.smoke else {
            panic!("not measured: {:?}", app.smoke);
        };
        app.drive_smoke_run(&ctx);
        assert!(
            matches!(app.smoke, Some(SmokeRun::Closing)),
            "printed and closing"
        );
        assert!(peak_dbfs > -40.0, "the song is audible: {peak_dbfs}");
        (peak_dbfs, decibel::gain_to_db(truth))
    }

    #[test]
    fn a_smoke_run_with_one_frame_a_second_measures_the_same_audio_as_one_with_a_frame_per_block() {
        // 94 blocks of 512 frames at 48 kHz: one frame a second.
        let (sparse, sparse_truth) = smoke_run(0, 94);
        let (dense, dense_truth) = smoke_run(0, 1);
        assert_eq!(sparse, sparse_truth, "the span's blocks, no more, no fewer");
        assert_eq!(dense, dense_truth);
        assert_eq!(sparse, dense);
    }

    #[test]
    fn the_smoke_peak_does_not_depend_on_how_many_idle_blocks_came_before_play() {
        // Other free-running state still moves the peak by about 0.0005 dB, far under the
        // line's 0.1 dB; a modulating Reverb moved it by 0.2 dB here and 1.5 dB on a device.
        let peaks: Vec<f32> = [0, 3, 7].iter().map(|&idle| smoke_run(idle, 1).0).collect();
        assert!(
            peaks.iter().all(|&p| (p - peaks[0]).abs() < 0.01),
            "{peaks:?}"
        );
    }

    #[test]
    fn the_smoke_song_peaks_clear_of_the_master_clip() {
        let (peak, _) = smoke_run(0, 1);
        assert!(peak < -2.0, "{peak} dBFS");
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
                app.smoke = Some(SmokeRun::Pending { secs: 3600.0 });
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
