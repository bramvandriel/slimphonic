//! Linked Automation Tracks through the real app (plan
//! `20261007-GroupingUngrouping` 1.8): Add Automation, the restricted
//! targets, drops that link, deletes that take them along, and what a
//! parent's instrument change or effect removal does to them.

use super::*;
use crate::parameters::{self, LostTarget, ParameterId, ParameterOwner};
use crate::{InstrumentKind, RouteTarget};
use eframe::egui;

fn track(app: &SlimphonicApp, id: u64) -> &Track {
    app.tracks.iter().find(|t| t.id == id).unwrap()
}

fn idx(app: &SlimphonicApp, id: u64) -> usize {
    app.tracks.iter().position(|t| t.id == id).unwrap()
}

fn volume(track: u64) -> ParameterId {
    ParameterId::PluginParam(ParameterOwner::TrackStrip(track), parameters::strip::VOLUME)
}

/// The id of the track an `add_*` call just made at `idx`.
fn new_id(idx: usize, app: &SlimphonicApp) -> u64 {
    app.tracks[idx].id
}

fn fresh_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A free Automation track automating `targets`, at the end of the list.
fn free_automation(app: &mut SlimphonicApp, targets: Vec<ParameterId>) -> u64 {
    let i = app.add_automation_track();
    app.tracks[i].automation_targets = targets;
    app.tracks[i].id
}

fn settle(app: &mut SlimphonicApp) {
    app.selection = Selection::None;
    app.undo.undo_stack.clear();
    app.status.clear();
}

#[test]
fn add_automation_links_below_the_parents_children_on_each_kind() {
    let mut app = fresh_app();
    let ins = new_id(app.add_empty_instrument_track(), &app);
    let sample = new_id(app.add_track(InstrumentKind::Sample), &app);
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let rec = new_id(app.add_track(InstrumentKind::Recording), &app);
    settle(&mut app);

    for parent in [ins, sample, bus] {
        let before = (app.track_order(), app.selection.clone());
        let first = app.add_automation_for(parent, true).expect("offered");
        let second = app.add_automation_for(parent, true).expect("offered");
        for child in [first, second] {
            assert_eq!(track(&app, child).kind, TrackKind::Automation);
            assert_eq!(track(&app, child).parent_id, Some(parent));
            assert_eq!(track(&app, child).linked_to, Some(parent));
        }
        let at = idx(&app, parent);
        assert_eq!(
            app.track_order()[at..at + 3],
            [parent, first, second],
            "each new one below the earlier ones"
        );
        assert_eq!(app.selection, Selection::single(second));
        assert_eq!(app.undo.undo_stack.len(), 2, "one undo step each");
        app.undo();
        app.undo();
        assert_eq!((app.track_order(), app.selection.clone()), before);
        app.undo.undo_stack.clear();
    }
    // A Recording track takes none.
    assert_eq!(app.add_automation_for(rec, true), None);
    assert!(app.undo.undo_stack.is_empty());
    assert_eq!(add_automation_hover(TrackKind::Recording), None);
    assert_eq!(add_automation_hover(TrackKind::Automation), None);
    for kind in [
        TrackKind::Instrument,
        TrackKind::Sample,
        TrackKind::Bus,
        TrackKind::Group,
    ] {
        assert!(add_automation_hover(kind).is_some());
    }
}

#[test]
fn add_automation_on_a_group_adds_a_free_last_child_routed_to_it() {
    let mut app = fresh_app();
    let ins = new_id(app.add_empty_instrument_track(), &app);
    let other = new_id(app.add_track(InstrumentKind::Bus), &app);
    let g = app.group_tracks(&[ins]).unwrap();
    let ins_auto = app.add_automation_for(ins, true).unwrap();
    settle(&mut app);
    let auto = app.add_automation_for(g, true).unwrap();
    assert_eq!(app.track_order(), vec![g, ins, ins_auto, auto, other]);
    assert_eq!(track(&app, auto).parent_id, Some(g));
    assert_eq!(track(&app, auto).linked_to, None, "free");
    assert_eq!(
        track(&app, auto)
            .route_targets
            .iter()
            .map(|e| e.target)
            .collect::<Vec<_>>(),
        vec![RouteTarget::Track(g)],
        "like any track joining the Group"
    );
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
    // Still a free track: it may automate anything.
    let ai = idx(&app, auto);
    assert!(app.tracks[ai].add_automation_target(volume(other)));
}

