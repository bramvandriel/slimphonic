//! A sandboxed plugin whose child crashes, hangs or stalls (the probe's fault triggers, which act
//! only in a host child): the slot plays its input at its latency, the main-thread half's check
//! names the failure, a hang is killed, a stall costs only the frames it held, and in the app the
//! failure shows in the slot and the wrapper bar, stops counting once flagged, refuses Freeze
//! and Bake, and Restart brings the plugin back from its last good state. The child is this test
//! binary re-run (`tests::host_child_entry`).

use super::proxy_tests::{
    assert_shifted, bundled, in_process_of, proxy, render_with, sandboxed_of, signal,
};
use super::wire::CHANNELS;
use crate::audio::{dropout_total, TapPoint};
use crate::effects::{Effect, EffectControl, EffectSlot};
use crate::plugin_gui::{NativeGui, PluginFailure};
use crate::plugin_source::{Instantiated, PluginSource};
use crate::{AnyPluginInfo, SlimphonicApp};
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DELAY: usize = 256;

fn probe() -> PluginSource {
    let info = crate::clap_host::test_probe_tests::probe_info();
    bundled("slimphonic_test_probe", "test_probe.clap", &info.plugin_id)
}

pub(super) fn control<'a>(controls: &'a [EffectControl], name: &str) -> &'a EffectControl {
    controls
        .iter()
        .find(|c| c.has_name(name))
        .unwrap_or_else(|| panic!("a control named {name}"))
}

fn gui(loaded: &mut Instantiated<Box<dyn Effect>>) -> &mut dyn NativeGui {
    loaded
        .native_gui
        .as_deref_mut()
        .expect("a main-thread half")
}

/// One call of `input` through `effect`, as the chain makes it; what it played.
fn call(effect: &mut Box<dyn Effect>, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    crate::lock::as_audio_thread(|| effect.process(&mut buffer, CHANNELS, 48_000));
    buffer
}

