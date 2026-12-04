//! The routing view: what the engine is handed equals what the song stores while it is
//! healthy, the view resolves only when its inputs change, and a loop in memory never reaches
//! the engine.

use std::sync::Arc;

use eframe::egui;

use super::resolves;
use crate::app_bus_hardware::BusChild;
use crate::{AnyPluginInfo, InstrumentKind, RouteTarget, SlimphonicApp};

/// One track as the engine is staged with it: its id, the tracks it feeds with their gains,
/// whether it goes to Master and at what gain.
type Staged = (u64, Vec<(u64, f32)>, bool, f32);

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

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
    let mut app = new_app();
    for _ in 0..4 {
        app.add_track(InstrumentKind::Bus);
    }
    let (a, b, c, d) = (id(&app, 0), id(&app, 1), id(&app, 2), id(&app, 3));
    assert!(app.connect_route(a, RouteTarget::Track(b), 50.0));
    app.tracks[0].route_targets[0].gain = 80.0;
    app.add_effect_to_chain(&app.tracks[1].track.clone().effects, &gate());
    app.tracks[1].track.effects.snapshot()[0].set_sidechain_source(Some(a));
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
            a.tracks[1].track.effects.snapshot()[0].set_sidechain_source(None)
        });
        one_more(&mut app, "a rename", &|a| {
            a.tracks[0].name = "Renamed".to_string()
        });
    });
}

#[test]
fn an_in_memory_three_track_loop_is_cut_before_it_is_published() {
    crate::settings::with_temp_config_home(|| {
        let mut app = new_app();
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
