//! The restart handshake (`restart.rs`) and the audio-ports rescans,
//! against the fake CLAP plugin: rendered through the engine on the fake
//! backend while the GUI thread restarts the plugin, and directly with no
//! stream.

use super::super::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use super::*;
use crate::audio::AudioEngine;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::effects::{EffectSlot, EffectSource};
use crate::plugin_gui::RestartReport;
use crate::plugin_readouts::ATTENTION_RESTART;
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;

/// The engine's block in these tests; the fakes are activated for it.
const BLOCK: usize = 256;
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);
const STEREO: (u32, u32) = (2, 0);

/// A fake with one stereo main input and output (an effect that doubles
/// its input), or none (an instrument with the assumed stereo output,
/// playing `tone`).
fn fake(ports: bool, tone: f32) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    if ports {
        state.answers.lock_ignore_poison().push(c"clap.audio-ports");
        *state.ports_in.lock_ignore_poison() = vec![STEREO_MAIN];
        *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    }
    state.set_tone(tone);
    state
}

fn slot_for(state: &Arc<FakeState>) -> Arc<EffectSlot> {
    let (processor, controls) = fake_effect_sized(state.clone(), "Fake FX", BLOCK);
    EffectSlot::new(
        "Fake FX".to_string(),
        EffectSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    )
}

/// `[activates, deactivates, starts, stops]`.
fn cycle_counts(state: &FakeState) -> [usize; 4] {
    [
        state.activates.load(Ordering::Relaxed),
        state.deactivates.load(Ordering::Relaxed),
        state.starts.load(Ordering::Relaxed),
        state.stops.load(Ordering::Relaxed),
    ]
}

fn no_bad_calls(state: &FakeState) {
    assert_eq!(
        state.bad_calls.load(Ordering::Relaxed),
        0,
        "spec violations"
    );
    assert_eq!(
        state.stops_on_main_thread.load(Ordering::Relaxed),
        0,
        "stop_processing is [audio-thread]"
    );
}

