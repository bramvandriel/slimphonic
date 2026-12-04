//! The autosave tiers through a real project folder: what a Full and a Model write do and do
//! not do, the plugin state and parameter values on reload, the failure line.
//! `AutosaveState::due` itself is tested in `app_state/autosave_tests.rs`.

use super::*;
use crate::app_state::new_id;
use crate::app_state::{state_fetches, SaveTier};
use crate::audio_backend::fake::FakeBackend;
use crate::edit_history::GestureEdge;
use crate::InstrumentKind;
use eframe::egui;
use test_tmp::TestDir;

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
fn saved_synth(rig: &TestDir) -> SlimphonicApp {
    let mut app = app_on_fake();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(rig.to_path_buf()).expect("first save");
    app
}

/// One dirty-check pass at `secs`.
fn tick(app: &mut SlimphonicApp, secs: f64) {
    app.ui_time = secs;
    let pair = app.change_pair();
    app.autosave_tick(pair);
}

/// The song as it stands on disk, for "was anything written".
fn on_disk(rig: &TestDir) -> String {
    project::read_text(rig.path())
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
        let rig = TestDir::new("once");
        let mut app = saved_synth(&rig);
        app.begin_playing();
        assert!(app.audio.as_ref().unwrap().is_playing());
        let before = on_disk(&rig);
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 14.0);
        assert_eq!(on_disk(&rig), before, "not before the quiet time");
        tick(&mut app, 15.5);
        let written = on_disk(&rig);
        assert_ne!(written, before);
        tick(&mut app, 100.0);
        assert_eq!(on_disk(&rig), written, "one change is one write");
    });
}

#[test]
fn a_model_write_asks_no_plugin_for_state_and_copies_no_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("model");
        let mut app = saved_synth(&rig);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("autosave", 48_000, 480);
        let id = new_id();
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
            !std::fs::read_dir(rig.join("samples"))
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
        let rig = TestDir::new("full");
        let mut app = saved_synth(&rig);
        app.begin_playing();
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        app.stop_all();
        assert!(!app.audio.as_ref().unwrap().is_playing());
        let asked = state_fetches();
        tick(&mut app, 17.0);
        tick(&mut app, 23.0);
        assert!(
            state_fetches() > asked,
            "the stop's Full write asked the plugin"
        );
        assert!(
            !app.differs_from_saved(),
            "a Full write is what the asterisk follows"
        );
    });
}

#[test]
fn a_model_write_after_a_param_change_reloads_with_the_new_value() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("param");
        let mut app = saved_synth(&rig);
        let old = first_control_value(&app);
        app.begin_playing();
        let new = nudge_first_control(&app);
        assert_ne!(old, new);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let mut reopened = app_on_fake();
        reopened.open_project(rig.to_path_buf()).expect("open");
        assert_eq!(first_control_value(&reopened), new);
    });
}

#[test]
fn a_plugin_added_during_playback_reloads_at_its_parameter_values() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("added");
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
        reopened.open_project(rig.to_path_buf()).expect("open");
        let slot = reopened.tracks[0].track.effects.snapshot()[0].clone();
        assert_eq!(slot.controls[0].value.get(), target);
    });
}

#[test]
fn a_failed_autosave_is_reported_once() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("failed");
        let mut app = saved_synth(&rig);
        // A file where the folder's `clips` directory belongs makes every write fail.
        std::fs::remove_dir_all(rig.join("clips")).unwrap();
        std::fs::write(rig.join("clips"), b"in the way").unwrap();
        nudge_first_control(&app);
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        let first = app.status.take().expect("the failure is shown").text;
        assert!(first.starts_with("Autosave failed"), "{first}");
        tick(&mut app, 22.0);
        assert_eq!(app.status.text(), None, "the same cause is not shown again");
        std::fs::remove_file(rig.join("clips")).unwrap();
        tick(&mut app, 28.0);
        assert!(app.save.autosave.failed.is_none(), "a success clears it");
    });
}

