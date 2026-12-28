//! A project opened where its plugins are not installed: the slots stay,
//! save back unchanged, stay silent (instrument) or pass audio through
//! (effect), and keep the automation and controller links aimed at them.
//! The plugins are made missing by pointing a saved project at an id or a
//! path that does not exist.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use test_tmp::TestDir;

use crate::app_ab_tests::app_with_engine;
use crate::clap_host::test_probe_tests::probe_info;
use crate::ladspa::LadspaPluginInfo;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::plugin_format::PluginFormat;
use crate::plugin_source::PluginSource;
use crate::project::pieces;
use crate::{AnyPluginInfo, InstrumentKind, InstrumentSlot, SlimphonicApp};

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

/// A project with a Sampler instrument track and, on a Bus, two probe
/// effects, an Automation track aimed at the Sampler's first parameter and
/// at the first probe's, and a controller link on the probe's. Returns the
/// app and the ids (Sampler track, Bus track).
pub(crate) fn project_with_plugins() -> (SlimphonicApp, u64, u64) {
    let mut app = SlimphonicApp::for_test();
    let synth = app.add_track(InstrumentKind::Sampler);
    let bus = app.add_track(InstrumentKind::Bus);
    let (synth_id, bus_id) = (app.tracks[synth].id, app.tracks[bus].id);
    let chain = app.tracks[bus].track.clone();
    app.add_effect_to_chain(&chain.effects, &probe());
    app.add_effect_to_chain(&chain.effects, &probe());
    let first = chain.effects.snapshot()[0].id;
    let auto = app.add_automation_track();
    for owner in [
        ParameterOwner::Instrument(synth_id),
        ParameterOwner::TrackEffect(bus_id, first),
    ] {
        assert!(app.add_automation_target(auto, ParameterId::PluginParam(owner, 0)));
    }
    app.add_link(crate::midi_links::ControllerLink {
        device: crate::midi::DeviceId::new("pad".to_string()),
        channel: 0,
        cc: 7,
        target: ParameterId::PluginParam(ParameterOwner::TrackEffect(bus_id, first), 0),
        mode: crate::midi_links::LinkMode::Absolute,
        mode_overridden: false,
        saved: app
            .saved_target(ParameterId::PluginParam(
                ParameterOwner::TrackEffect(bus_id, first),
                0,
            ))
            .unwrap(),
        redetect_after_ns: None,
        active: true,
    });
    (app, synth_id, bus_id)
}

/// Rewrites every CLAP plugin id in `dir`'s project.json to `id`, and its
/// library path to `path` when given.
pub(crate) fn point_plugins_at(dir: &Path, id: &str, path: Option<&str>) {
    rename_plugins(dir, &|_| id, path);
}

/// `point_plugins_at` with each new id chosen from the one it replaces.
pub(crate) fn rename_plugins<'a>(dir: &Path, id: &dyn Fn(&str) -> &'a str, path: Option<&str>) {
    fn walk<'a>(value: &mut serde_json::Value, id: &dyn Fn(&str) -> &'a str, path: Option<&str>) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(old) = map.get("plugin_id").and_then(|v| v.as_str()) {
                    let new = id(old).into();
                    map.insert("plugin_id".into(), new);
                    if let Some(path) = path {
                        map.insert("plugin_path".into(), path.into());
                    }
                }
                map.values_mut().for_each(|v| walk(v, id, path));
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| walk(v, id, path)),
            _ => {}
        }
    }
    crate::project::edit_every_piece(dir, |json| walk(json, id, path));
}

/// The saved states of the song, each by its path in the song (the same bytes make the same
/// name), in a stable order.
pub(crate) fn state_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    crate::project::pieces::state_files_in(dir)
        .into_iter()
        .map(|f| {
            (
                f.display().to_string(),
                std::fs::read(dir.join(&f)).unwrap(),
            )
        })
        .collect()
}

/// The saved Sound (`pieces::sound_file`) or Lane (`pieces::lane_file`) of the track at
/// `index`, as JSON.
pub(crate) fn track_json(dir: &Path, index: usize, file: fn(u64) -> String) -> serde_json::Value {
    crate::project::read_piece(&crate::project::track_piece(dir, index, file))
}

