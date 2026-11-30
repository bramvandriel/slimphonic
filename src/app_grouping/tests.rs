//! Group Track tests through the real app: grouping, ungrouping,
//! dissolving, drops, the delete dialog, mute/solo, the shortcuts and the
//! one-publish rule.

use super::*;
use crate::app_routing::DeleteDialog;
use crate::track_layout::{HeightState, HeightStep};
use crate::{RouteTarget, Track};
use eframe::egui;

fn master(gain: f32) -> RouteEdge {
    RouteEdge {
        target: RouteTarget::Master,
        gain,
    }
}

fn to(id: u64, gain: f32) -> RouteEdge {
    RouteEdge {
        target: RouteTarget::Track(id),
        gain,
    }
}

fn track(app: &SlimphonicApp, id: u64) -> &Track {
    app.tracks.iter().find(|t| t.id == id).unwrap()
}

fn routes(app: &SlimphonicApp, id: u64) -> Vec<RouteEdge> {
    track(app, id).route_targets.clone()
}

fn set_routes(app: &mut SlimphonicApp, id: u64, routes: Vec<RouteEdge>) {
    app.tracks
        .iter_mut()
        .find(|t| t.id == id)
        .unwrap()
        .route_targets = routes;
}

fn parent(app: &SlimphonicApp, id: u64) -> Option<u64> {
    track(app, id).parent_id
}

fn all_routes(app: &SlimphonicApp) -> Vec<(u64, Vec<RouteEdge>)> {
    app.tracks
        .iter()
        .map(|t| (t.id, t.route_targets.clone()))
        .collect()
}

fn parents(app: &SlimphonicApp) -> Vec<(u64, Option<u64>)> {
    app.tracks.iter().map(|t| (t.id, t.parent_id)).collect()
}

/// `n` tracks, alternating empty Instrument and Bus (no plugin loads),
/// each straight to Master, nothing selected, no undo history.
fn app_with(n: usize) -> (SlimphonicApp, Vec<u64>) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    for i in 0..n {
        if i % 2 == 0 {
            app.add_empty_instrument_track();
        } else {
            app.add_track(crate::InstrumentKind::Bus);
        }
    }
    app.selection = Selection::None;
    app.undo.undo_stack.clear();
    let ids = app.track_order();
    (app, ids)
}

fn select(app: &mut SlimphonicApp, ids: &[u64]) {
    let order = app.track_order();
    let mut sel = Selection::single(ids[0]);
    for &id in &ids[1..] {
        sel = sel.click(id, crate::track_selection::ClickMods::Toggle, &order);
    }
    app.selection = sel;
}

/// A group of `members` (by id), made the way the user makes one.
fn group(app: &mut SlimphonicApp, members: &[u64]) -> u64 {
    let g = app.group_tracks(members).expect("grouped");
    app.undo.undo_stack.clear();
    g
}

#[test]
fn grouping_adjacent_tracks_reroutes_their_master_routes_to_the_group() {
    let (mut app, ids) = app_with(4);
    // Track 1 also sidechains into track 3: that connection stays.
    set_routes(&mut app, ids[1], vec![master(80.0), to(ids[3], 0.0)]);
    select(&mut app, &[ids[1], ids[2]]);
    let before = (app.track_order(), all_routes(&app), app.selection.clone());
    let g = app.group_tracks(&[ids[1], ids[2]]).unwrap();
    assert_eq!(app.track_order(), vec![ids[0], g, ids[1], ids[2], ids[3]]);
    assert_eq!(track(&app, g).kind, TrackKind::Group);
    assert_eq!(track(&app, g).name, "Group");
    assert_eq!(
        routes(&app, g),
        vec![master(100.0)],
        "the Group goes to Master"
    );
    assert_eq!(parent(&app, ids[1]), Some(g));
    assert_eq!(parent(&app, ids[2]), Some(g));
    assert_eq!(parent(&app, ids[0]), None);
    assert_eq!(routes(&app, ids[1]), vec![to(g, 80.0), to(ids[3], 0.0)]);
    assert_eq!(routes(&app, ids[2]), vec![to(g, 100.0)]);
    assert_eq!(app.selection, Selection::single(g));
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");

    app.undo();
    assert_eq!(
        (app.track_order(), all_routes(&app), app.selection.clone()),
        before
    );
    assert!(app.tracks.iter().all(|t| t.parent_id.is_none()));
}

#[test]
fn grouping_scattered_tracks_gathers_them_with_their_children() {
    let (mut app, ids) = app_with(6);
    let bus = ids[3];
    let bus_idx = app.tracks.iter().position(|t| t.id == bus).unwrap();
    let auto = crate::app_tracks::multi_track_tests::add_linked_automation(&mut app, bus_idx);
    // Clicked 5, 1, 3 (out of visual order).
    let g = app.group_tracks(&[ids[5], ids[1], bus]).unwrap();
    assert_eq!(
        app.track_order(),
        vec![ids[0], g, ids[1], bus, auto, ids[5], ids[2], ids[4]]
    );
    assert_eq!(parent(&app, auto), Some(bus), "still linked to its Bus");
    assert_eq!(
        app.tracks.iter().filter(|t| t.parent_id == Some(g)).count(),
        3
    );
    // A second group gets the unique suffix.
    let g2 = app.group_tracks(&[ids[2]]).unwrap();
    assert_eq!(track(&app, g2).name, "Group 1");
}

