//! Routing edits on the session model: adding a connection (through the
//! one cycle check, `routing_graph::would_create_cycle`) and deleting
//! tracks a Bus's sources still feed or a Group still holds (the Reroute /
//! Break / Cancel and Ungroup / Delete / Cancel dialogs, plan
//! `20261007-GroupingUngrouping` 1.5, 1.6).

use crate::project::pieces::PieceName;
use crate::routing_graph::{reroute_around, would_create_cycle, RerouteReport};
use crate::{RouteEdge, RouteTarget, SlimphonicApp, TrackKind};

/// Which question a delete waits on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DeleteDialog {
    /// A Bus (or an empty Group) other tracks still feed: Reroute
    /// connections / Break connections / Cancel.
    Bus,
    /// A Group with grouped tracks: Ungroup and reroute tracks / Delete
    /// group and tracks / Cancel.
    Group,
}

/// A delete waiting on a dialog's answer.
pub(crate) struct PendingDelete {
    pub(crate) dialog: DeleteDialog,
    /// Every track deleting all of it removes (the picked ones and their
    /// children).
    pub(crate) ids: Vec<u64>,
    /// Group dialog: the picked Groups' grouped tracks not picked
    /// themselves; "Ungroup and reroute tracks" keeps them, with their
    /// subtrees.
    pub(crate) kept_members: Vec<u64>,
    /// The tracks outside `ids` routed into a Bus or Group in it.
    pub(crate) sources: usize,
    /// How many of `ids` are Linked Automation Tracks going with their
    /// parent.
    pub(crate) linked_children: usize,
    /// The Buses (or Groups) still receiving audio, or the Groups holding
    /// tracks, top to bottom, as (kind word, name).
    pub(crate) names: Vec<(&'static str, String)>,
    /// Group dialog: how many grouped tracks the picked Groups hold, their
    /// subtrees included.
    pub(crate) members: usize,
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl PendingDelete {
    /// The dialog's title.
    pub(crate) fn title(&self) -> String {
        match (self.ids.len(), self.names.as_slice()) {
            (_, [(word, _)]) if self.dialog == DeleteDialog::Group => format!("Delete {word}"),
            (1, [(word, _)]) => format!("Delete {word}"),
            (n, _) => format!("Delete {n} tracks"),
        }
    }

    /// The dialog's text: what is deleted, how many tracks it affects.
    pub(crate) fn message(&self) -> String {
        let mut text = match self.dialog {
            DeleteDialog::Bus => {
                let fed = match self.names.as_slice() {
                    [(word, one)] => format!("{word} '{one}' still receives"),
                    many if many.iter().all(|(w, _)| *w == "Bus") => {
                        format!("{} still receive", plural(many.len(), "Bus", "Buses"))
                    }
                    many => format!("{} still receive", plural(many.len(), "track", "tracks")),
                };
                format!(
                    "{fed} audio from {}.\n\nReroute connections: those tracks go to the \
                     deleted track's own output instead.\nBreak connections: those \
                     connections are removed.",
                    plural(self.sources, "track", "tracks")
                )
            }
            DeleteDialog::Group => {
                let holds = match self.names.as_slice() {
                    [(_, one)] => format!("Group '{one}' holds"),
                    many => format!("{} hold", plural(many.len(), "Group", "Groups")),
                };
                let linked = if self.linked_children > 0 {
                    format!(
                        ", with {}",
                        plural(
                            self.linked_children,
                            "linked automation track",
                            "linked automation tracks"
                        )
                    )
                } else {
                    String::new()
                };
                let mut text = format!(
                    "{holds} {}.\n\nUngroup and reroute tracks: the group goes, its tracks \
                     stay, and what was routed into the group goes to the group's own output \
                     instead.\nDelete group and tracks: the group and its {} are deleted{linked}.",
                    plural(self.members, "track", "tracks"),
                    plural(self.members, "track", "tracks")
                );
                if self.sources > 0 {
                    text.push_str(&format!(
                        "\n\n{} outside the group routed into it go to its output either way.",
                        plural(self.sources, "track", "tracks")
                    ));
                }
                return text;
            }
        };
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

    /// The dialog's buttons, left to right; the last one cancels.
    pub(crate) fn buttons(&self) -> [&'static str; 3] {
        match self.dialog {
            DeleteDialog::Bus => BUS_DELETE_BUTTONS,
            DeleteDialog::Group => GROUP_DELETE_BUTTONS,
        }
    }
}

/// The Bus dialog's buttons, left to right.
pub(crate) const BUS_DELETE_BUTTONS: [&str; 3] =
    ["Reroute connections", "Break connections", "Cancel"];
/// The Group dialog's buttons, left to right.
pub(crate) const GROUP_DELETE_BUTTONS: [&str; 3] = [
    "Ungroup and reroute tracks",
    "Delete group and tracks",
    "Cancel",
];
const DELETE_CANCEL: usize = 2;

/// The word a dialog names a track kind with.
fn kind_word(kind: TrackKind) -> &'static str {
    if kind == TrackKind::Group {
        "Group"
    } else {
        "Bus"
    }
}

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
        edges.extend(self.fixed_edges());
        edges
    }