/// The side file's saved controller links.
fn links_json(dir: &Path) -> serde_json::Value {
    let machine: serde_json::Value = crate::project::read_piece(&crate::project::machine_path(dir));
    machine["links"].clone()
}

/// Every `params` value in the pieces of the song.
fn saved_params(dir: &Path) -> Vec<serde_json::Value> {
    fn walk(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(p) = m.get("params") {
                    out.push(p.clone());
                }
                m.values().for_each(|v| walk(v, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    crate::project::saved_values(dir)
        .iter()
        .for_each(|piece| walk(piece, &mut out));
    out
}

/// Saves `project_with_plugins` to `first`, makes its plugins unknown there
/// (`path` as `point_plugins_at`), opens it and saves it to `second`.
fn save_unknown_and_resave(first: &Path, second: &Path, path: Option<&str>) -> SlimphonicApp {
    let (mut app, _, _) = project_with_plugins();
    app.save_project_as(first.to_path_buf()).expect("save");
    point_plugins_at(first, "unknown.plugin.id", path);
    let mut reopened = SlimphonicApp::for_test();
    reopened.open_project(first.to_path_buf()).expect("open");
    reopened
        .save_project_as(second.to_path_buf())
        .expect("save again");
    reopened
}

#[test]
fn a_project_with_an_unknown_clap_id_loads_with_the_slot_kept_and_saves_the_same_state_back() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("kept_a"), TestDir::new("kept_b"));
        let (mut original, _, _) = project_with_plugins();
        original
            .save_project_as(first.path().to_path_buf())
            .expect("save");
        let before = state_files(first.path());
        // The two effects share one state, so one file.
        assert_eq!(before.len(), 2, "the plugins keep a state");
        let params_before = saved_params(first.path());
        point_plugins_at(first.path(), "unknown.plugin.id", None);

        let mut reopened = SlimphonicApp::for_test();
        reopened
            .open_project(first.path().to_path_buf())
            .expect("open");
        let instrument = reopened
            .tracks
            .iter()
            .find_map(|t| t.slot.missing().cloned())
            .expect("the instrument slot is kept");
        assert!(matches!(
            instrument.reason,
            crate::missing_plugin::MissingReason::FailedToStart { .. }
        ));
        let bus = reopened
            .tracks
            .iter()
            .position(|t| !t.track.effects.snapshot().is_empty())
            .unwrap();
        let slots = reopened.tracks[bus].track.effects.snapshot();
        assert_eq!(slots.len(), 2);
        assert!(slots
            .iter()
            .all(|s| s.missing.is_some() && s.controls.is_empty()));

        reopened
            .save_project_as(second.path().to_path_buf())
            .expect("save again");
        assert_eq!(state_files(second.path()), before, "the state bytes");
        // Parameters and identity too (only the plugin id was edited, so
        // compare the params arrays).
        assert_eq!(saved_params(second.path()), params_before);
        assert!(!params_before.is_empty());
        assert_eq!(
            track_json(second.path(), 1, pieces::sound_file)["effects"][0]["plugin"]["source"]
                ["plugin_id"],
            "unknown.plugin.id"
        );
    });
}

#[test]
fn a_plugin_whose_file_is_gone_is_reported_as_not_found() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("gone_a"), TestDir::new("gone_b"));
        let reopened = save_unknown_and_resave(
            first.path(),
            second.path(),
            Some("/nonexistent/folder/Gone.clap"),
        );
        let missing = reopened
            .tracks
            .iter()
            .find_map(|t| t.slot.missing().cloned())
            .unwrap();
        assert_eq!(
            missing.reason,
            crate::missing_plugin::MissingReason::NotFound {
                path: PathBuf::from("/nonexistent/folder/Gone.clap")
            }
        );
        assert!(missing.reason.describe().contains("Gone.clap"));
    });
}

