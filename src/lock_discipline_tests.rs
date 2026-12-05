//! Plan step 2.17's proof that the GUI never takes an audio lock, and that
//! structural edits take one only for a pointer swap.
//!
//! The first test holds every render lock (`TrackHandle::instrument`,
//! `EffectChain::slots`, `EffectSlot::processor`) on another thread, the
//! way a busy audio thread would, while the test thread runs each GUI path
//! that used to take one. Every call must finish (a watchdog releases the
//! locks and records the step if one blocks for 2 s) and do its work, and
//! the thread must not have touched an `AudioMutex` at all.

use crate::audio::{AudioBuffer, TrackHandle};
use crate::effects::EffectSlot;
use crate::lock::test_counters;
use crate::{clap_host, AnyPluginInfo, InstrumentKind, InstrumentSlot, SlimphonicApp};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn bundled(dir: &str, file: &str) -> Arc<clap_host::ClapPluginInfo> {
    let path = crate::plugin_library::bundled_clap(dir, file);
    Arc::new(
        clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("{file} loads")),
    )
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_lock_discipline_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A TriadicSynth track with a Parametric EQ, a Drum Kit
/// track and a Sampler track, loaded headless.
struct Session {
    app: SlimphonicApp,
    synth: Arc<TrackHandle>,
    eq: Arc<EffectSlot>,
    drums: Arc<TrackHandle>,
    sampler: Arc<TrackHandle>,
}

fn session() -> Session {
    session_on(None)
}

fn session_on(engine: Option<crate::audio::AudioEngine>) -> Session {
    let mut app = SlimphonicApp::new(egui::Context::default(), engine, None);
    let synth_idx = app.add_track(InstrumentKind::TriadicSynth);
    let synth = app.tracks[synth_idx].track.clone();
    app.add_effect_to_chain(
        &synth.effects,
        &AnyPluginInfo::from_arc(bundled("slimphonic_parametric_eq", "parametric_eq.clap")),
    );
    let slots = synth.effects.snapshot();
    assert_eq!(slots.len(), 1, "the EQ loads");
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let drums_idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
    let drums = app.tracks[drums_idx].track.clone();
    let sampler_idx = app.add_track(InstrumentKind::Sampler);
    let sampler = app.tracks[sampler_idx].track.clone();
    app.close_editor();
    Session {
        app,
        synth,
        eq: slots[0].clone(),
        drums,
        sampler,
    }
}

/// Holds every render lock of `tracks` on its own thread until `release`
/// fires; returns once they are all held.
fn hold_render_locks<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    tracks: Vec<Arc<TrackHandle>>,
    release: mpsc::Receiver<()>,
) {
    let (held_tx, held_rx) = mpsc::channel();
    scope.spawn(move || {
        let slots: Vec<Arc<EffectSlot>> =
            tracks.iter().flat_map(|t| t.effects.snapshot()).collect();
        let _instruments: Vec<_> = tracks
            .iter()
            .map(|t| t.instrument_mutex_for_test().lock_for_test())
            .collect();
        let _chains: Vec<_> = tracks
            .iter()
            .map(|t| t.effects.slots_mutex_for_test().lock_for_test())
            .collect();
        let _processors: Vec<_> = slots.iter().map(|s| s.processor.lock_for_test()).collect();
        held_tx.send(()).unwrap();
        let _ = release.recv();
    });
    held_rx.recv().expect("the holder took every lock");
}

/// Runs `f`, recording `name` in `blocked` (and releasing the held locks
/// so the test can finish) if it hasn't returned within 2 s.
fn step<R>(
    name: &'static str,
    blocked: &Mutex<Vec<&'static str>>,
    release: &mpsc::Sender<()>,
    f: impl FnOnce() -> R,
) -> R {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            while !done.load(Ordering::Acquire) {
                if start.elapsed() > Duration::from_secs(2) {
                    blocked.lock().unwrap().push(name);
                    let _ = release.send(());
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let result = f();
        done.store(true, Ordering::Release);
        result
    })
}

