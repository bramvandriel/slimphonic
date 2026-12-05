//! A saved automation target or controller link names its parameter by identity (slot id,
//! plugin id, the parameter's stable id), so reordering never moves it and a changed plugin
//! loses it instead of re-pointing it.

use super::*;
use crate::app_project_io::missing_plugin_tests::track_json;
use crate::project::{self, pieces};
use test_tmp::TestDir;

use crate::midi_links::ControllerLink;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::EffectChainId;

fn clap(plugin_dir: &str, file: &str) -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap(plugin_dir, file);
    let info = clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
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
    let mut app = SlimphonicApp::for_test();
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

    /// What the targets dialog does: adds the targets, which the app names and resolves.
    fn aim_lane_at(&mut self, targets: Vec<ParameterId>) {
        for target in targets {
            assert!(self.app.add_automation_target(self.auto, target));
        }
    }

    /// The stable id of each parameter the lane drives now.
    fn driven(&self) -> Vec<Option<u32>> {
        driven(&self.app, self.auto)
    }

    fn save(&mut self, scratch: &TestDir) {
        self.app
            .save_project_as(scratch.path().to_path_buf(), None)
            .expect("save");
    }
}

fn driven(app: &SlimphonicApp, auto: usize) -> Vec<Option<u32>> {
    app.tracks[auto]
        .live_targets()
        .filter_map(|t| parameters::control_of(&app.tracks, None, t))
        .map(|c| c.stable_id)
        .collect()
}

/// The lane's targets that drive nothing: waiting for their plugin, drawn as lost.
fn waiting(app: &SlimphonicApp, auto: usize) -> usize {
    app.tracks[auto]
        .automation_targets
        .iter()
        .filter(|t| t.id.is_none())
        .count()
}

/// The reasons the lane's targets are not in effect, as the Tracks pane reads them.
fn whys(app: &SlimphonicApp, auto: usize) -> Vec<String> {
    let lane = app.tracks[auto].id;
    let whys = app.routing_view().target_whys();
    let mut mine: Vec<_> = whys.into_iter().filter(|w| w.0 == lane).collect();
    mine.sort_by_key(|w| w.1);
    mine.into_iter().map(|w| w.2).collect()
}

fn lane_of(app: &SlimphonicApp) -> usize {
    app.tracks
        .iter()
        .position(|t| t.kind == TrackKind::Automation)
        .unwrap()
}

fn reopen(scratch: &TestDir) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.open_project(scratch.path().to_path_buf())
        .expect("open");
    app
}

fn status(app: &SlimphonicApp) -> String {
    app.status.text().unwrap_or_default().to_string()
}

fn link(app: &SlimphonicApp, target: ParameterId) -> ControllerLink {
    app.link_on("pad", target, 7)
}

#[test]
fn reordering_effects_keeps_a_lane_on_its_parameter_also_after_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL)]);
        let before: Vec<_> = r.app.tracks[r.auto].live_targets().collect();

        // The chain pane's drag edits the chain directly: the Gate moves to the front.
        r.app.tracks[r.bus].track.effects.edit(|slots| {
            let gate = slots.remove(1);
            slots.insert(0, gate);
        });
        // Owners are slot ids, so nothing needs finding again after a reorder.
        assert!(r.app.tracks[r.auto].live_targets().eq(before.clone()));
        assert_eq!(r.driven(), [Some(want)]);
        // The value written through the target reaches that very control.
        let control = parameters::control_of(&r.app.tracks, None, before[0]).unwrap();
        control.value.set(control.max());
        assert_eq!(
            r.slots()[0].controls[GATE_CONTROL].value.get(),
            control.max()
        );

        let scratch = TestDir::new("a3_reorder");
        r.save(&scratch);
        let reopened = reopen(&scratch);
        let auto = lane_of(&reopened);
        assert_eq!(driven(&reopened, auto), [Some(want)]);
        let bus = reopened
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Bus)
            .unwrap();
        let target = reopened.tracks[auto].live_targets().next().unwrap();
        let control = parameters::control_of(&reopened.tracks, None, target).unwrap();
        assert!(Arc::ptr_eq(
            &control.value,
            &bus.track.effects.snapshot()[0].controls[GATE_CONTROL].value
        ));
    });
}