#[test]
fn group_is_refused_for_a_grouped_track_or_a_group_with_a_reason() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0]]);
    let before = (app.track_order(), all_routes(&app));
    assert_eq!(app.group_tracks(&[ids[0], ids[1]]), None);
    let msg = app.status.text().unwrap_or_default().to_string();
    assert!(msg.contains("only top-level tracks"), "{msg}");
    assert_eq!(app.group_tracks(&[g]), None);
    let msg = app.status.text().unwrap_or_default().to_string();
    assert!(msg.contains("a Group can't go into another Group"), "{msg}");
    assert_eq!((app.track_order(), all_routes(&app)), before);
    assert!(app.undo.undo_stack.is_empty());
}

#[test]
fn the_menu_offers_what_its_targets_allow() {
    let (mut app, ids) = app_with(4);
    let g = group(&mut app, &[ids[1], ids[2]]);
    app.selection = Selection::None;
    let menus = app.group_menus();
    let plain = menus.for_track(ids[0], false);
    assert!(plain.can_group && !plain.has_members && !plain.has_groups);
    let member = menus.for_track(ids[1], false);
    assert!(!member.can_group && member.has_members);
    let group_menu = menus.for_track(g, false);
    assert!(!group_menu.can_group && group_menu.has_groups);
    // A selection mixing a member and a top-level track can't be grouped.
    select(&mut app, &[ids[0], ids[1]]);
    let menus = app.group_menus();
    let mixed = menus.for_track(ids[0], true);
    assert!(!mixed.can_group && mixed.has_members);
}

#[test]
fn ungroup_and_reroute_sends_the_connection_to_the_groups_output() {
    let (mut app, ids) = app_with(4);
    let g = group(&mut app, &[ids[0], ids[1], ids[2]]);
    // The Group itself goes to Bus 3 at 50.
    set_routes(&mut app, g, vec![to(ids[3], 50.0)]);
    let before = (app.track_order(), all_routes(&app), parents(&app));
    app.apply_group_action(GroupAction::UngroupReroute, &[ids[0]]);
    assert_eq!(parent(&app, ids[0]), None);
    assert_eq!(
        app.track_order(),
        vec![g, ids[1], ids[2], ids[0], ids[3]],
        "just below the group"
    );
    assert_eq!(routes(&app, ids[0]), vec![to(ids[3], 50.0)]);
    assert_eq!(app.undo.undo_stack.len(), 1);
    app.undo();
    assert_eq!((app.track_order(), all_routes(&app), parents(&app)), before);
}

#[test]
fn ungroup_and_break_removes_only_the_connection_to_the_group() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0]]);
    set_routes(&mut app, ids[0], vec![to(g, 100.0), to(ids[2], 0.0)]);
    app.apply_group_action(GroupAction::UngroupBreak, &[ids[0]]);
    assert_eq!(parent(&app, ids[0]), None);
    assert_eq!(routes(&app, ids[0]), vec![to(ids[2], 0.0)]);
    // The emptied Group stays.
    assert!(app.tracks.iter().any(|t| t.id == g));
}

#[test]
fn ctrl_shift_g_on_a_group_dissolves_it_and_on_a_member_ungroups_it() {
    let (mut app, ids) = app_with(4);
    let g = group(&mut app, &[ids[0], ids[1]]);
    // Track 2 feeds the group from outside; the group goes to Bus 3.
    set_routes(&mut app, ids[2], vec![to(g, 100.0)]);
    set_routes(&mut app, g, vec![to(ids[3], 100.0)]);
    let ctx = egui::Context::default();
    let press = |app: &mut SlimphonicApp, shift: bool| {
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            shift,
            ..Default::default()
        };
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::G,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.handle_group_shortcuts(ctx)
        });
    };
    app.selection = Selection::single(g);
    let before = (app.track_order(), all_routes(&app), parents(&app));
    press(&mut app, true);
    assert!(!app.tracks.iter().any(|t| t.id == g), "dissolved");
    assert_eq!(app.track_order(), vec![ids[0], ids[1], ids[2], ids[3]]);
    assert!(app.tracks.iter().all(|t| t.parent_id.is_none()));
    for id in [ids[0], ids[1], ids[2]] {
        assert_eq!(routes(&app, id), vec![to(ids[3], 100.0)], "nobody silent");
    }
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    app.undo();
    assert_eq!((app.track_order(), all_routes(&app), parents(&app)), before);

    // Ctrl+G on two top-level tracks groups them.
    select(&mut app, &[ids[2], ids[3]]);
    press(&mut app, false);
    let g2 = app.selection.focus().unwrap();
    assert_eq!(track(&app, g2).kind, TrackKind::Group);
    assert_eq!(parent(&app, ids[3]), Some(g2));
    // Ctrl+Shift+G on a member takes it out.
    app.selection = Selection::single(ids[3]);
    press(&mut app, true);
    assert_eq!(parent(&app, ids[3]), None);
}

