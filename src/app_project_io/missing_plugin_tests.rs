//! A project opened where its plugins are not installed: the slots stay,
//! save back unchanged, stay silent (instrument) or pass audio through
//! (effect), and keep the automation and controller links aimed at them.
//! The plugins are made missing by pointing a saved project at an id or a
//! path that does not exist.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::clap_host::test_probe_tests::probe_info;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::{AnyPluginInfo, InstrumentKind, InstrumentSlot, SlimphonicApp};

/// A scratch folder that removes itself, also when an assert fails.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_missing_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A project with a Sampler instrument track and, on a Bus, two probe
/// effects, an Automation track aimed at the Sampler's first parameter and
/// at the first probe's, and a controller link on the probe's. Returns the
/// app and the ids (Sampler track, Bus track).
fn project_with_plugins() -> (SlimphonicApp, u64, u64) {
    let mut app = new_app();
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
    fn walk(value: &mut serde_json::Value, id: &str, path: Option<&str>) {
        match value {
            serde_json::Value::Object(map) => {
                if map.contains_key("plugin_id") {
                    map.insert("plugin_id".into(), id.into());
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
    let file = dir.join("project.json");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    walk(&mut json, id, path);
    std::fs::write(&file, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
}

/// The saved states under `<dir>/plugins`, by file name with the slot id
/// taken out (`track_*`, `effect_*`), in a stable order.
pub(crate) fn state_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir.join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let kind = name.split('_').next().unwrap_or_default().to_string();
            (kind, std::fs::read(e.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

pub(crate) fn json(dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join("project.json")).unwrap()).unwrap()
}

/// Saves `project_with_plugins` to `first`, makes its plugins unknown there
/// (`path` as `point_plugins_at`), opens it and saves it to `second`.
fn save_unknown_and_resave(first: &Path, second: &Path, path: Option<&str>) -> SlimphonicApp {
    let (mut app, _, _) = project_with_plugins();
    app.save_project_as(first.to_path_buf()).expect("save");
    point_plugins_at(first, "unknown.plugin.id", path);
    let mut reopened = new_app();
    reopened.open_project(first.to_path_buf()).expect("open");
    reopened
        .save_project_as(second.to_path_buf())
        .expect("save again");
    reopened
}

#[test]
fn a_project_with_an_unknown_clap_id_loads_with_the_slot_kept_and_saves_the_same_state_back() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("kept_a"), Scratch::new("kept_b"));
        let (mut original, _, _) = project_with_plugins();
        original
            .save_project_as(first.path().to_path_buf())
            .expect("save");
        let before = state_files(first.path());
        assert_eq!(
            before.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            ["effect", "effect", "track"],
            "the plugins keep a state"
        );
        let params_before = json(first.path());
        point_plugins_at(first.path(), "unknown.plugin.id", None);

        let mut reopened = new_app();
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
        let params = |j: &serde_json::Value| -> Vec<serde_json::Value> {
            let mut out = Vec::new();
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
            walk(j, &mut out);
            out
        };
        assert_eq!(params(&json(second.path())), params(&params_before));
        assert!(!params(&params_before).is_empty());
        assert_eq!(
            json(second.path())["tracks"][1]["effects"][0]["plugin"]["source"]["plugin_id"],
            "unknown.plugin.id"
        );
    });
}

#[test]
fn a_plugin_whose_file_is_gone_is_reported_as_not_found() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("gone_a"), Scratch::new("gone_b"));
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
        let (first, second) = (Scratch::new("sample_a"), Scratch::new("sample_b"));
        let mut app = new_app();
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
        let saved = json(first.path())["tracks"][0]["instrument"]["sample_path"].clone();
        assert!(saved.is_string(), "the Sampler saved a sample: {saved}");
        point_plugins_at(first.path(), "unknown.plugin.id", None);

        let mut reopened = new_app();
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
        let again = json(second.path())["tracks"][0]["instrument"]["sample_path"].clone();
        assert_eq!(again, saved);
        assert!(second.path().join(again.as_str().unwrap()).is_file());
    });
}

#[test]
fn a_missing_instrument_is_silent() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("silent_a"), Scratch::new("silent_b"));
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
            Scratch::new("undo_a"),
            Scratch::new("undo_b"),
            Scratch::new("undo_c"),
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
            json(third.path())["tracks"][2]["automation_targets"],
            json(first.path())["tracks"][2]["automation_targets"]
        );
        assert_eq!(json(third.path())["links"], json(first.path())["links"]);
    });
}

#[test]
fn automation_and_links_on_a_missing_plugin_survive_load_and_write_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("auto_a"), Scratch::new("auto_b"));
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
            let j = json(dir);
            (
                j["tracks"][2]["automation_targets"].clone(),
                j["links"].clone(),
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
fn one_load_warning_per_missing_plugin() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("warn_a"), Scratch::new("warn_b"));
        let reopened = save_unknown_and_resave(first.path(), second.path(), None);
        // The status line of the load was replaced by the save's; load again.
        let mut again = new_app();
        again
            .open_project(first.path().to_path_buf())
            .expect("open");
        let message = again.status.text().unwrap_or_default().to_string();
        // The instrument and the two effects.
        assert_eq!(message.matches("is missing").count(), 3, "{message}");
        drop(reopened);
    });
}

#[test]
fn a_project_with_the_removed_recorder_opens_with_a_missing_plugin_warning() {
    crate::settings::with_temp_config_home(|| {
        let dir = Scratch::new("recorder");
        let (mut app, _, _) = project_with_plugins();
        app.save_project_as(dir.path().to_path_buf()).expect("save");
        point_plugins_at(
            dir.path(),
            "com.slimphonic.recorder",
            Some("/nonexistent/removed/recorder.clap"),
        );
        let mut reopened = new_app();
        reopened
            .open_project(dir.path().to_path_buf())
            .expect("open");
        let message = reopened.status.text().unwrap_or_default().to_string();
        assert_eq!(message.matches("is missing").count(), 3, "{message}");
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
            state: None,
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