#[test]
fn a_model_write_right_after_open_keeps_the_loaded_state_paths() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("after_open");
        // No engine: the plugins are asked directly, where a fake engine's heartbeat never
        // comes.
        let mut first = SlimphonicApp::new(egui::Context::default(), None, None);
        first.add_track(InstrumentKind::TriadicSynth);
        add_reverb(&mut first);
        first
            .save_project_as(rig.to_path_buf())
            .expect("first save");
        drop(first);
        let named = || {
            crate::project::read_text(&rig)
                .matches("\"state_path\": \"")
                .count()
        };
        let before = named();
        assert!(before > 0, "the first save wrote a plugin state");

        let mut app = app_on_fake();
        app.open_project(rig.to_path_buf()).expect("open");
        app.begin_playing();
        nudge_first_control(&app);
        let asked = state_fetches();
        tick(&mut app, 10.0);
        tick(&mut app, 16.0);
        assert_eq!(state_fetches(), asked, "it was a Model write");
        assert_eq!(named(), before, "every plugin keeps its state file");
    });
}

/// The state files the song on disk names, sorted.
fn state_names_on_disk(rig: &TestDir) -> Vec<String> {
    let mut names: Vec<String> = project::read_text(rig)
        .split("\"state_path\": \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next().map(str::to_string))
        .collect();
    names.sort();
    names
}

fn close_editors(app: &mut SlimphonicApp) {
    for track in &mut app.tracks {
        track.view.show_editor = false;
    }
}

/// The synth's state as a fresh app loads it from `rig`, encoded: what a crash leaves.
fn reopened_synth_bytes(rig: &TestDir) -> Vec<u8> {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(rig.to_path_buf()).expect("open");
    app.tracks[0]
        .track
        .save_instrument_state(None)
        .expect("the synth has state")
        .encode()
}

#[test]
fn a_plugin_restored_by_undo_keeps_its_state_through_a_model_save_and_a_crash() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("undo_model");
        let mut app = saved_synth(&rig);
        close_editors(&mut app);
        let before = state_names_on_disk(&rig);
        assert!(!before.is_empty(), "the synth has a state file");
        let id = app.tracks[0].id;
        app.delete_tracks(&[id], false);
        app.save_project(SaveTier::Full).expect("full save");
        app.undo();
        app.save_project(SaveTier::Model).expect("model save");
        // No further save: what a crash leaves.
        assert_eq!(state_names_on_disk(&rig), before);
        assert!(before.iter().all(|f| rig.join(f).is_file()));
        let named = std::fs::read(rig.join(&before[0])).unwrap();
        assert_eq!(
            reopened_synth_bytes(&rig),
            named,
            "a reopen loads that state"
        );
    });
}

#[test]
fn an_instrument_swapped_and_undone_keeps_its_state_through_a_model_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("swap_model");
        let mut app = saved_synth(&rig);
        close_editors(&mut app);
        let before = state_names_on_disk(&rig);
        let kind = InstrumentKind::Sampler;
        app.change_instrument_to_plugin(0, &kind.bundled_source(), kind.label());
        close_editors(&mut app);
        app.save_project(SaveTier::Full).expect("full save");
        app.undo();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_names_on_disk(&rig), before);
    });
}

#[test]
fn an_effect_removed_and_undone_keeps_its_state_through_a_model_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("effect_model");
        let mut app = saved_synth(&rig);
        close_editors(&mut app);
        let synth_only = state_names_on_disk(&rig);
        add_reverb(&mut app);
        app.save_project(SaveTier::Full).expect("full save");
        let before = state_names_on_disk(&rig);
        assert!(
            before.len() > synth_only.len(),
            "the reverb has a state file"
        );
        let (track, slot) = (
            app.tracks[0].id,
            app.tracks[0].track.effects.snapshot()[0].id,
        );
        app.remove_effect(crate::EffectChainId::Track(track), slot);
        app.save_project(SaveTier::Full).expect("full save");
        app.undo();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_names_on_disk(&rig), before);
    });
}

