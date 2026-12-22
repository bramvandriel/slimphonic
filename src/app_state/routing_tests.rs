//! The routing view: what the engine is handed equals what the song stores while it is
//! healthy, the view resolves only when its inputs change, and a loop in memory never reaches
//! the engine.

use std::sync::Arc;

use super::resolves;
use crate::app_bus_hardware::BusChild;
use crate::{AnyPluginInfo, InstrumentKind, RouteTarget, SlimphonicApp};

/// One track as the engine is staged with it: its id, the tracks it feeds with their gains,
/// whether it goes to Master and at what gain.
type Staged = (u64, Vec<(u64, f32)>, bool, f32);

fn gate() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

fn master_at(gain: f32) -> crate::RouteEdge {
    crate::RouteEdge {
        target: RouteTarget::Master,
        gain,
    }
}

fn id(app: &SlimphonicApp, index: usize) -> u64 {
    app.tracks[index].id
}

/// What the engine's tracks are staged with now.
fn staged(app: &SlimphonicApp) -> Vec<Staged> {
    app.stage_routes();
    app.tracks
        .iter()
        .map(|t| {
            let (to, master, gain) = t.track.staged_edges();
            (t.id, to, master, gain)
        })
        .collect()
}

/// The routes as the stored `route_targets` say, the way `stage_routes` read them before the
/// view existed: stored edges to tracks that exist, then the take feed; an Output Bus sends to
/// its hardware only.
fn stored_reference(app: &SlimphonicApp) -> Vec<Staged> {
    app.tracks
        .iter()
        .map(|t| {
            let hardware = t.sends_to_hardware();
            let master = t
                .route_targets
                .iter()
                .find(|e| e.target == RouteTarget::Master)
                .filter(|_| !hardware);
            let to = t
                .route_targets
                .iter()
                .copied()
                .chain(t.take_feed_edge())
                .filter(|_| !hardware)
                .filter_map(|e| match e.target {
                    RouteTarget::Track(to) if app.tracks.iter().any(|x| x.id == to) => {
                        Some((to, e.gain))
                    }
                    _ => None,
                })
                .collect();
            (t.id, to, master.is_some(), master.map_or(100.0, |e| e.gain))
        })
        .collect()
}

/// A take track feeding bus 0 (a link the hierarchy repair would not keep: no undo after it).
fn add_take_feed(app: &mut SlimphonicApp) {
    app.add_track(InstrumentKind::Bus);
    let take = app.tracks.len() - 1;
    app.tracks[take].bus_child = Some(BusChild::Take);
    app.tracks[take].linked_to = Some(id(app, 0));
}

/// Buses 0 and 1 send to each other's neighbours with gains, 2 and 3 are in a Group, a gate on
/// bus 1 listens to bus 0. Returns the app and the Group's index.
fn healthy_song() -> (SlimphonicApp, usize) {
    let mut app = SlimphonicApp::for_test();
    for _ in 0..4 {
        app.add_track(InstrumentKind::Bus);
    }
    let (a, b, c, d) = (id(&app, 0), id(&app, 1), id(&app, 2), id(&app, 3));
    assert!(app.connect_route(a, RouteTarget::Track(b), 50.0));
    app.tracks[0].route_targets[0].gain = 80.0;
    app.add_effect_to_chain(&app.tracks[1].track.clone().effects, &gate());
    app.tracks[1].track.effects.snapshot()[0]
        .set_live(crate::effects::SlotInput::Sidechain, Some(a));
    let group = app
        .group_tracks(&[c, d])
        .expect("two top-level buses group");
    let group_index = app.tracks.iter().position(|t| t.id == group);
    (app, group_index.expect("the Group is in the song"))
}

