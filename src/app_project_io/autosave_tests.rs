//! The autosave tiers through a real project folder: what a Full and a Model write do and do
//! not do, the plugin state and parameter values on reload, the revision and the failure line.
//! `AutosaveState::due` itself is tested in `app_state/autosave_tests.rs`.

use super::*;
use crate::app_state::{state_fetches, SaveTier};
use crate::audio_backend::fake::FakeBackend;
use crate::edit_history::GestureEdge;
use crate::InstrumentKind;
use eframe::egui;

/// A temp project folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_autosave_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Only the user's own Save waits for the disk: an autosave runs on the GUI thread, where an
/// fsync on a busy disk froze a frame for seconds, and a crash of the app loses nothing a
/// rename left in the OS cache.
#[test]
fn only_a_manual_save_asks_for_the_disk() {
    assert_eq!(durability_of(SaveTier::Manual), Durability::Synced);
    assert_eq!(durability_of(SaveTier::Full), Durability::Unsynced);
    assert_eq!(durability_of(SaveTier::Model), Durability::Unsynced);
}

fn app_on_fake() -> SlimphonicApp {
    let (backend, _driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    SlimphonicApp::new(egui::Context::default(), Some(engine), None)
}

/// A saved project with one synth track.
fn saved_synth(rig: &Rig) -> SlimphonicApp {
    let mut app = app_on_fake();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(rig.0.clone()).expect("first save");
    app
}

/// One dirty-check pass at `secs`.
fn tick(app: &mut SlimphonicApp, secs: f64) {
    app.ui_time = secs;
    let pair = app.change_pair();
    app.autosave_tick(pair);
}

fn revision(rig: &Rig) -> u64 {
    project::read(&rig.0).expect("project.json reads").revision
}

/// Moves the first control of track 0 away from where it is and returns the new value.
fn nudge_first_control(app: &SlimphonicApp) -> f32 {
    let InstrumentSlot::Plugin(handle) = &app.tracks[0].slot else {
        panic!("a plugin instrument");
    };
    let control = &handle.controls[0];
    let (min, max) = (control.min(), control.max());
    let now = control.value.get();
    let value = if now - min < (max - min) * 0.5 {
        max
    } else {
        min
    };
    control.value.set(value);
    value
}

fn first_control_value(app: &SlimphonicApp) -> f32 {
    let InstrumentSlot::Plugin(handle) = &app.tracks[0].slot else {
        panic!("a plugin instrument");
    };
    handle.controls[0].value.get()
}

#[test]
fn one_change_while_playing_writes_once() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("once");
        let mut app = saved_synth(&rig);
        app.begin_playing();
        assert!(app.audio.as_ref().unwrap().is_playing());
        let before = revision(&rig);
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 14.0);
        assert_eq!(revision(&rig), before, "not before the quiet time");
        tick(&mut app, 15.5);
        assert_eq!(revision(&rig), before + 1);
        tick(&mut app, 100.0);
        assert_eq!(revision(&rig), before + 1, "one change is one write");
    });
}

#[test]
fn a_model_write_asks_no_plugin_for_state_and_copies_no_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("model");
        let mut app = saved_synth(&rig);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("autosave", 48_000, 480);
        let id = app.ids.fresh(IdKind::Clip(ClipKind::Sample));
        app.sample_library.push(crate::SampleLibraryClip {
            id,
            name: "outside".to_string(),
            path: wav.clone(),
            natural_length_secs: 0.01,
            tempo_bpm: None,
            overview: None,
            color_override: None,
            original_frames: None,
        });
        app.begin_playing();
        nudge_first_control(&app);
        let asked = state_fetches();
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        assert_eq!(state_fetches(), asked, "no plugin was asked for its state");
        assert!(
            !std::fs::read_dir(rig.0.join("samples"))
                .unwrap()
                .any(|_| true),
            "no media was copied"
        );
        assert_eq!(app.sample_library[0].path, wav, "the clip keeps its file");
        let _ = std::fs::remove_file(&wav);
    });
}