/// Pumps engine blocks on its own thread, standing in for the audio
/// thread, recording each block's first left sample, until dropped.
struct Pump {
    levels: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Pump {
    fn start(driver: FakeDriver) -> Self {
        let levels = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (levels, stop) = (levels.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    assert!(driver.pump(BLOCK));
                    levels.lock_ignore_poison().push(driver.output()[0]);
                    std::thread::sleep(std::time::Duration::from_micros(300));
                }
            })
        };
        Self {
            levels,
            stop,
            thread: Some(thread),
        }
    }

    fn blocks(&self) -> usize {
        self.levels.lock_ignore_poison().len()
    }

    /// Waits until `n` more blocks have been rendered.
    fn wait_blocks(&self, n: usize) {
        let target = self.blocks() + n;
        while self.blocks() < target {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn finish(mut self) -> Vec<f32> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .take()
            .unwrap()
            .join()
            .expect("the pump ran clean");
        self.levels.lock_ignore_poison().clone()
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `levels` is `normal`, then (for at least one block) `during`, then
/// `normal` again to the end, with nothing else anywhere.
fn assert_one_gap(levels: &[f32], normal: f32, during: f32) {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    let shape: Vec<char> = levels
        .iter()
        .skip(2) // the faders' first-block ramps
        .map(|&l| {
            if close(l, normal) {
                'n'
            } else if close(l, during) {
                'g'
            } else {
                panic!("level {l} is neither {normal} nor {during}: {levels:?}")
            }
        })
        .collect();
    let shape: String = shape.into_iter().collect();
    let trimmed = shape.trim_start_matches('n').trim_end_matches('n');
    assert!(
        !trimmed.is_empty() && trimmed.chars().all(|c| c == 'g'),
        "one gap, then back to normal: {shape}"
    );
    assert!(shape.ends_with('n'), "resumed: {shape}");
}

/// An app on the fake backend with one track: the fake instrument (no
/// ports, playing 0.25) into the fake effect (stereo in and out, doubling).
struct Rig {
    app: crate::SlimphonicApp,
    driver: FakeDriver,
    track: Arc<crate::audio::TrackHandle>,
    synth: Arc<FakeState>,
    fx: Arc<FakeState>,
    slot: Arc<EffectSlot>,
}

fn rig() -> Rig {
    let (backend, driver) = FakeBackend::new((48_000, 48_000), 0);
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    engine.set_oversampling_factor(1);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = app.tracks[idx].track.clone();
    let synth = fake(false, 0.25);
    track.set_instrument(Some(fake_instrument(synth.clone(), "Fake Synth", BLOCK).0));
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    track.effects.edit(|chain| chain.push(slot.clone()));
    Rig {
        app,
        driver,
        track,
        synth,
        fx,
        slot,
    }
}

impl Rig {
    fn counter(&self, name: &str) -> u64 {
        let audio = self.app.audio.as_ref().unwrap();
        audio
            .dropouts()
            .snapshot()
            .iter()
            .find(|(n, _)| *n == name)
            .unwrap()
            .1
    }
}

/// The fake effect asks to restart while the engine renders: the GUI's
/// next pass suspends it (the audio thread stops processing), runs one
/// deactivate/activate cycle with no lock held, re-reads its ports, and the
/// audio thread picks it up again. The track passes dry only during the
/// cycle; no lock is lost, and the restart is counted as one.
#[test]
fn a_requested_restart_runs_one_cycle_while_the_engine_renders() {
    let mut rig = rig();
    let pump = Pump::start(rig.driver.clone());
    pump.wait_blocks(4);
    let queries = rig.fx.port_queries.load(Ordering::Relaxed);
    let before = cycle_counts(&rig.fx);
    assert_eq!(before, [1, 0, 1, 0]);

    rig.fx.request_restart();
    rig.app.service_plugin_callbacks();
    assert_eq!(cycle_counts(&rig.fx), [2, 1, 2, 1], "exactly one cycle");
    assert!(
        rig.fx.port_queries.load(Ordering::Relaxed) > queries,
        "the ports were read again"
    );
    pump.wait_blocks(4);
    let levels = pump.finish();

    let normal = *levels.last().unwrap();
    assert!(normal > 0.0, "{levels:?}");
    assert_one_gap(&levels, normal, normal / 2.0);
    no_bad_calls(&rig.fx);
    assert_eq!(rig.counter("lost_effect_lock"), 0);
    assert_eq!(rig.counter("lost_instrument_lock"), 0);
    assert_eq!(rig.counter("plugin_restarts"), 1);
    assert!(rig.slot.readouts.attention_pending() & ATTENTION_RESTART == 0);
    assert_eq!(
        rig.app.status_message.as_deref(),
        Some("Fake FX restarted."),
        "a plain notice, no problem"
    );
}

/// The same for the instrument: silent only during its cycle.
#[test]
fn an_instrument_restart_is_silent_only_during_the_cycle() {
    let mut rig = rig();
    let pump = Pump::start(rig.driver.clone());
    pump.wait_blocks(4);

    rig.synth.request_restart();
    rig.app.service_plugin_callbacks();
    assert_eq!(cycle_counts(&rig.synth), [2, 1, 2, 1]);
    pump.wait_blocks(4);
    let levels = pump.finish();

    let normal = *levels.last().unwrap();
    assert!(normal > 0.0, "{levels:?}");
    assert_one_gap(&levels, normal, 0.0);
    no_bad_calls(&rig.synth);
    no_bad_calls(&rig.fx);
    assert_eq!(rig.counter("lost_instrument_lock"), 0);
    assert_eq!(rig.counter("plugin_restarts"), 1);
    let _ = &rig.track;
}

/// The effect gains a sidechain input (a port LIST rescan, sent while the
/// engine renders): the slot shows the port, and the source chosen for it
/// feeds the plugin from the next block on.
#[test]
fn a_port_list_change_adding_a_sidechain_input_rewires_the_tap() {
    let mut rig = rig();
    let source_idx = rig.app.add_track(crate::InstrumentKind::Bus);
    let source = rig.app.tracks[source_idx].track.clone();
    source.set_instrument(Some(fake_instrument(fake(false, 0.1), "Source", BLOCK).0));
    // Heard only through the sidechain.
    source.set_routes_to_master(false);
    rig.app.audio.as_ref().unwrap().commit_routes();
    rig.slot
        .set_sidechain_source(Some(rig.app.tracks[source_idx].id));
    assert!(!rig.slot.has_sidechain_port());

    let pump = Pump::start(rig.driver.clone());
    pump.wait_blocks(4);
    rig.fx.ports_in.lock_ignore_poison().push(STEREO);
    rig.fx.rescan_audio_ports(CLAP_AUDIO_PORTS_RESCAN_LIST);
    assert!(rig.fx.port_queries.load(Ordering::Relaxed) > 0);
    rig.app.service_plugin_callbacks();
    assert!(
        rig.slot.has_sidechain_port(),
        "the slot follows the port list"
    );
    pump.wait_blocks(4);
    let levels = pump.finish();

    let first = levels[3];
    let last = *levels.last().unwrap();
    // Doubled synth (0.5) before; plus the source's 0.1 after, at the
    // same track gain.
    assert!(
        (last / first - 0.6 / 0.5).abs() < 1e-3,
        "{first} -> {last}: {levels:?}"
    );
    no_bad_calls(&rig.fx);
}

/// With no stream, the GUI thread does the audio half's part itself: the
/// plugin stops on an audio-role thread, and the new ports wait in the
/// handoff for the audio half's next visit.
#[test]
fn with_no_stream_the_restart_runs_directly() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    fx.request_restart();
    assert!(slot.readouts.take_attention() & ATTENTION_RESTART != 0);
    assert_eq!(
        slot.service_restart(None),
        Some(RestartReport::Restarted {
            latency: 0,
            has_sidechain: false
        })
    );
    assert_eq!(cycle_counts(&fx), [2, 1, 2, 1]);
    no_bad_calls(&fx);

    // The next block installs the handoff and processes.
    let mut buffer = vec![0.25f32; 2 * BLOCK];
    let processes = fx.processes.load(Ordering::Relaxed);
    crate::lock::as_audio_thread(|| {
        slot.with_clap_effect_mut(|e| {
            Effect::process(e, &mut buffer, 2, 48_000);
            assert!(e.core.restart.is_idle());
        })
    });
    assert_eq!(fx.processes.load(Ordering::Relaxed), processes + 1);
    assert_eq!(buffer[0], 0.5, "processed");
}

/// A request the plugin makes during its own cycle (from `activate`, from
/// the warm-up block) is that cycle's echo: ignored, so it doesn't restart
/// again.
#[test]
fn a_request_during_the_cycle_is_ignored() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    fx.restart_in_activate.store(true, Ordering::Relaxed);
    fx.restarts_in_process.store(1, Ordering::Relaxed);
    slot.readouts.take_attention();
    fx.request_restart();
    assert!(slot.readouts.take_attention() & ATTENTION_RESTART != 0);
    assert!(slot.service_restart(None).is_some());
    assert_eq!(
        fx.restarts_in_process.load(Ordering::Relaxed),
        0,
        "warm-up asked"
    );
    assert_eq!(
        slot.readouts.attention_pending() & ATTENTION_RESTART,
        0,
        "the cycle's own requests were dropped"
    );
    assert_eq!(cycle_counts(&fx), [2, 1, 2, 1]);
}

