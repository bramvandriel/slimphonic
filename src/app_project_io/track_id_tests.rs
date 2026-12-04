use super::*;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::track_hierarchy::check_invariants;
use crate::{InstrumentKind, RouteEdge, RouteTarget};
use eframe::egui;

fn temp_project_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_track_ids_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Bus "Drums" with a Linked Automation Track on its volume, Bus "Verb"
/// routed into Drums, then Verb moved to the top: positions and ids
/// now differ.
fn app_with_hierarchy() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let drums = app.add_track(InstrumentKind::Bus);
    app.tracks[drums].name = "Drums".to_string();
    let drums_id = app.tracks[drums].id;
    let auto = app.add_automation_track();
    app.tracks[auto].name = "Drums volume".to_string();
    app.tracks[auto].parent_id = Some(drums_id);
    app.tracks[auto].linked_to = Some(drums_id);
    app.aim_lane(
        auto,
        vec![ParameterId::PluginParam(
            ParameterOwner::TrackStrip(drums_id),
            0,
        )],
    );
    let verb = app.add_track(InstrumentKind::Bus);
    app.tracks[verb].name = "Verb".to_string();
    app.tracks[verb].route_targets = vec![RouteEdge {
        target: RouteTarget::Track(drums_id),
        gain: 70.0,
    }];
    let verb_id = app.tracks[verb].id;
    let order = vec![verb_id, drums_id, app.tracks[auto].id];
    app.reorder_tracks(&order);
    assert_eq!(check_invariants(&app.tracks), Ok(()));
    app
}

fn by_name<'a>(app: &'a SlimphonicApp, name: &str) -> &'a crate::Track {
    app.tracks.iter().find(|t| t.name == name).expect(name)
}

fn assert_same_structure(app: &SlimphonicApp) {
    let names: Vec<&str> = app.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["Verb", "Drums", "Drums volume"]);
    let drums = by_name(app, "Drums").id;
    let auto = by_name(app, "Drums volume");
    assert_eq!(auto.parent_id, Some(drums));
    assert_eq!(auto.linked_to, Some(drums));
    assert_eq!(
        auto.automation_targets,
        vec![ParameterId::PluginParam(
            ParameterOwner::TrackStrip(drums),
            0
        )]
    );
    assert_eq!(
        by_name(app, "Verb").route_targets,
        vec![RouteEdge {
            target: RouteTarget::Track(drums),
            gain: 70.0
        }]
    );
    assert_eq!(check_invariants(&app.tracks), Ok(()));
}