#[test]
fn the_published_graph_equals_the_stored_routes_in_a_healthy_song() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group) = healthy_song();
        add_take_feed(&mut app);
        let members: Vec<usize> = (0..app.tracks.len())
            .filter(|&i| app.tracks[i].parent_id == Some(id(&app, group)))
            .collect();
        let (first, second) = (members[0], members[1]);
        // A member with a send to Master beside its Group cable, one that stores only a Master
        // cable, and a third with no cable at all.
        app.tracks[first].route_targets.push(master_at(70.0));
        app.tracks[second].route_targets = vec![master_at(100.0)];
        app.add_track(InstrumentKind::Bus);
        let loose = app.tracks.len() - 1;
        app.tracks[loose].route_targets.clear();
        app.tracks[loose].parent_id = Some(id(&app, group));
        assert!(app.tracks[group].route_targets.len() <= 1);
        assert!(
            app.tracks.iter().any(|t| t.parent_id.is_some()),
            "the song has a Group with members"
        );
        assert!(
            app.tracks.iter().any(|t| t.take_feed_edge().is_some()),
            "the song has a take feed"
        );
        assert_eq!(staged(&app), stored_reference(&app));
    });
}

#[test]
fn a_grouped_track_with_a_parallel_master_send_keeps_both() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group) = healthy_song();
        let member = (0..app.tracks.len())
            .find(|&i| app.tracks[i].parent_id == Some(id(&app, group)))
            .expect("the Group has a member");
        app.tracks[member].route_targets.push(master_at(70.0));
        let published = staged(&app);
        assert_eq!(published, stored_reference(&app));
        let (_, to, master, gain) = &published[member];
        assert_eq!((to.len(), *master, *gain), (1, true, 70.0));
    });
}

#[test]
fn a_member_with_only_a_master_cable_still_plays_to_master() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group) = healthy_song();
        let member = (0..app.tracks.len())
            .find(|&i| app.tracks[i].parent_id == Some(id(&app, group)))
            .expect("the Group has a member");
        app.tracks[member].route_targets = vec![master_at(100.0)];
        let published = staged(&app);
        assert_eq!(published, stored_reference(&app));
        let (_, to, master, _) = &published[member];
        assert!(to.is_empty() && *master);
    });
}

#[test]
fn the_view_is_recomputed_only_when_its_inputs_change() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group) = healthy_song();
        staged(&app);
        let settled = resolves();
        staged(&app);
        staged(&app);
        assert_eq!(resolves(), settled, "two publishes without an edit");

        let one_more = |app: &mut SlimphonicApp, what: &str, edit: &dyn Fn(&mut SlimphonicApp)| {
            let before = resolves();
            edit(app);
            staged(app);
            staged(app);
            assert_eq!(resolves(), before + 1, "{what}");
            assert_eq!(staged(app), stored_reference(app), "{what}");
        };
        one_more(&mut app, "a gain edit", &|a| {
            a.tracks[0].route_targets[0].gain = 30.0
        });
        one_more(&mut app, "a new cable", &|a| {
            let to = id(a, group);
            a.tracks[0].route_targets.push(crate::RouteEdge {
                target: RouteTarget::Track(to),
                gain: 100.0,
            });
        });
        one_more(&mut app, "a parent change", &|a| {
            a.tracks[0].parent_id = Some(id(a, group))
        });
        one_more(&mut app, "a slot pick", &|a| {
            a.tracks[1].track.effects.snapshot()[0]
                .set_live(crate::effects::SlotInput::Sidechain, None)
        });
        one_more(&mut app, "a rename", &|a| {
            a.tracks[0].name = "Renamed".to_string()
        });
    });
}

#[test]
fn an_in_memory_three_track_loop_is_cut_before_it_is_published() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        for _ in 0..3 {
            app.add_track(InstrumentKind::Bus);
        }
        let ids: Vec<u64> = (0..3).map(|i| id(&app, i)).collect();
        for i in 0..3 {
            app.tracks[i].route_targets = vec![crate::RouteEdge {
                target: RouteTarget::Track(ids[(i + 1) % 3]),
                gain: 100.0,
            }];
        }
        let highest = *ids.iter().max().unwrap();
        for (track, to, _, _) in staged(&app) {
            assert_eq!(
                to.is_empty(),
                track == highest,
                "only the highest id's cable is cut"
            );
        }
        assert_eq!(
            app.tracks
                .iter()
                .filter(|t| !t.route_targets.is_empty())
                .count(),
            3
        );
    });
}