#[test]
fn the_group_keys_are_ctrl_g_and_ctrl_shift_g() {
    let input = |shift: bool| {
        let modifiers = egui::Modifiers {
            command: true,
            shift,
            ..Default::default()
        };
        let mut state = egui::InputState::default();
        state.modifiers = modifiers;
        state.events.push(egui::Event::Key {
            key: egui::Key::G,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        state
    };
    assert_eq!(group_key(&input(false)), Some(GroupKey::Group));
    assert_eq!(group_key(&input(true)), Some(GroupKey::Ungroup));
    let mut alt = input(false);
    alt.modifiers.alt = true;
    assert_eq!(group_key(&alt), None);
}

#[test]
fn dropping_into_a_group_joins_it_and_out_of_it_reroutes() {
    let (mut app, ids) = app_with(5);
    let g = group(&mut app, &[ids[1], ids[2]]);
    set_routes(&mut app, g, vec![to(ids[4], 60.0)]);
    // Track 0 onto the Group's header: last child, Master route to it.
    app.selection = Selection::None;
    assert!(app.drop_tracks(ids[0], DropSlot::Into(g)));
    assert_eq!(
        app.track_order(),
        vec![g, ids[1], ids[2], ids[0], ids[3], ids[4]]
    );
    assert_eq!(parent(&app, ids[0]), Some(g));
    assert_eq!(routes(&app, ids[0]), vec![to(g, 100.0)]);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    // Track 1 dropped below the group's last child: out, rerouted to the
    // Group's own output.
    let slot = track_hierarchy::drop_slot_at(&app.tracks, &[ids[1]], ids[0], 0.9);
    assert!(app.drop_tracks(ids[1], slot));
    assert_eq!(parent(&app, ids[1]), None);
    assert_eq!(routes(&app, ids[1]), vec![to(ids[4], 60.0)]);
    assert_eq!(
        app.track_order(),
        vec![g, ids[2], ids[0], ids[1], ids[3], ids[4]]
    );
    app.undo();
    app.undo();
    assert!(app
        .tracks
        .iter()
        .all(|t| t.parent_id != Some(g) || [ids[1], ids[2]].contains(&t.id)));
    assert_eq!(routes(&app, ids[0]), vec![master(100.0)]);
}

#[test]
fn a_member_dropped_into_another_group_moves_its_routes_there() {
    let (mut app, ids) = app_with(4);
    let g1 = group(&mut app, &[ids[0]]);
    let g2 = group(&mut app, &[ids[2]]);
    set_routes(&mut app, ids[0], vec![to(g1, 70.0), master(100.0)]);
    assert!(app.drop_tracks(ids[0], DropSlot::Into(g2)));
    assert_eq!(parent(&app, ids[0]), Some(g2));
    assert_eq!(
        routes(&app, ids[0]),
        vec![to(g2, 70.0), master(100.0)],
        "only the route to the old group changes"
    );
}

#[test]
fn an_illegal_drop_snaps_back_with_a_reason() {
    let (mut app, ids) = app_with(4);
    let g1 = group(&mut app, &[ids[0]]);
    let g2 = group(&mut app, &[ids[2]]);
    // Both Groups and a plain track selected, dropped into one Group.
    select(&mut app, &[ids[3], g2]);
    let before = (app.track_order(), all_routes(&app), parents(&app));
    assert!(!app.drop_tracks(ids[3], DropSlot::Into(g1)));
    assert_eq!(
        (app.track_order(), all_routes(&app), parents(&app)),
        before,
        "nothing moved"
    );
    let msg = app.status.text().unwrap_or_default().to_string();
    assert!(msg.contains("can't go into another track"), "{msg}");
    assert!(app.undo.undo_stack.is_empty());
    assert!(crate::app_grouping::drop_refused(
        &app.tracks,
        &app.selection,
        ids[3],
        DropSlot::Into(g1)
    ));
}

#[test]
fn a_drop_that_would_make_a_loop_is_refused() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0]]);
    // The Group feeds Bus 1: Bus 1 joining the Group would loop.
    set_routes(&mut app, g, vec![to(ids[1], 100.0)]);
    let before = (app.track_order(), all_routes(&app), parents(&app));
    assert!(!app.drop_tracks(ids[1], DropSlot::Into(g)));
    assert_eq!((app.track_order(), all_routes(&app), parents(&app)), before);
    let msg = app.status.text().unwrap_or_default().to_string();
    assert!(msg.contains("loop"), "{msg}");
}

/// A Group of members 0 and 1 (1 a Bus with a linked automation track),
/// a track 2 outside feeding the group, the Group to Bus 3.
fn delete_rig() -> (SlimphonicApp, Vec<u64>, u64, u64) {
    let (mut app, ids) = app_with(4);
    let bus_idx = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
    let auto = crate::app_tracks::multi_track_tests::add_linked_automation(&mut app, bus_idx);
    let g = group(&mut app, &[ids[0], ids[1]]);
    set_routes(&mut app, ids[2], vec![to(g, 100.0)]);
    set_routes(&mut app, g, vec![to(ids[3], 100.0)]);
    app.selection = Selection::single(g);
    (app, ids, g, auto)
}

fn request_delete_group(app: &mut SlimphonicApp, g: u64) {
    let idx = app.tracks.iter().position(|t| t.id == g).unwrap();
    let targets = app.menu_targets(idx);
    app.request_delete_tracks(&targets);
}