#[test]
fn gui_paths_complete_and_do_their_work_while_every_render_lock_is_held() {
    crate::settings::with_temp_config_home(|| {
        let Session {
            mut app,
            synth,
            eq,
            drums,
            sampler,
        } = session();
        // A value the EQ changed itself, for the poll to adopt (injected
        // before the locks are held: injecting needs the processor).
        let band = 1;
        let before = eq.controls[band].value.get();
        let target = if before > 1000.0 { 440.0 } else { 2000.0 };
        eq.with_clap_effect_mut(|e| e.inject_param_value_for_test(band, target));
        eq.readouts.mark_params_dirty();
        let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test_fixtures/tone.wav");
        let sample = Arc::new(AudioBuffer {
            samples: (0..4800)
                .flat_map(|i| [(i as f32 * 0.05).sin() * 0.5; 2])
                .collect(),
            frames: 4800,
        });
        let project_dir = temp_dir("project");

        let (release_tx, release_rx) = mpsc::channel();
        let blocked = Mutex::new(Vec::new());
        let before_counts = test_counters::snapshot();
        std::thread::scope(|scope| {
            hold_render_locks(
                scope,
                vec![synth.clone(), drums.clone(), sampler.clone()],
                release_rx,
            );
            let s = |name, f: &mut dyn FnMut()| step(name, &blocked, &release_tx, f);

            s("refresh_latency_caches", &mut || {
                app.refresh_latency_caches()
            });
            let expected_latency = eq
                .with_native_gui_mut(|gui| gui.query_latency())
                .expect("the EQ has a main-thread half");
            assert_eq!(eq.latency.load(Ordering::Relaxed), expected_latency);

            s("poll_plugin_params", &mut || {
                app.poll_plugin_params();
            });
            assert!(
                (eq.controls[band].value.get() - target).abs() < 1.0,
                "the polled value is adopted with the processor held"
            );

            let mut undo = None;
            s("drain_undo_events", &mut || {
                undo = eq.with_clap_main_thread(|m| m.drain_undo_events());
            });
            assert!(undo.is_some(), "the undo drain ran");

            let mut pad_loaded = None;
            s("load_drum_pad", &mut || {
                pad_loaded =
                    drums.with_clap_main_thread(|m| m.load_drum_pad(0, &wav.display().to_string()));
            });
            assert_eq!(
                pad_loaded,
                Some(true),
                "the pad loads with the instrument held"
            );

            let mut names = Vec::new();
            s("note names", &mut || {
                app.midi.set_active_tracks(vec![drums.clone()]);
                let _ = app.midi.last_event_text(None);
                names = drums.note_names_cached();
            });
            assert!(!names.is_empty(), "the Drum Kit's pad names are returned");

            let mut sample_loaded = false;
            s("instrument_load_sample", &mut || {
                sample_loaded = sampler.instrument_load_sample(sample.clone());
            });
            assert!(
                sample_loaded,
                "the Sampler takes the sample with its instrument held"
            );

            let mut saved = Err(String::new());
            s("save_project", &mut || {
                saved = app.save_project_as(project_dir.clone(), None);
            });
            assert_eq!(saved, Ok(None));

            let _ = release_tx.send(());
        });
        let after_counts = test_counters::snapshot();

        assert_eq!(
            *blocked.lock().unwrap(),
            Vec::<&str>::new(),
            "blocked steps"
        );
        assert_eq!(
            after_counts, before_counts,
            "(render-lock uses outside the audio thread, structural locks) during GUI paths"
        );
        let states: Vec<String> = crate::project::pieces::state_files_in(&project_dir)
            .iter()
            .map(|f| f.display().to_string())
            .collect();
        // The TriadicSynth has no `clap.state`; the Drum Kit's and the
        // Sampler's hold the pad and the sample just loaded.
        for track in [&drums, &sampler] {
            let id = app
                .tracks
                .iter()
                .find(|t| Arc::ptr_eq(&t.track, track))
                .unwrap()
                .id;
            assert!(
                states
                    .iter()
                    .any(|f| f.starts_with(&format!("tracks/{id}/")) && f.ends_with(".clapstate")),
                "track {id}'s state was saved: {states:?}"
            );
        }
        std::fs::remove_dir_all(&project_dir).ok();
    });
}