#[test]
fn replacing_the_instrument_leaves_the_target_waiting_and_the_same_plugin_resolves_it_again() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(id), 0);
        let want = parameters::control_of(&r.app.tracks, None, target)
            .unwrap()
            .stable_id;
        r.aim_lane_at(vec![target]);

        // The same plugin loaded again keeps it.
        let first = InstrumentKind::Sampler.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &first, "Sampler");
        assert_eq!(r.driven(), [want]);

        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        assert_eq!(waiting(&r.app, r.auto), 1, "kept, by identity");
        assert!(
            r.driven().is_empty(),
            "and driving nothing of the new synth"
        );

        r.app
            .change_instrument_to_plugin(r.sampler, &first, "Sampler");
        assert_eq!(waiting(&r.app, r.auto), 0);
        assert_eq!(r.driven(), [want]);
    });
}

#[test]
fn a_saved_instrument_target_whose_plugin_changed_waits_and_never_drives_the_new_one() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.aim_lane_at(vec![ParameterId::PluginParam(
            ParameterOwner::Instrument(id),
            0,
        )]);
        let scratch = TestDir::new("a3_instrument");
        r.save(&scratch);
        let (sampler, synth) = (r.sampler, r.synth);
        // The file now says the Sampler's track holds the Triadic Synth.
        let mut source = serde_json::Value::Null;
        project::edit_track(
            scratch.path(),
            synth,
            pieces::sound_file,
            |j: &mut serde_json::Value| {
                source = j["instrument"]["plugin"]["source"].clone();
            },
        );
        project::edit_track(
            scratch.path(),
            sampler,
            pieces::sound_file,
            |j: &mut serde_json::Value| {
                let plugin = &mut j["instrument"]["plugin"];
                plugin["source"] = source;
                plugin["state_path"] = serde_json::Value::Null;
                plugin["params"] = serde_json::json!([]);
            },
        );
        let mut app = reopen(&scratch);
        let auto = lane_of(&app);
        assert_eq!(waiting(&app, auto), 1, "kept, driving nothing");
        // And it is written back as it was, still naming the Sampler.
        let again = TestDir::new("a3_instrument_again");
        app.save_project_as(again.path().to_path_buf(), None)
            .unwrap();
        let targets = |dir: &TestDir| {
            track_json(dir.path(), auto, pieces::lane_file)["automation_targets"].clone()
        };
        assert_eq!(targets(&again), targets(&scratch));
    });
}

#[test]
fn removing_an_effect_keeps_its_targets_as_removed() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        let target = r.gate_target(GATE_CONTROL);
        r.aim_lane_at(vec![target]);
        r.app.add_link(link(&r.app, target));
        let gate = r.slots()[1].id;

        r.app.remove_effect(r.chain(), gate);
        assert_eq!(waiting(&r.app, r.auto), 1, "the target stays");
        assert_eq!(whys(&r.app, r.auto), ["removed"]);
        assert!(r.app.links.is_empty(), "a controller link is still cut");
        assert_eq!(status(&r.app), "", "the user's own removal gets no notice");

        r.app.undo();
        assert_eq!(r.driven(), [Some(want)]);
        assert!(r.app.tracks[r.auto].live_targets().eq([target]));
        assert!(r.app.links[0].active);
        r.app.redo();
        assert_eq!(whys(&r.app, r.auto), ["removed"]);
    });
}

#[test]
fn a_waiting_target_survives_edits_of_the_others_can_be_removed_and_a_save_and_a_reopen() {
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
        assert_eq!(waiting(&r.app, r.auto), 1);
        assert!(status(&r.app).contains("wait for it"), "{}", status(&r.app));

        // The user adds another target to the lane and removes it again.
        let volume = ParameterId::PluginParam(
            ParameterOwner::TrackStrip(r.app.tracks[r.sampler].id),
            parameters::strip::VOLUME,
        );
        let lane = r.app.tracks[r.auto].id;
        use crate::ui::automation_targets_ui::AutomationTargetsAction as A;
        r.app.apply_automation_targets_edit(lane, A::Add(volume));
        assert_eq!(r.app.tracks[r.auto].automation_targets.len(), 2);
        assert_eq!(waiting(&r.app, r.auto), 1, "the waiting one is still there");
        r.app.apply_automation_targets_edit(lane, A::Remove(1));
        assert_eq!(waiting(&r.app, r.auto), 1);

        // The plugin comes back (here by undoing the three steps): the target drives again.
        for _ in 0..3 {
            r.app.undo();
        }
        assert_eq!(r.driven(), [want]);
        for _ in 0..3 {
            r.app.redo();
        }
        let scratch = TestDir::new("a3_waiting");
        r.save(&scratch);
        let reopened = reopen(&scratch);
        assert_eq!(waiting(&reopened, lane_of(&reopened)), 1);
    });
}