#[test]
fn deleting_a_group_asks_with_the_affected_track_count() {
    let (mut app, _ids, g, _) = delete_rig();
    request_delete_group(&mut app, g);
    let pending = app.dialogs.pending_delete.as_ref().expect("the dialog");
    assert_eq!(pending.dialog, DeleteDialog::Group);
    assert_eq!(pending.members, 2);
    assert_eq!(pending.linked_children, 1);
    assert_eq!(pending.title(), "Delete Group");
    assert_eq!(
        pending.buttons(),
        [
            "Ungroup and reroute tracks",
            "Delete group and tracks",
            "Cancel"
        ]
    );
    let msg = pending.message();
    assert!(msg.contains("Group 'Group' holds 2 tracks"), "{msg}");
    assert!(msg.contains("with 1 linked automation track"), "{msg}");
    assert!(msg.contains("1 track outside the group"), "{msg}");
    assert_eq!(app.tracks.len(), 6, "nothing deleted yet");
    app.answer_delete(2);
    assert_eq!(app.tracks.len(), 6, "Cancel");
    assert!(app.undo.undo_stack.is_empty());
}

#[test]
fn ungroup_and_reroute_tracks_keeps_the_members_and_their_sound() {
    let (mut app, ids, g, auto) = delete_rig();
    let before = (app.track_order(), all_routes(&app), parents(&app));
    request_delete_group(&mut app, g);
    app.answer_delete(0);
    assert_eq!(
        app.track_order(),
        vec![ids[0], ids[1], auto, ids[2], ids[3]]
    );
    assert_eq!(parent(&app, ids[0]), None);
    assert_eq!(
        parent(&app, auto),
        Some(ids[1]),
        "linked children move up with it"
    );
    for id in [ids[0], ids[1], ids[2]] {
        assert_eq!(routes(&app, id), vec![to(ids[3], 100.0)], "nobody silent");
    }
    assert_eq!(app.undo.undo_stack.len(), 1);
    app.undo();
    assert_eq!((app.track_order(), all_routes(&app), parents(&app)), before);
    assert_eq!(app.selection, Selection::single(g));
}

#[test]
fn delete_group_and_tracks_takes_the_members_and_their_linked_tracks() {
    let (mut app, ids, g, _) = delete_rig();
    let before = (app.track_order(), all_routes(&app), parents(&app));
    request_delete_group(&mut app, g);
    app.answer_delete(1);
    assert_eq!(app.track_order(), vec![ids[2], ids[3]]);
    assert_eq!(
        routes(&app, ids[2]),
        vec![to(ids[3], 100.0)],
        "the outside source isn't left silent"
    );
    app.undo();
    assert_eq!((app.track_order(), all_routes(&app), parents(&app)), before);
}

#[test]
fn an_empty_group_nothing_feeds_deletes_without_asking() {
    let (mut app, ids) = app_with(2);
    let g = group(&mut app, &[ids[0]]);
    app.apply_group_action(GroupAction::UngroupBreak, &[ids[0]]);
    request_delete_group(&mut app, g);
    assert!(app.dialogs.pending_delete.is_none());
    assert!(!app.tracks.iter().any(|t| t.id == g));
}

#[test]
fn group_mute_and_solo_follow_membership() {
    let (mut app, ids) = app_with(4);
    let g = group(&mut app, &[ids[0], ids[1]]);
    // Member 1 is routed straight to Master: membership still counts.
    set_routes(&mut app, ids[1], vec![master(100.0)]);
    let silenced = |app: &SlimphonicApp| -> Vec<bool> {
        app.tracks.iter().map(|t| t.effective_muted()).collect()
    };
    let idx = |app: &SlimphonicApp, id: u64| app.tracks.iter().position(|t| t.id == id).unwrap();
    // Order: g, 0, 1, 2, 3.
    let gi = idx(&app, g);
    app.tracks[gi].muted = true;
    app.recompute_daw_mutes();
    assert_eq!(silenced(&app), vec![true, true, true, false, false]);
    assert!(
        !track(&app, ids[0]).muted,
        "the member's own button stays off"
    );
    app.tracks[gi].muted = false;
    app.recompute_daw_mutes();
    assert_eq!(silenced(&app), vec![false; 5]);

    // Soloing the Group keeps its members audible, the rest silent.
    app.toggle_solo_exclusive(gi);
    assert_eq!(silenced(&app), vec![false, false, false, true, true]);
    // Soloing a member keeps its Group (its way to Master) audible.
    let mi = idx(&app, ids[0]);
    app.toggle_solo_exclusive(mi);
    assert_eq!(silenced(&app), vec![false, false, true, true, true]);
    // A member's own mute still works inside a soloed group.
    app.toggle_solo_exclusive(gi);
    let m1 = idx(&app, ids[1]);
    app.tracks[m1].muted = true;
    app.recompute_daw_mutes();
    assert_eq!(silenced(&app), vec![false, false, true, true, true]);
}