#[test]
fn a_linked_track_offers_and_takes_only_its_parents_parameters() {
    let mut app = fresh_app();
    let synth = new_id(app.add_track(InstrumentKind::TriadicSynth), &app);
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let linked = app.add_automation_for(synth, true).unwrap();
    let bus_linked = app.add_automation_for(bus, true).unwrap();
    let free = free_automation(&mut app, Vec::new());
    let params = parameters::list_parameters(&app.tracks, None);
    let owner_track = |p: &parameters::Parameter| {
        let ParameterId::PluginParam(owner, _) = p.id;
        owner.track_id()
    };

    let offered = crate::ui::automation_targets_ui::offered_params(&params, Some(synth));
    assert!(offered.iter().all(|p| owner_track(p) == Some(synth)));
    let ids: Vec<ParameterId> = offered.iter().map(|p| p.id).collect();
    for index in [
        parameters::strip::VOLUME,
        parameters::strip::PAN,
        parameters::strip::INPUT_GAIN,
        parameters::strip::INPUT_PAN,
    ] {
        assert!(ids.contains(&ParameterId::PluginParam(
            ParameterOwner::TrackStrip(synth),
            index
        )));
    }
    let instrument_params = ids
        .iter()
        .filter(|id| {
            matches!(
                id,
                ParameterId::PluginParam(ParameterOwner::Instrument(_), _)
            )
        })
        .count();
    if matches!(track(&app, synth).slot, crate::InstrumentSlot::Plugin(_)) {
        assert!(instrument_params > 0, "the synth's own parameters");
    }
    // A Bus parent: its Volume, Pan, Input gain and Input pan, nothing else.
    let offered_bus = crate::ui::automation_targets_ui::offered_params(&params, Some(bus));
    assert_eq!(offered_bus.len(), 4);
    // A free track: the whole session.
    assert_eq!(
        crate::ui::automation_targets_ui::offered_params(&params, None).len(),
        params.len()
    );

    // Every target edit goes through the same rule.
    let master_fx = ParameterId::PluginParam(ParameterOwner::MasterEffect(1), 0);
    let li = idx(&app, linked);
    assert!(!app.tracks[li].add_automation_target(volume(bus)));
    assert!(!app.tracks[li].add_automation_target(master_fx));
    assert!(app.tracks[li].add_automation_target(volume(synth)));
    assert!(!app.tracks[li].add_automation_target(volume(synth)), "once");
    let bi = idx(&app, bus_linked);
    assert!(!app.tracks[bi].add_automation_target(volume(synth)));
    let fi = idx(&app, free);
    assert!(app.tracks[fi].add_automation_target(master_fx));
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
}

#[test]
fn dropping_a_free_automation_track_onto_a_parent_links_it_or_refuses() {
    let mut app = fresh_app();
    let ins = new_id(app.add_empty_instrument_track(), &app);
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let fits = free_automation(&mut app, vec![volume(ins)]);
    let foreign = free_automation(&mut app, vec![volume(bus)]);
    settle(&mut app);
    let order = app.track_order();

    // Foreign: refused, nothing moves, the status bar says why.
    assert!(!app.drop_tracks(foreign, DropSlot::Into(ins)));
    assert_eq!(app.track_order(), order);
    assert_eq!(track(&app, foreign).linked_to, None);
    assert!(app.undo.undo_stack.is_empty());
    let message = app.status.take().map(|n| n.text).unwrap_or_default();
    assert!(message.contains("Can't link"), "{message}");
    assert!(refused(&app, foreign, DropSlot::Into(ins)));

    // Its own: linked, one undo step.
    assert!(!refused(&app, fits, DropSlot::Into(ins)));
    assert!(app.drop_tracks(fits, DropSlot::Into(ins)));
    assert_eq!(app.track_order(), vec![ins, fits, bus, foreign]);
    assert_eq!(track(&app, fits).parent_id, Some(ins));
    assert_eq!(track(&app, fits).linked_to, Some(ins));
    let message = app.status.take().map(|n| n.text).unwrap_or_default();
    assert!(message.contains("now linked"), "{message}");
    assert_eq!(app.undo.undo_stack.len(), 1);
    // For good: it never moves on its own again.
    assert!(!app.drop_tracks(fits, DropSlot::END));
    assert_eq!(track(&app, fits).parent_id, Some(ins));

    app.undo();
    assert_eq!(app.track_order(), order);
    assert_eq!(track(&app, fits).linked_to, None);
    assert_eq!(track(&app, fits).parent_id, None);
}

/// `drop_refused` on the app's own tracks and selection.
fn refused(app: &SlimphonicApp, dragged: u64, slot: DropSlot) -> bool {
    drop_refused(&app.tracks, &app.selection, dragged, slot)
}