/// Runs the main-thread half's per-frame `tick` until it reports a failure (at most 5 s): the
/// failure and how long it took.
fn tick_until_failed(gui: &mut dyn NativeGui) -> (PluginFailure, Duration) {
    let started = Instant::now();
    loop {
        gui.tick();
        if let Some(failure) = gui.failure() {
            return (failure, started.elapsed());
        }
        assert!(started.elapsed() < Duration::from_secs(5), "never noticed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_crash_leaves_the_slot_playing_its_input_at_its_latency_and_the_next_check_says_crashed() {
    let mut loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let latency = gui(&mut loaded).query_latency();
    let input = signal(DELAY);
    for _ in 0..4 {
        call(&mut loaded.plugin, &input);
        proxy(&mut loaded.plugin).settle();
    }
    control(&loaded.controls, "Crash").value.set(1.0);
    call(&mut loaded.plugin, &input);
    let (failure, _) = tick_until_failed(gui(&mut loaded));
    assert_eq!(failure, PluginFailure::Crashed);
    assert_eq!(gui(&mut loaded).take_child_news().failed, Some(failure));
    for _ in 0..4 {
        assert_eq!(
            call(&mut loaded.plugin, &input),
            input,
            "it plays its input"
        );
    }
    let news = gui(&mut loaded).take_child_news();
    assert_eq!(news.late_frames, 0, "a dead child's frames are not counted");
    assert_eq!(news.failed, None, "the failure is reported once");
    let gui = gui(&mut loaded);
    assert_eq!(gui.query_latency(), latency, "the latency still includes D");
    assert_eq!(gui.latency_if_due(), None);
    let started = Instant::now();
    assert!(gui.save_state().is_some(), "the last good state");
    assert!(started.elapsed() < Duration::from_millis(100), "no wait");
}

/// The probe's "NaN" fault writes a NaN into every block it plays. The host's guard silences
/// the slot and resets the plugin once; that reset voids the frames in flight, and a void frame
/// plays the input, so only the guard's silence for the whole episode keeps the slot quiet.
#[test]
fn a_sandboxed_effect_stuck_on_nan_stays_silent() {
    let loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let nan = control(&loaded.controls, "NaN").clone();
    let slot = EffectSlot::from_parts(
        "Probe".to_string(),
        probe(),
        loaded.controls,
        loaded.plugin,
        loaded.native_gui,
        loaded.facts,
        None,
    );
    let chain = crate::effects::EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let transport = crate::instrument::TransportInfo::default();
    let input = signal(DELAY);
    let block = || {
        // The child answers in real time: a block's audio is back by the next call.
        std::thread::sleep(Duration::from_millis(5));
        let mut buffer = input.clone();
        let mut scratch = Vec::new();
        crate::lock::as_audio_thread(|| {
            chain.process(
                &mut buffer,
                CHANNELS,
                48_000,
                &transport,
                0,
                crate::effects::InputLateness::NONE,
                &mut scratch,
                &mut |_, _| None,
            )
        });
        buffer
    };
    for _ in 0..6 {
        block();
    }
    assert!(block().iter().any(|x| x.abs() > 0.01), "it plays");
    assert!(!slot.audio_guard.take_report());
    nan.value.set(1.0);
    let played: Vec<Vec<f32>> = (0..40).map(|_| block()).collect();
    assert!(played.iter().flatten().all(|x| x.is_finite()));
    let first_silent = played
        .iter()
        .position(|b| b.iter().all(|x| *x == 0.0))
        .expect("the guard silenced it");
    assert!(first_silent < 8, "silent at block {first_silent}");
    assert!(
        played[first_silent..]
            .iter()
            .all(|b| b.iter().all(|x| *x == 0.0)),
        "never the input again while the plugin is stuck"
    );
    assert!(slot.audio_guard.take_report(), "told once");
    assert!(!slot.audio_guard.take_report());
}

#[test]
fn a_hang_is_killed_two_to_three_seconds_after_its_last_finished_job_and_stopped_responding() {
    let mut loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let input = signal(DELAY);
    for _ in 0..4 {
        call(&mut loaded.plugin, &input);
        proxy(&mut loaded.plugin).settle();
    }
    control(&loaded.controls, "Hang").value.set(1.0);
    call(&mut loaded.plugin, &input);
    let (failure, took) = tick_until_failed(gui(&mut loaded));
    assert_eq!(failure, PluginFailure::StoppedResponding);
    // Two to three checks of a second each, and the frames' and a loaded machine's slack.
    assert!(
        (Duration::from_secs(2)..Duration::from_millis(3500)).contains(&took),
        "{took:?}"
    );
    assert_eq!(
        call(&mut loaded.plugin, &input),
        input,
        "it plays its input"
    );
}

/// The child sleeps through `STALLED` calls made without waiting for it, as real time would:
/// those calls play their input, counted as late, and once it has caught up the output is the
/// in-process output shifted by `D` again, bit for bit.
#[test]
fn a_stall_longer_than_the_delay_counts_its_late_frames_then_plays_exactly_again() {
    const STALL_AT: usize = 20;
    const STALLED: usize = 8;
    let input = signal(60 * DELAY);
    let stall = |controls: &[EffectControl], at: usize| {
        if at == STALL_AT * DELAY {
            control(controls, "Stall").value.set(300.0);
        }
    };
    let mut reference = in_process_of(&probe(), None);
    let controls = reference.controls.clone();
    let expected = render_with(
        &mut reference.plugin,
        &input,
        CHANNELS,
        None,
        &[DELAY],
        |_, at, _| stall(&controls, at),
    );
    let mut loaded = sandboxed_of(&probe(), DELAY as u32, None);
    let controls = loaded.controls.clone();
    let late = (STALL_AT + 1) * DELAY..(STALL_AT + 1 + STALLED) * DELAY;
    let got = render_with(
        &mut loaded.plugin,
        &input,
        CHANNELS,
        None,
        &[DELAY],
        |e, at, _| {
            if !late.contains(&at) {
                proxy(e).settle();
            }
            stall(&controls, at);
        },
    );
    assert_shifted(&input, &expected, &got, DELAY, |t| {
        t < DELAY || late.contains(&t)
    });
    let proxy = proxy(&mut loaded.plugin);
    assert_eq!(
        (proxy.late_frames(), proxy.skipped_calls()),
        ((STALLED * DELAY) as u64, 0)
    );
}

/// A copy of a bundled plugin (`crate_dir`'s `file`) outside the bundled folders, where the
/// user's pref can send it out of process as any third-party plugin; the folder goes with it.
struct ThirdPartyCopy {
    dir: PathBuf,
    plugin: AnyPluginInfo,
}

impl ThirdPartyCopy {
    fn new(name: &str, crate_dir: &str, file: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-sandbox-failure-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join(file);
        let bundled = crate::plugin_library::bundled_clap(crate_dir, file);
        std::fs::copy(bundled, &copy).unwrap();
        let info = crate::clap_host::plugins_in_file(&copy)
            .expect("the copy scans")
            .remove(0);
        Self {
            dir,
            plugin: AnyPluginInfo::from_arc(Arc::new(info)),
        }
    }
}

impl Drop for ThirdPartyCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The app on the fake backend with one track whose only effect is the sandboxed probe (or
/// whose instrument is a sandboxed synth or Drum Kit). Dropped in field order: the app (and the
/// child) before the plugin's folder.
pub(crate) struct Rig {
    pub app: SlimphonicApp,
    driver: crate::audio_backend::fake::FakeDriver,
    pub ctx: egui::Context,
    track: u64,
    _probe: ThirdPartyCopy,
}

const SCREEN: egui::Vec2 = egui::vec2(1200.0, 700.0);

impl Rig {
    /// `name` keeps each test's probe folder its own.
    pub(crate) fn new(name: &str) -> Self {
        let probe = ThirdPartyCopy::new(name, "slimphonic_test_probe", "test_probe.clap");
        Self::with(probe, |app, idx, plugin| {
            let chain = app.tracks[idx].track.clone();
            app.add_effect_to_chain(&chain.effects, plugin);
        })
    }

    /// A copy of the Triadic Synth as the track's instrument.
    fn with_synth(name: &str) -> Self {
        let synth = ThirdPartyCopy::new(name, "slimphonic_triadic_synth", "triadic_synth.clap");
        Self::with(synth, |app, idx, plugin| {
            app.change_instrument_to_plugin(idx, &plugin.source(), "Synth");
        })
    }

    /// A copy of the Drum Kit as the track's instrument: note names and a preset bar whose
    /// presets carry the plugin's state.
    pub(crate) fn with_drum_kit(name: &str) -> Self {
        let kit = ThirdPartyCopy::new(name, "slimphonic_drumkit", "drumkit.clap");
        Self::with(kit, |app, idx, plugin| {
            app.change_instrument_to_plugin(idx, &plugin.source(), "Drum Kit");
        })
    }

    /// The track's index in the app.
    pub(crate) fn track_index(&self) -> usize {
        self.app
            .tracks
            .iter()
            .position(|t| t.id == self.track)
            .unwrap()
    }

    /// The app with `plugin` sent out of process by the user's pref, and one empty instrument
    /// track that `add` puts it on.
    fn with(
        plugin: ThirdPartyCopy,
        add: impl FnOnce(&mut SlimphonicApp, usize, &AnyPluginInfo),
    ) -> Self {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        let key = plugin.plugin.source().key().expect("a keyed plugin");
        app.web_catalog.prefs.set_sandboxed(&key, true).unwrap();
        let idx = app.add_empty_instrument_track();
        add(&mut app, idx, &plugin.plugin);
        app.select_track(idx);
        let track = app.tracks[idx].id;
        Self {
            app,
            driver,
            ctx,
            track,
            _probe: plugin,
        }
    }

    pub(crate) fn slot(&self) -> Arc<EffectSlot> {
        self.slots().remove(0)
    }

    /// The track's effect slots in chain order.
    pub(crate) fn slots(&self) -> Vec<Arc<EffectSlot>> {
        let track = self.app.tracks.iter().find(|t| t.id == self.track).unwrap();
        track.track.effects.snapshot()
    }

    /// A second instance of the same plugin on the track, loaded under the current pref.
    pub(crate) fn add_instance(&mut self) {
        let chain = self.app.tracks[self.track_index()].track.clone();
        self.app
            .add_effect_to_chain(&chain.effects, &self._probe.plugin);
    }

    /// One block of audio and the app's per-frame plugin services.
    pub(crate) fn block(&mut self) {
        assert!(self.driver.pump(DELAY), "the engine runs");
        self.app.refresh_latency_caches();
        self.app.service_plugin_callbacks();
    }

    /// One frame drawing the MIDI and audio effects pane, or the effect windows.
    pub(super) fn frame(&mut self, windows: bool, events: Vec<egui::Event>) -> egui::FullOutput {
        let time = self.ctx.input(|i| i.time) + 0.01;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            time: Some(time),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let drawn = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            if windows {
                let _ = app.draw_effect_windows(&ui.ctx().clone());
            } else {
                app.draw_bottom_panel(ui);
            }
        });
        // The next frame's start, where a click's busy job runs.
        app.run_busy_jobs(&self.ctx);
        drawn
    }

    pub(super) fn counter(&self, name: &str) -> u64 {
        let snapshot = self.app.audio.as_ref().unwrap().dropouts().snapshot();
        snapshot.iter().find(|(c, _)| c.name == name).unwrap().1
    }

    fn total(&self) -> u64 {
        dropout_total(&self.app.audio.as_ref().unwrap().dropouts().snapshot())
    }
}

fn is_sandboxed(slot: &EffectSlot) -> bool {
    slot.with_native_gui_mut(|gui| gui.as_sandboxed_mut().is_some())
        .unwrap_or(false)
}

#[test]
fn a_crashed_slot_shows_counts_refuses_freezing_and_restarts_from_its_last_good_state() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("restart");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let slot = rig.slot();
        assert!(is_sandboxed(&slot), "the pref sends it out of process");
        let name = slot.display_name.clone();
        let latency = slot.latency.load(Ordering::Relaxed);
        for _ in 0..4 {
            rig.block();
        }
        control(&slot.controls, "Crash").value.set(1.0);
        let started = Instant::now();
        while slot.failure().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "never noticed");
            rig.block();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(slot.failure(), Some(PluginFailure::Crashed));
        let line = format!("{name} crashed; it now plays dry. Restart it from its slot.");
        assert_eq!(rig.app.status.text(), Some(line.as_str()));
        assert_eq!(slot.latency.load(Ordering::Relaxed), latency);

        // What was late before the check stays counted; from the flag on the slot plays dry
        // without counting, so a slot left crashed does not bury real losses.
        let (late, total) = (rig.counter("sandbox_late_frames"), rig.total());
        assert!(total >= late);
        for _ in 0..10 {
            rig.block();
        }
        assert_eq!(rig.counter("sandbox_late_frames"), late);

        rig.app.begin_freeze(&[rig.track], TapPoint::Wet);
        assert_eq!(
            rig.app.status.text(),
            Some(format!("{name} crashed").as_str())
        );
        assert!(!rig.app.freeze.is_running());
        rig.app.begin_bake(&[rig.track], TapPoint::Wet);
        assert_eq!(
            rig.app.status.text(),
            Some(format!("{name} crashed").as_str())
        );

        let notice = format!("{} {name} crashed —", crate::ui::icons::WARNING);
        slot.show_editor.store(true, Ordering::Relaxed);
        let window = rig.frame(true, Vec::new());
        assert!(find(&window, &notice).is_some(), "in the wrapper bar");
        assert!(find(&window, "Restart").is_some());
        rig.frame(false, Vec::new());
        let pane = rig.frame(false, Vec::new());
        assert!(find(&pane, &notice).is_some(), "in the slot");
        let restart = find(&pane, "Restart").expect("the slot's Restart").center();
        for pressed in [true, false] {
            rig.frame(
                false,
                vec![
                    egui::Event::PointerMoved(restart),
                    egui::Event::PointerButton {
                        pos: restart,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }

        let new = rig.slot();
        assert!(!Arc::ptr_eq(&new, &slot), "a new instance");
        assert_eq!(new.id, slot.id, "the same slot");
        assert!(is_sandboxed(&new), "the pref still sends it out of process");
        assert!(
            new.show_editor.load(Ordering::Relaxed),
            "the editor stays open"
        );
        assert_eq!(
            control(&new.controls, "Crash").value.get(),
            0.0,
            "the last good state, saved before the crash"
        );
        let done_end = || {
            new.with_native_gui_mut(|gui| gui.as_sandboxed_mut().unwrap().host().wire.done_end())
                .unwrap()
        };
        let started = Instant::now();
        while done_end() == 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "it processes again"
            );
            rig.block();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(new.failure(), None);
    });
}