/// Grouping on a running engine publishes the new Group and every
/// reroute in one graph: the audio thread never sees the Group without
/// its members routed in, or the members routed to a missing Group.
#[test]
fn grouping_reaches_the_audio_thread_in_one_publish() {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    for _ in 0..3 {
        app.add_track(crate::InstrumentKind::Bus);
    }
    let ids = app.track_order();
    app.sync_routes_to_engine();
    let publishes = |app: &SlimphonicApp| app.audio.as_ref().unwrap().track_graph_publishes();
    let start = publishes(&app);
    let g = app.group_tracks(&[ids[0], ids[1]]).unwrap();
    assert_eq!(publishes(&app), start + 1, "one publish");
    let graph = app.audio.as_ref().unwrap().published_routes();
    assert!(graph.contains(&(ids[0], vec![g], false)), "{graph:?}");
    assert!(graph.contains(&(ids[1], vec![g], false)), "{graph:?}");
    assert!(graph.contains(&(g, vec![], true)), "{graph:?}");
    // The frame's own commit has nothing left to publish.
    app.sync_routes_to_engine();
    assert_eq!(publishes(&app), start + 1);

    // A drop out of the group: one publish, at the frame's commit.
    let slot = DropSlot::At {
        parent: None,
        before: Some(ids[2]),
    };
    assert!(app.drop_tracks(ids[1], slot));
    app.sync_routes_to_engine();
    assert_eq!(publishes(&app), start + 2);
    let graph = app.audio.as_ref().unwrap().published_routes();
    assert!(graph.contains(&(ids[1], vec![], true)), "{graph:?}");
}

/// The plan's acceptance checks over random sequences: group, ungroup
/// (reroute), drop, dissolve, delete a Group (ungrouping its tracks),
/// Add Automation, drops that link a free Automation track and undo never
/// break the hierarchy invariants or leave a track that
/// reached Master silent; undo restores hierarchy, routes and selection.
#[test]
fn random_grouping_sequences_keep_the_invariants_and_every_track_audible() {
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n.max(1) as u64) as usize
        }
    }
    fn reaches_master(app: &SlimphonicApp, id: u64) -> bool {
        let mut seen = vec![id];
        let mut stack = vec![id];
        while let Some(t) = stack.pop() {
            for e in routes(app, t) {
                match e.target {
                    RouteTarget::Master => return true,
                    RouteTarget::Track(next) if !seen.contains(&next) => {
                        if app.tracks.iter().any(|x| x.id == next) {
                            seen.push(next);
                            stack.push(next);
                        }
                    }
                    RouteTarget::Track(_) => {}
                }
            }
        }
        false
    }
    let mut rng = Rng(0x6e0c_7a11_d00d_0003);
    let mut linked_by_drop = 0;
    for round in 0..12 {
        let (mut app, _) = app_with(6);
        app.undo.undo_stack.clear();
        for step in 0..20 {
            let ids = app.track_order();
            let pick = |rng: &mut Rng| ids[rng.below(ids.len())];
            let snapshot = (app.track_order(), all_routes(&app), parents(&app));
            let audible: Vec<u64> = ids
                .iter()
                .copied()
                .filter(|&id| reaches_master(&app, id))
                .collect();
            let selection = app.selection.clone();
            match rng.below(8) {
                0 => {
                    let sel: Vec<u64> = (0..1 + rng.below(3)).map(|_| pick(&mut rng)).collect();
                    app.group_tracks(&sel);
                }
                1 => {
                    let sel = vec![pick(&mut rng)];
                    app.ungroup_tracks(&sel, LeaveMode::Reroute);
                }
                2 => {
                    let dragged = pick(&mut rng);
                    app.selection = Selection::single(dragged);
                    let row = pick(&mut rng);
                    let f = rng.below(100) as f32 / 100.0;
                    let slot = drop_slot_for(&app.tracks, &app.selection, dragged, row, f);
                    app.drop_tracks(dragged, slot);
                }
                3 => {
                    let id = pick(&mut rng);
                    if app.kind_of(id) == Some(TrackKind::Group) {
                        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
                        app.request_delete_tracks(&[idx]);
                        app.answer_delete(0);
                    }
                }
                4 => {
                    if !app.undo.undo_stack.is_empty() {
                        app.undo();
                        continue;
                    }
                }
                6 => {
                    app.add_automation_for(pick(&mut rng), true);
                }
                7 => {
                    // A free Automation track on some track's Volume (or
                    // on nothing), dropped onto a random row's middle:
                    // linked when that row is its parent-to-be.
                    let target = pick(&mut rng);
                    let id = {
                        let i = app.add_automation_track();
                        if rng.below(2) == 0 {
                            app.add_automation_target(
                                i,
                                crate::parameters::ParameterId::PluginParam(
                                    crate::parameters::ParameterOwner::TrackStrip(target),
                                    0,
                                ),
                            );
                        }
                        app.tracks[i].id
                    };
                    let row = pick(&mut rng);
                    let slot = drop_slot_for(&app.tracks, &app.selection, id, row, 0.5);
                    if app.drop_tracks(id, slot) && track(&app, id).linked_to.is_some() {
                        linked_by_drop += 1;
                    }
                }
                _ => {
                    let undo_depth = app.undo.undo_stack.len();
                    let sel = vec![pick(&mut rng)];
                    app.ungroup_tracks(&sel, LeaveMode::Reroute);
                    if app.undo.undo_stack.len() > undo_depth {
                        app.undo();
                        assert_eq!(
                            (app.track_order(), all_routes(&app), parents(&app)),
                            snapshot,
                            "round {round} step {step}: undo restores"
                        );
                        assert_eq!(app.selection, selection);
                    }
                }
            }
            app.dialogs.pending_delete = None;
            assert_eq!(
                track_hierarchy::check_invariants(&app.tracks),
                Ok(()),
                "round {round} step {step}"
            );
            for id in audible {
                if app.tracks.iter().any(|t| t.id == id) {
                    assert!(
                        reaches_master(&app, id),
                        "round {round} step {step}: track {id} went silent"
                    );
                }
            }
        }
    }
    assert!(linked_by_drop > 0, "the run links some drops");
}