/// The cached index as a differently ordered build of the plugin would have left it: another
/// control of the same plugin. (The bundled plugins list their parameters in one order, so
/// the reorder itself is stood in for; what is under test is that a new instance re-finds.)
fn park_on_another_control(r: &mut Rig, other: ParameterId) {
    for t in &mut r.app.tracks[r.auto].automation_targets {
        t.id = Some(other);
    }
}

#[test]
fn reloading_an_effect_finds_the_lane_by_identity_not_by_the_old_index() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL)]);
        let other = r.gate_target(GATE_CONTROL + 1);
        park_on_another_control(&mut r, other);
        let gate = r.slots()[1].id;

        r.app.reload_effect(r.chain(), gate);
        assert_eq!(r.driven(), [Some(want)]);
        let target = r.app.tracks[r.auto].live_targets().next().unwrap();
        let control = parameters::control_of(&r.app.tracks, None, target).unwrap();
        control.value.set(control.max());
        assert_eq!(
            r.slots()[1].controls[GATE_CONTROL].value.get(),
            control.max(),
            "the value arrives at the new instance's control"
        );
    });
}

#[test]
fn reloading_an_instrument_finds_the_lane_by_identity_not_by_the_old_index() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        let target = ParameterId::PluginParam(ParameterOwner::Instrument(id), 0);
        let want = parameters::control_of(&r.app.tracks, None, target)
            .unwrap()
            .stable_id;
        r.aim_lane_at(vec![target]);
        park_on_another_control(
            &mut r,
            ParameterId::PluginParam(ParameterOwner::Instrument(id), 1),
        );

        r.app.reload_instrument(id);
        assert_eq!(r.driven(), [want]);
    });
}

#[test]
fn a_waiting_target_is_removed_by_its_place_and_undo_brings_it_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.aim_lane_at(vec![ParameterId::PluginParam(
            ParameterOwner::Instrument(id),
            0,
        )]);
        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        assert_eq!(waiting(&r.app, r.auto), 1);

        let lane = r.app.tracks[r.auto].id;
        use crate::ui::automation_targets_ui::AutomationTargetsAction as A;
        r.app.apply_automation_targets_edit(lane, A::Remove(0));
        assert!(r.app.tracks[r.auto].automation_targets.is_empty());
        r.app.undo();
        assert_eq!(waiting(&r.app, r.auto), 1);
    });
}

#[test]
fn a_saved_target_whose_parameter_id_is_gone_waits_and_the_rest_stay() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let keep = r.gate_stable_id(3);
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL), r.gate_target(3)]);
        let scratch = TestDir::new("a3_gone");
        r.save(&scratch);
        let auto = r.auto;
        project::edit_track(
            scratch.path(),
            auto,
            pieces::lane_file,
            |j: &mut serde_json::Value| {
                j["automation_targets"][0]["target"]["parameter"] = 987_654.into();
            },
        );
        let app = reopen(&scratch);
        let auto = lane_of(&app);
        assert_eq!(driven(&app, auto), [Some(keep)]);
        assert_eq!(waiting(&app, auto), 1);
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
        assert_eq!(r.app.tracks[lane_of(&r.app)].automation_targets.len(), 2);

        let scratch = TestDir::new("a3_strip");
        r.save(&scratch);
        let saved = project::saved_lanes(scratch.path());
        let mut names: Vec<String> = saved
            .iter()
            .flat_map(|l| {
                serde_json::to_value(&l.automation_targets)
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .clone()
            })
            .map(|t| t["target"]["control"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["input_pan", "volume"]);

        let app = reopen(&scratch);
        let auto = lane_of(&app);
        let sampler = app.tracks.iter().find(|t| t.name == name).unwrap();
        let strip = |index| ParameterId::PluginParam(ParameterOwner::TrackStrip(sampler.id), index);
        assert!(app.tracks[auto].live_targets().eq([
            strip(parameters::strip::VOLUME),
            strip(parameters::strip::INPUT_PAN)
        ]));
    });
}

