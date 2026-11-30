use super::*;
use crate::track_selection::ClickMods;

/// `n` Bus tracks (no plugins to load), nothing selected, no undo.
fn app_with_buses(n: usize) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    for _ in 0..n {
        app.add_track(InstrumentKind::Bus);
    }
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    app
}

fn names(app: &SlimphonicApp) -> Vec<String> {
    app.tracks.iter().map(|t| t.name.clone()).collect()
}

/// Selects the tracks at `indices` with Ctrl/Cmd-clicks, in that order.
fn ctrl_select(app: &mut SlimphonicApp, indices: &[usize]) {
    app.click_track(indices[0], ClickMods::Plain);
    for &i in &indices[1..] {
        app.click_track(i, ClickMods::Toggle);
    }
}

#[test]
fn a_menu_acts_on_the_selection_only_from_a_selected_track() {
    let mut app = app_with_buses(5);
    ctrl_select(&mut app, &[3, 1]);
    assert_eq!(app.menu_targets(3), vec![1, 3], "top to bottom");
    assert_eq!(app.menu_targets(2), vec![2]);
    // A right-click on an unselected track makes it the selection.
    app.right_click_track(2);
    assert_eq!(app.selection, crate::Selection::single(app.tracks[2].id));
    // On a selected one it keeps the selection.
    ctrl_select(&mut app, &[3, 1]);
    let before = app.selection.clone();
    app.right_click_track(1);
    assert_eq!(app.selection, before);
}

#[test]
fn deleting_several_tracks_is_one_undo_step_restoring_order_and_selection() {
    let mut app = app_with_buses(5);
    let order_before = app.track_order();
    let names_before = names(&app);
    ctrl_select(&mut app, &[1, 3, 4]);
    let selection_before = app.selection.clone();
    let targets = app.menu_targets(3);
    app.request_delete_tracks(&targets);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(app.selection, crate::Selection::None);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");

    app.undo();
    assert_eq!(app.track_order(), order_before);
    assert_eq!(names(&app), names_before);
    assert_eq!(app.selection, selection_before);
    assert_eq!(app.focus_track_idx(), Some(4), "the last-clicked track");

    app.redo();
    assert_eq!(app.tracks.len(), 2);
}

#[test]
fn renaming_several_tracks_is_one_undo_step_with_unique_names() {
    let mut app = app_with_buses(4);
    let names_before = names(&app);
    ctrl_select(&mut app, &[2, 0]);
    let selection_before = app.selection.clone();
    let targets = app.menu_targets(0);
    app.rename_tracks(&targets, "Drums");
    assert_eq!(app.tracks[0].name, "Drums");
    assert_eq!(app.tracks[2].name, "Drums 1");
    assert_eq!(app.tracks[1].name, names_before[1], "unselected kept");
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");

    // Renaming again to the same names changes nothing.
    app.rename_tracks(&targets, "Drums");
    assert_eq!(app.undo.undo_stack.len(), 1);

    app.select_track(3);
    app.undo();
    assert_eq!(names(&app), names_before);
    assert_eq!(app.selection, selection_before);
}

/// The top-level slot right above track `before` (`None`: the end).
fn above(before: Option<u64>) -> crate::track_hierarchy::DropSlot {
    crate::track_hierarchy::DropSlot::At {
        parent: None,
        before,
    }
}

#[test]
fn a_block_drag_gathers_the_selection_and_undoes_in_one_step() {
    let mut app = app_with_buses(10);
    let ids = app.track_order();
    // The plan's example: tracks 6, 2 and 7 (1-based), dropped
    // between 3 and 4.
    ctrl_select(&mut app, &[5, 1, 6]);
    let selection_before = app.selection.clone();
    assert!(app.drop_tracks(ids[5], above(Some(ids[3]))));
    let pos = |id: u64| ids.iter().position(|x| *x == id).unwrap() + 1;
    let order: Vec<usize> = app.track_order().into_iter().map(pos).collect();
    assert_eq!(order, vec![1, 3, 2, 6, 7, 4, 5, 8, 9, 10]);
    assert_eq!(app.selection, selection_before, "the selection moves along");
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    // Dropped where it already is: nothing moves, no undo step.
    assert!(!app.drop_tracks(ids[5], above(Some(ids[3]))));
    assert_eq!(app.undo.undo_stack.len(), 1);
    // To the end: the block keeps together.
    assert!(app.drop_tracks(ids[5], above(None)));
    let order: Vec<usize> = app.track_order().into_iter().map(pos).collect();
    assert_eq!(order, vec![1, 3, 4, 5, 8, 9, 10, 2, 6, 7]);

    app.select_track(0);
    app.undo();
    app.undo();
    assert_eq!(app.track_order(), ids);
    assert_eq!(app.selection, selection_before);
}