#[test]
fn ids_hierarchy_and_routes_round_trip_by_id_after_a_reorder() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let saved_ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        let dir = temp_project_dir("round_trip");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");

        let file = project::read(&dir).expect("read back");
        let file_ids: Vec<u64> = file.tracks.iter().map(|t| t.id).collect();
        assert_eq!(file_ids, saved_ids, "the song stores each track's id");

        // A fresh session keeps the saved ids.
        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.open_project(dir.clone()).expect("open");
        assert_same_structure(&fresh);
        let fresh_ids: Vec<u64> = fresh.tracks.iter().map(|t| t.id).collect();
        assert_eq!(fresh_ids, saved_ids);
        let next = fresh.add_track_with_name("new".to_string());
        assert!(
            !saved_ids.contains(&fresh.tracks[next].id),
            "a new track never takes a loaded id"
        );

        // Reopened in the session that made it: no track is renumbered.
        app.open_project(dir.clone()).expect("reopen");
        assert_same_structure(&app);
        let reopened_ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        assert_eq!(reopened_ids, saved_ids);

        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_target_that_resolves_to_nothing_round_trips_with_its_name_and_identity() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let auto = app.add_automation_track();
        let lost = crate::AutomationTarget {
            saved: crate::project::SavedTarget {
                target: crate::project::AutomationTargetData::MasterEffect {
                    slot_id: 5,
                    plugin: "clap:some.delay".to_string(),
                    parameter: 2,
                },
                name: "Bus — Delay — Time".to_string(),
            },
            id: None,
        };
        app.tracks[auto].automation_targets = vec![lost.clone()];
        let dir = temp_project_dir("lost_targets");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.open_project(dir.clone()).expect("open");
        let reloaded = fresh
            .tracks
            .iter()
            .find(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        assert_eq!(reloaded.automation_targets, vec![lost]);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A Group is saved by its kind name and opens again holding the same
/// tracks, with their routes into it.
#[test]
fn a_group_and_its_members_round_trip() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let verb = by_name(&app, "Verb").id;
        let drums = by_name(&app, "Drums").id;
        let group = app.group_tracks(&[verb, drums]).expect("grouped");
        let dir = temp_project_dir("group");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let file = project::read(&dir).expect("read back");
        assert_eq!(file.tracks[0].kind, "group");

        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.open_project(dir.clone()).expect("open");
        let names: Vec<&str> = fresh.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["Group", "Verb", "Drums", "Drums volume"]);
        assert_eq!(fresh.tracks[0].kind, crate::TrackKind::Group);
        assert_eq!(by_name(&fresh, "Verb").parent_id, Some(group));
        assert_eq!(by_name(&fresh, "Drums").parent_id, Some(group));
        assert_eq!(
            by_name(&fresh, "Drums").route_targets,
            vec![RouteEdge {
                target: RouteTarget::Track(group),
                gain: 100.0
            }]
        );
        assert_eq!(check_invariants(&fresh.tracks), Ok(()));
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_broken_hierarchy_in_a_hand_edited_project_is_reported_and_repaired() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("broken");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");

        // The linked child moved above its parent, and Verb claims a
        // parent that doesn't exist.
        let mut file = project::read(&dir).expect("read back");
        file.tracks.swap(1, 2);
        file.tracks[0].parent_id = Some(424_242);
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        assert_same_structure(&reloaded);
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("parent"), "{msg}");
        assert!(msg.contains("directly below"), "{msg}");

        // A kind its parent can't hold, linked to it.
        let mut file = project::read(&dir).expect("read back");
        let verb = file.tracks.iter().position(|t| t.name == "Verb").unwrap();
        let drums_id = file.tracks.iter().find(|t| t.name == "Drums").unwrap().id;
        file.tracks[verb].parent_id = Some(drums_id);
        file.tracks[verb].linked_to = Some(drums_id);
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");
        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        assert_same_structure(&reloaded);
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("can't hold"), "{msg}");

        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn unusable_levels_in_a_hand_edited_project_are_reported_and_clamped() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("bad_levels");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut file = project::read(&dir).expect("read back");
        let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
        file.tracks[drums].output_volume = 99_999.0;
        file.tracks[drums].pan = -5.0;
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        let track = &by_name(&reloaded, "Drums").track;
        assert_eq!(track.output_gain(), VOLUME_MAX);
        assert_eq!(track.pan(), 0.0);
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("volume") && msg.contains("99999"), "{msg}");
        assert!(msg.contains("pan"), "{msg}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// `1e999` in a hand-edited file reaches `level_from_data` as
/// infinity: it falls back to the default instead of the audio thread.
#[test]
fn a_non_finite_level_falls_back_to_the_default() {
    let mut warnings = LoadWarnings::default();
    for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert_eq!(
            level_from_data(bad, 100.0, VOLUME_MAX, (1, "volume"), &mut warnings),
            100.0
        );
    }
    assert_eq!(
        level_from_data(50.0, 100.0, VOLUME_MAX, (1, "volume"), &mut warnings),
        50.0
    );
    let message = warnings.into_status_message("x").unwrap();
    assert_eq!(message.matches("isn't usable").count(), 3, "{message}");
}

#[test]
fn an_unknown_track_kind_is_reported_and_loads_as_an_instrument() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("unknown_kind");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut file = project::read(&dir).expect("read back");
        let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
        file.tracks[drums].kind = "Group".to_string();
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("unknown kind \"Group\""), "{msg}");
        assert!(msg.contains("treated as an instrument"), "{msg}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_link_to_a_missing_track_is_reported() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("missing_link");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut file = project::read(&dir).expect("read back");
        let auto = file
            .tracks
            .iter()
            .position(|t| t.name == "Drums volume")
            .unwrap();
        file.tracks[auto].linked_to = Some(424_242);
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("it was linked to doesn't exist"), "{msg}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_track_folder_holding_another_tracks_id_is_left_out_and_reported() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("duplicate");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        // Two track folders can no more hold one id than two files can have one name: the
        // second one holds the first's pieces, which name an id that is not its own.
        project::copy_one_track_folder_over_another(&dir);

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        let ids: std::collections::HashSet<u64> = reloaded.tracks.iter().map(|t| t.id).collect();
        assert_eq!(
            ids.len(),
            reloaded.tracks.len(),
            "every track has its own id"
        );
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("holds the id"), "{msg}");
        assert_eq!(check_invariants(&reloaded.tracks), Ok(()));

        std::fs::remove_dir_all(&dir).ok();
    });
}