#[test]
fn undo_brings_the_view_back() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _) = healthy_song();
        let before = staged(&app);
        app.push_app_undo();
        app.tracks[0].route_targets[0].gain = 20.0;
        assert_ne!(staged(&app), before);
        app.undo();
        assert_eq!(staged(&app), before);
        assert_eq!(staged(&app), stored_reference(&app));
    });
}

const SIDECHAIN: crate::effects::SlotInput = crate::effects::SlotInput::Sidechain;
const MIDI: crate::effects::SlotInput = crate::effects::SlotInput::Midi;

/// Buses A, B, C with A -> B -> C stored and a gate on A whose sidechain pick is C: the tap
/// C -> A would close the loop, so the resolver cuts it.
fn a_sidechain_that_closes_a_loop() -> (SlimphonicApp, [u64; 3], Arc<crate::effects::EffectSlot>) {
    let mut app = SlimphonicApp::for_test();
    for _ in 0..3 {
        app.add_track(InstrumentKind::Bus);
    }
    let ids = [id(&app, 0), id(&app, 1), id(&app, 2)];
    assert!(app.connect_route(ids[0], RouteTarget::Track(ids[1]), 100.0));
    assert!(app.connect_route(ids[1], RouteTarget::Track(ids[2]), 100.0));
    app.add_effect_to_chain(&app.tracks[0].track.clone().effects, &gate());
    let slot = app.tracks[0].track.effects.snapshot()[0].clone();
    slot.set_source(SIDECHAIN, Some(ids[2]));
    (app, ids, slot)
}

#[test]
fn a_pick_is_chosen_first_and_in_effect_after_the_publish() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _) = healthy_song();
        let b = id(&app, 1);
        let slot = app.tracks[1].track.effects.snapshot()[0].clone();
        slot.set_source(SIDECHAIN, None);
        app.stage_routes();
        assert_eq!(slot.sidechain_source(), None);
        let c = id(&app, 2);
        slot.set_source(SIDECHAIN, Some(c));
        assert_eq!(slot.chosen(SIDECHAIN), Some(c));
        assert_eq!(slot.sidechain_source(), None, "not yet published");
        app.stage_routes();
        assert_eq!(slot.sidechain_source(), Some(c));
        assert_ne!(b, c);
        app.graceful_shutdown_plugins();
    });
}

fn follows_sidechain(slot: &crate::effects::EffectSlot) -> f32 {
    crate::effects::find_control(
        &slot.controls,
        crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM,
    )
    .expect("the Gate's hidden Sidechain param")
    .value
    .get()
}