    /// The connections no regrouping or reroute rewrites: sidechain taps, take feeds and
    /// hardware ropes. Their loop checks start from these.
    pub(crate) fn fixed_edges(&self) -> Vec<(u64, u64)> {
        let mut edges = self.sidechain_taps();
        // A take track feeds its Input Bus (computed, `Track::take_feed_edge`).
        self.extend_take_feeds(&mut edges);
        // A hardware rope runs from an Output Bus to the Input Bus it returns to.
        edges.extend(self.hardware_rope_edges());
        edges
    }

    /// Appends every take track as `(take track, its Input Bus)` to `out`.
    pub(crate) fn extend_take_feeds(&self, out: &mut Vec<(u64, u64)>) {
        out.extend(
            self.tracks
                .iter()
                .filter_map(|t| match t.take_feed_edge()?.target {
                    RouteTarget::Track(bus) => Some((t.id, bus)),
                    RouteTarget::Master => None,
                }),
        );
    }

    /// Every effect sidechain tap as `(source, consumer track)`.
    pub(crate) fn sidechain_taps(&self) -> Vec<(u64, u64)> {
        self.tracks
            .iter()
            .flat_map(|t| {
                t.track
                    .effects
                    .snapshot()
                    .iter()
                    .filter_map(|slot| slot.chosen(crate::effects::SlotInput::Sidechain))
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
        // A Reference takes no other cable or send, and no cable ends on one: its one cable
        // is computed (`reference_edge`).
        let to_a_reference = matches!(target, RouteTarget::Track(to)
            if self.tracks.iter().any(|t| t.id == to && !t.kind.is_target()));
        if source.kind.is_outside_mix()
            || to_a_reference
            || source.route_targets.iter().any(|e| e.target == target)
            || source.take_feed_edge().is_some_and(|e| e.target == target)
        {
            return false;
        }
        if let RouteTarget::Track(to) = target {
            if self.tracks.iter().any(|t| t.id == to && t.is_input_bus()) {
                self.status
                    .warn("An Input Bus's IN takes only an Output Bus's rope");
                return false;
            }
            if would_create_cycle(&self.connection_edges(), source_id, to) {
                let name = |id: u64| {
                    self.tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| t.name.clone())
                        .unwrap_or_default()
                };
                self.status.warn(if source_id == to {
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

    /// A rope the user drew in the Mixer (a drag or "Route to"), as one undo step: through the
    /// one cycle check (a loop is refused with a message), and into a Recording track without
    /// an input it becomes that input (`adopt_new_rope_as_input`). The checkpoint is taken
    /// first and pushed only for an accepted rope.
    pub(crate) fn draw_rope(&mut self, source_id: u64, target: RouteTarget, gain: f32) {
        // The route is the source's Sound; a rope that becomes a track's input writes that
        // track's Sound too. Decided before anything changes.
        let adopter = (gain > 0.0)
            .then(|| self.adopting_track(target))
            .flatten()
            .map(|idx| self.tracks[idx].id);
        for id in [Some(source_id), adopter].into_iter().flatten() {
            if self.refuse_if_held(PieceName::Sound(id)) {
                return;
            }
        }
        let checkpoint = self.snapshot_tracks();
        if !self.connect_route(source_id, target, gain) {
            // A stored cable that is not in effect says why.
            if let RouteTarget::Track(to) = target {
                let cut = self.routing_view().cut_cables(source_id, Some(to)).pop();
                if let Some((_, why)) = cut {
                    self.status
                        .warn(format!("That cable is stored but not in effect: {why}."));
                }
            }
            return;
        }
        // A sidechain rope (gain 0) is no recording source.
        if gain > 0.0 {
            self.adopt_new_rope_as_input(source_id, target);
        }
        self.push_app_undo_snapshot(checkpoint);
        self.show_new_rope(source_id, target);
    }

    /// Has the Mixer show the rope of a route just added, with its connect
    /// wobble, for a moment even when `source_id` is not the focus track.
    pub(crate) fn show_new_rope(&mut self, source_id: u64, target: RouteTarget) {
        self.new_rope = Some(crate::NewRope {
            source_id,
            target,
            since: self.ui_time,
            seeded: false,
        });
    }

    /// A track picked under "New sidechain input:" or "New MIDI input:" in
    /// an effect's wrapper: adds the gain-0 route from `source_id` to
    /// `owner` (the slot's track or Master) unless a route is there, and
    /// sets the slot's source of `kind`, as one undo step. A loop is
    /// refused by `connect_route` and changes nothing.
    pub(crate) fn add_slot_route(
        &mut self,
        kind: crate::effects::SlotInput,
        slot: &std::sync::Arc<crate::effects::EffectSlot>,
        owner: RouteTarget,
        source_id: u64,
    ) {
        if self.on_midi_effects_chain(slot.id) {
            self.status.warn(format!(
                "{} is a MIDI effect: it takes no input from another track.",
                slot.display_name
            ));
            return;
        }
        // A new route is written into the source's Sound.
        if !self.routes_between(source_id, owner)
            && self.refuse_if_held(crate::project::pieces::PieceName::Sound(source_id))
        {
            return;
        }
        let checkpoint = self.snapshot_tracks();
        let added = self.connect_route(source_id, owner, 0.0);
        if !self.routes_between(source_id, owner) {
            return;
        }
        slot.set_source(kind, Some(source_id));
        // A Bridge's pick fixes it, in the same step as the route.
        let unfollowed = slot.bridge.as_ref().is_some_and(|b| b.follows());
        if let Some(bridge) = &slot.bridge {
            bridge.set_follows(false);
        }
        if added || unfollowed {
            self.push_app_undo_snapshot(checkpoint);
            self.show_new_rope(source_id, owner);
        }
    }

    /// Whether a route `source_id` -> `target` exists.
    pub(crate) fn routes_between(&self, source_id: u64, target: RouteTarget) -> bool {
        self.tracks.iter().any(|t| {
            t.id == source_id
                && (t.route_targets.iter().any(|e| e.target == target)
                    || t.reference_edge().is_some_and(|e| e.target == target)
                    || t.take_feed_edge().is_some_and(|e| e.target == target))
        })
    }

    /// Removes the connection from track `source_id` to `target`, if there
    /// is one; the caller owns the undo step. Returns whether one went.
    pub(crate) fn remove_route(&mut self, source_id: u64, target: RouteTarget) -> bool {
        let Some(source) = self.tracks.iter_mut().find(|t| t.id == source_id) else {
            return false;
        };
        let before = source.route_targets.len();
        source.route_targets.retain(|e| e.target != target);
        source.route_targets.len() != before
    }

    /// The menu's Delete on the tracks at `indices` (their children go
    /// too): asks first when a Group among them holds tracks, or a Bus (or
    /// Group) among them still receives audio from a track that stays
    /// (`draw_delete_confirm`), otherwise deletes right away.
    pub(crate) fn request_delete_tracks(&mut self, indices: &[usize]) {
        let picked: Vec<u64> = indices
            .iter()
            .filter_map(|&i| self.tracks.get(i).map(|t| t.id))
            .collect();
        let ids = crate::track_hierarchy::close_over_subtrees(&self.tracks, &picked);
        if self.refuse_removal(&ids) {
            return;
        }
        let groups: Vec<u64> = picked
            .iter()
            .copied()
            .filter(|&id| {
                self.kind_of(id) == Some(TrackKind::Group)
                    && !crate::track_hierarchy::children_of(&self.tracks, id).is_empty()
            })
            .collect();
        let fed: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|&bus| self.is_bus_like(bus) && self.sources_into(bus, &ids) > 0)
            .collect();
        if groups.is_empty() && fed.is_empty() {
            // No question to ask, so the count of Linked Automation Tracks
            // going with their parent goes to the status bar (one Ctrl+Z
            // brings all back).
            let linked = self.linked_going_with_parent(&ids);
            self.delete_tracks(&ids, false);
            if linked > 0 {
                let deleted = ids.len() - linked;
                self.status.info(format!(
                    "Deleted {} with {}.",
                    plural(deleted, "track", "tracks"),
                    plural(
                        linked,
                        "linked automation track",
                        "linked automation tracks"
                    )
                ));
            }
            return;
        }
        let sources = self
            .tracks
            .iter()
            .filter(|t| !ids.contains(&t.id))
            .filter(|t| {
                t.route_targets
                    .iter()
                    .any(|e| matches!(e.target, RouteTarget::Track(b) if fed.contains(&b)))
            })
            .count();
        let linked_children = self.linked_going_with_parent(&ids);
        let named = |ids: &[u64]| {
            self.tracks
                .iter()
                .filter(|t| ids.contains(&t.id))
                .map(|t| (kind_word(t.kind), t.name.clone()))
                .collect()
        };
        self.dialogs.pending_delete = Some(if groups.is_empty() {
            PendingDelete {
                dialog: DeleteDialog::Bus,
                ids,
                kept_members: Vec::new(),
                sources,
                linked_children,
                names: named(&fed),
                members: 0,
            }
        } else {
            let kept_members: Vec<u64> = groups
                .iter()
                .flat_map(|&g| crate::track_hierarchy::children_of(&self.tracks, g))
                .filter(|m| !picked.contains(m))
                .collect();
            let in_groups = crate::track_hierarchy::close_over_subtrees(&self.tracks, &groups);
            let (linked, members): (Vec<u64>, Vec<u64>) = in_groups
                .iter()
                .copied()
                .filter(|id| !groups.contains(id))
                .partition(|&id| {
                    self.tracks
                        .iter()
                        .any(|t| t.id == id && t.linked_to.is_some())
                });
            PendingDelete {
                dialog: DeleteDialog::Group,
                ids,
                kept_members,
                sources,
                linked_children: linked.len(),
                names: named(&groups),
                members: members.len(),
            }
        });
    }

    /// Every piece a removal of `ids` goes through or rewrites: each one's Sound and Lane, the
    /// Sound of a survivor routed into one, and the piece of each surviving chain (the Master's
    /// included) with a slot whose chosen sidechain or MIDI source is one (cleared with it).
    pub(crate) fn pieces_of_removal(&self, ids: &[u64]) -> Vec<PieceName> {
        let mut pieces: Vec<PieceName> = ids
            .iter()
            .flat_map(|&id| [PieceName::Sound(id), PieceName::Lane(id)])
            .collect();
        let takes_from = |slots: Vec<std::sync::Arc<crate::effects::EffectSlot>>| {
            slots.iter().any(|s| {
                [s.sidechain.chosen(), s.midi.chosen()]
                    .into_iter()
                    .flatten()
                    .any(|src| ids.contains(&src))
            })
        };
        for t in self.tracks.iter().filter(|t| !ids.contains(&t.id)) {
            let routed = (t.route_targets.iter())
                .any(|e| matches!(e.target, RouteTarget::Track(b) if ids.contains(&b)));
            if routed || takes_from(t.track.effects.snapshot()) {
                pieces.push(PieceName::Sound(t.id));
            }
        }
        if (self.audio.as_ref()).is_some_and(|a| takes_from(a.master_effects.snapshot())) {
            pieces.push(PieceName::Master);
        }
        pieces
    }

    /// Whether removing `ids` would change a piece another installation holds; the Status bar
    /// names the first. A removal is refused whole, before anything changes.
    pub(crate) fn refuse_removal(&mut self, ids: &[u64]) -> bool {
        (self.pieces_of_removal(ids).into_iter()).any(|piece| self.refuse_if_held(piece))
    }

    /// How many of `ids` are Linked Automation Tracks whose parent is in
    /// `ids` too: the ones a delete takes along with their parent.
    fn linked_going_with_parent(&self, ids: &[u64]) -> usize {
        self.tracks
            .iter()
            .filter(|t| ids.contains(&t.id) && t.linked_to.is_some_and(|p| ids.contains(&p)))
            .count()
    }

    pub(crate) fn kind_of(&self, id: u64) -> Option<TrackKind> {
        self.tracks.iter().find(|t| t.id == id).map(|t| t.kind)
    }

    fn is_bus_like(&self, id: u64) -> bool {
        self.kind_of(id).is_some_and(TrackKind::is_bus_like)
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

    /// The delete dialog for `pending_delete`, a modal; called once per
    /// frame.
    pub(crate) fn draw_delete_confirm(&mut self, ctx: &eframe::egui::Context) {
        let Some(pending) = &self.dialogs.pending_delete else {
            return;
        };
        let Some(button) = crate::ui::confirm_modal(
            ctx,
            &pending.title(),
            &pending.message(),
            &pending.buttons(),
            DELETE_CANCEL,
        ) else {
            return;
        };
        self.answer_delete(button);
    }

    /// Acts on the dialog's answer (an index into its `buttons`).
    pub(crate) fn answer_delete(&mut self, button: usize) {
        let Some(pending) = self.dialogs.pending_delete.take() else {
            return;
        };
        // A hold may have arrived while the dialog was open.
        if button != DELETE_CANCEL && self.refuse_removal(&pending.ids) {
            return;
        }
        match (pending.dialog, button) {
            (DeleteDialog::Bus, 0) => self.delete_tracks(&pending.ids, true),
            (DeleteDialog::Bus, 1) => self.delete_tracks(&pending.ids, false),
            // Ungroup and reroute tracks: the members go to the top level
            // where they are; the rest goes, every connection into a
            // deleted Group or Bus rerouted.
            (DeleteDialog::Group, 0) => self.as_one_undo_step(|app| {
                let kept =
                    crate::track_hierarchy::close_over_subtrees(&app.tracks, &pending.kept_members);
                let edit = crate::track_hierarchy::plan_ungroup(&app.tracks, &pending.kept_members);
                app.apply_hierarchy_edit(&edit);
                let ids: Vec<u64> = pending
                    .ids
                    .iter()
                    .copied()
                    .filter(|id| !kept.contains(id))
                    .collect();
                app.delete_tracks(&ids, true);
            }),
            // Delete group and tracks: what stays and fed a deleted Group
            // or Bus is rerouted, so nothing outside goes silent.
            (DeleteDialog::Group, 1) => self.delete_tracks(&pending.ids, true),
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
            // A folded track left holding nothing unfolds, so a track
            // later dropped or linked into it doesn't vanish.
            app.sync_fold_heights();
            app.refresh_track_layout();
            if let Some(report) = report {
                app.status.info(reroute_message(report));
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
        let buses: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|&id| self.is_bus_like(id))
            .collect();
        let (new_routes, report) = reroute_around(&routes, ids, &buses, &self.fixed_edges());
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
        "Rerouted {} connection{} to the deleted track's own output.",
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
        _driver: crate::audio_backend::fake::FakeDriver,
    }

    fn edge(target: RouteTarget, gain: f32) -> RouteEdge {
        RouteEdge { target, gain }
    }

    /// Sources A and B feed Bus X (B by a gain-0 sidechain route); X
    /// goes to Bus Y at 50, Y to Master; X has a linked automation track.
    /// Bus-kind sources: no plugin loads.
    fn rig() -> Rig {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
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
        app.undo.undo_stack.clear();
        Rig {
            app,
            a,
            b,
            x,
            y,
            x_auto,
            _driver,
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

    /// What a delete changes: the tracks, their routes, the undo depth and the dialog.
    fn removal_state(app: &SlimphonicApp) -> String {
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        let (undo, asked) = (
            app.undo.undo_stack.len(),
            app.dialogs.pending_delete.is_some(),
        );
        format!("{:?}", (ids, all_routes(app), undo, asked))
    }

    fn sidechain_from_a(r: &mut Rig, chain: &crate::effects::EffectChain) {
        let slot = gate_slot_on(&mut r.app, chain);
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(r.a));
    }

    fn ask_to_delete(rig: &mut Rig, track: u64) {
        let at = idx(&rig.app, track);
        rig.app.request_delete_tracks(&[at]);
    }

    #[test]
    fn a_delete_that_would_change_a_held_piece_is_refused_whole() {
        crate::settings::with_temp_config_home(|| {
            // What each row deletes and the piece it must find held; a row may set up first.
            type Row = (&'static str, fn(&mut Rig) -> (u64, PieceName));
            let rows: [Row; 6] = [
                ("a track's Sound", |r| (r.a, PieceName::Sound(r.a))),
                ("a track's Lane", |r| (r.a, PieceName::Lane(r.a))),
                ("a Bus a held Sound feeds", |r| (r.x, PieceName::Sound(r.b))),
                ("the source of a held Sound's sidechain", |r| {
                    let chain = r.app.tracks[idx(&r.app, r.y)].track.clone();
                    sidechain_from_a(r, &chain.effects);
                    (r.a, PieceName::Sound(r.y))
                }),
                ("the source of the Master's sidechain", |r| {
                    sidechain_from_a(r, &r.app.audio.as_ref().unwrap().master_effects.clone());
                    (r.a, PieceName::Master)
                }),
                ("a Group with a held member", |r| {
                    let group = r.app.group_tracks(&[r.a, r.b]).unwrap();
                    (group, PieceName::Sound(r.b))
                }),
            ];
            for (what, setup) in rows {
                let mut rig = rig();
                let (target, held) = setup(&mut rig);
                rig.app.undo.undo_stack.clear();
                rig.app.save.locks.others.insert(held, "studio-pc".into());
                let (before, text) = (removal_state(&rig.app), rig.app.edit_refusal(held));
                ask_to_delete(&mut rig, target);
                assert_eq!(removal_state(&rig.app), before, "{what}: nothing changes");
                assert_eq!(rig.app.status.text(), text.as_deref(), "{what}: holder");
                rig.app.save.locks.others.clear();
                ask_to_delete(&mut rig, target);
                assert_ne!(removal_state(&rig.app), before, "{what}: free, it goes on");
            }
        });
    }

    #[test]
    fn a_hold_that_arrives_while_the_delete_dialog_is_open_stops_the_answer() {
        let mut rig = rig();
        delete_x(&mut rig);
        let asked = rig.app.dialogs.pending_delete.take();
        let before = removal_state(&rig.app);
        rig.app.dialogs.pending_delete = asked;
        let held = PieceName::Sound(rig.a);
        rig.app.save.locks.others.insert(held, "studio-pc".into());
        rig.app.answer_delete(0);
        assert_eq!(removal_state(&rig.app), before);
        assert_eq!(rig.app.status.text(), rig.app.edit_refusal(held).as_deref());
    }

    #[test]
    fn deleting_a_fed_bus_asks_and_says_how_many_tracks_it_affects() {
        let mut rig = rig();
        delete_x(&mut rig);
        let pending = rig.app.dialogs.pending_delete.as_ref().expect("the dialog");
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
        rig.app.answer_delete(0);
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
        let msg = rig.app.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("Rerouted 2 connections"), "{msg}");
        assert_eq!(rig.app.undo.undo_stack.len(), 1, "one undo step");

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
        rig.app.answer_delete(1);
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
        rig.app.answer_delete(2);
        assert!(rig.app.dialogs.pending_delete.is_none());
        assert_eq!(rig.app.track_order(), order);
        assert_eq!(all_routes(&rig.app), before);
        assert!(rig.app.undo.undo_stack.is_empty(), "no undo step");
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
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_delete_confirm(ctx)
            });
        };
        run(&mut rig.app, Vec::new());
        assert!(rig.app.dialogs.pending_delete.is_some(), "still asking");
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
        assert!(rig.app.dialogs.pending_delete.is_none());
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
        let pending = rig.app.dialogs.pending_delete.as_ref().expect("one dialog");
        assert_eq!(pending.sources, 2, "A and B; X feeding Y doesn't count");
        assert_eq!(pending.names, vec![("Bus", "X".to_string())]);
        rig.app.answer_delete(0);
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
        assert_eq!(rig.app.undo.undo_stack.len(), 1);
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
        assert!(rig.app.dialogs.pending_delete.is_none());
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
        let msg = rig.app.status.text().unwrap_or_default().to_string();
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
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        handle.effects.snapshot()[0].set_live(crate::effects::SlotInput::Sidechain, Some(rig.b));
        assert!(rig.app.connection_edges().contains(&(rig.b, rig.y)));
        assert!(!rig
            .app
            .connect_route(rig.y, RouteTarget::Track(rig.b), 100.0));
        rig.app.graceful_shutdown_plugins();
    }

    /// The Compressor follows the slot's sidechain source through its
    /// hidden "Sidechain" param: choosing a source sets it to 1, clearing
    /// it to 0; undoing the slot's removal brings back both the source and
    /// the 1, and deleting the source track clears it.
    /// Deleting a track clears every sidechain it fed, Master's chain
    /// included, and undoing the deletion links them again; redo clears
    /// them once more.
    #[test]
    fn deleting_a_sidechain_source_clears_it_everywhere_and_undo_relinks_it() {
        crate::settings::with_temp_config_home(|| {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
            let user = app.add_track(InstrumentKind::Bus);
            let source = app.add_track(InstrumentKind::Bus);
            let source_id = app.tracks[source].id;
            let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
            let info = std::sync::Arc::new(
                crate::clap_host::plugins_in_file(&path)
                    .expect("the bundled gate scans")
                    .remove(0),
            );
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            let track = app.tracks[user].track.clone();
            app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(info.clone()));
            app.add_effect_to_chain(&track.effects, &crate::AnyPluginInfo::from_arc(info));
            let slots = || {
                [
                    master.snapshot()[0].clone(),
                    track.effects.snapshot()[0].clone(),
                ]
            };
            let links = || slots().map(|slot| slot.chosen(crate::effects::SlotInput::Sidechain));
            for slot in slots() {
                slot.set_live(crate::effects::SlotInput::Sidechain, Some(source_id));
            }

            app.remove_track(source);
            assert_eq!(links(), [None; 2]);
            app.undo();
            assert_eq!(links(), [Some(source_id); 2]);
            app.redo();
            assert_eq!(links(), [None; 2]);
            app.graceful_shutdown_plugins();
        });
    }

    fn gate_slot_on(
        app: &mut SlimphonicApp,
        chain: &crate::effects::EffectChain,
    ) -> std::sync::Arc<crate::effects::EffectSlot> {
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0);
        app.add_effect_to_chain(
            chain,
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        chain.snapshot()[0].clone()
    }

    fn listeners(app: &SlimphonicApp, id: u64) -> u32 {
        app.tracks[idx(app, id)].track.note_listeners()
    }

    /// Picking a track under "New MIDI input:" makes the gain-0 rope and
    /// sets the pick as one undo step; undoing it takes the rope and, with
    /// it, the pick.
    #[test]
    fn a_new_midi_input_makes_the_rope_and_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let mut rig = rig();
            let y_track = rig.app.tracks[idx(&rig.app, rig.y)].track.clone();
            let slot = gate_slot_on(&mut rig.app, &y_track.effects);
            rig.app.undo.undo_stack.clear();
            let depth = rig.app.undo.undo_stack.len();

            rig.app.add_slot_route(
                crate::effects::SlotInput::Midi,
                &slot,
                RouteTarget::Track(rig.y),
                rig.a,
            );
            rig.app.stage_routes();
            assert_eq!(slot.midi_source(), Some(rig.a));
            assert_eq!(slot.sidechain_source(), None, "the sidechain is untouched");
            assert!(rig.app.routes_between(rig.a, RouteTarget::Track(rig.y)));
            assert_eq!(listeners(&rig.app, rig.a), 1);
            assert_eq!(rig.app.undo.undo_stack.len(), depth + 1, "one step");

            rig.app.undo();
            assert!(!rig.app.routes_between(rig.a, RouteTarget::Track(rig.y)));
            assert_eq!(slot.midi_source(), None, "the pick went with its rope");
            assert_eq!(listeners(&rig.app, rig.a), 0);
            rig.app.redo();
            assert_eq!(slot.midi_source(), Some(rig.a), "redo brings both back");
            assert_eq!(listeners(&rig.app, rig.a), 1);
            rig.app.graceful_shutdown_plugins();
        });
    }

    /// "This track" is the slot's own track as its MIDI source: no rope is needed, a route
    /// commit keeps it and counts the track as its listener, and a track that plays no notes
    /// loses it.
    #[test]
    fn an_own_track_pick_needs_no_rope_and_counts_its_track_as_a_listener() {
        crate::settings::with_temp_config_home(|| {
            let mut rig = rig();
            let a_idx = idx(&rig.app, rig.a);
            rig.app.tracks[a_idx].kind = crate::TrackKind::Instrument;
            let a_track = rig.app.tracks[a_idx].track.clone();
            let own = gate_slot_on(&mut rig.app, &a_track.effects);
            own.set_live(crate::effects::SlotInput::Midi, Some(rig.a));
            let x_track = rig.app.tracks[idx(&rig.app, rig.x)].track.clone();
            let bus = gate_slot_on(&mut rig.app, &x_track.effects);
            bus.set_live(crate::effects::SlotInput::Midi, Some(rig.x));
            rig.app.stage_routes();
            assert_eq!(own.midi_source(), Some(rig.a));
            assert_eq!(listeners(&rig.app, rig.a), 1);
            assert_eq!(bus.midi_source(), None, "a Bus plays no notes of its own");

            rig.app.set_routes(vec![(rig.a, Vec::new())]);
            assert_eq!(own.midi_source(), Some(rig.a), "no route to anything");
            assert_eq!(listeners(&rig.app, rig.a), 1);
            own.set_live(crate::effects::SlotInput::Midi, None);
            rig.app.stage_routes();
            assert_eq!(listeners(&rig.app, rig.a), 0);
            rig.app.graceful_shutdown_plugins();
        });
    }

    /// Erasing the rope (here `remove_route` under a checkpoint, what the
    /// eraser does) clears the pick on the next route commit; one undo
    /// brings the rope and the pick back.
    #[test]
    fn erasing_the_rope_clears_the_midi_pick_and_undo_restores_both() {
        crate::settings::with_temp_config_home(|| {
            let mut rig = rig();
            let x_track = rig.app.tracks[idx(&rig.app, rig.x)].track.clone();
            let slot = gate_slot_on(&mut rig.app, &x_track.effects);
            // A -> X already exists at gain 100: the pick needs no new rope.
            rig.app.add_slot_route(
                crate::effects::SlotInput::Midi,
                &slot,
                RouteTarget::Track(rig.x),
                rig.a,
            );
            rig.app.stage_routes();
            assert_eq!(slot.midi_source(), Some(rig.a));
            assert_eq!(listeners(&rig.app, rig.a), 1);

            rig.app.push_app_undo();
            assert!(rig.app.remove_route(rig.a, RouteTarget::Track(rig.x)));
            rig.app.stage_routes();
            assert_eq!(slot.midi_source(), None);
            assert_eq!(listeners(&rig.app, rig.a), 0);

            rig.app.undo();
            assert!(rig.app.routes_between(rig.a, RouteTarget::Track(rig.x)));
            assert_eq!(slot.midi_source(), Some(rig.a));
            assert_eq!(listeners(&rig.app, rig.a), 1);
            rig.app.graceful_shutdown_plugins();
        });
    }

    /// A group edit's `set_routes` that leaves the source without a route
    /// to the slot's track clears the pick the same way.
    #[test]
    fn set_routes_that_drops_the_rope_clears_the_midi_pick() {
        crate::settings::with_temp_config_home(|| {
            let mut rig = rig();
            let x_track = rig.app.tracks[idx(&rig.app, rig.x)].track.clone();
            let slot = gate_slot_on(&mut rig.app, &x_track.effects);
            slot.set_live(crate::effects::SlotInput::Midi, Some(rig.a));
            rig.app.stage_routes();
            assert_eq!(slot.midi_source(), Some(rig.a));

            rig.app
                .set_routes(vec![(rig.a, vec![edge(RouteTarget::Master, 100.0)])]);
            assert_eq!(slot.midi_source(), None);
            assert_eq!(listeners(&rig.app, rig.a), 0);
            rig.app.graceful_shutdown_plugins();
        });
    }

    /// Master's chain takes a MIDI input from a track that routes to
    /// Master, and loses it with that route.
    #[test]
    fn a_master_effects_midi_pick_lives_and_dies_with_the_route_to_master() {
        crate::settings::with_temp_config_home(|| {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
            let source = app.add_track(InstrumentKind::Bus);
            let source_id = app.tracks[source].id;
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            let slot = gate_slot_on(&mut app, &master);

            app.add_slot_route(
                crate::effects::SlotInput::Midi,
                &slot,
                RouteTarget::Master,
                source_id,
            );
            app.stage_routes();
            assert_eq!(slot.midi_source(), Some(source_id));
            assert_eq!(app.tracks[source].track.note_listeners(), 1);

            assert!(app.remove_route(source_id, RouteTarget::Master));
            app.stage_routes();
            assert_eq!(slot.midi_source(), None);
            assert_eq!(app.tracks[source].track.note_listeners(), 0);
            app.graceful_shutdown_plugins();
        });
    }

    /// The MIDI source is the sidechain's twin through a track deletion:
    /// cleared, linked again by undo, cleared again by redo.
    #[test]
    fn deleting_a_midi_source_clears_it_and_undo_relinks_it() {
        crate::settings::with_temp_config_home(|| {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
            let user = app.add_track(InstrumentKind::Bus);
            let source = app.add_track(InstrumentKind::Bus);
            let source_id = app.tracks[source].id;
            // A pick lives only with its rope, to the track and to Master.
            let user_id = app.tracks[user].id;
            assert!(app.connect_route(source_id, RouteTarget::Track(user_id), 0.0));
            let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
            let info = std::sync::Arc::new(
                crate::clap_host::plugins_in_file(&path)
                    .expect("the bundled gate scans")
                    .remove(0),
            );
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            let track = app.tracks[user].track.clone();
            app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(info.clone()));
            app.add_effect_to_chain(&track.effects, &crate::AnyPluginInfo::from_arc(info));
            let slots = || {
                [
                    master.snapshot()[0].clone(),
                    track.effects.snapshot()[0].clone(),
                ]
            };
            let links = || slots().map(|slot| slot.chosen(crate::effects::SlotInput::Midi));
            for slot in slots() {
                slot.set_live(crate::effects::SlotInput::Midi, Some(source_id));
            }

            app.remove_track(source);
            assert_eq!(links(), [None; 2]);
            app.undo();
            assert_eq!(links(), [Some(source_id); 2]);
            app.redo();
            assert_eq!(links(), [None; 2]);
            app.graceful_shutdown_plugins();
        });
    }

