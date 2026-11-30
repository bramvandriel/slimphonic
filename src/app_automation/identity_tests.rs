//! A saved automation target or controller link names its parameter by identity (slot id,
//! plugin id, the parameter's stable id), so reordering never moves it and a changed plugin
//! loses it instead of re-pointing it.

use super::*;
use crate::app_project_io::missing_plugin_tests::{json, Scratch};
use crate::midi_links::{ControllerLink, LinkMode};
use crate::parameters::{ParameterId, ParameterOwner};
use crate::EffectChainId;

fn clap(plugin_dir: &str, file: &str) -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap(plugin_dir, file);
    let info = clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A Sampler track, a Triadic Synth track, a Bus holding a Delay and a Gate, and an
/// Automation track with no targets yet.
struct Rig {
    app: SlimphonicApp,
    sampler: usize,
    synth: usize,
    bus: usize,
    auto: usize,
}

fn rig() -> Rig {
    let mut app = new_app();
    let sampler = app.add_track(InstrumentKind::Sampler);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let bus = app.add_track(InstrumentKind::Bus);
    let chain = app.tracks[bus].track.clone();
    app.add_effect_to_chain(&chain.effects, &clap("slimphonic_delay", "delay.clap"));
    app.add_effect_to_chain(&chain.effects, &clap("slimphonic_gate", "gate.clap"));
    let auto = app.add_automation_track();
    app.undo.undo_stack.clear();
    Rig {
        app,
        sampler,
        synth,
        bus,
        auto,
    }
}

/// The Gate's control the tests aim at: its stable id is not its position by accident.
const GATE_CONTROL: usize = 2;

impl Rig {
    fn slots(&self) -> Vec<Arc<crate::effects::EffectSlot>> {
        self.app.tracks[self.bus].track.effects.snapshot()
    }

    fn chain(&self) -> EffectChainId {
        EffectChainId::Track(self.app.tracks[self.bus].id)
    }

    fn gate_target(&self, control: usize) -> ParameterId {
        let gate = &self.slots()[1];
        ParameterId::PluginParam(
            ParameterOwner::TrackEffect(self.app.tracks[self.bus].id, gate.id),
            control,
        )
    }

    fn gate_stable_id(&self, control: usize) -> u32 {
        self.slots()[1].controls[control]
            .stable_id
            .expect("a CLAP control has a stable id")
    }

    fn aim_lane_at(&mut self, targets: Vec<ParameterId>) {
        self.app.tracks[self.auto].automation_targets = targets;
        self.remember_names();
    }

    /// What the Tracks pane does every frame, so a plugin that goes can name its targets.
    fn remember_names(&mut self) {
        let params = parameters::list_parameters(&self.app.tracks, None);
        self.app.automation_target_names = self.app.automation_target_names_for(&params);
    }

    /// The stable id of each parameter the lane drives now.
    fn driven(&self) -> Vec<Option<u32>> {
        driven(&self.app, self.auto)
    }

    fn save(&mut self, scratch: &Scratch) {
        self.app
            .save_project_as(scratch.path().to_path_buf())
            .expect("save");
    }
}

fn driven(app: &SlimphonicApp, auto: usize) -> Vec<Option<u32>> {
    app.tracks[auto]
        .automation_targets
        .iter()
        .filter_map(|&t| parameters::control_of(&app.tracks, None, t))
        .map(|c| c.stable_id)
        .collect()
}

fn reopen(scratch: &Scratch) -> SlimphonicApp {
    let mut app = new_app();
    app.open_project(scratch.path().to_path_buf())
        .expect("open");
    app
}