#[test]
fn the_sample_path_of_a_missing_instrument_round_trips() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("sample_a"), TestDir::new("sample_b"));
        let mut app = SlimphonicApp::for_test();
        app.save.samples = crate::project::SamplesChoice::Collect;
        let idx = app.add_track(InstrumentKind::Sampler);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav(
            "missing_sample",
            48_000,
            4800,
        );
        app.load_wav_as_sampler(idx, &wav);
        app.save_project_as(first.path().to_path_buf())
            .expect("save");
        let _ = std::fs::remove_file(&wav);
        let saved =
            track_json(first.path(), 0, pieces::sound_file)["instrument"]["sample_path"].clone();
        assert!(saved.is_string(), "the Sampler saved a sample: {saved}");
        point_plugins_at(first.path(), "unknown.plugin.id", None);

        let mut reopened = SlimphonicApp::for_test();
        reopened
            .open_project(first.path().to_path_buf())
            .expect("open");
        let InstrumentSlot::Missing { sample_path, .. } = &reopened.tracks[0].slot else {
            panic!("the slot is kept");
        };
        assert!(sample_path.as_ref().is_some_and(|p| p.is_file()));
        reopened
            .save_project_as(second.path().to_path_buf())
            .expect("save again");
        let again =
            track_json(second.path(), 0, pieces::sound_file)["instrument"]["sample_path"].clone();
        assert_eq!(again, saved);
        assert!(second.path().join(again.as_str().unwrap()).is_file());
    });
}

#[test]
fn a_missing_instrument_is_silent() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("silent_a"), TestDir::new("silent_b"));
        let reopened = save_unknown_and_resave(first.path(), second.path(), None);
        let idx = reopened
            .tracks
            .iter()
            .position(|t| t.slot.missing().is_some())
            .unwrap();
        let track = &reopened.tracks[idx].track;
        track.note_on(60, 127);
        let mut block = vec![0.0f32; 512 * 2];
        for _ in 0..8 {
            track.render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
            assert!(block.iter().all(|s| *s == 0.0));
        }
    });
}

#[test]
fn targets_an_undo_restores_onto_a_missing_plugin_are_still_saved() {
    crate::settings::with_temp_config_home(|| {
        let (first, second, third) = (
            TestDir::new("undo_a"),
            TestDir::new("undo_b"),
            TestDir::new("undo_c"),
        );
        let mut app = save_unknown_and_resave(first.path(), second.path(), None);
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        app.push_app_undo();
        app.tracks[auto].automation_targets.clear();
        app.undo();
        assert_eq!(app.tracks[auto].automation_targets.len(), 2);
        app.save_project_as(third.path().to_path_buf()).unwrap();
        assert_eq!(
            track_json(third.path(), 2, pieces::lane_file)["automation_targets"],
            track_json(first.path(), 2, pieces::lane_file)["automation_targets"]
        );
        assert_eq!(links_json(third.path()), links_json(first.path()));
    });
}

#[test]
fn automation_and_links_on_a_missing_plugin_survive_load_and_write_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("auto_a"), TestDir::new("auto_b"));
        let reopened = save_unknown_and_resave(first.path(), second.path(), None);
        let auto = reopened
            .tracks
            .iter()
            .position(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        // Nothing can be found in a plugin that does not run: both targets and the link wait
        // by identity (the track's warning glyph shows them), and write back unchanged.
        let lane = &reopened.tracks[auto];
        assert_eq!(lane.automation_targets.len(), 2, "both targets kept");
        assert_eq!(lane.live_targets().count(), 0);
        assert_eq!(reopened.links.len(), 1, "the link kept");
        assert!(!reopened.links[0].active);
        // Saved back as it was.
        let targets_of = |dir: &Path| {
            (
                track_json(dir, 2, pieces::lane_file)["automation_targets"].clone(),
                links_json(dir),
            )
        };
        let (first_targets, first_links) = targets_of(first.path());
        let (_, second_links) = targets_of(second.path());
        assert_eq!(second_links, first_links);
        assert_eq!(first_targets.as_array().unwrap().len(), 2);
        assert_eq!(targets_of(second.path()).0, first_targets);
    });
}