/// Height, expanded multiple and fold state survive a save and open:
/// a folded Group, its member's height to return to, an Expanded
/// track with its own multiple, and a Hidden one.
#[test]
fn heights_and_fold_state_round_trip() {
    use crate::track_layout::{HeightState, TrackHeight};
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let verb = by_name(&app, "Verb").id;
        let drums = by_name(&app, "Drums").id;
        let group = app.group_tracks(&[verb, drums]).expect("grouped");
        let expanded = TrackHeight {
            state: HeightState::Expanded,
            expanded_multiple: Some(3.0),
        };
        for t in app.tracks.iter_mut() {
            match t.name.as_str() {
                "Group" => t.folded = true,
                "Verb" => t.height_before_fold = Some(expanded),
                "Drums" => t.height.state = HeightState::Hidden,
                _ => {}
            }
        }
        let dir = temp_project_dir("heights");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");

        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.open_project(dir.clone()).expect("open");
        assert_eq!(fresh.status.text(), Some("Project ready."));
        let g = fresh.tracks.iter().find(|t| t.id == group).unwrap();
        assert!(g.folded);
        assert_eq!(by_name(&fresh, "Verb").height_before_fold, Some(expanded));
        assert_eq!(by_name(&fresh, "Drums").height.state, HeightState::Hidden);
        assert_eq!(
            by_name(&fresh, "Drums volume").height,
            TrackHeight::STANDARD
        );

        // An Expanded track with its own multiple, unfolded.
        fresh.tracks.iter_mut().for_each(|t| {
            t.folded = false;
            t.height_before_fold = None;
        });
        fresh.tracks[1].height = expanded;
        fresh
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut again = SlimphonicApp::new(egui::Context::default(), None, None);
        again.open_project(dir.clone()).expect("open");
        assert_eq!(again.tracks[1].height, expanded);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A hand-edited file's impossible heights are put right and reported
/// through the load's warnings: a folded track holding nothing, a
/// height to return to on a track no folded track holds, and a
/// multiple out of range. An Expanded Automation track is valid.
#[test]
fn invalid_heights_in_a_hand_edited_project_are_reported_and_repaired() {
    use crate::track_layout::HeightState;
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("bad_heights");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut file = project::read(&dir).expect("read back");
        let pos = |file: &project::ProjectFile, name: &str| {
            file.tracks.iter().position(|t| t.name == name).unwrap()
        };
        let (verb, drums, auto) = (
            pos(&file, "Verb"),
            pos(&file, "Drums"),
            pos(&file, "Drums volume"),
        );
        file.tracks[auto].height.state = project::HeightStateData::Expanded;
        // Verb holds nothing; Drums, holding its linked track, may fold.
        file.tracks[verb].folded = true;
        file.tracks[drums].folded = true;
        file.tracks[verb].height_before_fold = Some(file.tracks[verb].height);
        file.tracks[verb].height = project::TrackHeightData {
            state: project::HeightStateData::Expanded,
            expanded_multiple: Some(40.0),
        };
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.starts_with("Project loaded with issues"), "{msg}");
        assert!(msg.contains("holds no tracks to fold"), "{msg}");
        assert!(msg.contains("no folded track holds it"), "{msg}");
        assert!(msg.contains("multiple"), "{msg}");
        assert!(!msg.contains("Drums volume"), "{msg}");
        assert_eq!(
            by_name(&reloaded, "Drums volume").height.state,
            HeightState::Expanded
        );
        assert!(!by_name(&reloaded, "Verb").folded);
        assert!(by_name(&reloaded, "Drums").folded);
        let verb = by_name(&reloaded, "Verb");
        assert_eq!(verb.height_before_fold, None);
        assert_eq!(verb.height.state, HeightState::Expanded);
        assert_eq!(verb.height.expanded_multiple, Some(4.0));
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_routing_loop_in_a_hand_edited_project_stays_stored_and_is_reported_as_not_in_effect() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_hierarchy();
        let dir = temp_project_dir("loop");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        // Drums back into Verb, which already feeds Drums.
        let mut file = project::read(&dir).expect("read back");
        let verb_id = file.tracks.iter().find(|t| t.name == "Verb").unwrap().id;
        let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
        file.tracks[drums]
            .route_targets
            .push(project::RouteEdgeData {
                target: project::RouteTargetData::Track { track_id: verb_id },
                gain: 100.0,
            });
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("opens anyway");
        assert_same_structure(&reloaded);
        let drums_id = by_name(&reloaded, "Drums").id;
        let verb_id = by_name(&reloaded, "Verb").id;
        assert!(
            reloaded.connection_edges().contains(&(drums_id, verb_id)),
            "the cable is still stored"
        );
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("not in effect"), "{msg}");

        std::fs::remove_dir_all(&dir).ok();
    });
}