/// Edits the saved `project.json` in place.
fn edit_json(scratch: &Scratch, edit: impl FnOnce(&mut serde_json::Value)) {
    let file = scratch.path().join("project.json");
    let mut value = json(scratch.path());
    edit(&mut value);
    std::fs::write(file, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn status(app: &SlimphonicApp) -> String {
    app.status.text().unwrap_or_default().to_string()
}

fn link(target: ParameterId) -> ControllerLink {
    ControllerLink {
        device: crate::midi::DeviceId::new("pad".to_string()),
        channel: 0,
        cc: 7,
        target,
        mode: LinkMode::Absolute,
        mode_overridden: false,
        redetect_after_ns: None,
        active: true,
    }
}

#[test]
fn reordering_effects_keeps_a_lane_on_its_parameter_also_after_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL)]);
        let before = r.app.tracks[r.auto].automation_targets.clone();

        // The chain pane's drag edits the chain directly: the Gate moves to the front.
        r.app.tracks[r.bus].track.effects.edit(|slots| {
            let gate = slots.remove(1);
            slots.insert(0, gate);
        });
        assert_eq!(r.app.tracks[r.auto].automation_targets, before);
        assert_eq!(r.driven(), [Some(want)]);
        // The value written through the target reaches that very control.
        let control = parameters::control_of(&r.app.tracks, None, before[0]).unwrap();
        control.value.set(control.max());
        assert_eq!(
            r.slots()[0].controls[GATE_CONTROL].value.get(),
            control.max()
        );

        let scratch = Scratch::new("a3_reorder");
        r.save(&scratch);
        let reopened = reopen(&scratch);
        let auto = reopened
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert_eq!(driven(&reopened, auto), [Some(want)]);
        let bus = reopened
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Bus)
            .unwrap();
        let target = reopened.tracks[auto].automation_targets[0];
        let control = parameters::control_of(&reopened.tracks, None, target).unwrap();
        assert!(Arc::ptr_eq(
            &control.value,
            &bus.track.effects.snapshot()[0].controls[GATE_CONTROL].value
        ));
    });
}

#[test]
fn replacing_the_instrument_loses_the_target_and_the_same_plugin_keeps_it() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(id), 0);
        let want = parameters::control_of(&r.app.tracks, None, target)
            .unwrap()
            .stable_id;
        r.aim_lane_at(vec![target]);

        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        r.app.resolve_lost_targets();
        assert!(r.app.tracks[r.auto].automation_targets.is_empty());
        assert_eq!(
            r.app.tracks[r.auto].lost_targets.len(),
            1,
            "kept, by identity"
        );
        assert!(
            r.driven().is_empty(),
            "and driving nothing of the new synth"
        );

        // The same plugin again: the lost target resolves to its parameter once more.
        let first = InstrumentKind::Sampler.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &first, "Sampler");
        r.app.resolve_lost_targets();
        assert!(r.app.tracks[r.auto].lost_targets.is_empty());
        assert_eq!(r.driven(), [want]);
    });
}

#[test]
fn a_saved_instrument_target_whose_plugin_changed_is_lost_and_never_drives_the_new_one() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.aim_lane_at(vec![ParameterId::PluginParam(
            ParameterOwner::Instrument(id),
            0,
        )]);
        let scratch = Scratch::new("a3_instrument");
        r.save(&scratch);
        let (sampler, synth) = (r.sampler, r.synth);
        // The file now says the Sampler's track holds the Triadic Synth.
        edit_json(&scratch, |j| {
            let source = j["tracks"][synth]["instrument"]["plugin"]["source"].clone();
            let plugin = &mut j["tracks"][sampler]["instrument"]["plugin"];
            plugin["source"] = source;
            plugin["state_path"] = serde_json::Value::Null;
            plugin["params"] = serde_json::json!([]);
        });
        let app = reopen(&scratch);
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert!(
            app.tracks[auto].automation_targets.is_empty(),
            "the target now points at {:?}",
            app.tracks[auto].automation_targets
        );
        assert_eq!(app.tracks[auto].lost_targets.len(), 1);
        assert_eq!(status(&app).matches("no longer resolves").count(), 1);
    });
}

#[test]
fn removing_an_effect_loses_its_targets_and_undo_brings_them_back_driving() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        let target = r.gate_target(GATE_CONTROL);
        r.aim_lane_at(vec![target]);
        let gate = r.slots()[1].id;

        r.app.remove_effect(r.chain(), gate);
        assert!(r.app.tracks[r.auto].automation_targets.is_empty());
        assert_eq!(r.app.tracks[r.auto].lost_targets.len(), 1);
        assert!(r.driven().is_empty());

        r.app.undo();
        assert_eq!(r.app.tracks[r.auto].automation_targets, [target]);
        assert!(r.app.tracks[r.auto].lost_targets.is_empty());
        assert_eq!(r.driven(), [Some(want)]);
    });
}

#[test]
fn a_saved_target_whose_parameter_id_is_gone_is_lost_with_one_warning_and_the_rest_stay() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let keep = r.gate_stable_id(3);
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL), r.gate_target(3)]);
        let scratch = Scratch::new("a3_gone");
        r.save(&scratch);
        let auto = r.auto;
        edit_json(&scratch, |j| {
            j["tracks"][auto]["automation_targets"][0]["parameter"] = 987_654.into();
        });
        let app = reopen(&scratch);
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert_eq!(driven(&app, auto), [Some(keep)]);
        assert_eq!(app.tracks[auto].lost_targets.len(), 1);
        assert_eq!(status(&app).matches("no longer resolves").count(), 1);
    });
}