#[test]
fn a_project_with_the_removed_recorder_opens_with_it_listed_as_missing() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("recorder");
        let (mut app, _, _) = project_with_plugins();
        app.save_project_as(dir.path().to_path_buf()).expect("save");
        point_plugins_at(
            dir.path(),
            "com.slimphonic.recorder",
            Some("/nonexistent/removed/recorder.clap"),
        );
        let mut reopened = SlimphonicApp::for_test();
        reopened
            .open_project(dir.path().to_path_buf())
            .expect("open");
        let asked = reopened.dialogs.missing_plugins.as_ref().expect("asked");
        assert_eq!(asked.plugins[0].places, 3);
        let bus = reopened
            .tracks
            .iter()
            .position(|t| !t.track.effects.snapshot().is_empty())
            .unwrap();
        assert!(reopened.tracks[bus]
            .track
            .effects
            .snapshot()
            .iter()
            .all(|s| s.missing.is_some()));
    });
}

/// A chain holding a missing effect between two live ones leaves the signal
/// alone, and the slot reports no latency.
#[test]
fn a_missing_effect_passes_audio_through_bit_exact() {
    use crate::effects::{EffectChain, EffectSlot, InputLateness};
    let missing = Arc::new(crate::missing_plugin::MissingPlugin {
        source: crate::plugin_source::PluginSource::clap(Path::new("/nowhere/X.clap"), "x.y"),
        display_name: "X".to_string(),
        saved: crate::app_undo::RemovedEffect {
            params: vec![("Gain".to_string(), 3.0)],
            ..Default::default()
        },
        reason: crate::missing_plugin::MissingReason::NotFound {
            path: PathBuf::from("/nowhere/X.clap"),
        },
    });
    let slot = EffectSlot::new_missing(missing);
    assert_eq!(slot.latency.load(std::sync::atomic::Ordering::Relaxed), 0);
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot));
    let input: Vec<f32> = (0..512).map(|i| (i as f32 * 0.37).sin() * 0.8).collect();
    let mut buffer = input.clone();
    let mut scratch = Vec::new();
    chain.process(
        &mut buffer,
        2,
        48_000,
        &Default::default(),
        0,
        InputLateness::NONE,
        &mut scratch,
        &mut |_, _| None,
    );
    assert_eq!(
        buffer.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
        input.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    );
}

#[test]
fn a_song_from_another_home_opens_with_the_installed_plugins() {
    crate::settings::with_temp_config_home(|| {
        let scratch = TestDir::new("slimphonic_moved_home");
        let (mut app, _driver) = app_with_engine();
        let synth = app.add_track(InstrumentKind::Sampler);
        let bus = app.add_track(InstrumentKind::Bus);
        let track = app.tracks[bus].track.clone();
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&track.effects, &probe());
        app.add_effect_to_chain(&master, &probe());
        track.effects.snapshot()[0].controls[0].value.set(0.3);
        let sampler = app.tracks[synth].slot.handle().unwrap().source.clone();
        app.save_project_as(scratch.join("song")).expect("save");
        let states = state_files(&scratch.join("song"));
        crate::project::edit_every_piece(&scratch.join("song"), |json| {
            let moved = json
                .to_string()
                .replace(env!("CARGO_MANIFEST_DIR"), "/home/x");
            *json = serde_json::from_str(&moved).unwrap();
        });

        let (mut app, _driver) = app_with_engine();
        let libraries = (PluginFormat::Clap.spec().plugins_in_file)(sampler.path()).unwrap();
        app.available_plugins = [libraries, vec![probe()]].concat();
        app.open_project(scratch.join("song")).expect("open");
        assert_eq!(app.tracks[synth].slot.handle().unwrap().source, sampler);
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        for chain in [&app.tracks[bus].track.effects, &master] {
            assert_eq!(chain.snapshot()[0].source, probe().source());
            assert!(chain.snapshot()[0].missing.is_none());
        }
        let value = app.tracks[bus].track.effects.snapshot()[0].controls[0]
            .value
            .get();
        assert_eq!(value, 0.3);
        assert!(app.undo.undo_stack.is_empty() && !app.has_unsaved_work());
        // A save before the plugin is asked for its state still names the state file.
        let named = &app.save.autosave.state_paths;
        assert!(named.values().all(|(source, _)| source.path().exists()));
        app.save_project_as(scratch.join("again")).expect("save");
        assert_eq!(state_files(&scratch.join("again")), states);
    });
}