#[test]
fn a_slot_rebuilt_while_its_pick_is_cut_does_not_listen_to_a_silent_sidechain() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, [a, ..], slot) = a_sidechain_that_closes_a_loop();
        app.stage_routes();
        slot.follow_sidechain(true);
        app.reload_effect(crate::EffectChainId::Track(a), slot.id);
        let rebuilt = app.tracks[0].track.effects.snapshot()[0].clone();
        assert!(!Arc::ptr_eq(&rebuilt, &slot));
        assert!(rebuilt.chosen(SIDECHAIN).is_some(), "the pick is kept");
        assert_eq!(rebuilt.sidechain_source(), None);
        assert_eq!(follows_sidechain(&rebuilt), 0.0);
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn a_rebuilt_slot_with_a_pick_in_effect_follows_it_after_the_publish() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _) = healthy_song();
        let (a, b) = (id(&app, 0), id(&app, 1));
        let slot = app.tracks[1].track.effects.snapshot()[0].clone();
        app.stage_routes();
        assert_eq!(follows_sidechain(&slot), 1.0);
        app.reload_effect(crate::EffectChainId::Track(b), slot.id);
        let rebuilt = app.tracks[1].track.effects.snapshot()[0].clone();
        assert!(!Arc::ptr_eq(&rebuilt, &slot));
        assert_eq!(rebuilt.sidechain_source(), Some(a));
        assert_eq!(follows_sidechain(&rebuilt), 1.0);
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn the_in_effect_source_is_set_only_when_it_changes() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Bus);
        app.tracks[0].kind = crate::TrackKind::Instrument;
        let own = id(&app, 0);
        app.add_effect_to_chain(&app.tracks[0].track.clone().effects, &gate());
        let slot = app.tracks[0].track.effects.snapshot()[0].clone();
        let epoch = || slot.midi_epoch.load(std::sync::atomic::Ordering::Relaxed);
        let before = epoch();
        slot.set_source(MIDI, Some(own));
        for _ in 0..10 {
            app.stage_routes();
        }
        assert_eq!(slot.midi_source(), Some(own));
        assert_eq!(epoch(), before + 1, "one set for ten publishes");
        slot.set_source(MIDI, None);
        app.stage_routes();
        assert_eq!(epoch(), before + 2);
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn a_stored_sidechain_that_would_close_a_loop_is_chosen_but_not_in_effect() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, [a, b, c], slot) = a_sidechain_that_closes_a_loop();
        app.stage_routes();
        assert_eq!(slot.chosen(SIDECHAIN), Some(c));
        assert_eq!(slot.sidechain_source(), None, "the audio thread hears none");
        let picks = crate::ui::effects_ui::sidechain_picks(&app);
        let reason = picks
            .unresolved
            .iter()
            .find(|(slot_id, kind, _)| *slot_id == slot.id && *kind == SIDECHAIN)
            .map(|(_, _, why)| why.as_str());
        assert_eq!(reason, Some("would close a loop"));
        // Removing the other cable of the loop puts the pick in effect, with no new pick.
        assert!(app.remove_route(a, RouteTarget::Track(b)));
        app.stage_routes();
        assert_eq!(slot.sidechain_source(), Some(c));
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn saving_writes_the_chosen_pick_not_the_one_in_effect() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, [_, _, c], slot) = a_sidechain_that_closes_a_loop();
        app.stage_routes();
        assert_eq!(slot.sidechain_source(), None);
        let dir = test_tmp::TestDir::new("chosen_pick");
        app.save_project_as(dir.join("song")).expect("save as");

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.join("song")).expect("open");
        let again = reopened.tracks[0].track.effects.snapshot()[0].clone();
        assert_eq!(again.chosen(SIDECHAIN), Some(c));
        app.graceful_shutdown_plugins();
        reopened.graceful_shutdown_plugins();
    });
}

#[test]
fn a_midi_pick_stays_when_its_cable_goes_and_returns_with_it() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("midi_cable_goes");
        let (mut app, ids) = song_with_gate_picking_the_first(&dir);
        let [a, b] = ids;
        let slot = app.tracks[1].track.effects.snapshot()[0].clone();
        app.stage_routes();
        assert_eq!(slot.midi_source(), Some(a));
        assert_eq!(app.tracks[0].track.note_listeners(), 1);

        assert!(app.remove_route(a, RouteTarget::Track(b)));
        app.stage_routes();
        assert_eq!(slot.chosen(MIDI), Some(a), "the pick is kept");
        assert_eq!(slot.midi_source(), None, "and not in effect");
        assert_eq!(app.tracks[0].track.note_listeners(), 0);
        let view = app.routing.borrow();
        let said = view.unresolved_for(RouteTarget::Track(b)).any(|(u, text)| {
            matches!(u.what, crate::collab::resolve::Reference::MidiSource { .. })
                && text.contains("no longer routes here")
        });
        assert!(said, "the picker is told why");
        drop(view);

        // Saved and reopened while the cable is gone, the pick is still there.
        app.save_project_as(dir.to_path_buf()).expect("save");
        let mut reopened = open_in(&dir);
        let again = reopened.tracks[1].track.effects.snapshot()[0].clone();
        reopened.stage_routes();
        assert_eq!(again.chosen(MIDI), Some(a));
        assert_eq!(again.midi_source(), None);
        reopened.graceful_shutdown_plugins();

        assert!(app.connect_route(a, RouteTarget::Track(b), 100.0));
        app.stage_routes();
        assert_eq!(slot.midi_source(), Some(a), "back with the cable, no click");
        assert_eq!(app.tracks[0].track.note_listeners(), 1);
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn deleting_the_source_track_still_clears_the_pick_with_its_warning() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, [_, _, c], slot) = a_sidechain_that_closes_a_loop();
        app.stage_routes();
        let index = app.tracks.iter().position(|t| t.id == c).unwrap();
        app.remove_track(index);
        assert_eq!(slot.chosen(SIDECHAIN), None);
        let message = app.status.text().unwrap_or_default().to_string();
        assert!(message.contains("Sidechain source for"), "{message}");
        app.graceful_shutdown_plugins();
    });
}