fn state(app: &SlimphonicApp, id: u64) -> HeightState {
    track(app, id).height.state
}

fn set_state(app: &mut SlimphonicApp, id: u64, state: HeightState) {
    app.tracks
        .iter_mut()
        .find(|t| t.id == id)
        .unwrap()
        .height
        .state = state;
}

/// What each track draws as, from the app's own layout.
fn drawn(app: &mut SlimphonicApp) -> Vec<HeightState> {
    app.refresh_track_layout();
    (0..app.tracks.len())
        .map(|i| app.tracks_view.track_layout.row(i).unwrap().state)
        .collect()
}

/// Plan 2.1, default 7: the triangle folds a Group, its members storing
/// their heights and drawing Collapsed, and unfolds it, every height
/// back; one undo step per click. An empty Group doesn't fold.
#[test]
fn folding_a_group_stores_its_members_heights_one_undo_step_each() {
    use HeightState::*;
    let (mut app, ids) = app_with(4);
    let g = group(&mut app, &[ids[1], ids[2]]);
    set_state(&mut app, ids[1], Expanded);
    set_state(&mut app, ids[3], Expanded);
    let before: Vec<HeightState> = drawn(&mut app);
    assert!(app.toggle_fold(g));
    assert!(track(&app, g).folded);
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert_eq!(state(&app, ids[1]), Collapsed);
    assert_eq!(
        track(&app, ids[1]).height_before_fold.map(|h| h.state),
        Some(Expanded)
    );
    // Order: tracks 0, Group, 1, 2, 3.
    assert_eq!(
        drawn(&mut app),
        vec![Standard, Standard, Collapsed, Collapsed, Expanded]
    );
    assert!(app.toggle_fold(g));
    assert_eq!(app.undo.undo_stack.len(), 2);
    assert_eq!(drawn(&mut app), before);
    assert!(app.tracks.iter().all(|t| t.height_before_fold.is_none()));
    app.undo();
    assert!(track(&app, g).folded);
    assert_eq!(state(&app, ids[1]), Collapsed);
    app.undo();
    assert!(!track(&app, g).folded);
    assert_eq!(drawn(&mut app), before);

    // A Group holding nothing has nothing to fold.
    let empty_idx = app.add_group_track();
    let empty = app.tracks[empty_idx].id;
    app.undo.undo_stack.clear();
    assert!(!app.toggle_fold(empty));
    assert!(!track(&app, empty).folded);
    assert!(app.undo.undo_stack.is_empty());
    // Nor does a track holding nothing.
    assert!(!app.toggle_fold(ids[0]));
}

/// A track dragged out of a folded Group takes its own height back; one
/// dropped into a folded Group is folded away, its height kept for the
/// unfold. Both undo in one step.
#[test]
fn a_drop_out_of_a_folded_group_unfolds_the_track_and_one_into_it_folds() {
    use HeightState::*;
    let (mut app, ids) = app_with(5);
    let g = group(&mut app, &[ids[1], ids[2]]);
    set_state(&mut app, ids[1], Expanded);
    set_state(&mut app, ids[4], Expanded);
    assert!(app.toggle_fold(g));
    app.undo.undo_stack.clear();
    // Out, to the top level below the Group.
    let slot = DropSlot::At {
        parent: None,
        before: Some(ids[3]),
    };
    app.selection = Selection::None;
    assert!(app.drop_tracks(ids[1], slot));
    assert_eq!(parent(&app, ids[1]), None);
    assert_eq!(state(&app, ids[1]), Expanded);
    assert_eq!(track(&app, ids[1]).height_before_fold, None);
    // In, onto the folded Group's header.
    assert!(app.drop_tracks(ids[4], DropSlot::Into(g)));
    assert_eq!(parent(&app, ids[4]), Some(g));
    assert_eq!(state(&app, ids[4]), Collapsed);
    assert_eq!(
        track(&app, ids[4]).height_before_fold.map(|h| h.state),
        Some(Expanded)
    );
    let row = app.tracks.iter().position(|t| t.id == ids[4]).unwrap();
    assert_eq!(drawn(&mut app)[row], Collapsed);
    assert_eq!(app.undo.undo_stack.len(), 2);
    // Unfolding gives it its height back.
    assert!(app.toggle_fold(g));
    assert_eq!(state(&app, ids[4]), Expanded);
    app.undo();
    app.undo();
    assert_eq!(state(&app, ids[4]), Expanded);
    assert_eq!(parent(&app, ids[4]), None);
    app.undo();
    assert_eq!(parent(&app, ids[1]), Some(g));
    assert_eq!(state(&app, ids[1]), Collapsed, "folded away again");
    // Ungrouping a folded Group's member is a drop out too.
    assert!(app.ungroup_tracks(&[ids[1]], LeaveMode::Reroute));
    assert_eq!(state(&app, ids[1]), Expanded);
}