/// A plugin that keeps asking restarts three times within ten seconds, then
/// is ignored until reloaded (reported once).
#[test]
fn a_restart_storm_stops_after_three_in_ten_seconds() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let mut reports = Vec::new();
    for _ in 0..5 {
        fx.request_restart();
        slot.readouts.take_attention();
        reports.push(slot.service_restart(None));
    }
    let restarted = Some(RestartReport::Restarted {
        latency: 0,
        has_sidechain: false,
    });
    assert_eq!(
        reports,
        [
            restarted,
            restarted,
            restarted,
            Some(RestartReport::GaveUp),
            None
        ]
    );
    assert_eq!(fx.activates.load(Ordering::Relaxed), 4, "load + three");
}

/// A refused plugin that then goes `QUIET_TO_RECOVER` without asking is
/// restarted again at its next request, with a fresh window: three more
/// restarts, then the storm guard refuses again and reports it again (a
/// new episode). A request inside the quiet period starts it over.
#[test]
fn a_refused_plugin_recovers_after_a_quiet_period() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let restart = || {
        fx.request_restart();
        slot.readouts.take_attention();
        slot.service_restart(None)
    };
    let age = |by| {
        slot.with_clap_main_thread(|main| main.restart_limiter.age(by))
            .expect("a CLAP slot");
    };
    let restarted = Some(RestartReport::Restarted {
        latency: 0,
        has_sidechain: false,
    });
    for _ in 0..MAX_RESTARTS {
        assert_eq!(restart(), restarted);
    }
    assert_eq!(restart(), Some(RestartReport::GaveUp));

    // Asking again just short of the quiet period starts it over.
    age(QUIET_TO_RECOVER - std::time::Duration::from_secs(1));
    assert_eq!(restart(), None, "not quiet yet");
    age(QUIET_TO_RECOVER - std::time::Duration::from_secs(1));
    assert_eq!(restart(), None, "the last request reset the quiet period");
    let activates = fx.activates.load(Ordering::Relaxed);

    age(QUIET_TO_RECOVER);
    for _ in 0..MAX_RESTARTS {
        assert_eq!(restart(), restarted, "recovered, with a fresh window");
    }
    assert_eq!(
        fx.activates.load(Ordering::Relaxed),
        activates + MAX_RESTARTS
    );
    assert_eq!(
        restart(),
        Some(RestartReport::GaveUp),
        "still guarded, and a new episode is reported again"
    );
    assert_eq!(restart(), None);
    no_bad_calls(&fx);
}