/// Cuts a track's Lane piece in half (the track does not load); returns the healthy text.
fn damage_lane(dir: &test_tmp::TestDir, id: u64) -> String {
    let lane = dir.join(crate::project::pieces::lane_file(id));
    let healthy = std::fs::read_to_string(&lane).unwrap();
    std::fs::write(&lane, &healthy[..healthy.len() / 2]).unwrap();
    healthy
}

/// An instrument track routed into a Bus whose gate picks that track for its sidechain and
/// its notes, saved in `dir`.
fn song_with_gate_picking_the_first(dir: &test_tmp::TestDir) -> (SlimphonicApp, [u64; 2]) {
    let mut app = SlimphonicApp::for_test();
    for _ in 0..2 {
        app.add_track(InstrumentKind::Bus);
    }
    let ids = [id(&app, 0), id(&app, 1)];
    app.tracks[0].kind = crate::TrackKind::Instrument;
    assert!(app.connect_route(ids[0], RouteTarget::Track(ids[1]), 100.0));
    app.add_effect_to_chain(&app.tracks[1].track.clone().effects, &gate());
    let slot = app.tracks[1].track.effects.snapshot()[0].clone();
    slot.set_source(SIDECHAIN, Some(ids[0]));
    slot.set_source(MIDI, Some(ids[0]));
    app.save_project_as(dir.to_path_buf()).expect("save");
    (app, ids)
}

fn open_in(dir: &test_tmp::TestDir) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.open_project(dir.to_path_buf()).expect("open");
    app
}

