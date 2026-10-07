//! Routing edits on the session model: adding a connection (through the
//! one cycle check, `routing_graph::would_create_cycle`) and deleting
//! tracks a Bus's sources still feed (the Reroute / Break / Cancel dialog,
//! plan `20261007-GroupingUngrouping` 1.5).

use crate::routing_graph::{reroute_around, would_create_cycle, RerouteReport};
use crate::{RouteEdge, RouteTarget, SlimphonicApp, TrackKind};

/// A delete waiting on the Bus dialog's answer.
pub(crate) struct PendingBusDelete {
    /// Every track to delete (the picked ones and their children).
    pub(crate) ids: Vec<u64>,
    /// The tracks outside `ids` routed into a Bus in it.
    pub(crate) sources: usize,
    /// How many of `ids` are Linked Automation Tracks going with their
    /// parent.
    pub(crate) linked_children: usize,
    /// The names of the Buses still receiving audio, top to bottom.
    pub(crate) bus_names: Vec<String>,
}

impl PendingBusDelete {
    /// The dialog's text: what is deleted, how many tracks it affects.
    pub(crate) fn message(&self) -> String {
        let plural = |n: usize, one: &str, many: &str| {
            if n == 1 {
                format!("1 {one}")
            } else {
                format!("{n} {many}")
            }
        };
        let buses = match self.bus_names.as_slice() {
            [one] => format!("Bus '{one}' still receives"),
            many => format!("{} still receive", plural(many.len(), "Bus", "Buses")),
        };
        let mut text = format!(
            "{buses} audio from {}.\n\nReroute connections: those tracks go to the deleted \
             Bus's own output instead.\nBreak connections: those connections are removed.",
            plural(self.sources, "track", "tracks")
        );
        if self.linked_children > 0 {
            text.push_str(&format!(
                "\n\n{} deleted too.",
                plural(
                    self.linked_children,
                    "linked automation track is",
                    "linked automation tracks are"
                )
            ));
        }
        text
    }
}

/// The dialog's buttons, left to right.
pub(crate) const BUS_DELETE_BUTTONS: [&str; 3] =
    ["Reroute connections", "Break connections", "Cancel"];
const BUS_DELETE_CANCEL: usize = 2;

impl SlimphonicApp {
    /// Every connection between tracks as `(source, destination)`: routes
    /// at any gain and effect sidechain taps. What the cycle check runs on.
    pub(crate) fn connection_edges(&self) -> Vec<(u64, u64)> {
        let mut edges: Vec<(u64, u64)> = self
            .tracks
            .iter()
            .flat_map(|t| {
                t.route_targets.iter().filter_map(move |e| match e.target {
                    RouteTarget::Track(to) => Some((t.id, to)),
                    RouteTarget::Master => None,
                })
            })
            .collect();
        edges.extend(self.sidechain_taps());
        edges
    }