#[test]
fn the_full_write_after_a_stop_fetches_state() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("full");
        let mut app = saved_synth(&rig);
        app.begin_playing();
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let written = revision(&rig);
        app.stop_all();
        assert!(!app.audio.as_ref().unwrap().is_playing());
        let asked = state_fetches();
        tick(&mut app, 17.0);
        tick(&mut app, 23.0);
        assert!(
            state_fetches() > asked,
            "the stop's Full write asked the plugin"
        );
        assert_eq!(revision(&rig), written + 1);
        assert!(
            !app.differs_from_saved(),
            "a Full write is what the asterisk follows"
        );
    });
}

#[test]
fn a_model_write_after_a_param_change_reloads_with_the_new_value() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("param");
        let mut app = saved_synth(&rig);
        let old = first_control_value(&app);
        app.begin_playing();
        let new = nudge_first_control(&app);
        assert_ne!(old, new);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let mut reopened = app_on_fake();
        reopened.open_project(rig.0.clone()).expect("open");
        assert_eq!(first_control_value(&reopened), new);
    });
}

#[test]
fn a_plugin_added_during_playback_reloads_at_its_parameter_values() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("added");
        let mut app = saved_synth(&rig);
        app.begin_playing();
        let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        let info = crate::AnyPluginInfo::from_arc(Arc::new(info));
        let chain = app.tracks[0].track.clone();
        app.add_effect_to_chain(&chain.effects, &info);
        let slot = chain.effects.snapshot()[0].clone();
        let control = &slot.controls[0];
        let target = if control.value.get() - control.min() < (control.max() - control.min()) * 0.5
        {
            control.max()
        } else {
            control.min()
        };
        control.value.set(target);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let mut reopened = app_on_fake();
        reopened.open_project(rig.0.clone()).expect("open");
        let slot = reopened.tracks[0].track.effects.snapshot()[0].clone();
        assert_eq!(slot.controls[0].value.get(), target);
    });
}

#[test]
fn the_revision_increments_per_write() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("revision");
        let mut app = saved_synth(&rig);
        let first = revision(&rig);
        app.save_project(SaveTier::Full).expect("full");
        app.save_project(SaveTier::Model).expect("model");
        app.save_project(SaveTier::Manual).expect("manual");
        assert_eq!(revision(&rig), first + 3);
        let mut reopened = app_on_fake();
        reopened.open_project(rig.0.clone()).expect("open");
        assert_eq!(reopened.save.autosave.revision, first + 3);
    });
}

#[test]
fn a_failed_autosave_is_reported_once() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("failed");
        let mut app = saved_synth(&rig);
        // A file where the folder's `midi` directory belongs makes every write fail.
        std::fs::remove_dir_all(rig.0.join("midi")).unwrap();
        std::fs::write(rig.0.join("midi"), b"in the way").unwrap();
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let first = app.status.take().expect("the failure is shown").text;
        assert!(first.starts_with("Autosave failed"), "{first}");
        tick(&mut app, 22.0);
        assert_eq!(app.status.text(), None, "the same cause is not shown again");
        std::fs::remove_file(rig.0.join("midi")).unwrap();
        tick(&mut app, 28.0);
        assert!(app.save.autosave.failed.is_none(), "a success clears it");
    });
}

#[test]
fn a_model_write_right_after_open_keeps_the_loaded_state_paths() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("after_open");
        // No engine: the plugins are asked directly, where a fake engine's heartbeat never
        // comes.
        let mut first = SlimphonicApp::new(egui::Context::default(), None, None);
        first.add_track(InstrumentKind::TriadicSynth);
        add_reverb(&mut first);
        first.save_project_as(rig.0.clone()).expect("first save");
        drop(first);
        let named = || {
            std::fs::read_to_string(rig.0.join("project.json"))
                .unwrap()
                .matches("\"state_path\": \"plugins/")
                .count()
        };
        let before = named();
        assert!(before > 0, "the first save wrote a plugin state");

        let mut app = app_on_fake();
        app.open_project(rig.0.clone()).expect("open");
        app.begin_playing();
        nudge_first_control(&app);
        let asked = state_fetches();
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        assert_eq!(state_fetches(), asked, "it was a Model write");
        assert_eq!(named(), before, "every plugin keeps its state file");
    });
}