#[test]
#[cfg(target_os = "linux")] // The sandbox is Linux only.
fn a_quarantined_library_is_loaded_only_in_the_sandbox_and_comes_back_when_let_in() {
    use crate::app_missing::MissingTarget;
    use crate::plugin_sandbox::failure_tests::ThirdPartyCopy;
    crate::settings::with_temp_config_home(|| {
        let fx = ThirdPartyCopy::new("q-fx", "slimphonic_test_probe", "test_probe.clap");
        let synth = ThirdPartyCopy::new("q-it", "slimphonic_triadic_synth", "triadic_synth.clap");
        let libraries = [fx.plugin.clone(), synth.plugin.clone()];
        let song = TestDir::new("quarantined");
        let dir = song.path().to_path_buf();
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        app.load_instrument_onto_track(idx, &libraries[1].source(), "", &[], None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        app.add_effect_to_chain(&app.tracks[bus].track.clone().effects, &fx.plugin);
        app.save_project_as(dir.clone()).expect("save");
        let states = state_files(&dir);
        let missing = |app: &SlimphonicApp| {
            let effect = app.tracks[bus].track.effects.snapshot()[0].missing.clone();
            [app.tracks[idx].slot.missing().cloned(), effect]
        };
        for sandboxed in [true, false] {
            let mut app = SlimphonicApp::for_test();
            app.available_plugins.clear();
            for library in &libraries {
                app.web_catalog.quarantined.push(library.path().into());
                let prefs = &mut app.web_catalog.prefs;
                prefs.set_sandboxed(&library.key(), sandboxed).unwrap();
            }
            app.open_project(dir.clone()).expect("open");
            if sandboxed {
                assert!(missing(&app).iter().all(Option::is_none), "sandboxed");
                continue;
            }
            let why = crate::texts::text("plugin_manager.quarantined_slot");
            for slot in missing(&app) {
                let said = slot.expect("not loaded").reason.describe();
                assert!(said.ends_with(why), "{said}");
            }
            let slot = MissingTarget::Instrument(app.tracks[idx].id);
            let located = app.locate_missing(slot, libraries[1].path());
            assert_eq!(located, Err(why.to_string()), "Locate loads none either");
            app.save_project_as(dir.clone()).expect("save");
            assert_eq!(state_files(&dir), states);
            // "Try again" and Rescan lift the quarantine; their rescan retries.
            app.web_catalog.quarantined.clear();
            app.available_plugins = libraries.to_vec();
            app.retry_missing_found_by_scan();
            assert!(missing(&app).iter().all(Option::is_none), "let in");
        }
    });
}

#[test]
#[cfg(target_os = "linux")] // The probe child is Linux only.
fn rescan_and_reload_checks_a_quarantined_library_before_it_is_let_in() {
    use crate::app_missing::{MissingAction, MissingTarget};
    crate::settings::with_temp_config_home(|| {
        let scratch = TestDir::new("slimphonic_reload");
        let (junk, gone) = (scratch.join("junk.clap"), scratch.join("gone.clap"));
        std::fs::write(&junk, b"junk").unwrap();
        // A bundled plugin: the rescan lists it on every computer.
        let real = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let delay = (PluginFormat::Clap.spec().plugins_in_file)(&real).unwrap()[0].clone();
        // (the path the song saved, quarantined, comes back, safe mode)
        for (saved, quarantined, back, safe) in [
            (&real, true, true, true),
            (&junk, true, false, false),
            (&real, true, true, false),
            (&gone, false, true, false),
        ] {
            let song = scratch.join("song");
            let mut app = SlimphonicApp::for_test();
            let bus = app.add_track(InstrumentKind::Bus);
            let chain = app.tracks[bus].track.clone();
            app.add_effect_to_chain(&chain.effects, &delay);
            app.add_effect_to_chain(&chain.effects, &delay);
            app.save_project_as(song.clone()).expect("save");
            let id = delay.source().plugin_id().unwrap().to_string();
            point_plugins_at(&song, &id, saved.to_str());
            let mut app = SlimphonicApp::for_test();
            app.available_plugins.clear();
            // Another of the user's quarantined files, which no slot's button may let in.
            let other = scratch.join("other.clap");
            app.web_catalog.quarantined.push(other.clone());
            if quarantined {
                app.web_catalog.quarantined.push(saved.clone());
            }
            if safe {
                app.open_in_safe_mode(song.clone());
            } else {
                app.open_project(song.clone()).expect("open");
            }
            let track = &app.tracks[0];
            let [slot, neighbour] = [0, 1].map(|i| {
                let id = track.track.effects.snapshot()[i].id;
                MissingTarget::Effect(crate::EffectChainId::Track(track.id), id)
            });
            app.apply_missing_action(slot, MissingAction::Retry);
            app.apply_missing_action(slot, MissingAction::Retry);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                app.poll_web_catalog();
                app.run_busy_jobs(&egui::Context::default());
                if app.web_catalog.recheck.is_none() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "no verdict");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let said = app.status.text().unwrap_or_default().to_string();
            // Safe mode loads nothing on a check's rescan: the next click loads the one slot.
            if safe {
                app.apply_missing_action(slot, MissingAction::Retry);
                app.run_busy_jobs(&egui::Context::default());
            }
            assert_eq!(app.missing_at(slot).is_none(), back, "{saved:?}: {said}");
            let left = safe || !back;
            assert_eq!(app.missing_at(neighbour).is_some(), left, "{saved:?}");
            assert_eq!(said.contains("checked again, it"), !back, "{said}");
            assert!(!said.contains("Right-click"), "{said}");
            assert!(app.web_catalog.quarantined.contains(&other), "{saved:?}");
            std::fs::remove_dir_all(&song).unwrap();
        }
    });
}