#[test]
fn deleting_a_parent_says_how_many_linked_tracks_go_and_undo_restores_all() {
    let mut app = fresh_app();
    let ins = new_id(app.add_empty_instrument_track(), &app);
    let keep = new_id(app.add_track(InstrumentKind::Bus), &app);
    let a = app.add_automation_for(ins, true).unwrap();
    let b = app.add_automation_for(ins, true).unwrap();
    settle(&mut app);
    let before = app.track_order();
    app.select_track(idx(&app, ins));
    let targets = app.menu_targets(idx(&app, ins));
    app.request_delete_tracks(&targets);
    assert!(
        app.dialogs.pending_delete.is_none(),
        "no question for a plain track"
    );
    assert_eq!(app.track_order(), vec![keep]);
    assert_eq!(
        app.status.text(),
        Some("Deleted 1 track with 2 linked automation tracks.")
    );
    assert_eq!(app.undo.undo_stack.len(), 1);
    app.undo();
    assert_eq!(app.track_order(), before);
    for child in [a, b] {
        assert_eq!(track(&app, child).linked_to, Some(ins));
    }
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));

    // A delete without linked tracks says nothing extra.
    app.status.clear();
    let targets = app.menu_targets(idx(&app, keep));
    app.request_delete_tracks(&targets);
    assert_eq!(app.status.text(), None);
}

#[test]
fn a_replaced_instrument_takes_its_targets_and_a_recording_track_frees_its_children() {
    let mut app = fresh_app();
    let synth = new_id(app.add_track(InstrumentKind::TriadicSynth), &app);
    let other = new_id(app.add_track(InstrumentKind::Bus), &app);
    let on_instrument = ParameterId::PluginParam(ParameterOwner::Instrument(synth), 0);
    let linked = app.add_automation_for(synth, true).unwrap();
    let li = idx(&app, linked);
    app.tracks[li].automation_targets = vec![on_instrument, volume(synth)];
    let free = free_automation(&mut app, vec![on_instrument, volume(other)]);
    settle(&mut app);

    // Instrument -> Bus: a Bus still holds linked tracks; the old
    // instrument's targets go, free and linked alike.
    app.change_instrument(idx(&app, synth), InstrumentKind::Bus);
    assert_eq!(track(&app, linked).automation_targets, vec![volume(synth)]);
    assert_eq!(track(&app, free).automation_targets, vec![volume(other)]);
    assert_eq!(track(&app, linked).linked_to, Some(synth));
    let message = app.status.take().map(|n| n.text).unwrap_or_default();
    assert!(message.contains("2 automation targets"), "{message}");
    app.undo();
    assert_eq!(
        track(&app, linked).automation_targets,
        vec![on_instrument, volume(synth)]
    );
    assert_eq!(
        track(&app, free).automation_targets,
        vec![on_instrument, volume(other)]
    );

    // -> Recording: it holds nothing, so its linked track becomes free,
    // right where it is.
    let order = app.track_order();
    app.change_instrument(idx(&app, synth), InstrumentKind::Recording);
    assert_eq!(track(&app, synth).kind, TrackKind::Recording);
    assert_eq!(track(&app, linked).parent_id, None);
    assert_eq!(track(&app, linked).linked_to, None);
    assert_eq!(track(&app, linked).automation_targets, vec![volume(synth)]);
    assert_eq!(app.track_order(), order);
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
    let message = app.status.take().map(|n| n.text).unwrap_or_default();
    assert!(
        message.contains("linked automation track is now free"),
        "{message}"
    );
    app.undo();
    assert_eq!(track(&app, linked).linked_to, Some(synth));
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
}

#[test]
fn a_recording_track_in_a_group_frees_its_children_into_the_group() {
    let mut app = fresh_app();
    let ins = new_id(app.add_empty_instrument_track(), &app);
    let g = app.group_tracks(&[ins]).unwrap();
    let linked = app.add_automation_for(ins, true).unwrap();
    app.change_instrument(idx(&app, ins), InstrumentKind::Recording);
    assert_eq!(track(&app, linked).parent_id, Some(g));
    assert_eq!(track(&app, linked).linked_to, None);
    assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
}

