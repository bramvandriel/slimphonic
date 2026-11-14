//! A sandboxed effect or instrument in the engine on the fake backend, against the same plugin
//! in-process: delay compensation lines it up with in-process tracks, an Export (and a Freeze)
//! render comes out bit for bit the same, a child that stops answering fails the render by
//! name, and the parallel graph's workers render it as the callback does. Freewheel (JACK's
//! offline mode) makes the live runs wait for the child, so they are exact too.

use super::proxy_tests::{saturation, RATE};
use super::{instantiate_effect, instantiate_instrument, Hosting};
use crate::audio::{test_signal, TrackHandle};
use crate::audio::{AudioEngine, RenderError, RenderJob, RenderedAudio, TailMode, TapPoint};
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::effects::{EffectRole, EffectSlot};
use crate::instrument::{Instrument, TransportInfo};
use crate::plugin_source::PluginSource;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BLOCK: usize = 256;
/// The renders' range: 4 beats at 120 BPM.
const RANGE_BEATS: f64 = 4.0;

/// The test signal on its engine frame (so it runs on across blocks, stopped or playing), a
/// different stretch on each channel, until the block that starts at `until_beats`.
struct SignalInstrument {
    until_beats: f64,
}

impl Instrument for SignalInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &TransportInfo,
    ) {
        if transport.song_pos_beats >= self.until_beats {
            return;
        }
        let start = transport.frame_clock as usize;
        for (k, frame) in output.chunks_exact_mut(out_channels).enumerate() {
            frame[0] += test_signal::frame(start + k) * gain_l;
            frame[1] += test_signal::frame(start + k + 5_000) * gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A Saturation slot hosted as `hosting` says, its delay the one the app would choose for
/// `engine`'s stream.
fn saturation_slot(engine: &AudioEngine, hosting: Hosting) -> Arc<EffectSlot> {
    slot_of(engine, saturation(), "Saturation", hosting)
}

/// `source`'s slot, named `name`, hosted as `hosting` says, as `saturation_slot`.
fn slot_of(
    engine: &AudioEngine,
    source: PluginSource,
    name: &str,
    hosting: Hosting,
) -> Arc<EffectSlot> {
    let stream_block = engine
        .buffer_size_frames
        .or(engine.observed_buffer_frames());
    let loaded = instantiate_effect(
        &source,
        name,
        RATE,
        None,
        EffectRole::Audio,
        hosting,
        stream_block,
    )
    .expect("the plugin loads");
    EffectSlot::from_parts(
        name.to_string(),
        source,
        loaded.controls,
        loaded.plugin,
        loaded.native_gui,
        loaded.facts,
        None,
    )
}

/// A track playing the signal through `slot` (if any) into Master, its fader at `gain`.
fn signal_track(
    engine: &AudioEngine,
    id: u64,
    gain: f32,
    slot: Option<Arc<EffectSlot>>,
) -> Arc<TrackHandle> {
    let track = engine.add_track(id);
    track.set_instrument(Some(Box::new(SignalInstrument {
        until_beats: RANGE_BEATS,
    })));
    track.set_output_gain(gain);
    track.set_pan(50.0);
    track.set_routes_to_master(true);
    track.effects.edit(|chain| chain.extend(slot));
    engine.commit_routes();
    track
}

fn fake_engine() -> (AudioEngine, FakeDriver) {
    let (backend, driver) = FakeBackend::new((RATE, RATE));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    (engine, driver)
}

/// `blocks` freewheeling blocks of the engine `build` sets up, stopped; the master's samples.
fn freewheel(blocks: usize, build: impl FnOnce(&AudioEngine)) -> Vec<f32> {
    let (engine, driver) = fake_engine();
    build(&engine);
    driver.set_freewheeling(true);
    let mut master = Vec::with_capacity(blocks * BLOCK * 2);
    for _ in 0..blocks {
        assert!(driver.pump(BLOCK));
        master.extend(driver.output());
    }
    master
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|s| s.to_bits()).collect()
}

/// Two tracks of the same signal through a Saturation, one sandboxed: delay compensation holds
/// the in-process one back by the pipeline delay, so the master is the master of the same two
/// tracks both in-process, that delay late, bit for bit: the two tracks are sample-aligned.
#[test]
fn a_sandboxed_track_and_an_in_process_one_reach_master_sample_aligned() {
    const BLOCKS: usize = 200;
    let (mut latencies, mut clip) = ((0, 0), 0);
    let mixed = freewheel(BLOCKS, |engine| {
        clip = crate::oversampling::latency_frames(engine.oversampling_factor()) as usize;
        let sandboxed = saturation_slot(engine, Hosting::Sandboxed);
        let in_process = saturation_slot(engine, Hosting::InProcess);
        latencies = (
            sandboxed.latency.load(Ordering::Relaxed) as usize,
            in_process.latency.load(Ordering::Relaxed) as usize,
        );
        signal_track(engine, 1, 100.0, Some(sandboxed));
        signal_track(engine, 2, 100.0, Some(in_process));
    });
    let in_process = freewheel(BLOCKS, |engine| {
        for id in [1, 2] {
            signal_track(
                engine,
                id,
                100.0,
                Some(saturation_slot(engine, Hosting::InProcess)),
            );
        }
    });
    let (late, own) = latencies;
    assert!(late > own, "the sandboxed slot reports its pipeline delay");
    let delay = late - own;
    assert!(
        in_process.iter().any(|&s| s.abs() > 0.05),
        "the signal plays"
    );
    // From the first frame the sandboxed slot's output (not the void before it) reaches the
    // master, behind the master clip's own delay, and past the opening block in which the
    // faders ramp to their setting: the sandboxed track's fader is not held back.
    let from = late + clip + BLOCK;
    assert_eq!(
        bits(&mixed[2 * from..]),
        bits(&in_process[2 * (from - delay)..in_process.len() - 2 * delay])
    );
}

/// A track playing the smoke song's clip on the Triadic Synth hosted as `hosting` says, its
/// delay the one the app would choose for `engine`'s stream, into Master.
fn synth_track(engine: &AudioEngine, id: u64, hosting: Hosting) -> Arc<TrackHandle> {
    let source = super::proxy_tests::bundled(
        "slimphonic_triadic_synth",
        "triadic_synth.clap",
        crate::BUNDLED_TRIADIC_SYNTH_ID,
    );
    let stream_block = engine
        .buffer_size_frames
        .or(engine.observed_buffer_frames());
    let loaded = instantiate_instrument(&source, "Synth", RATE, None, None, hosting, stream_block)
        .expect("the synth loads");
    let track = engine.add_track(id);
    track.install_instrument(Some(loaded.plugin), loaded.native_gui, loaded.facts);
    let notes = crate::app_smoke::smoke_clip(1)
        .notes
        .iter()
        .map(|n| crate::audio::PlacedMidiNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: n.release_velocity,
            expressions: Default::default(),
            bypass: false,
        })
        .collect();
    track.set_midi_notes(notes);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_routes_to_master(true);
    engine.commit_routes();
    track
}