/// A project saved once, the probe's Plain then moved, and the child killed while the next
/// save waits for its state: that save still writes the bytes of the first, and removing the
/// effect (an undo step that captures its state, the child gone) and undoing brings the
/// plugin back with them, not with the values the controls showed.
#[cfg(target_os = "linux")]
#[test]
fn a_child_killed_in_the_middle_of_a_save_leaves_the_previous_state_in_the_project_and_undo() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("save");
        let dir = rig._probe.dir.join("project");
        let slot = rig.slot();
        let plain = control(&slot.controls, "Plain");
        plain.value.set(0.2);
        for _ in 0..4 {
            rig.block();
        }
        rig.app
            .save_project_as(dir.clone(), None)
            .expect("the first save");
        let files: Vec<PathBuf> = crate::project::pieces::state_files_in(&dir)
            .into_iter()
            .map(|f| dir.join(f))
            .collect();
        let [state_file] = &files[..] else {
            panic!("one state file: {files:?}");
        };
        let good = std::fs::read(state_file).unwrap();

        plain.value.set(0.8);
        for _ in 0..4 {
            rig.block();
        }
        let pid = slot
            .with_native_gui_mut(|gui| gui.as_sandboxed_mut().unwrap().host().id())
            .unwrap() as i32;
        let stopped = super::proxy_tests::StoppedChild::stop(pid);
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            // SAFETY: a signal to our own child.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        });
        let started = Instant::now();
        let saved = rig.app.save_project(crate::app_state::SaveTier::Manual);
        let took = started.elapsed();
        killer.join().unwrap();
        drop(stopped);
        saved.expect("the save succeeds");
        assert!(took < Duration::from_secs(2), "ended by the kill: {took:?}");
        assert_eq!(
            std::fs::read(state_file).unwrap(),
            good,
            "the previous bytes"
        );

        rig.app
            .remove_effect(crate::EffectChainId::Track(rig.track), slot.id);
        rig.app.undo();
        let back = rig.slot();
        assert_eq!(back.id, slot.id);
        assert!(is_sandboxed(&back));
        assert_eq!(
            control(&back.controls, "Plain").value.get(),
            0.2,
            "the undo entry's state, the previous bytes"
        );
    });
}