#[test]
fn an_installed_plugin_is_used_only_where_the_saved_one_is_not() {
    let ladspa = |path: &str, index| PluginSource::Ladspa {
        path: path.into(),
        index,
    };
    let mut app = SlimphonicApp::for_test();
    // The scan knows the probe at one other path only (so its real file's copy is shadowed),
    // another plugin elsewhere, and three LADSPA files.
    let (mut copy, mut other) = (probe_info(), probe_info());
    copy.path = "/a/test_probe.clap".into();
    (other.path, other.plugin_id) = ("/a/other.clap".into(), "another".into());
    app.available_plugins = [copy, other]
        .map(|info| AnyPluginInfo::from_arc(Arc::new(info)))
        .into();
    for path in ["/a/one.so", "/a/two.so", "/b/two.so"] {
        app.available_plugins
            .push(AnyPluginInfo::from_arc(Arc::new(LadspaPluginInfo {
                path: path.into(),
                index: 0,
                unique_id: 0,
                label: String::new(),
                name: String::new(),
                maker: String::new(),
                audio_in_count: 2,
                audio_out_count: 2,
                control_count: 0,
            })));
    }
    let copy = app.available_plugins[0].source();
    let (real, id) = (probe().source(), copy.plugin_id().unwrap());
    let clap = |path: &str, id| PluginSource::clap(Path::new(path), id);
    let not_it = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let vst3 = PluginSource::Vst3 {
        so_path: "/gone/a.so".into(),
        class_id: [0; 16],
    };
    let same = |s: PluginSource| (s.clone(), s);
    let real_file = real.path().to_path_buf();
    let holds_no_such = PluginSource::clap(&real_file, "another");
    for (saved, used) in [
        same(real.clone()),
        (holds_no_such, app.available_plugins[1].source()),
        (clap("/gone/a.clap", id), copy.clone()),
        (clap(not_it, id), copy.clone()),
        same(clap("/gone/a.clap", "no.one")),
        same(vst3),
        (ladspa("/gone/one.so", 0), ladspa("/a/one.so", 0)),
        same(ladspa("/gone/two.so", 0)),
        same(ladspa("/gone/one.so", 1)),
    ] {
        assert_eq!(app.installed_source(saved.clone()), used, "{saved:?}");
    }
    app.save.safe_mode = true;
    let unasked = clap(not_it, id);
    assert_eq!(app.installed_source(unasked.clone()), unasked, "safe mode");
    app.save.safe_mode = false;
    #[cfg(target_os = "linux")] // Only Linux has the sandbox.
    {
        app.web_catalog.prefs = crate::plugin_sandbox::tests::prefs_with_sandbox_on(&unasked);
        assert_eq!(app.installed_source(unasked.clone()), unasked, "sandboxed");
    }
    app.web_catalog.quarantined = vec![real_file];
    assert_eq!(app.installed_source(real), copy, "quarantined");
}