#[test]
fn a_removed_effect_takes_the_targets_on_it() {
    let mut app = fresh_app();
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let gone = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 7), 2);
    let stays = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 8), 2);
    let master = ParameterId::PluginParam(ParameterOwner::MasterEffect(7), 0);
    let linked = app.add_automation_for(bus, true).unwrap();
    let li = idx(&app, linked);
    app.tracks[li].automation_targets = vec![gone, stays];
    let free = free_automation(&mut app, vec![gone, master]);
    assert_eq!(app.plugin_removed(ParameterOwner::TrackEffect(bus, 7)), 2);
    assert_eq!(track(&app, linked).automation_targets, vec![stays]);
    assert_eq!(track(&app, free).automation_targets, vec![master]);
    assert_eq!(app.plugin_removed(ParameterOwner::MasterEffect(7)), 1);
    assert!(track(&app, free).automation_targets.is_empty());
}

#[test]
fn a_removed_effect_leaves_its_target_names_on_the_track_until_a_new_pick() {
    let mut app = fresh_app();
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let gone = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 7), 2);
    let other = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 7), 3);
    let free = free_automation(&mut app, vec![gone, other]);
    app.automation_target_names = vec![
        (gone, LostTarget::named("Bus — Delay — Time")),
        (other, LostTarget::named("Bus — Delay — Mix")),
    ];
    app.plugin_removed(ParameterOwner::TrackEffect(bus, 7));
    let expect = vec![
        LostTarget::named("Bus — Delay — Time"),
        LostTarget::named("Bus — Delay — Mix"),
    ];
    assert_eq!(track(&app, free).lost_targets, expect);
    // A second removal naming the same parameter doesn't repeat it.
    let fi = idx(&app, free);
    app.tracks[fi].automation_targets = vec![gone];
    app.plugin_removed(ParameterOwner::TrackEffect(bus, 7));
    assert_eq!(track(&app, free).lost_targets, expect);
    // Picking a target clears the warning.
    let volume = ParameterId::PluginParam(ParameterOwner::TrackStrip(bus), 0);
    assert!(app.tracks[fi].add_automation_target(volume));
    assert!(track(&app, free).lost_targets.is_empty());
}

#[test]
fn undoing_a_plugin_removal_clears_the_lost_names_and_redo_restores_them() {
    let mut app = fresh_app();
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let gone = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 7), 2);
    let free = free_automation(&mut app, vec![gone]);
    app.automation_target_names = vec![(gone, LostTarget::named("Bus — Delay — Time"))];
    app.push_app_undo();
    app.plugin_removed(ParameterOwner::TrackEffect(bus, 7));
    assert_eq!(track(&app, free).lost_targets.len(), 1);
    app.undo();
    assert!(track(&app, free).lost_targets.is_empty());
    assert_eq!(track(&app, free).automation_targets, vec![gone]);
    app.redo();
    assert_eq!(
        track(&app, free).lost_targets,
        vec![LostTarget::named("Bus — Delay — Time")]
    );
    assert!(track(&app, free).automation_targets.is_empty());
}

#[test]
fn deleting_a_track_leaves_the_names_of_the_targets_on_it() {
    let mut app = fresh_app();
    let bus = new_id(app.add_track(InstrumentKind::Bus), &app);
    let on_bus = ParameterId::PluginParam(ParameterOwner::TrackEffect(bus, 7), 2);
    let free = free_automation(&mut app, vec![on_bus]);
    app.automation_target_names = vec![(on_bus, LostTarget::named("Verb — Delay — Time"))];
    app.delete_tracks(&[bus], false);
    assert!(app.tracks.iter().all(|t| t.id != bus));
    assert!(track(&app, free).automation_targets.is_empty());
    assert_eq!(
        track(&app, free).lost_targets,
        vec![LostTarget::named("Verb — Delay — Time")]
    );
}

#[test]
fn a_linked_tracks_recent_list_is_only_its_parents_touched_parameters() {
    let mut app = fresh_app();
    let synth = new_id(app.add_track(InstrumentKind::TriadicSynth), &app);
    let other = new_id(app.add_track(InstrumentKind::Bus), &app);
    let parents = ParameterId::PluginParam(ParameterOwner::Instrument(synth), 0);
    let master = ParameterId::PluginParam(ParameterOwner::MasterEffect(1), 0);
    for (id, name) in [
        (parents, "Synth — Cutoff"),
        (master, "Master — Gain"),
        (volume(other), "Bus — Volume"),
    ] {
        parameters::record_resolved_touch(id, name.to_string());
        app.drain_touch_mailbox();
    }
    let recent: Vec<(ParameterId, String)> = app
        .recent_touches
        .iter()
        .filter_map(|t| t.id.map(|id| (id, t.display_name.clone())))
        .collect();
    assert_eq!(recent.len(), 3, "all three are in the history");
    let ids: Vec<ParameterId> = recent
        .iter()
        .filter(|(id, _)| track_hierarchy::target_allowed(Some(synth), *id))
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(ids, vec![parents]);
}