pub(super) fn find(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    crate::ui::panel_probe::find_text(&out.shapes, text)
}

/// The sandboxed synth's track, sounding, then its child killed: once the check sees it the
/// instrument is silent, its name pill wears the warning, Freeze is refused, the wrapper bar
/// shows Restart, and Restart brings it back, sandboxed, from its last good state.
#[test]
fn a_crashed_instrument_is_silent_shows_on_its_pill_refuses_freezing_and_restarts() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::with_synth("instrument");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let idx = rig
            .app
            .tracks
            .iter()
            .position(|t| t.id == rig.track)
            .unwrap();
        let handle = rig.app.tracks[idx].track.clone();
        let sandboxed = || {
            handle
                .with_native_gui_mut(|gui| gui.as_sandboxed_mut().is_some())
                .unwrap_or(false)
        };
        assert!(sandboxed(), "the pref sends it out of process");
        let controls = &rig.app.tracks[idx].slot.handle().unwrap().controls;
        control(controls, "Sustain").value.set(0.55);
        // A note on every beat, so one starts soon after the restart.
        let notes = (0..1_000).map(|beat| crate::audio::PlacedMidiNote {
            note: 60,
            start_beat: beat as f32,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        });
        handle.set_midi_notes(notes.collect());
        rig.app.audio.as_ref().unwrap().set_playing(true);
        let started = Instant::now();
        while rig.driver.output().iter().all(|s| s.abs() < 0.001) {
            assert!(started.elapsed() < Duration::from_secs(5), "never sounded");
            rig.block();
            std::thread::sleep(Duration::from_millis(5));
        }
        let pill = format!("{} {}", crate::ui::icons::WARNING, rig.app.tracks[idx].name);
        let tracks = |rig: &mut Rig| {
            let time = rig.ctx.input(|i| i.time) + 0.01;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                ..Default::default()
            };
            let app = &mut rig.app;
            crate::headless_frame::run_frame(&rig.ctx, input, |ui| app.draw_central_panel(ui))
        };
        assert!(find(&tracks(&mut rig), &pill).is_none(), "no warning yet");

        handle.with_native_gui_mut(|gui| gui.as_sandboxed_mut().unwrap().host().kill());
        let started = Instant::now();
        while handle.instrument_failure().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "never noticed");
            rig.block();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(handle.instrument_failure(), Some(PluginFailure::Crashed));
        assert_eq!(
            rig.app.status.text(),
            Some("Synth crashed; it is now silent. Restart it from its editor window.")
        );
        for _ in 0..4 {
            rig.block();
            assert!(rig.driver.output().iter().all(|&s| s == 0.0), "silent");
        }
        assert!(find(&tracks(&mut rig), &pill).is_some(), "on its name pill");

        rig.app.begin_freeze(&[rig.track], TapPoint::Wet);
        assert_eq!(rig.app.status.text(), Some("Synth crashed"));
        assert!(!rig.app.freeze.is_running());

        rig.app.tracks[idx].view.show_editor = true;
        let notice = format!("{} Synth crashed —", crate::ui::icons::WARNING);
        let window = |rig: &mut Rig, events| {
            let time = rig.ctx.input(|i| i.time) + 0.01;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                events,
                ..Default::default()
            };
            let app = &mut rig.app;
            let drawn = crate::headless_frame::run_frame(&rig.ctx, input, |ui| {
                app.draw_instrument_windows(&ui.ctx().clone())
            });
            app.run_busy_jobs(&rig.ctx);
            drawn
        };
        window(&mut rig, Vec::new());
        let bar = window(&mut rig, Vec::new());
        assert!(find(&bar, &notice).is_some(), "in the wrapper bar");
        let restart = find(&bar, "Restart").expect("the bar's Restart").center();
        for pressed in [true, false] {
            window(
                &mut rig,
                vec![
                    egui::Event::PointerMoved(restart),
                    egui::Event::PointerButton {
                        pos: restart,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }

        assert_eq!(handle.instrument_failure(), None, "a new instance");
        assert!(sandboxed(), "the pref still sends it out of process");
        let back = &rig.app.tracks[idx].slot.handle().unwrap().controls;
        assert_eq!(control(back, "Sustain").value.get(), 0.55, "as it was");
        let started = Instant::now();
        while rig.driver.output().iter().all(|s| s.abs() < 0.001) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "it sounds again"
            );
            rig.block();
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}