    /// Every effect sidechain tap as `(source, consumer track)`.
    fn sidechain_taps(&self) -> Vec<(u64, u64)> {
        self.tracks
            .iter()
            .flat_map(|t| {
                t.track
                    .effects
                    .snapshot()
                    .iter()
                    .filter_map(|slot| slot.sidechain_source())
                    .map(|source| (source, t.id))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Adds a connection from track `source_id` to `target` at `gain`
    /// (0 for a sidechain), unless it is already there or would make a
    /// loop; a loop is refused with a status-bar message and nothing
    /// changes. Every route edit that adds a connection goes through this.
    /// Returns whether the connection was added.
    pub(crate) fn connect_route(&mut self, source_id: u64, target: RouteTarget, gain: f32) -> bool {
        let Some(source) = self.tracks.iter().find(|t| t.id == source_id) else {
            return false;
        };
        if source.route_targets.iter().any(|e| e.target == target) {
            return false;
        }
        if let RouteTarget::Track(to) = target {
            if would_create_cycle(&self.connection_edges(), source_id, to) {
                let name = |id: u64| {
                    self.tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| t.name.clone())
                        .unwrap_or_default()
                };
                self.status_message = Some(if source_id == to {
                    format!("'{}' can't be routed to itself.", name(source_id))
                } else {
                    format!(
                        "Can't route '{}' to '{}': '{}' already feeds '{}', so this would make a loop.",
                        name(source_id),
                        name(to),
                        name(to),
                        name(source_id)
                    )
                });
                return false;
            }
        }
        if let Some(source) = self.tracks.iter_mut().find(|t| t.id == source_id) {
            source.route_targets.push(RouteEdge { target, gain });
        }
        true
    }

    /// The menu's Delete on the tracks at `indices` (their children go
    /// too): asks first when a Bus among them still receives audio from a
    /// track that stays (`draw_bus_delete_confirm`), otherwise deletes
    /// right away.
    pub(crate) fn request_delete_tracks(&mut self, indices: &[usize]) {
        let picked: Vec<u64> = indices
            .iter()
            .filter_map(|&i| self.tracks.get(i).map(|t| t.id))
            .collect();
        let ids = crate::track_hierarchy::close_over_subtrees(&self.tracks, &picked);
        let fed_buses: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|&bus| self.is_bus(bus) && self.sources_into(bus, &ids) > 0)
            .collect();
        if fed_buses.is_empty() {
            self.delete_tracks(&ids, false);
            return;
        }
        let sources = self
            .tracks
            .iter()
            .filter(|t| !ids.contains(&t.id))
            .filter(|t| {
                t.route_targets
                    .iter()
                    .any(|e| matches!(e.target, RouteTarget::Track(b) if fed_buses.contains(&b)))
            })
            .count();
        let linked_children = self
            .tracks
            .iter()
            .filter(|t| ids.contains(&t.id) && t.linked_to.is_some())
            .count();
        let bus_names = self
            .tracks
            .iter()
            .filter(|t| fed_buses.contains(&t.id))
            .map(|t| t.name.clone())
            .collect();
        self.pending_bus_delete = Some(PendingBusDelete {
            ids,
            sources,
            linked_children,
            bus_names,
        });
    }

    fn is_bus(&self, id: u64) -> bool {
        self.tracks
            .iter()
            .any(|t| t.id == id && t.kind == TrackKind::Bus)
    }

    /// How many tracks outside `deleted` route into `bus`, at any gain.
    fn sources_into(&self, bus: u64, deleted: &[u64]) -> usize {
        self.tracks
            .iter()
            .filter(|t| !deleted.contains(&t.id))
            .filter(|t| {
                t.route_targets
                    .iter()
                    .any(|e| e.target == RouteTarget::Track(bus))
            })
            .count()
    }

    /// The Bus delete dialog for `pending_bus_delete`, a modal; called
    /// once per frame.
    pub(crate) fn draw_bus_delete_confirm(&mut self, ctx: &eframe::egui::Context) {
        let Some(pending) = &self.pending_bus_delete else {
            return;
        };
        let title = if pending.ids.len() == 1 {
            "Delete Bus".to_string()
        } else {
            format!("Delete {} tracks", pending.ids.len())
        };
        let Some(button) = crate::ui::confirm_modal(
            ctx,
            &title,
            &pending.message(),
            &BUS_DELETE_BUTTONS,
            BUS_DELETE_CANCEL,
        ) else {
            return;
        };
        self.answer_bus_delete(button);
    }

    /// Acts on the Bus dialog's answer (a `BUS_DELETE_BUTTONS` index).
    pub(crate) fn answer_bus_delete(&mut self, button: usize) {
        let Some(pending) = self.pending_bus_delete.take() else {
            return;
        };
        match button {
            0 => self.delete_tracks(&pending.ids, true),
            1 => self.delete_tracks(&pending.ids, false),
            _ => {}
        }
    }

    /// Deletes the tracks `ids` as one undo step, first sending every
    /// connection into a deleted Bus on to that Bus's own targets when
    /// `reroute` (else those connections just go, as with every other
    /// deleted track). The reroute is staged before the removals, so the
    /// audio thread never sees a source pointing at a Bus that is gone:
    /// every graph published on the way is complete.
    pub(crate) fn delete_tracks(&mut self, ids: &[u64], reroute: bool) {
        if ids.is_empty() {
            return;
        }
        self.as_one_undo_step(|app| {
            let report = reroute.then(|| app.reroute_around_deleted(ids));
            // Bottom up: children before their parent, so no track is
            // ever left pointing at a deleted parent.
            for &id in ids.iter().rev() {
                if let Some(idx) = app.tracks.iter().position(|t| t.id == id) {
                    app.remove_track(idx);
                }
            }
            if let Some(report) = report {
                app.status_message = Some(reroute_message(report));
            }
        });
    }

    /// Rewrites the surviving tracks' routes as `routing_graph::
    /// reroute_around` says for deleting `ids`.
    fn reroute_around_deleted(&mut self, ids: &[u64]) -> RerouteReport {
        let routes: Vec<(u64, Vec<RouteEdge>)> = self
            .tracks
            .iter()
            .map(|t| (t.id, t.route_targets.clone()))
            .collect();
        let buses: Vec<u64> = ids.iter().copied().filter(|&id| self.is_bus(id)).collect();
        let (new_routes, report) = reroute_around(&routes, ids, &buses, &self.sidechain_taps());
        for (id, track_routes) in new_routes {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                track.route_targets = track_routes;
            }
        }
        self.stage_routes();
        report
    }
}