/// How many structural locks `f` takes on this thread, and whether any
/// plugin code ran under one.
fn structural_locks(f: impl FnOnce()) -> usize {
    let (_, before) = test_counters::snapshot();
    let plugin_before = test_counters::plugin_code_under_structural();
    f();
    assert_eq!(
        test_counters::plugin_code_under_structural(),
        plugin_before,
        "plugin code ran under a structural lock"
    );
    test_counters::snapshot().1 - before
}

#[test]
fn structural_edits_take_each_lock_once_and_never_around_plugin_code() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let reverb = bundled("slimphonic_reverb", "reverb.clap");

        // A new instrument track: its instrument slot, once.
        let mut idx = 0;
        let taken = structural_locks(|| idx = app.add_track(InstrumentKind::TriadicSynth));
        assert_eq!(taken, 1, "add_track");
        let handle = app.tracks[idx].track.clone();

        // An effect: the chain's `slots`, once.
        let taken = structural_locks(|| {
            app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(reverb.clone()))
        });
        assert_eq!(taken, 1, "add an effect");

        // Removing it, as the effects panel does: once, and the slot (with
        // its plugin) is dropped after the lock is released.
        let taken = structural_locks(|| {
            let removed = handle
                .effects
                .edit(|slots| (!slots.is_empty()).then(|| slots.remove(0)));
            assert!(removed.is_some());
            drop(removed);
        });
        assert_eq!(taken, 1, "remove an effect");

        // Replacing the instrument: its slot, once.
        let taken = structural_locks(|| {
            let kind = InstrumentKind::Sampler;
            app.change_instrument_to_plugin(idx, &kind.bundled_source(), kind.label())
        });
        assert_eq!(taken, 1, "replace the instrument");
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Plugin(_)));

        // Removing the track: no more than one per lock it owns.
        let taken = structural_locks(|| app.finish_remove_track(idx));
        assert!(taken <= 2, "remove_track took {taken}");
    });
}

/// With the mixer's track graph rendering the plugins on pool workers, the
/// GUI paths still take no audio lock and nothing is lost or blocked: the
/// workers' lock uses all sit inside `as_audio_thread`.
#[test]
fn gui_paths_take_no_audio_lock_while_the_graph_renders_plugins_on_workers() {
    crate::settings::with_temp_config_home(|| {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(2));
        engine.enable_graph_for_test(pool.clone(), 2, Some(2));
        let Session { mut app, .. } = session_on(Some(engine));
        let before = test_counters::snapshot();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..400 {
                    driver.pump(256);
                }
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                app.refresh_latency_caches();
                app.poll_plugin_params();
                std::thread::yield_now();
            }
        });
        assert_eq!(test_counters::snapshot(), before, "GUI thread lock uses");
        assert!(pool.probe_wakes() > 0, "the graph really ran on workers");
        let counters = app.audio.as_ref().unwrap().dropouts().snapshot();
        for (counter, n) in counters {
            let name = counter.name;
            // Overruns are wall time: a debug build under a parallel test run
            // can take longer than 256 frames, which says nothing of locks.
            if matches!(
                name,
                "overrun_blocks"
                    | "graph_serial_blocks"
                    | "graph_worker_late"
                    | "graph_backoffs"
                    | "plugin_restarts"
            ) {
                continue;
            }
            assert_eq!(n, 0, "{name}");
        }
    });
}

#[test]
fn a_waiting_link_launch_never_takes_the_master_chain_lock() {
    crate::settings::with_temp_config_home(|| {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let before = test_counters::snapshot();
        let _ = engine.anchor_safe_lead_ns();
        assert_eq!(test_counters::snapshot(), before, "GUI thread lock uses");
    });
}