#[test]
fn a_controller_link_follows_its_parameter_and_waits_when_its_plugin_is_replaced() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let want = r.gate_stable_id(GATE_CONTROL);
        let target = r.gate_target(GATE_CONTROL);
        r.app.add_link(link(&r.app, target));
        r.app.tracks[r.bus]
            .track
            .effects
            .edit(|slots| slots.reverse());
        assert_eq!(r.app.links[0].target, target);
        let control = parameters::control_of(&r.app.tracks, None, target).unwrap();
        assert_eq!(control.stable_id, Some(want));

        // The file now says the Gate's slot holds the Delay (same slot id, other plugin).
        let scratch = TestDir::new("a3_link");
        r.save(&scratch);
        let bus = r.bus;
        project::edit_track(
            scratch.path(),
            bus,
            pieces::sound_file,
            |j: &mut serde_json::Value| {
                let effects = &mut j["effects"];
                // Reversed above: the Gate is first, the Delay second.
                let delay = effects[1]["plugin"]["source"].clone();
                let plugin = &mut effects[0]["plugin"];
                plugin["source"] = delay;
                plugin["state_path"] = serde_json::Value::Null;
                plugin["params"] = serde_json::json!([]);
            },
        );
        let app = reopen(&scratch);
        assert_eq!(app.links.len(), 1, "kept by identity");
        assert!(!app.links[0].active);
    });
}

#[test]
fn a_link_lost_in_the_session_is_kept_inactive_and_saved_like_one_lost_at_load() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.app.add_link(link(
            &r.app,
            ParameterId::PluginParam(ParameterOwner::Instrument(id), 0),
        ));
        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        assert_eq!(r.app.links.len(), 1);
        assert!(!r.app.links[0].active);

        r.app.undo();
        assert!(r.app.links[0].active, "undo revives it");
        r.app.redo();
        let scratch = TestDir::new("a3_link_session");
        r.save(&scratch);
        let saved = pieces::read_pieces(scratch.path(), &mut Default::default()).unwrap();
        assert_eq!(saved.machine.links.len(), 1);
        let app = reopen(&scratch);
        assert_eq!(app.links.len(), 1);
        assert!(!app.links[0].active);
    });
}

#[test]
fn an_inactive_link_is_named_by_its_saved_name_not_by_a_stale_index() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.app.add_link(link(
            &r.app,
            ParameterId::PluginParam(ParameterOwner::Instrument(id), 0),
        ));
        let name = r.app.links[0].saved.name.clone();
        let sampler_param = name.rsplit(" — ").next().unwrap().to_string();
        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        assert!(!r.app.links[0].active);
        let synth_param = parameters::list_parameters(&r.app.tracks, None)
            .into_iter()
            .find(|p| p.id == r.app.links[0].target)
            .map(|p| p.display_name)
            .expect("the stale index points at a parameter of the new plugin");
        assert!(!synth_param.ends_with(&sampler_param));

        let row = &r.app.links_view().rows[0];
        assert!(!row.active);
        assert!(row.target.starts_with(&sampler_param), "{}", row.target);
    });
}

#[test]
fn another_plugins_clear_does_not_drop_a_link_waiting_for_a_plugin() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        let owner = ParameterOwner::Instrument(id);
        r.app
            .add_link(link(&r.app, ParameterId::PluginParam(owner, 3)));
        let other = InstrumentKind::TriadicSynth.bundled_source();
        r.app
            .change_instrument_to_plugin(r.sampler, &other, "Triadic");
        assert!(!r.app.links[0].active);

        // The new plugin at that owner clears its own parameter 3.
        r.app.drop_cleared_targets(&[(owner, 3)]);
        assert_eq!(r.app.links.len(), 1, "the link waits for the Sampler");
    });
}