#[test]
fn a_plugin_added_while_playing_has_its_state_in_the_model_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("added_model");
        let mut app = saved_synth(&rig);
        let before = state_names_on_disk(&rig);
        app.begin_playing();
        add_reverb(&mut app);
        app.save_project(SaveTier::Model).expect("model save");
        let after = state_names_on_disk(&rig);
        assert!(after.len() > before.len(), "{before:?} -> {after:?}");
        assert!(after.iter().all(|f| rig.join(f).is_file()));
        let new = after.iter().find(|f| !before.contains(f)).unwrap();
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.to_path_buf()).expect("open");
        let slot = reopened.tracks[0].track.effects.snapshot()[0].clone();
        let bytes = slot
            .save_state(None)
            .expect("the reverb has state")
            .encode();
        assert_eq!(bytes, std::fs::read(rig.join(new)).unwrap());
    });
}

#[test]
fn a_model_save_calls_state_only_for_slots_it_has_no_file_for() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("fetch_count");
        let mut app = saved_synth(&rig);
        let asked = state_fetches();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_fetches(), asked, "every slot has its file");
        add_reverb(&mut app);
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_fetches(), asked + 1, "only the new slot is asked");
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_fetches(), asked + 1, "and only once");
    });
}

/// What a preset load does to the synth: another state goes in and the host counts the change.
fn load_other_state(app: &SlimphonicApp) {
    let track = &app.tracks[0].track;
    let mut bytes = track.save_instrument_state(None).unwrap().encode();
    // The first parameter value of the blob (after its magic, version and count).
    bytes[12..20].copy_from_slice(&7.0f64.to_le_bytes());
    assert!(track.load_instrument_state(&crate::plugin_source::SavedPluginState::Clap(bytes)));
    track.instrument_readouts().mark_state_dirty();
}

#[test]
fn a_plugin_that_gives_no_state_is_asked_once_per_playback() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("declined");
        let mut app = saved_synth(&rig);
        add_reverb(&mut app);
        app.save_project(SaveTier::Full).expect("full save");
        // The reverb's state file cannot be written: a folder has its name.
        let names = state_names_on_disk(&rig);
        let slot = app.tracks[0].track.effects.snapshot()[0].clone();
        let bytes = slot.save_state(None).unwrap().encode();
        let file = rig.join(
            names
                .iter()
                .find(|n| std::fs::read(rig.join(n)).is_ok_and(|b| b == bytes))
                .unwrap()
                .clone(),
        );
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        app.save
            .autosave
            .forget_state_path(StateOwner::Effect(slot.id));
        let asked = state_fetches();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_fetches(), asked + 1, "asked once");
        app.save_project(SaveTier::Model).expect("model save");
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_fetches(), asked + 1, "not again while it plays");
        app.save_project(SaveTier::Full).expect("full save");
        let full = state_fetches();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(
            state_fetches(),
            full + 1,
            "a Full save lets it be asked again"
        );
    });
}

#[test]
fn a_preset_loaded_while_playing_is_in_the_next_model_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("preset_model");
        let mut app = saved_synth(&rig);
        let before = state_names_on_disk(&rig);
        app.begin_playing();
        load_other_state(&app);
        app.save_project(SaveTier::Model).expect("model save");
        let after = state_names_on_disk(&rig);
        assert_ne!(after, before, "the new state is named, not the older file");
        assert!(after.iter().all(|f| rig.join(f).is_file()));
    });
}

#[test]
fn an_undo_that_restores_state_while_playing_is_in_the_next_model_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("undo_state_model");
        let mut app = saved_synth(&rig);
        close_editors(&mut app);
        let before = state_names_on_disk(&rig);
        app.begin_playing();
        app.push_app_undo();
        app.stash_outgoing_instrument_state(0);
        load_other_state(&app);
        app.save_project(SaveTier::Model).expect("model save");
        assert_ne!(state_names_on_disk(&rig), before);
        // The undo loads the older state without the plugin saying anything.
        app.undo();
        app.save_project(SaveTier::Model).expect("model save");
        assert_eq!(state_names_on_disk(&rig), before);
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
        let rig = TestDir::new(name);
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
        reopened.open_project(rig.to_path_buf()).expect("open");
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