#[test]
fn a_sidechain_pick_of_a_missing_track_survives_open_and_save_and_returns() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("sidechain_missing");
        let (app, ids) = song_with_gate_picking_the_first(&dir);
        let healthy = damage_lane(&dir, ids[0]);

        let mut waiting = open_in(&dir);
        assert_eq!(waiting.tracks.len(), 1);
        let slot = waiting.tracks[0].track.effects.snapshot()[0].clone();
        waiting.stage_routes();
        assert_eq!(slot.chosen(SIDECHAIN), Some(ids[0]));
        assert_eq!(
            slot.sidechain_source(),
            None,
            "nothing listens to a missing track"
        );
        assert_eq!(follows_sidechain(&slot), 0.0);
        waiting
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");

        std::fs::write(dir.join(crate::project::pieces::lane_file(ids[0])), healthy).unwrap();
        let back = open_in(&dir);
        let slot = back.tracks[1].track.effects.snapshot()[0].clone();
        back.stage_routes();
        assert_eq!(slot.sidechain_source(), Some(ids[0]), "back with no edit");
        for mut app in [app, waiting, back] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_waiting_sidechain_pick_survives_open_and_save() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("sidechain_saved");
        let (app, ids) = song_with_gate_picking_the_first(&dir);
        damage_lane(&dir, ids[0]);
        let sound = dir.join(crate::project::pieces::sound_file(ids[1]));
        // The pick as the piece stores it: the key and the id after it.
        let pick = |text: &str| {
            let at = text
                .find("sidechain_source_track_id")
                .expect("the key is written");
            text[at..].chars().take(60).collect::<String>()
        };
        let before = pick(&std::fs::read_to_string(&sound).unwrap());
        assert!(before.contains(&ids[0].to_string()), "{before}");

        let mut waiting = open_in(&dir);
        waiting
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        // Only the pick is compared: load turns the hidden "follows the pick" parameter off.
        assert_eq!(pick(&std::fs::read_to_string(&sound).unwrap()), before);
        for mut app in [app, waiting] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_midi_pick_of_a_missing_track_is_not_cleared_by_the_cable_rule() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("midi_missing");
        let (app, ids) = song_with_gate_picking_the_first(&dir);
        let healthy = damage_lane(&dir, ids[0]);

        let waiting = open_in(&dir);
        let slot = waiting.tracks[0].track.effects.snapshot()[0].clone();
        waiting.stage_routes();
        // The rule clears a pick whose source is here and does not route to the owner (see
        // `a_midi_pick_stays_when_its_cable_goes_and_returns_with_it`); a source that is not here is
        // waiting, not unrouted.
        assert_eq!(slot.chosen(MIDI), Some(ids[0]));
        assert_eq!(slot.midi_source(), None);

        std::fs::write(dir.join(crate::project::pieces::lane_file(ids[0])), healthy).unwrap();
        let back = open_in(&dir);
        let slot = back.tracks[1].track.effects.snapshot()[0].clone();
        back.stage_routes();
        assert_eq!(slot.midi_source(), Some(ids[0]));
        for mut app in [app, waiting, back] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_healthy_song_opens_with_no_routing_warning_and_the_same_published_graph() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _) = healthy_song();
        let before = staged(&app);
        let dir = test_tmp::TestDir::new("healthy_open");
        app.save_project_as(dir.to_path_buf()).expect("save");
        let reopened = open_in(&dir);
        assert_eq!(staged(&reopened), before);
        let message = reopened.status.text().unwrap_or_default().to_string();
        assert!(!message.contains("not in effect"), "{message}");
        assert!(!message.contains("route"), "{message}");
        for mut app in [app, reopened] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn the_removed_set_is_reset_by_new_and_by_opening_another_song() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("removed_reset");
        let other = test_tmp::TestDir::new("removed_reset_other");
        let (app, ids) = song_with_gate_picking_the_first(&dir);
        let mut second = SlimphonicApp::for_test();
        second.add_track(InstrumentKind::Bus);
        second.save_project_as(other.to_path_buf()).expect("save");
        for file in [
            crate::project::pieces::sound_file(ids[0]),
            crate::project::pieces::lane_file(ids[0]),
        ] {
            let bytes = std::fs::read(dir.join(&file)).unwrap();
            std::fs::write(
                dir.join(&file),
                crate::project::pieces::tombstone(&bytes).unwrap(),
            )
            .unwrap();
        }

        // A cable to the tombstoned track reads "removed"; to any other missing id, "waiting".
        let reads = |app: &SlimphonicApp, to: u64| {
            let owner = app.tracks[0].id;
            app.routing_view()
                .unresolved_for(RouteTarget::Track(owner))
                .find(|(u, _)| u.target == to)
                .map(|(_, why)| why)
        };
        let cable = |app: &mut SlimphonicApp, to: u64| {
            app.tracks[0].route_targets.push(crate::RouteEdge {
                target: RouteTarget::Track(to),
                gain: 50.0,
            });
        };
        let mut opened = open_in(&dir);
        cable(&mut opened, ids[0]);
        assert_eq!(reads(&opened, ids[0]).as_deref(), Some("removed"));
        opened
            .open_project(other.to_path_buf())
            .expect("open another");
        cable(&mut opened, ids[0]);
        assert_eq!(
            reads(&opened, ids[0]),
            Some(format!("waiting for track {}", ids[0]))
        );

        let mut again = open_in(&dir);
        again.reset_to_blank_project();
        again.add_track(InstrumentKind::Bus);
        cable(&mut again, ids[0]);
        assert_eq!(
            reads(&again, ids[0]),
            Some(format!("waiting for track {}", ids[0]))
        );
        for mut app in [app, second, opened, again] {
            app.graceful_shutdown_plugins();
        }
    });
}