#[test]
fn a_target_that_may_not_be_on_a_linked_lane_stays_unresolved() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let linked = r
            .app
            .add_automation_for(r.app.tracks[r.bus].id, true)
            .unwrap();
        let li = r.app.tracks.iter().position(|t| t.id == linked).unwrap();
        // A saved target of the Synth's instrument, on a lane linked to the Bus.
        let synth = r.app.tracks[r.synth].id;
        let on_synth = ParameterId::PluginParam(ParameterOwner::Instrument(synth), 0);
        let data = r.app.target_to_data(on_synth).unwrap();
        r.app.tracks[li]
            .automation_targets
            .push(crate::AutomationTarget {
                saved: crate::project::SavedTarget {
                    target: data,
                    name: "Synth".to_string(),
                },
                id: None,
            });
        r.app.resolve_targets();
        assert_eq!(
            waiting(&r.app, li),
            1,
            "the Synth is not the Bus's parameter"
        );
    });
}

#[test]
fn targets_resolve_on_events_never_per_frame() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let id = r.app.tracks[r.sampler].id;
        r.aim_lane_at(
            (0..4)
                .map(|i| ParameterId::PluginParam(ParameterOwner::Instrument(id), i))
                .collect(),
        );
        let gate = r.gate_target(GATE_CONTROL);
        r.app.add_link(link(&r.app, gate));
        // Parked on other parameters of the same plugins: a frame that found targets again
        // would put them back.
        let parked = ParameterId::PluginParam(ParameterOwner::Instrument(id), 9);
        for t in &mut r.app.tracks[r.auto].automation_targets {
            t.id = Some(parked);
        }
        let parked_link = r.gate_target(GATE_CONTROL + 1);
        r.app.links[0].target = parked_link;

        let ctx = crate::fonts::context();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                r.app.update_links();
                r.app.drain_touch_mailbox();
                r.app.poll_plugin_params();
                r.app.refresh_generated_automation();
                r.app.resolve_automation_tracks();
                r.app.draw_central_panel(ui);
            });
        }
        assert!(r.app.tracks[r.auto].live_targets().all(|t| t == parked));
        assert_eq!(r.app.links[0].target, parked_link);

        r.app.resolve_targets();
        assert!(!r.app.tracks[r.auto].live_targets().any(|t| t == parked));
        assert_eq!(r.app.links[0].target, gate);
    });
}

#[test]
fn the_file_has_no_position_based_fields_and_an_older_form_fails_to_load() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        r.aim_lane_at(vec![r.gate_target(GATE_CONTROL)]);
        r.app.add_link(link(&r.app, r.gate_target(GATE_CONTROL)));
        let scratch = TestDir::new("a3_shape");
        r.save(&scratch);
        let text = project::saved_text(scratch.path());
        assert!(
            !text.contains("param_index") && !text.contains("slot_index"),
            "{text}"
        );
        let auto = r.auto;
        let lane = track_json(scratch.path(), auto, pieces::lane_file);
        let target = &lane["automation_targets"][0]["target"];
        let machine: serde_json::Value =
            project::read_piece(&project::machine_path(scratch.path()));
        assert_eq!(target["owner_kind"], "TrackEffect");
        assert!(target["plugin"].as_str().unwrap().starts_with("clap:"));
        assert_eq!(target["parameter"], r.gate_stable_id(GATE_CONTROL));
        assert_eq!(machine["links"][0]["target"]["target"], *target);
        assert!(!machine["links"][0]["target"]["name"]
            .as_str()
            .unwrap()
            .is_empty());

        let old = serde_json::json!({
            "owner": {"owner_kind": "TrackEffect", "track_id": 1, "slot_index": 0},
            "param_index": 2
        });
        // The lane piece that holds the targets, rewritten with the old form in them.
        for lane in std::fs::read_dir(scratch.path().join("tracks"))
            .unwrap()
            .flatten()
        {
            let path = lane.path().join("lane.json");
            let mut piece: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if let Some(targets) = piece["piece"]["automation_targets"].as_array_mut() {
                if !targets.is_empty() {
                    targets[0] = old.clone();
                    std::fs::write(&path, piece.to_string()).unwrap();
                }
            }
        }
        let mut app = SlimphonicApp::for_test();
        // A lane piece in the old form is damaged: its track is left out, with a warning.
        app.open_project(scratch.path().to_path_buf()).unwrap();
        assert!(app.tracks.iter().all(|t| t.automation_targets.is_empty()));
        assert!(status(&app).contains("lane.json"), "{}", status(&app));
    });
}