/// Two tracks playing the same notes on the Triadic Synth, one sandboxed: delay compensation
/// holds the in-process one back by the pipeline delay, so the master is the master of the same
/// two tracks both in-process, that delay late, bit for bit.
#[test]
fn a_sandboxed_instrument_track_and_an_in_process_one_reach_master_sample_aligned() {
    const BLOCKS: usize = 200;
    let (mut latencies, mut clip) = ((0, 0), 0);
    let mixed = freewheel(BLOCKS, |engine| {
        clip = crate::oversampling::latency_frames(engine.oversampling_factor()) as usize;
        let sandboxed = synth_track(engine, 1, Hosting::Sandboxed);
        let in_process = synth_track(engine, 2, Hosting::InProcess);
        latencies = (
            sandboxed.instrument_latency() as usize,
            in_process.instrument_latency() as usize,
        );
        engine.set_playing(true);
    });
    let in_process = freewheel(BLOCKS, |engine| {
        for id in [1, 2] {
            synth_track(engine, id, Hosting::InProcess);
        }
        engine.set_playing(true);
    });
    let (late, own) = latencies;
    assert!(late > own, "the sandboxed synth reports its pipeline delay");
    let delay = late - own;
    assert!(
        in_process.iter().any(|&s| s.abs() > 0.05),
        "the notes sound"
    );
    let from = late + clip + BLOCK;
    assert_eq!(
        bits(&mixed[2 * from..]),
        bits(&in_process[2 * (from - delay)..in_process.len() - 2 * delay])
    );
}