#[test]
fn dragging_an_unselected_track_moves_only_it() {
    let mut app = app_with_buses(4);
    let ids = app.track_order();
    ctrl_select(&mut app, &[0, 1]);
    assert!(app.drop_tracks(ids[3], above(Some(ids[0]))));
    assert_eq!(app.track_order(), vec![ids[3], ids[0], ids[1], ids[2]]);
}

#[test]
fn the_focus_track_follows_its_id_through_reorders_and_deletes() {
    let mut app = app_with_buses(4);
    let ids = app.track_order();
    ctrl_select(&mut app, &[0, 2]);
    app.reorder_tracks(&[ids[2], ids[3], ids[0], ids[1]]);
    assert_eq!(app.focus_track_idx(), Some(0));
    app.finish_remove_track(0);
    assert_eq!(app.selection, crate::Selection::single(ids[0]));
    assert_eq!(app.focus_track_idx(), Some(1));
}

/// A Linked Automation Track on the volume of the track at
/// `parent_idx`, placed directly below it (and its earlier children).
pub(crate) fn add_linked_automation(app: &mut SlimphonicApp, parent_idx: usize) -> u64 {
    let parent = app.tracks[parent_idx].id;
    let idx = app.add_automation_track();
    let track = &mut app.tracks[idx];
    track.parent_id = Some(parent);
    track.linked_to = Some(parent);
    let id = track.id;
    app.aim_lane(
        idx,
        [parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackStrip(parent),
            0,
        )],
    );
    let order = crate::track_hierarchy::preorder(&app.tracks);
    app.reorder_tracks(&order);
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    id
}

#[test]
fn deleting_a_parent_takes_its_linked_children_and_undo_brings_all_back() {
    let mut app = app_with_buses(3);
    let ids = app.track_order();
    let child = add_linked_automation(&mut app, 1);
    let before = app.track_order();
    assert_eq!(before, vec![ids[0], ids[1], child, ids[2]]);
    ctrl_select(&mut app, &[1]);
    let targets = app.menu_targets(1);
    app.request_delete_tracks(&targets);
    assert_eq!(app.track_order(), vec![ids[0], ids[2]]);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");

    app.undo();
    assert_eq!(app.track_order(), before);
    let restored = &app.tracks[2];
    assert_eq!(restored.parent_id, Some(ids[1]));
    assert_eq!(restored.linked_to, Some(ids[1]));
    assert_eq!(app.selection, crate::Selection::single(ids[1]));
    assert_eq!(
        crate::track_hierarchy::check_invariants(&app.tracks),
        Ok(())
    );
}

#[test]
fn a_parent_drags_with_its_children_and_a_linked_track_never_on_its_own() {
    let mut app = app_with_buses(4);
    let ids = app.track_order();
    let child = add_linked_automation(&mut app, 1);
    // The parent to the end: its child comes along.
    assert!(app.drop_tracks(ids[1], above(None)));
    assert_eq!(
        app.track_order(),
        vec![ids[0], ids[2], ids[3], ids[1], child]
    );
    // The linked track alone doesn't move.
    assert!(!app.drop_tracks(child, above(Some(ids[0]))));
    // The pointer between the parent and its child means below the
    // whole subtree, never between them.
    let between = crate::track_hierarchy::drop_slot_at(&app.tracks, &[ids[2]], child, 0.1);
    assert_eq!(between, above(None));
    let lower_half = crate::track_hierarchy::drop_slot_at(&app.tracks, &[ids[2]], ids[1], 0.7);
    assert_eq!(lower_half, above(None));
    assert!(app.drop_tracks(ids[2], between));
    assert_eq!(
        app.track_order(),
        vec![ids[0], ids[3], ids[1], child, ids[2]]
    );
    assert_eq!(
        crate::track_hierarchy::check_invariants(&app.tracks),
        Ok(())
    );
}