    #[test]
    fn the_compressors_hidden_sidechain_param_follows_the_source() {
        let Some(info) = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Compressor")
        else {
            eprintln!("skipping: Slim Compressor not found by scan_plugins");
            return;
        };
        let mut rig = rig();
        let handle = rig.app.tracks[idx(&rig.app, rig.y)].track.clone();
        rig.app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
        );
        let flag = || {
            let slot = handle.effects.snapshot()[0].clone();
            let control = crate::effects::find_control(
                &slot.controls,
                crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM,
            )
            .expect("the Compressor has the hidden Sidechain param");
            assert!(control.flags().hidden());
            (slot.sidechain_source(), control.value.get())
        };
        assert_eq!(flag(), (None, 0.0));
        handle.effects.snapshot()[0].set_live(crate::effects::SlotInput::Sidechain, Some(rig.b));
        assert_eq!(flag(), (Some(rig.b), 1.0));
        handle.effects.snapshot()[0].set_live(crate::effects::SlotInput::Sidechain, None);
        assert_eq!(flag(), (None, 0.0));

        // Removing the slot and undoing that rebuilds it with both.
        handle.effects.snapshot()[0].set_live(crate::effects::SlotInput::Sidechain, Some(rig.b));
        let slot_id = handle.effects.snapshot()[0].id;
        rig.app
            .remove_effect(crate::EffectChainId::Track(rig.y), slot_id);
        assert!(handle.effects.snapshot().is_empty());
        rig.app.undo();
        assert_eq!(flag(), (Some(rig.b), 1.0));

        rig.app.remove_track(idx(&rig.app, rig.b));
        assert_eq!(flag(), (None, 0.0));
        assert_eq!(
            handle.effects.snapshot()[0].chosen(crate::effects::SlotInput::Sidechain),
            None
        );
        rig.app.graceful_shutdown_plugins();
    }

    #[test]
    fn a_take_track_feeds_its_parent_in_the_edges() {
        use crate::app_bus_hardware::{BusHardware, HardwareKind};
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(InstrumentKind::Bus);
        let bus_id = app.tracks[bus].id;
        app.tracks[bus].set_hardware(Some(BusHardware::new(HardwareKind::Input)));
        let take_id = app.ensure_child_track(bus_id).unwrap();
        assert!(app.connection_edges().contains(&(take_id, bus_id)));
        let take = app.take_track_idx(bus_id).unwrap();
        assert!(
            app.tracks[take].route_targets.is_empty(),
            "computed, never stored"
        );
        // The cycle check sees it: the Bus cannot be roped back into its take track.
        assert!(!app.connect_route(bus_id, RouteTarget::Track(take_id), 100.0));
        // And an explicit duplicate of the computed rope is refused.
        assert!(!app.connect_route(take_id, RouteTarget::Track(bus_id), 100.0));
    }
}