/// Graph workers 0 to 3 render tracks with sandboxed slots bit for bit as the serial mix.
#[test]
fn every_worker_count_from_zero_to_three_renders_sandboxed_slots_as_the_serial_mix() {
    const BLOCKS: usize = 40;
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    let mix = |workers: Option<usize>| {
        freewheel(BLOCKS, |engine| {
            if let Some(k) = workers {
                engine.enable_graph_for_test(pool.clone(), 3, Some(k));
            }
            for (id, gain) in [(1, 60.0), (2, 75.0), (3, 90.0)] {
                let hosting = if id == 3 {
                    Hosting::InProcess
                } else {
                    Hosting::Sandboxed
                };
                signal_track(engine, id, gain, Some(saturation_slot(engine, hosting)));
            }
        })
    };
    let serial = bits(&mix(None));
    for k in 0..=3 {
        assert_eq!(bits(&mix(Some(k))), serial, "{k} workers");
    }
    assert!(pool.probe_wakes() > 0, "workers really were woken");
}

/// A temporary folder for a render, removed with everything in it when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "slimphonic-sandbox-render-{name}-{}",
            std::process::id()
        )))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wav_samples(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("the render's file");
    bytes[wav_writer::WAV_HEADER_LEN as usize..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn export_job(dir: &TempDir, end_beats: f64) -> RenderJob {
    RenderJob {
        start_beats: 0.0,
        end_beats,
        tail: TailMode::Cut,
        temp_dir: dir.0.clone(),
        master: true,
        stems: Vec::new(),
        stems_through_master: false,
        paced_by: None,
    }
}

/// Runs `start` on an engine with one signal track through a Saturation hosted as `hosting`,
/// the slot in its offline mode as Export puts it (`prepare_render`, with the restart the mode
/// asks for: `finish_pending_restarts`); what the render made.
fn render_through(
    hosting: Hosting,
    start: impl FnOnce(&mut AudioEngine, &TrackHandle),
) -> RenderedAudio {
    let (mut engine, _driver) = fake_engine();
    let slot = saturation_slot(&engine, hosting);
    let track = signal_track(&engine, 1, 80.0, Some(slot.clone()));
    assert!(!slot.set_render_offline(true, None), "not real-time only");
    if slot
        .readouts
        .take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART)
    {
        slot.service_restart(None);
    }
    start(&mut engine, &track);
    let end = engine.wait_render().expect("a render ran");
    slot.set_render_offline(false, None);
    assert_eq!(end.lost_blocks(), 0);
    end.result.expect("rendered")
}

#[test]
fn an_export_through_a_sandboxed_effect_is_bit_identical_to_one_in_process() {
    let master = |hosting, name| {
        let dir = TempDir::new(name);
        let audio = render_through(hosting, |engine, _| {
            engine
                .begin_render(export_job(&dir, RANGE_BEATS))
                .expect("the render starts");
        });
        let samples = wav_samples(audio.master.as_ref().expect("a master file"));
        audio.remove_files();
        samples
    };
    let in_process = master(Hosting::InProcess, "export-in-process");
    assert_eq!(in_process.len(), 2 * 96_000);
    assert!(
        in_process.iter().any(|&s| s.abs() > 0.05),
        "the signal plays"
    );
    assert_eq!(
        bits(&master(Hosting::Sandboxed, "export-sandboxed")),
        bits(&in_process)
    );
}

#[test]
fn an_export_through_a_sandboxed_instrument_is_bit_identical_to_one_in_process() {
    let master = |hosting, name| {
        let (mut engine, _driver) = fake_engine();
        synth_track(&engine, 1, hosting);
        let dir = TempDir::new(name);
        engine
            .begin_render(export_job(&dir, RANGE_BEATS))
            .expect("the render starts");
        let end = engine.wait_render().expect("a render ran");
        assert_eq!(end.lost_blocks(), 0);
        let audio = end.result.expect("rendered");
        let samples = wav_samples(audio.master.as_ref().expect("a master file"));
        audio.remove_files();
        samples
    };
    let in_process = master(Hosting::InProcess, "synth-export-in-process");
    assert!(
        in_process.iter().any(|&s| s.abs() > 0.05),
        "the notes sound"
    );
    assert_eq!(
        bits(&master(Hosting::Sandboxed, "synth-export-sandboxed")),
        bits(&in_process)
    );
}

#[test]
fn a_freeze_through_a_sandboxed_effect_is_bit_identical_to_one_in_process() {
    let wet = |hosting, name| {
        let dir = TempDir::new(name);
        let audio = render_through(hosting, |engine, track| {
            engine
                .begin_track_render(
                    vec![(track.id(), TapPoint::Wet)],
                    RANGE_BEATS,
                    dir.0.clone(),
                    None,
                )
                .expect("the render starts");
        });
        let samples = wav_samples(&audio.stems[0].path);
        audio.remove_files();
        samples
    };
    let in_process = wet(Hosting::InProcess, "freeze-in-process");
    assert!(
        in_process.iter().any(|&s| s.abs() > 0.05),
        "the signal plays"
    );
    assert_eq!(
        bits(&wet(Hosting::Sandboxed, "freeze-sandboxed")),
        bits(&in_process)
    );
}

#[test]
fn a_child_that_stops_answering_fails_the_render_by_name_within_about_two_seconds() {
    let (mut engine, _driver) = fake_engine();
    let slot = saturation_slot(&engine, Hosting::Sandboxed);
    signal_track(&engine, 1, 80.0, Some(slot.clone()));
    slot.with_native_gui_mut(|gui| gui.as_sandboxed_mut().expect("sandboxed").host().kill());
    let dir = TempDir::new("stall");
    let started = Instant::now();
    // Long enough that only the stall can end it this soon.
    engine
        .begin_render(export_job(&dir, 600.0))
        .expect("the render starts");
    let end = engine.wait_render().expect("a render ran");
    let took = started.elapsed();
    assert_eq!(
        end.result.err(),
        Some(RenderError::Failed(
            "Saturation stopped answering.".to_string()
        ))
    );
    assert!(
        (Duration::from_secs(2)..Duration::from_secs(4)).contains(&took),
        "{took:?}"
    );
}

/// A child that crashes in an Export fails the render by name as soon as the main-thread half's
/// once-a-second check sees it die, not after the render waited 2 s for each block.
#[test]
fn a_crash_during_an_export_fails_it_by_name_at_the_next_check_not_after_a_two_second_wait() {
    let (mut engine, _driver) = fake_engine();
    let info = crate::clap_host::test_probe_tests::probe_info();
    let probe =
        super::proxy_tests::bundled("slimphonic_test_probe", "test_probe.clap", &info.plugin_id);
    let slot = slot_of(&engine, probe, "Probe", Hosting::Sandboxed);
    signal_track(&engine, 1, 80.0, Some(slot.clone()));
    let crash = slot.controls.iter().find(|c| c.has_name("Crash")).unwrap();
    crash.value.set(1.0);
    let dir = TempDir::new("crash");
    let started = Instant::now();
    engine
        .begin_render(export_job(&dir, 600.0))
        .expect("the render starts");
    let stop = AtomicBool::new(false);
    let end = std::thread::scope(|scope| {
        // The GUI's per-frame pass, which runs the check.
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                slot.refresh_latency();
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let end = engine.wait_render();
        stop.store(true, Ordering::Relaxed);
        end
    })
    .expect("a render ran");
    let took = started.elapsed();
    assert_eq!(
        end.result.err(),
        Some(RenderError::Failed("Probe stopped answering.".to_string()))
    );
    assert!(took < Duration::from_millis(1800), "{took:?}");
}