fn add_reverb(app: &mut SlimphonicApp) {
    let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    let chain = app.tracks[0].track.clone();
    app.add_effect_to_chain(
        &chain.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
}

/// A gesture held past the quiet time with the transport stopped: `frame(app, k, edge)` makes
/// one changed frame, the `Begin` at 10 s and a `Continue` each second to 18 s, the dirty check
/// polled after each as the app polls it.
fn drag_past_the_quiet_time(
    app: &mut SlimphonicApp,
    frame: impl Fn(&mut SlimphonicApp, u32, GestureEdge),
) {
    frame(app, 0, GestureEdge::Begin);
    tick(app, 10.0);
    for k in 1..=8 {
        frame(app, k, GestureEdge::Continue);
        tick(app, 10.0 + f64::from(k));
    }
}

/// A long drag of the value `read` gives, then let go at 18 s: the project reads unsaved until
/// the next write, which holds the value the drag ended on; the drag is one undo step back to
/// the value before the press.
fn a_long_drag_is_saved_whole(
    name: &str,
    frame: impl Fn(&mut SlimphonicApp, u32, GestureEdge),
    release: impl Fn(&mut SlimphonicApp),
    read: impl Fn(&SlimphonicApp) -> f32,
) {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new(name);
        let mut app = saved_synth(&rig);
        let start = read(&app);
        let steps = app.undo.undo_stack.len();
        drag_past_the_quiet_time(&mut app, frame);
        release(&mut app);
        let last = read(&app);
        assert_ne!(last, start);
        assert!(
            app.has_unsaved_work(),
            "the drag's last value is not on disk"
        );
        tick(&mut app, 19.0);
        assert!(app.has_unsaved_work(), "not before the quiet time");
        tick(&mut app, 30.0);
        assert!(!app.has_unsaved_work(), "the autosave wrote it");
        let mut reopened = app_on_fake();
        reopened.open_project(rig.0.clone()).expect("open");
        assert_eq!(read(&reopened), last);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
        app.undo();
        assert_eq!(read(&app), start);
    });
}

/// One Mixer knob frame on track 0: the value written, then the step taken, as the Mixer does.
fn strip_knob_frame(
    app: &mut SlimphonicApp,
    param: fn(&crate::Track) -> crate::parameters::Parameter,
    target: fn(u64) -> crate::app_undo::KnobTarget,
    k: u32,
    edge: GestureEdge,
) {
    let param = param(&app.tracks[0]);
    let before = param.get();
    param.set(param.min + (param.max - param.min) * (0.2 + 0.05 * k as f32));
    let step = crate::app_undo::KnobStep {
        target: target(app.tracks[0].id),
        before,
        edge,
    };
    app.push_knob_step(step);
}

#[test]
fn a_volume_drag_past_the_quiet_time_is_saved_at_its_last_value() {
    a_long_drag_is_saved_whole(
        "volume_drag",
        |app, k, edge| {
            strip_knob_frame(
                app,
                crate::parameters::track_volume,
                crate::app_undo::KnobTarget::StripVolume,
                k,
                edge,
            )
        },
        |_| {},
        |app| crate::parameters::track_volume(&app.tracks[0]).get(),
    );
}

#[test]
fn a_pan_drag_past_the_quiet_time_is_saved_at_its_last_value() {
    a_long_drag_is_saved_whole(
        "pan_drag",
        |app, k, edge| {
            strip_knob_frame(
                app,
                crate::parameters::track_pan,
                crate::app_undo::KnobTarget::StripPan,
                k,
                edge,
            )
        },
        |_| {},
        |app| crate::parameters::track_pan(&app.tracks[0]).get(),
    );
}

#[test]
fn a_tempo_drag_past_the_quiet_time_is_saved_at_its_last_value() {
    a_long_drag_is_saved_whole(
        "tempo_drag",
        |app, k, _| app.set_start_tempo(130.0 + k as f32, true),
        SlimphonicApp::finish_start_tempo_edit,
        |app| app.tempo_bpm,
    );
}