/// The rig with its Gate target on the Automation lane and the Bus deleted.
fn rig_with_the_bus_deleted() -> (Rig, ParameterId, u32) {
    let mut r = rig();
    let want = r.gate_stable_id(GATE_CONTROL);
    let target = r.gate_target(GATE_CONTROL);
    r.aim_lane_at(vec![target]);
    r.app.add_link(link(&r.app, target));
    let bus = r.app.tracks[r.bus].id;
    r.app.delete_tracks(&[bus], false);
    r.auto = lane_of(&r.app);
    (r, target, want)
}

#[test]
fn deleting_a_track_keeps_the_targets_aimed_at_it_as_removed() {
    crate::settings::with_temp_config_home(|| {
        let (r, _, _) = rig_with_the_bus_deleted();
        assert_eq!(waiting(&r.app, r.auto), 1, "the target stays");
        assert_eq!(whys(&r.app, r.auto), ["removed"]);
        assert!(r.app.links.is_empty(), "a controller link is still cut");
        assert_eq!(status(&r.app), "", "the user's own delete gets no notice");
    });
}

#[test]
fn undo_of_the_delete_puts_the_target_back_in_effect() {
    crate::settings::with_temp_config_home(|| {
        let (mut r, _, want) = rig_with_the_bus_deleted();
        r.app.undo();
        let auto = lane_of(&r.app);
        assert_eq!(driven(&r.app, auto), [Some(want)]);
        assert!(whys(&r.app, auto).is_empty());
        assert!(r.app.links[0].active);
    });
}

#[test]
fn a_removed_target_automates_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (r, _, _) = rig_with_the_bus_deleted();
        assert!(r.app.tracks[r.auto].live_targets().next().is_none());
        assert!(driven(&r.app, r.auto).is_empty());
    });
}

#[test]
fn a_removed_target_can_be_deleted_by_hand() {
    crate::settings::with_temp_config_home(|| {
        let (mut r, _, _) = rig_with_the_bus_deleted();
        let lane = r.app.tracks[r.auto].id;
        r.app.apply_automation_targets_edit(
            lane,
            crate::ui::automation_targets_ui::AutomationTargetsAction::Remove(0),
        );
        assert!(r.app.tracks[r.auto].automation_targets.is_empty());
        r.app.undo();
        assert_eq!(whys(&r.app, r.auto), ["removed"]);
    });
}

#[test]
fn a_target_of_a_track_that_never_arrived_reads_waiting() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let ghost = ParameterOwner::TrackEffect(u64::MAX - 1, 7);
        r.app.tracks[r.auto]
            .automation_targets
            .push(crate::AutomationTarget {
                saved: crate::project::SavedTarget {
                    target: crate::project::AutomationTargetData::TrackEffect {
                        track_id: u64::MAX - 1,
                        slot_id: 7,
                        plugin: "clap:some.delay".to_string(),
                        parameter: 2,
                    },
                    name: "Ghost — Delay — Time".to_string(),
                },
                id: None,
            });
        assert_eq!(ghost.track_id(), Some(u64::MAX - 1));
        assert_eq!(whys(&r.app, r.auto), ["waiting"]);
        r.app.routing.borrow_mut().mark_removed(u64::MAX - 1);
        assert_eq!(whys(&r.app, r.auto), ["removed"], "a tombstone says so");
    });
}

#[test]
fn an_unresolved_target_survives_open_and_save_untouched() {
    crate::settings::with_temp_config_home(|| {
        let (mut r, _, _) = rig_with_the_bus_deleted();
        let (first, second) = (TestDir::new("b6b3_first"), TestDir::new("b6b3_second"));
        r.save(&first);
        let mut app = reopen(&first);
        let auto = lane_of(&app);
        assert_eq!(waiting(&app, auto), 1, "kept on open");
        app.save_project_as(second.path().to_path_buf(), None)
            .unwrap();
        let lane = |dir: &TestDir| {
            track_json(dir.path(), auto, pieces::lane_file)["automation_targets"].clone()
        };
        assert_eq!(lane(&first), lane(&second));
        assert_eq!(lane(&first).as_array().map(Vec::len), Some(1));
    });
}