/// Plan 2.5 last bullet, with folding: an Instrument and its Linked
/// Automation Track collapse together from either one, and a folded
/// Group folds them away together.
#[test]
fn a_linked_automation_track_collapses_and_folds_with_its_parent() {
    use HeightState::*;
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0]]);
    let auto = app.add_automation_for(ids[0], true).unwrap();
    app.undo.undo_stack.clear();
    let row = |app: &SlimphonicApp, id: u64| app.tracks.iter().position(|t| t.id == id).unwrap();
    // Minus on the linked track collapses both, and vice versa.
    app.selection = Selection::single(auto);
    assert!(app.step_track_heights(&[auto], auto, HeightStep::Smaller));
    let d = drawn(&mut app);
    assert_eq!(
        (d[row(&app, ids[0])], d[row(&app, auto)]),
        (Collapsed, Collapsed)
    );
    assert!(app.step_track_heights(&[ids[0]], ids[0], HeightStep::Larger));
    let d = drawn(&mut app);
    assert_eq!(
        (d[row(&app, ids[0])], d[row(&app, auto)]),
        (Standard, Standard)
    );
    // Folding the Group folds both away; unfolding brings both back.
    assert!(app.toggle_fold(g));
    let d = drawn(&mut app);
    assert_eq!(
        (d[row(&app, ids[0])], d[row(&app, auto)]),
        (Collapsed, Collapsed)
    );
    assert!(app.toggle_fold(g));
    let d = drawn(&mut app);
    assert_eq!(
        (d[row(&app, ids[0])], d[row(&app, auto)]),
        (Standard, Standard)
    );
}

/// A track folds its Linked Automation Tracks the way a Group folds its
/// members: they draw Collapsed (the track itself unchanged), one undo
/// step per fold; a +/- on a folded-away linked track doesn't step its
/// parent; deleting the last linked track unfolds the parent, so the
/// next one added shows. A Bus folds its own the same way.
#[test]
fn a_track_folds_its_linked_automation_tracks() {
    use HeightState::*;
    let (mut app, ids) = app_with(3);
    let a1 = app.add_automation_for(ids[0], true).unwrap();
    let a2 = app.add_automation_for(ids[0], true).unwrap();
    let row = |app: &SlimphonicApp, id: u64| app.tracks.iter().position(|t| t.id == id).unwrap();
    app.undo.undo_stack.clear();
    let before = drawn(&mut app);

    assert!(!app.toggle_fold(ids[2]), "nothing linked: nothing to fold");
    assert!(app.undo.undo_stack.is_empty());

    assert!(app.toggle_fold(ids[0]));
    assert_eq!(app.undo.undo_stack.len(), 1);
    let d = drawn(&mut app);
    assert_eq!(
        (d[row(&app, ids[0])], d[row(&app, a1)], d[row(&app, a2)]),
        (Standard, Collapsed, Collapsed)
    );
    // The folded-away linked track's + steps nothing (it would step its parent).
    app.selection = Selection::single(a1);
    assert!(!app.step_track_heights(&[a1], a1, HeightStep::Larger));
    assert_eq!(state(&app, ids[0]), Standard);

    app.undo();
    assert!(!track(&app, ids[0]).folded);
    assert_eq!(drawn(&mut app), before);
    app.redo();
    assert!(track(&app, ids[0]).folded);

    // A Bus folds its own Linked Automation Track too.
    let b = app.add_automation_for(ids[1], true).unwrap();
    assert!(app.toggle_fold(ids[1]));
    assert_eq!(drawn(&mut app)[row(&app, b)], Collapsed);

    // Deleting every linked track leaves nothing folded away.
    app.delete_tracks(&[a1, a2], false);
    assert!(!track(&app, ids[0]).folded, "holds nothing, so unfolded");
    let a3 = app.add_automation_for(ids[0], true).unwrap();
    assert_eq!(
        drawn(&mut app)[row(&app, a3)],
        Standard,
        "the new one shows"
    );
}