/// A bus carrying a MIDI pick of a note track `a` through the cable a -> b, and a -> b -> c -> a
/// closing a loop so that the cable c -> a is the one cut (the highest id leaves).
fn a_pick_behind_a_cable_the_view_cuts(
) -> (SlimphonicApp, Arc<crate::effects::EffectSlot>, [u64; 3]) {
    let mut app = SlimphonicApp::for_test();
    for _ in 0..3 {
        app.add_track(InstrumentKind::Bus);
    }
    let mut ids = [id(&app, 0), id(&app, 1), id(&app, 2)];
    ids.sort_unstable();
    let [x, y, z] = ids;
    // The cable the cut takes is the one leaving the highest id: z -> x. The pick sits on x's
    // gate and names z, whose only cable to x is that one.
    for t in &mut app.tracks {
        t.route_targets.clear();
    }
    let at = |app: &SlimphonicApp, i: u64| app.tracks.iter().position(|t| t.id == i).unwrap();
    for (from, to) in [(x, y), (y, z), (z, x)] {
        let i = at(&app, from);
        app.tracks[i].route_targets.push(crate::RouteEdge {
            target: RouteTarget::Track(to),
            gain: 100.0,
        });
    }
    let xi = at(&app, x);
    let zi = at(&app, z);
    app.tracks[zi].kind = crate::TrackKind::Instrument;
    app.add_effect_to_chain(&app.tracks[xi].track.clone().effects, &gate());
    let slot = app.tracks[xi].track.effects.snapshot()[0].clone();
    slot.set_source(MIDI, Some(z));
    (app, slot, ids)
}

#[test]
fn a_midi_pick_behind_a_cut_cable_is_not_a_note_listener() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, slot, [_, _, z]) = a_pick_behind_a_cable_the_view_cuts();
        app.stage_routes();
        let zi = app.tracks.iter().position(|t| t.id == z).unwrap();
        assert_eq!(slot.chosen(MIDI), Some(z), "the pick is not cleared");
        assert_eq!(slot.midi_source(), None);
        assert_eq!(app.tracks[zi].track.note_listeners(), 0);
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn the_summary_counts_a_cut_cable_once() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _, _) = a_pick_behind_a_cable_the_view_cuts();
        let dir = test_tmp::TestDir::new("summary_once");
        app.save_project_as(dir.to_path_buf()).expect("save");
        let reopened = open_in(&dir);
        let message = reopened.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains("1 cable(s) or source pick(s)"),
            "{message}"
        );
        for mut app in [app, reopened] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_loaded_slot_with_no_pick_never_listens_to_a_silent_sidechain() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("follow_no_pick");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Bus);
        app.add_effect_to_chain(&app.tracks[0].track.clone().effects, &gate());
        let slot = app.tracks[0].track.effects.snapshot()[0].clone();
        assert_eq!(slot.chosen(SIDECHAIN), None);
        slot.follow_sidechain(true);
        app.save_project_as(dir.to_path_buf()).expect("save");

        let reopened = open_in(&dir);
        let again = reopened.tracks[0].track.effects.snapshot()[0].clone();
        reopened.stage_routes();
        assert_eq!(follows_sidechain(&again), 0.0);
        assert_eq!(again.sidechain_source(), None);
        for mut app in [app, reopened] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_master_slot_can_pick_a_reference_as_its_sidechain_source() {
    let mut app = SlimphonicApp::for_test();
    let song = app.add_track(InstrumentKind::Sampler);
    let reference = app.add_track(InstrumentKind::Reference);
    app.add_effect_to_chain(&app.tracks[song].track.clone().effects, &gate());
    let slot = app.tracks[song].track.effects.snapshot()[0].clone();
    let reference_id = id(&app, reference);

    assert!(
        app.routes_between(reference_id, RouteTarget::Master),
        "the computed cable"
    );
    app.add_slot_route(SIDECHAIN, &slot, RouteTarget::Master, reference_id);
    assert_eq!(slot.chosen(SIDECHAIN), Some(reference_id));
    assert!(
        app.tracks[reference].route_targets.is_empty(),
        "no cable was stored for it"
    );
    // A track's own slot does not take a reference: no cable can end there.
    slot.set_live(SIDECHAIN, None);
    let own = RouteTarget::Track(id(&app, song));
    app.add_slot_route(SIDECHAIN, &slot, own, reference_id);
    assert_eq!(slot.chosen(SIDECHAIN), None);
}