/// The limiter on its own clock: a plugin asking every second after a storm
/// is never quiet long enough, so it stays refused for as long as it asks.
#[test]
fn a_plugin_that_keeps_asking_stays_refused() {
    let mut limiter = RestartLimiter::default();
    let start = std::time::Instant::now();
    let at = |secs: u64| start + std::time::Duration::from_secs(secs);
    for s in 0..MAX_RESTARTS as u64 {
        assert_eq!(limiter.admit(at(s)), Ok(()));
        limiter.record(at(s));
    }
    assert_eq!(limiter.admit(at(3)), Err(true));
    for s in 4..60 {
        assert_eq!(limiter.admit(at(s)), Err(false), "at {s} s");
    }
    assert_eq!(
        limiter.admit(at(59) + QUIET_TO_RECOVER),
        Ok(()),
        "quiet at last"
    );
}

/// A successful restart says so in the status bar ("<plugin> restarted."),
/// at most once per `RESTART_NOTICE_INTERVAL`, so a run of restarts doesn't
/// flicker over whatever else the bar says.
#[test]
fn a_restart_is_reported_in_the_status_bar_rate_limited() {
    use crate::app_plugin_host::RESTART_NOTICE_INTERVAL;
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));

    fx.request_restart();
    app.service_plugin_callbacks();
    assert_eq!(app.status_message.as_deref(), Some("Fake FX restarted."));

    app.status_message = Some("something else".into());
    fx.request_restart();
    app.service_plugin_callbacks();
    assert_eq!(
        app.status_message.as_deref(),
        Some("something else"),
        "too soon for another notice"
    );
    assert_eq!(fx.activates.load(Ordering::Relaxed), 3, "it did restart");

    app.last_restart_notice = app
        .last_restart_notice
        .and_then(|at| at.checked_sub(RESTART_NOTICE_INTERVAL));
    fx.request_restart();
    app.service_plugin_callbacks();
    assert_eq!(app.status_message.as_deref(), Some("Fake FX restarted."));
    no_bad_calls(&fx);
}