/// The status-bar line after a reroute.
fn reroute_message(report: RerouteReport) -> String {
    let mut text = format!(
        "Rerouted {} connection{} to the deleted Bus's output.",
        report.rerouted,
        if report.rerouted == 1 { "" } else { "s" }
    );
    if report.merged > 0 {
        text.push_str(&format!(
            " {} already went there and stayed as {}.",
            report.merged,
            if report.merged == 1 {
                "it was"
            } else {
                "they were"
            }
        ));
    }
    if report.skipped_loops > 0 {
        text.push_str(&format!(
            " {} skipped: it would have made a routing loop.",
            report.skipped_loops
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InstrumentKind, Selection};
    use eframe::egui;

    struct Rig {
        app: SlimphonicApp,
        a: u64,
        b: u64,
        x: u64,
        y: u64,
        x_auto: u64,
    }

    fn edge(target: RouteTarget, gain: f32) -> RouteEdge {
        RouteEdge { target, gain }
    }

    /// Sources A and B feed Bus X (B by a gain-0 sidechain route); X
    /// goes to Bus Y at 50, Y to Master; X has a linked automation track.
    /// Bus-kind sources: no plugin loads.
    fn rig() -> Rig {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let add = |app: &mut SlimphonicApp, name: &str| {
            let idx = app.add_track(InstrumentKind::Bus);
            app.tracks[idx].name = name.to_string();
            app.tracks[idx].id
        };
        let a = add(&mut app, "A");
        let b = add(&mut app, "B");
        let x = add(&mut app, "X");
        let y = add(&mut app, "Y");
        let x_idx = app.tracks.iter().position(|t| t.id == x).unwrap();
        let x_auto = crate::app_tracks::multi_track_tests::add_linked_automation(&mut app, x_idx);
        let set = |app: &mut SlimphonicApp, id: u64, routes: Vec<RouteEdge>| {
            app.tracks
                .iter_mut()
                .find(|t| t.id == id)
                .unwrap()
                .route_targets = routes;
        };
        set(&mut app, a, vec![edge(RouteTarget::Track(x), 100.0)]);
        set(
            &mut app,
            b,
            vec![
                edge(RouteTarget::Track(x), 0.0),
                edge(RouteTarget::Master, 100.0),
            ],
        );
        set(&mut app, x, vec![edge(RouteTarget::Track(y), 50.0)]);
        app.selection = Selection::None;
        app.app_undo_stack.clear();
        Rig {
            app,
            a,
            b,
            x,
            y,
            x_auto,
        }
    }

    fn idx(app: &SlimphonicApp, id: u64) -> usize {
        app.tracks.iter().position(|t| t.id == id).unwrap()
    }

    fn routes(app: &SlimphonicApp, id: u64) -> Vec<RouteEdge> {
        app.tracks[idx(app, id)].route_targets.clone()
    }

    fn all_routes(app: &SlimphonicApp) -> Vec<(u64, Vec<RouteEdge>)> {
        app.tracks
            .iter()
            .map(|t| (t.id, t.route_targets.clone()))
            .collect()
    }

    /// Selects X and asks to delete it from the menu.
    fn delete_x(rig: &mut Rig) {
        let x = idx(&rig.app, rig.x);
        rig.app.select_track(x);
        let targets = rig.app.menu_targets(x);
        rig.app.request_delete_tracks(&targets);
    }

    #[test]
    fn deleting_a_fed_bus_asks_and_says_how_many_tracks_it_affects() {
        let mut rig = rig();
        delete_x(&mut rig);
        let pending = rig.app.pending_bus_delete.as_ref().expect("the dialog");
        assert_eq!(pending.sources, 2, "A, and B by its sidechain route");
        assert_eq!(pending.linked_children, 1);
        let message = pending.message();
        assert!(
            message.contains("Bus 'X' still receives audio from 2 tracks"),
            "{message}"
        );
        assert!(
            message.contains("1 linked automation track is deleted too"),
            "{message}"
        );
        assert_eq!(rig.app.tracks.len(), 5, "nothing deleted yet");
    }

    #[test]
    fn reroute_sends_the_bus_sources_to_its_own_target_and_undoes_in_one_step() {
        let mut rig = rig();
        let before = all_routes(&rig.app);
        let order_before = rig.app.track_order();
        delete_x(&mut rig);
        let selection_before = rig.app.selection.clone();
        rig.app.answer_bus_delete(0);
        assert_eq!(rig.app.track_order(), vec![rig.a, rig.b, rig.y]);
        assert_eq!(
            routes(&rig.app, rig.a),
            vec![edge(RouteTarget::Track(rig.y), 50.0)]
        );
        assert_eq!(
            routes(&rig.app, rig.b),
            vec![
                edge(RouteTarget::Master, 100.0),
                edge(RouteTarget::Track(rig.y), 0.0)
            ],
            "the sidechain stays a sidechain"
        );
        let msg = rig.app.status_message.clone().unwrap_or_default();
        assert!(msg.contains("Rerouted 2 connections"), "{msg}");
        assert_eq!(rig.app.app_undo_stack.len(), 1, "one undo step");

        rig.app.undo();
        assert_eq!(rig.app.track_order(), order_before);
        assert_eq!(all_routes(&rig.app), before);
        assert_eq!(rig.app.selection, selection_before);
        let auto = &rig.app.tracks[idx(&rig.app, rig.x_auto)];
        assert_eq!(auto.linked_to, Some(rig.x));
    }

    #[test]
    fn break_removes_only_the_connections_into_the_bus() {
        let mut rig = rig();
        let before = all_routes(&rig.app);
        delete_x(&mut rig);
        rig.app.answer_bus_delete(1);
        assert_eq!(rig.app.track_order(), vec![rig.a, rig.b, rig.y]);
        assert_eq!(routes(&rig.app, rig.a), Vec::new());
        assert_eq!(
            routes(&rig.app, rig.b),
            vec![edge(RouteTarget::Master, 100.0)]
        );
        rig.app.undo();
        assert_eq!(all_routes(&rig.app), before);
    }

    #[test]
    fn cancel_changes_nothing() {
        let mut rig = rig();
        let before = all_routes(&rig.app);
        let order = rig.app.track_order();
        delete_x(&mut rig);
        rig.app.answer_bus_delete(2);
        assert!(rig.app.pending_bus_delete.is_none());
        assert_eq!(rig.app.track_order(), order);
        assert_eq!(all_routes(&rig.app), before);
        assert!(rig.app.app_undo_stack.is_empty(), "no undo step");
    }

    #[test]
    fn escape_on_the_dialog_cancels() {
        let mut rig = rig();
        let order = rig.app.track_order();
        delete_x(&mut rig);
        let ctx = egui::Context::default();
        let run = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.draw_bus_delete_confirm(ctx));
        };
        run(&mut rig.app, Vec::new());
        assert!(rig.app.pending_bus_delete.is_some(), "still asking");
        run(
            &mut rig.app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(rig.app.pending_bus_delete.is_none());
        assert_eq!(rig.app.track_order(), order);
    }

    #[test]
    fn a_multi_delete_asks_once_and_routes_between_deleted_tracks_just_go() {
        let mut rig = rig();
        let order = rig.app.track_order();
        let x = idx(&rig.app, rig.x);
        let y = idx(&rig.app, rig.y);
        rig.app.select_track(x);
        rig.app
            .click_track(y, crate::track_selection::ClickMods::Toggle);
        let targets = rig.app.menu_targets(y);
        rig.app.request_delete_tracks(&targets);
        let pending = rig.app.pending_bus_delete.as_ref().expect("one dialog");
        assert_eq!(pending.sources, 2, "A and B; X feeding Y doesn't count");
        assert_eq!(pending.bus_names, vec!["X".to_string()]);
        rig.app.answer_bus_delete(0);
        assert_eq!(rig.app.track_order(), vec![rig.a, rig.b]);
        // Through X and Y both, to Master at X's 50.
        assert_eq!(
            routes(&rig.app, rig.a),
            vec![edge(RouteTarget::Master, 50.0)]
        );
        assert_eq!(
            routes(&rig.app, rig.b),
            vec![edge(RouteTarget::Master, 100.0)],
            "B already went to Master: merged"
        );
        assert_eq!(rig.app.app_undo_stack.len(), 1);
        rig.app.undo();
        assert_eq!(rig.app.track_order(), order);
    }

    #[test]
    fn deleting_a_bus_nothing_feeds_asks_nothing() {
        let mut rig = rig();
        let y = idx(&rig.app, rig.y);
        // Y is fed by X: delete X's feed first.
        let i = idx(&rig.app, rig.x);
        rig.app.tracks[i].route_targets.clear();
        rig.app.select_track(y);
        let targets = rig.app.menu_targets(y);
        rig.app.request_delete_tracks(&targets);
        assert!(rig.app.pending_bus_delete.is_none());
        assert!(!rig.app.track_order().contains(&rig.y));
    }

    #[test]
    fn a_route_that_would_make_a_loop_is_refused_with_a_message() {
        let mut rig = rig();
        let before = all_routes(&rig.app);
        // Y back into A: A -> X -> Y -> A.
        assert!(!rig
            .app
            .connect_route(rig.y, RouteTarget::Track(rig.a), 100.0));
        let msg = rig.app.status_message.clone().unwrap_or_default();
        assert!(msg.contains("loop"), "{msg}");
        // X back into B: B feeds X only by a gain-0 sidechain route, which
        // counts.
        assert!(!rig.app.connect_route(rig.x, RouteTarget::Track(rig.b), 0.0));
        // Onto itself.
        assert!(!rig
            .app
            .connect_route(rig.a, RouteTarget::Track(rig.a), 100.0));
        assert_eq!(all_routes(&rig.app), before, "nothing changed");
        // A legal one goes through.
        assert!(rig
            .app
            .connect_route(rig.a, RouteTarget::Track(rig.y), 100.0));
        assert!(rig.app.connect_route(rig.x, RouteTarget::Master, 100.0));
        assert!(
            !rig.app.connect_route(rig.x, RouteTarget::Master, 100.0),
            "already there"
        );
    }

    #[test]
    fn an_effect_sidechain_tap_counts_for_the_loop_check() {
        let Some(info) = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Compressor")
        else {
            eprintln!("skipping: Slim Compressor not found by scan_plugins");
            return;
        };
        let mut rig = rig();
        // B feeds nothing by route, only Y's compressor's detector.
        let i = idx(&rig.app, rig.b);
        rig.app.tracks[i].route_targets.clear();
        let handle = rig.app.tracks[idx(&rig.app, rig.y)].track.clone();
        rig.app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::Clap(std::sync::Arc::new(info)),
            None,
        );
        handle.effects.snapshot()[0].set_sidechain_source(Some(rig.b));
        assert!(rig.app.connection_edges().contains(&(rig.b, rig.y)));
        assert!(!rig
            .app
            .connect_route(rig.y, RouteTarget::Track(rig.b), 100.0));
        rig.app.graceful_shutdown_plugins();
    }
}