#[test]
fn a_reference_round_trips_through_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("reference_round_trip");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Sampler);
        let reference = app.add_track(InstrumentKind::Reference);
        app.tracks[reference].track.set_input_gain(80.0);
        let reference_id = id(&app, reference);
        app.save_project_as(dir.to_path_buf()).expect("save");

        let json = std::fs::read_to_string(dir.join("project.json")).unwrap_or_default();
        let back = open_in(&dir);
        let at = back
            .tracks
            .iter()
            .position(|t| t.id == reference_id)
            .expect("reopened");
        assert_eq!(back.tracks[at].kind, crate::TrackKind::Reference, "{json}");
        assert!(back.tracks[at].route_targets.is_empty());
        assert_eq!(back.tracks[at].track.input_gain(), 80.0);
        back.stage_routes();
        let (_, master, gain) = back.tracks[at].track.staged_edges();
        assert_eq!((master, gain), (true, 0.0));
        for mut app in [app, back] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn stored_cables_on_a_reference_are_dropped_on_load_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("reference_stored_cable");
        let mut app = SlimphonicApp::for_test();
        let reference = app.add_track(InstrumentKind::Reference);
        app.tracks[reference].route_targets.push(master_at(100.0));
        app.save_project_as(dir.to_path_buf()).expect("save");
        let back = open_in(&dir);
        assert!(back.tracks[reference].route_targets.is_empty());
        let text = back.status.text().unwrap_or_default();
        assert_eq!(
            text.matches("a reference track has no stored cables")
                .count(),
            1,
            "{text}"
        );
        for mut app in [app, back] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_reference_takes_no_effects_and_an_old_songs_effects_go_on_load_with_a_warning() {
    use crate::effects::EffectRole;
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("reference_effects");
        let mut app = SlimphonicApp::for_test();
        let reference = app.add_track(InstrumentKind::Reference);
        let track = app.tracks[reference].track.clone();
        for role in [EffectRole::Audio, EffectRole::Midi] {
            assert!(!crate::track_hierarchy::chain_takes(
                &app.tracks,
                app.tracks[reference].id,
                role
            ));
        }
        let chain = crate::EffectChainId::Track(app.tracks[reference].id);
        assert!(app.refuse_effect_edit(chain));
        assert_eq!(
            app.status.text(),
            Some(crate::app_bus_hardware::REFERENCE_TAKES_NO_EFFECTS)
        );
        // An old song: the effect was added while the track was a Samples track.
        app.tracks[reference].kind = crate::TrackKind::Sample;
        app.add_effect_to_chain(&track.effects, &gate());
        assert_eq!(track.effects.snapshot().len(), 1);
        app.tracks[reference].kind = crate::TrackKind::Reference;
        app.save_project_as(dir.to_path_buf()).expect("save");
        let back = open_in(&dir);
        assert!(back.tracks[reference].track.effects.snapshot().is_empty());
        let text = back.status.text().unwrap_or_default();
        assert!(
            text.contains(crate::app_bus_hardware::REFERENCE_TAKES_NO_EFFECTS),
            "{text}"
        );
        for mut app in [app, back] {
            app.graceful_shutdown_plugins();
        }
    });
}

#[test]
fn a_stored_mute_or_solo_on_a_reference_is_cleared_on_load_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("reference_stored_mute");
        let mut app = SlimphonicApp::for_test();
        let reference = app.add_track(InstrumentKind::Reference);
        app.tracks[reference].muted = true;
        app.tracks[reference].solo = true;
        // Cables too: the one warning names both.
        app.tracks[reference].route_targets.push(master_at(100.0));
        app.save_project_as(dir.to_path_buf()).expect("save");
        let back = open_in(&dir);
        assert!(!back.tracks[reference].muted && !back.tracks[reference].solo);
        let text = back.status.text().unwrap_or_default();
        assert_eq!(
            text.matches("a reference track has no stored").count(),
            1,
            "{text}"
        );
        assert!(
            text.contains("Mute or Solo") || text.contains("cables or Mute"),
            "{text}"
        );
        for mut app in [app, back] {
            app.graceful_shutdown_plugins();
        }
    });
}