/// One frame with Ctrl/Cmd+0 pressed, a focused text field in it when
/// `typing` (focused the frame before, as a click would).
fn press_ctrl_0(app: &mut SlimphonicApp, ctx: &egui::Context, typing: bool) {
    let mut text = String::new();
    let mut run = |app: &mut SlimphonicApp, events: Vec<egui::Event>, first: bool| {
        let input = egui::RawInput {
            events,
            modifiers: egui::Modifiers::COMMAND,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            if typing {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let field = ui.text_edit_singleline(&mut text);
                    if first {
                        field.request_focus();
                    }
                });
            }
            app.handle_fixed_keys(ctx);
        });
    };
    run(app, Vec::new(), true);
    run(
        app,
        vec![egui::Event::Key {
            key: egui::Key::Num0,
            physical_key: Some(egui::Key::Num0),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
        false,
    );
}

/// Plan 2.5: Ctrl+0 unfolds every Group and puts every track at
/// Standard, one undo step; nothing (no undo step) when that is already
/// so, and nothing while typing.
#[test]
fn ctrl_0_resets_every_height_and_unfolds_as_one_undo_step() {
    use HeightState::*;
    let (mut app, ids) = app_with(5);
    let g = group(&mut app, &[ids[1], ids[2]]);
    set_state(&mut app, ids[1], Expanded);
    assert!(app.toggle_fold(g));
    set_state(&mut app, ids[0], Collapsed);
    set_state(&mut app, ids[3], Expanded);
    set_state(&mut app, g, Expanded);
    app.undo.undo_stack.clear();
    let ctx = egui::Context::default();
    let before = drawn(&mut app);

    press_ctrl_0(&mut app, &ctx, true);
    assert!(app.undo.undo_stack.is_empty(), "ignored while typing");
    assert!(track(&app, g).folded);

    press_ctrl_0(&mut app, &ctx, false);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    assert!(app.tracks.iter().all(|t| !t.folded));
    assert!(app.tracks.iter().all(|t| t.height_before_fold.is_none()));
    assert_eq!(drawn(&mut app), vec![Standard; 6]);
    // Already all Standard: nothing, no undo step.
    press_ctrl_0(&mut app, &ctx, false);
    assert_eq!(app.undo.undo_stack.len(), 1);
    app.undo();
    assert!(track(&app, g).folded);
    assert_eq!(drawn(&mut app), before);
    assert_eq!(
        track(&app, ids[1]).height_before_fold.map(|h| h.state),
        Some(Expanded)
    );
}

#[test]
fn a_folded_group_that_loses_its_only_member_unfolds() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[1]]);
    assert!(app.toggle_fold(g));
    assert!(app.tracks.iter().find(|t| t.id == g).unwrap().folded);
    let slot = DropSlot::At {
        parent: None,
        before: None,
    };
    assert!(app.drop_tracks(ids[1], slot));
    assert!(
        !app.tracks.iter().find(|t| t.id == g).unwrap().folded,
        "an empty Group has nothing folded away"
    );
    // The next track dropped in stays visible.
    assert!(app.drop_tracks(ids[0], DropSlot::Into(g)));
    let layout = &app.tracks_view.track_layout;
    let row = layout.rows().iter().find(|r| r.id == ids[0]).unwrap();
    assert_eq!(row.state, crate::track_layout::HeightState::Standard);
}

/// Bram's crash (2026-10-18): an instrument dropped on a Group turned it
/// into an Instrument track still holding its members, and the next
/// hierarchy check (on deleting it) panicked. Loading an instrument onto a
/// Group or Bus is refused and changes nothing.
#[test]
fn an_instrument_is_never_loaded_onto_a_group_or_bus() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0]]);
    for target in [g, ids[1]] {
        let idx = app.tracks.iter().position(|t| t.id == target).unwrap();
        let kind = app.tracks[idx].kind;
        app.change_instrument_to_clap_plugin(idx, std::path::Path::new("x.clap"), "x", "X");
        assert_eq!(app.tracks[idx].kind, kind, "still a {kind:?}");
        assert!(app.undo.undo_stack.is_empty(), "no undo step for a refusal");
        assert_eq!(
            crate::track_hierarchy::check_invariants(&app.tracks),
            Ok(())
        );
    }
}

/// Deleting a Group while a member's editor is open: the member's removal
/// waits a frame for its window to close, and the Group's must wait behind
/// it, or the member is left pointing at a missing parent (a hierarchy
/// panic in debug builds).
#[test]
fn deleting_a_group_whose_member_has_its_editor_open_keeps_the_hierarchy() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0], ids[2]]);
    let member = app.tracks.iter().position(|t| t.id == ids[2]).unwrap();
    app.tracks[member].view.show_editor = true;
    let doomed = crate::track_hierarchy::close_over_subtrees(&app.tracks, &[g]);
    app.delete_tracks(&doomed, false);
    assert!(app.tracks.iter().any(|t| t.id == g), "the Group waits too");
    // The next frame finishes them, in order.
    for id in std::mem::take(&mut app.pending_track_removal) {
        if let Some(idx) = app.tracks.iter().position(|t| t.id == id) {
            app.finish_remove_track(idx);
        }
    }
    for id in doomed {
        assert!(app.tracks.iter().all(|t| t.id != id), "{id} deleted");
    }
    assert_eq!(
        crate::track_hierarchy::check_invariants(&app.tracks),
        Ok(())
    );
}

/// An instrument dropped on a Group (Bram, 2026-10-18): a new Instrument
/// track playing it becomes the Group's last member, routed into it, and
/// the Group stays a Group; one Ctrl+Z takes it all back.
#[test]
fn an_instrument_dropped_on_a_group_becomes_a_new_member() {
    let (mut app, ids) = app_with(3);
    let g = group(&mut app, &[ids[0], ids[2]]);
    let before = app.tracks.len();
    let source = crate::plugin_source::PluginSource::clap(
        &crate::bundled_triadic_synth_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
    );
    let idx = app
        .add_instrument_into_group(g, &source, "Triadic Synth")
        .expect("a new track");
    let new = app.tracks[idx].id;
    assert_eq!(app.tracks[idx].kind, TrackKind::Instrument);
    assert_eq!(parent(&app, new), Some(g));
    assert_eq!(
        crate::track_hierarchy::children_of(&app.tracks, g).last(),
        Some(&new),
        "the last member"
    );
    assert_eq!(
        routes(&app, new),
        vec![to(g, 100.0)],
        "routed into the Group"
    );
    assert_eq!(track(&app, g).kind, TrackKind::Group);
    assert_eq!(
        crate::track_hierarchy::check_invariants(&app.tracks),
        Ok(())
    );
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    app.undo();
    assert_eq!(app.tracks.len(), before);
    assert!(app.tracks.iter().all(|t| t.id != new));
}