#[test]
fn strip_controls_are_saved_by_name_and_survive_a_track_reorder() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        let strip = |index| ParameterId::PluginParam(ParameterOwner::TrackStrip(id), index);
        r.aim_lane_at(vec![
            strip(parameters::strip::VOLUME),
            strip(parameters::strip::INPUT_PAN),
        ]);
        let name = r.app.tracks[r.sampler].name.clone();
        let order: Vec<u64> = r.app.tracks.iter().rev().map(|t| t.id).collect();
        r.app.reorder_tracks(&order);
        let auto = r
            .app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert_eq!(r.app.tracks[auto].automation_targets.len(), 2);

        let scratch = Scratch::new("a3_strip");
        r.save(&scratch);
        let saved = json(scratch.path());
        let mut names: Vec<String> = saved["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|t| t["automation_targets"].as_array().unwrap().clone())
            .map(|t| t["control"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["input_pan", "volume"]);

        let app = reopen(&scratch);
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        let sampler = app.tracks.iter().find(|t| t.name == name).unwrap();
        assert_eq!(
            app.tracks[auto].automation_targets,
            [
                ParameterId::PluginParam(
                    ParameterOwner::TrackStrip(sampler.id),
                    parameters::strip::VOLUME
                ),
                ParameterId::PluginParam(
                    ParameterOwner::TrackStrip(sampler.id),
                    parameters::strip::INPUT_PAN
                ),
            ]
        );
        assert!(app.tracks[auto].lost_targets.is_empty());
    });
}

#[test]
fn a_controller_link_follows_its_parameter_through_a_reorder_and_is_lost_on_a_plugin_replace() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        let target = r.gate_target(GATE_CONTROL);
        r.app.links.push(link(target));
        r.app.tracks[r.bus]
            .track
            .effects
            .edit(|slots| slots.reverse());
        assert_eq!(r.app.links[0].target, target);
        let control = parameters::control_of(&r.app.tracks, None, target).unwrap();
        assert_eq!(control.stable_id, Some(want));

        // The file now says the Gate's slot holds the Delay (same slot id, other plugin).
        let scratch = Scratch::new("a3_link");
        r.save(&scratch);
        let bus = r.bus;
        edit_json(&scratch, |j| {
            let effects = &mut j["tracks"][bus]["effects"];
            // Reversed above: the Gate is first, the Delay second.
            let delay = effects[1]["plugin"]["source"].clone();
            let plugin = &mut effects[0]["plugin"];
            plugin["source"] = delay;
            plugin["state_path"] = serde_json::Value::Null;
            plugin["params"] = serde_json::json!([]);
        });
        let app = reopen(&scratch);
        assert!(app.links.is_empty());
        assert_eq!(app.lost_links.len(), 1, "kept by identity");
        assert_eq!(status(&app).matches("no longer resolves").count(), 1);
    });
}

#[test]
fn the_file_has_no_position_based_fields_and_an_old_position_target_is_dropped_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL)]);
        r.app.links.push(link(r.gate_target(GATE_CONTROL)));
        let scratch = Scratch::new("a3_shape");
        r.save(&scratch);
        let saved = json(scratch.path());
        let text = saved.to_string();
        assert!(
            !text.contains("param_index") && !text.contains("slot_index"),
            "{text}"
        );
        let auto = r.auto;
        let target = &saved["tracks"][auto]["automation_targets"][0];
        assert_eq!(target["owner_kind"], "TrackEffect");
        assert!(target["plugin"].as_str().unwrap().starts_with("clap:"));
        assert_eq!(target["parameter"], r.gate_stable_id(GATE_CONTROL));
        assert_eq!(saved["links"][0]["target"], *target);

        let old = serde_json::json!({
            "owner": {"owner_kind": "TrackEffect", "track_id": 1, "slot_index": 0},
            "param_index": 2
        });
        edit_json(&scratch, |j| {
            j["tracks"][auto]["automation_targets"][0] = old.clone();
            j["links"][0]["target"] = old.clone();
        });
        let app = reopen(&scratch);
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert!(app.tracks[auto].automation_targets.is_empty());
        assert!(app.tracks[auto].lost_targets.is_empty());
        assert!(app.links.is_empty() && app.lost_links.is_empty());
        assert_eq!(status(&app).matches("does not read").count(), 2);
    });
}