/// A refused `activate` leaves the plugin inactive: the audio half never
/// processes, flushes or resets it (the effect passes dry), the status bar
/// says so, and a later restart that succeeds brings it back.
#[test]
fn a_refused_activate_leaves_it_inactive_and_untouched() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));

    fx.fail_activate.store(true, Ordering::Relaxed);
    fx.request_restart();
    app.service_plugin_callbacks();
    let status = app.status_message.clone().unwrap_or_default();
    assert!(
        status.contains("Fake FX") && status.contains("refused to restart"),
        "{status}"
    );

    let processes = fx.processes.load(Ordering::Relaxed);
    let flushes = fx.flushes.load(Ordering::Relaxed);
    slot.controls[0].value.set(0.75);
    let mut buffer = vec![0.25f32; 2 * BLOCK];
    crate::lock::as_audio_thread(|| {
        slot.with_clap_effect_mut(|e| {
            Effect::process(e, &mut buffer, 2, 48_000);
            e.deliver_requested_params();
            e.flush_pending_params_offline();
        })
    });
    assert_eq!(buffer[0], 0.25, "dry");
    assert_eq!(fx.processes.load(Ordering::Relaxed), processes);
    assert_eq!(fx.flushes.load(Ordering::Relaxed), flushes);
    no_bad_calls(&fx);

    fx.fail_activate.store(false, Ordering::Relaxed);
    fx.request_restart();
    app.service_plugin_callbacks();
    crate::lock::as_audio_thread(|| {
        slot.with_clap_effect_mut(|e| Effect::process(e, &mut buffer, 2, 48_000))
    });
    assert_eq!(buffer[0], 0.5, "processing again");
    no_bad_calls(&fx);
}

/// A NAMES rescan is allowed while active: the names are read again, with
/// no restart.
#[test]
fn a_names_rescan_needs_no_restart() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let names = |slot: &EffectSlot| {
        slot.with_clap_main_thread(|main| main.audio_port_names())
            .unwrap()
    };
    assert_eq!(names(&slot), ["in0", "out0"]);
    *fx.port_name_prefix.lock_ignore_poison() = "Main ".to_string();
    assert_eq!(names(&slot), ["in0", "out0"], "cached");
    slot.readouts.take_attention();
    fx.rescan_audio_ports(CLAP_AUDIO_PORTS_RESCAN_NAMES);
    assert_eq!(slot.readouts.attention_pending(), 0, "no restart requested");
    assert_eq!(names(&slot), ["Main in0", "Main out0"]);
    assert_eq!(cycle_counts(&fx), [1, 0, 1, 0]);
}

/// Which rescans the host takes, and which of them restart the plugin.
#[test]
fn rescan_flags_and_which_ones_restart() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    let ports = fx.host_audio_ports();
    let host = fx.host();
    for flag in [
        CLAP_AUDIO_PORTS_RESCAN_NAMES,
        CLAP_AUDIO_PORTS_RESCAN_FLAGS,
        CLAP_AUDIO_PORTS_RESCAN_CHANNEL_COUNT,
        CLAP_AUDIO_PORTS_RESCAN_PORT_TYPE,
        CLAP_AUDIO_PORTS_RESCAN_IN_PLACE_PAIR,
        CLAP_AUDIO_PORTS_RESCAN_LIST,
    ] {
        assert!(unsafe { (ports.is_rescan_flag_supported)(host, flag) });
        slot.readouts.take_attention();
        fx.rescan_audio_ports(flag);
        let restarts = slot.readouts.attention_pending() & ATTENTION_RESTART != 0;
        assert_eq!(restarts, flag != CLAP_AUDIO_PORTS_RESCAN_NAMES, "{flag:#x}");
    }
    for flag in [0, 1 << 6, u32::MAX] {
        assert!(!unsafe { (ports.is_rescan_flag_supported)(host, flag) });
    }
    unsafe {
        let ext = ((*host).get_extension)(host, c"clap.note-ports".as_ptr());
        let note_ports = &*(ext as *const ClapHostNotePorts);
        slot.readouts.take_attention();
        (note_ports.rescan)(host, CLAP_NOTE_PORTS_RESCAN_NAMES);
        assert_eq!(slot.readouts.attention_pending(), 0);
        (note_ports.rescan)(host, CLAP_NOTE_PORTS_RESCAN_ALL);
        assert_eq!(slot.readouts.attention_pending(), ATTENTION_RESTART);

        let ext = ((*host).get_extension)(host, c"clap.audio-ports-config".as_ptr());
        assert!(!ext.is_null());
        slot.readouts.take_attention();
        ((*(ext as *const ClapHostAudioPortsConfig)).rescan)(host);
        assert_eq!(slot.readouts.attention_pending(), 0, "no config is in use");
    }
}

/// A note-ports change reaches the instrument's audio half: notes go out
/// in the dialect the restarted plugin declares.
#[test]
fn a_restart_rereads_the_note_dialect() {
    let synth = fake(false, 0.0);
    synth.answers.lock_ignore_poison().push(c"clap.note-ports");
    synth
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    let track = crate::audio::TrackHandle::new(1);
    track.set_instrument(Some(fake_instrument(synth.clone(), "Synth", BLOCK).0));
    let dialect = |track: &crate::audio::TrackHandle| {
        track
            .with_clap_instrument_mut(|i| i.note_dialect_for_test())
            .unwrap()
    };
    assert_eq!(dialect(&track), CLAP_NOTE_DIALECT_CLAP);
    synth
        .note_dialects
        .store(CLAP_NOTE_DIALECT_MIDI, Ordering::Relaxed);
    synth.request_restart();
    assert!(track.service_instrument_restart(None).is_some());
    let mut out = vec![0.0f32; 2 * BLOCK];
    crate::lock::as_audio_thread(|| track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0));
    assert_eq!(dialect(&track), CLAP_NOTE_DIALECT_MIDI);
    no_bad_calls(&synth);
}

/// The audio half's side of the handshake (acknowledging a suspend,
/// installing a handoff, retiring the old ports) allocates and frees
/// nothing.
#[test]
fn the_audio_side_of_the_handshake_allocates_nothing() {
    let fx = fake(true, 0.0);
    let (mut effect, _) = fake_effect_sized(fx.clone(), "Fake FX", BLOCK);
    let core = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .core
        .clone();
    let hs = &core.restart;
    let counts = AtomicUsize::new(usize::MAX);
    let visit = |effect: &mut Box<dyn Effect>| {
        let (allocs, frees) = crate::audio_role::run_as_audio_role(|| {
            let (a, f) = (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            );
            effect.deliver_requested_params();
            (
                alloc_counter::thread_alloc_count() - a,
                alloc_counter::thread_free_count() - f,
            )
        });
        counts.store(allocs + frees, Ordering::Relaxed);
    };

    hs.phase.store(SUSPEND_REQUESTED, Ordering::Release);
    visit(&mut effect);
    assert_eq!(counts.load(Ordering::Relaxed), 0, "suspending");
    assert!(hs.phase_is(SUSPENDED));
    assert!(!core.is_processing());

    assert!(core.activate_and_start(48_000, BLOCK));
    hs.handoff.offer(Box::new(RestartHandoff {
        ports: core.query_ports(),
        note_dialect: CLAP_NOTE_DIALECT_CLAP,
    }));
    hs.phase.store(RESUME, Ordering::Release);
    visit(&mut effect);
    assert_eq!(counts.load(Ordering::Relaxed), 0, "resuming");
    assert!(hs.phase_is(IDLE));
    hs.handoff.collect_retired();
    no_bad_calls(&fx);
}

/// A plugin that asks for a restart while it is being loaded (from
/// `activate`, here) isn't restarted right after: the load read its ports
/// after `activate` already.
#[test]
fn a_request_during_the_load_is_answered_by_the_load() {
    let fx = fake(true, 0.0);
    fx.restart_in_activate.store(true, Ordering::Relaxed);
    let slot = slot_for(&fx);
    assert_eq!(slot.readouts.attention_pending() & ATTENTION_RESTART, 0);
    assert_eq!(cycle_counts(&fx), [1, 0, 1, 0]);
}

/// No audio thread answers and the audio lock is busy: nothing changes and
/// the request stays for the next frame, which then restarts the plugin.
#[test]
fn a_busy_audio_lock_with_no_answer_defers_the_restart() {
    let fx = fake(true, 0.0);
    let slot = slot_for(&fx);
    fx.request_restart();
    slot.readouts.take_attention();
    {
        let _rendering = slot.processor.lock_for_test();
        assert_eq!(slot.service_restart(None), None);
    }
    assert_eq!(cycle_counts(&fx), [1, 0, 1, 0], "untouched");
    assert!(slot
        .with_clap_effect_mut(|e| e.core.restart.is_idle())
        .unwrap());
    assert_eq!(
        slot.readouts.take_attention() & ATTENTION_RESTART,
        ATTENTION_RESTART,
        "still asked for"
    );
    assert!(slot.service_restart(None).is_some());
    assert_eq!(cycle_counts(&fx), [2, 1, 2, 1]);
    no_bad_calls(&fx);
}
