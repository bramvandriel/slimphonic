//! Group Tracks on the session model (plan `20261007-GroupingUngrouping`
//! 1.4, 1.6, 1.7, 1.8): grouping the selection (Ctrl/Cmd+G), ungrouping and
//! dissolving (Ctrl/Cmd+Shift+G and the track menu), and the
//! hierarchy-aware track drop, plus Add Automation (a Linked Automation
//! Track, or a free one in a Group). The rules are `track_hierarchy`'s and
//! `routing_graph`'s pure functions; this applies what they work out, all
//! of it or none of it, as one undo step whose routes reach the audio
//! thread in one publish.

use crate::app_state::new_id;
use eframe::egui;

use crate::project::pieces::{order_keys, PieceName};
use crate::routing_graph::{membership_routes, LeaveMode, MembershipChange};
use crate::track_hierarchy::{self, DropSlot, HierarchyEdit, Refusal};
use crate::{RouteEdge, RouteTarget, Selection, SlimphonicApp, Track, TrackKind};

/// A grouping action from a track's menu, on the menu's targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GroupAction {
    Group,
    /// Grouped tracks leave their Group, their connection to it going to
    /// the Group's own output; a Group among them is dissolved.
    UngroupReroute,
    /// Grouped tracks leave their Group; only their connections to it go.
    UngroupBreak,
}

/// Which grouping entries a track menu offers for its targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct GroupMenu {
    pub(crate) can_group: bool,
    /// Some target is a Group's grouped track.
    pub(crate) has_members: bool,
    /// Some target is a Group.
    pub(crate) has_groups: bool,
}

/// The "Add Automation" menu entry's hover text for a track of `kind`,
/// `None` for a kind that doesn't offer it (plan 1.8, 1.6 item 5): what
/// `SlimphonicApp::add_automation_for` makes on it.
pub(crate) fn add_automation_hover(kind: TrackKind) -> Option<&'static str> {
    if kind == TrackKind::Group {
        Some(crate::texts::text("track_menu.add_automation_group"))
    } else if kind.links_children() {
        Some(crate::texts::text("track_menu.add_automation_linked"))
    } else {
        None
    }
}

/// Every track menu's grouping entries for one frame, worked out once
/// before the rows are drawn (a row can't see the other tracks).
pub(crate) struct GroupMenus {
    /// For a menu on the selection.
    selection: GroupMenu,
    /// Each track's own menu (`group_menu` on it alone), for a menu on one
    /// unselected track.
    tracks: std::collections::HashMap<u64, GroupMenu>,
}

impl GroupMenus {
    /// The entries of a menu opened on track `id`: the selection's when it
    /// belongs to it (`selected`), else its own.
    pub(crate) fn for_track(&self, id: u64, selected: bool) -> GroupMenu {
        if selected {
            return self.selection;
        }
        self.tracks.get(&id).copied().unwrap_or_default()
    }
}

impl SlimphonicApp {
    /// This frame's `GroupMenus`.
    pub(crate) fn group_menus(&self) -> GroupMenus {
        let tracks = self
            .tracks
            .iter()
            .map(|t| (t.id, self.group_menu(&[t.id])))
            .collect();
        GroupMenus {
            selection: self.group_menu(self.selection.track_ids()),
            tracks,
        }
    }

    fn name_of(&self, id: u64) -> String {
        self.tracks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.clone())
            .unwrap_or_default()
    }

    /// The status-bar line for a refused grouping edit or drop.
    pub(crate) fn refusal_message(&self, refusal: Refusal) -> String {
        match refusal {
            Refusal::ParentRefuses { child, parent } => {
                let reason = if self.kind_of(child).is_some_and(|k| !k.is_target()) {
                    "a reference track is outside the mix"
                } else if self.kind_of(child) == Some(TrackKind::Group) {
                    "a Group can't go into another track"
                } else if self.kind_of(parent).is_some_and(TrackKind::links_children) {
                    "only a free Automation track can be linked to it"
                } else {
                    "only a Group takes dropped tracks"
                };
                format!(
                    "Can't drop '{}' into '{}': {reason}.",
                    self.name_of(child),
                    self.name_of(parent)
                )
            }
            Refusal::ForeignTargets { track, parent } => format!(
                "Can't link '{}' to '{}': it automates parameters that aren't '{}''s own.",
                self.name_of(track),
                self.name_of(parent),
                self.name_of(parent)
            ),
            Refusal::HasParent { track } => format!(
                "Can't group '{}': only top-level tracks can be grouped.",
                self.name_of(track)
            ),
            Refusal::NotGroupable { track } => format!(
                "Can't group '{}': a reference track is outside the mix.",
                self.name_of(track)
            ),
            Refusal::IsAGroup { track } => format!(
                "Can't group '{}': a Group can't go into another Group.",
                self.name_of(track)
            ),
        }
    }

    /// What a track menu on `ids` offers.
    pub(crate) fn group_menu(&self, ids: &[u64]) -> GroupMenu {
        GroupMenu {
            can_group: !ids.is_empty()
                && track_hierarchy::group_refusal(&self.tracks, ids).is_none(),
            has_members: !track_hierarchy::grouped(&self.tracks, ids).is_empty(),
            has_groups: ids
                .iter()
                .any(|&id| self.kind_of(id) == Some(TrackKind::Group)),
        }
    }

    /// `edit`'s moves as Group membership changes: a parent that isn't a
    /// Group (or the Group `new_group` about to exist) counts as none.
    fn membership_changes(
        &self,
        edit: &HierarchyEdit,
        new_group: Option<u64>,
    ) -> Vec<MembershipChange> {
        let group = |p: Option<u64>| {
            p.filter(|&id| Some(id) == new_group || self.kind_of(id) == Some(TrackKind::Group))
        };
        edit.moves
            .iter()
            .map(|&(track, from, to)| MembershipChange {
                track,
                from: group(from),
                to: group(to),
            })
            .collect()
    }

    /// Every track's routes after `changes`, or why not (a loop) as a
    /// status-bar line.
    fn routes_after(
        &self,
        changes: &[MembershipChange],
        leave: LeaveMode,
    ) -> Result<Vec<(u64, Vec<RouteEdge>)>, String> {
        let routes: Vec<(u64, Vec<RouteEdge>)> = self
            .tracks
            .iter()
            .map(|t| (t.id, t.route_targets.clone()))
            .collect();
        membership_routes(&routes, changes, leave, &self.sidechain_taps()).map_err(|l| {
            let (from, to) = (self.name_of(l.from), self.name_of(l.to));
            if from.is_empty() || to.is_empty() {
                "Not done: it would make a routing loop.".to_string()
            } else {
                format!("Not done: routing '{from}' to '{to}' would make a loop.")
            }
        })
    }

    /// Whether a regrouping writes a piece another installation holds, which refuses it as a
    /// whole before anything changes: the Lane of a `moved` track, the Sound of a track whose
    /// routes differ in `routes` (`routes_after`'s result), the Sound of a feeder of a
    /// `dissolved` Group (it is deleted and its feeders go to its output). A reorder also
    /// rewrites the Lane of every track whose order key the save would change
    /// (`pieces::order_keys` keeps the longest ascending run, so an unmoved neighbour can get
    /// a new key); when the keys run out and every Lane is renumbered, the moved Lanes alone
    /// are asked (C8b's backstop).
    pub(crate) fn refuse_regroup(
        &mut self,
        moved: &[u64],
        order: &[u64],
        routes: &[(u64, Vec<RouteEdge>)],
        dissolved: &[u64],
    ) -> bool {
        let old = &self.save.autosave.order_keys;
        let today: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
        let (before, after) = (order_keys(&today, old), order_keys(order, old));
        let mut lanes: Vec<u64> = (order.iter().copied())
            .filter(|id| before.get(id) != after.get(id))
            .collect();
        if lanes.len() == order.len() {
            lanes.clear();
        }
        lanes.extend(moved);
        let rerouted = (routes.iter())
            .filter(|(id, edges)| {
                (self.tracks.iter()).any(|t| t.id == *id && t.route_targets != *edges)
            })
            .map(|(id, _)| *id);
        let feeders = (self.tracks.iter())
            .filter(|t| {
                (t.route_targets.iter())
                    .any(|e| matches!(e.target, RouteTarget::Track(g) if dissolved.contains(&g)))
            })
            .map(|t| t.id);
        let pieces: Vec<PieceName> = (lanes.into_iter().map(PieceName::Lane))
            .chain(rerouted.chain(feeders).map(PieceName::Sound))
            .collect();
        pieces.into_iter().any(|piece| self.refuse_if_held(piece))
    }

    pub(crate) fn set_routes(&mut self, routes: Vec<(u64, Vec<RouteEdge>)>) {
        for (id, track_routes) in routes {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                track.route_targets = track_routes;
            }
        }
        self.stage_routes();
    }

    /// Sets the parents and the order `edit` gives (routes are the
    /// caller's); a track landing in an Instrument, Samples or Bus track is
    /// linked to it (`track_hierarchy::link_under`). A track leaving a
    /// folded Group takes its own height back, one landing in one is folded
    /// away (`sync_fold_heights`). No undo step of its own.
    pub(crate) fn apply_hierarchy_edit(&mut self, edit: &HierarchyEdit) {
        for &(id, _, parent) in &edit.moves {
            let linked = track_hierarchy::link_under(&self.tracks, parent);
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                track.parent_id = parent;
                track.linked_to = linked;
            }
        }
        self.sync_fold_heights();
        self.reorder_tracks(&edit.order);
        self.debug_check_hierarchy();
    }

    /// A new, empty Group at the end of the list ("+ Group").
    pub(crate) fn add_group_track(&mut self) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name("Group");
        let idx = self.add_track_with_name(name);
        self.tracks[idx].kind = TrackKind::Group;
        self.select_track(idx);
        idx
    }

    /// Groups `ids` (their subtrees with them) under a new Group named
    /// "Group" (made unique), placed at the topmost one's row, as one undo
    /// step; each one's route to Master goes to the Group, which goes to
    /// Master. The new Group becomes the selection. Refused with the
    /// reason in the status bar unless every one is top level and not a
    /// Group. Returns the Group's id.
    pub(crate) fn group_tracks(&mut self, ids: &[u64]) -> Option<u64> {
        // A reference stays in its strip: it is never a group's member.
        let ids: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.tracks
                    .iter()
                    .any(|t| t.id == *id && !t.kind.is_outside_mix())
            })
            .collect();
        let ids = ids.as_slice();
        if ids.is_empty() {
            return None;
        }
        let group_id = new_id();
        let edit = match track_hierarchy::plan_group(&self.tracks, ids, group_id) {
            Ok(edit) => edit,
            Err(refusal) => {
                self.status.warn(self.refusal_message(refusal));
                return None;
            }
        };
        let changes = self.membership_changes(&edit, Some(group_id));
        let routes = match self.routes_after(&changes, LeaveMode::Reroute) {
            Ok(routes) => routes,
            Err(message) => {
                self.status.warn(message);
                return None;
            }
        };
        let moved: Vec<u64> = edit.moves.iter().map(|m| m.0).collect();
        if self.refuse_regroup(&moved, &edit.order, &routes, &[]) {
            return None;
        }
        self.as_one_undo_step(|app| {
            let name = app.unique_instrument_name("Group");
            // Published with the reroute below, in one graph.
            let idx = app.add_track_unpublished(name, group_id);
            app.tracks[idx].kind = TrackKind::Group;
            app.set_routes(routes);
            app.apply_hierarchy_edit(&edit);
            app.publish_track_list();
            app.selection = Selection::single(group_id);
        });
        Some(group_id)
    }

    /// Takes the grouped tracks among `ids` out of their Groups (plan
    /// 1.6), each landing at the top level right below its Group, as one
    /// undo step: their connection to the Group goes to the Group's own
    /// output targets (`Reroute`) or is removed (`Break`); every other
    /// connection stays. A Group among `ids` is dissolved (with
    /// `Reroute`): its members leave it and it is deleted. An emptied Group
    /// stays. Refused whole, with the reason, if a reroute would make a
    /// loop. Returns whether anything changed.
    pub(crate) fn ungroup_tracks(&mut self, ids: &[u64], leave: LeaveMode) -> bool {
        let groups: Vec<u64> = match leave {
            LeaveMode::Reroute => ids
                .iter()
                .copied()
                .filter(|&id| self.kind_of(id) == Some(TrackKind::Group))
                .collect(),
            LeaveMode::Break => Vec::new(),
        };
        // A dissolved Group's members leave it; a member picked with its
        // Group is handled once.
        let mut leaving: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| !groups.contains(id))
            .collect();
        for &group in &groups {
            leaving.extend(track_hierarchy::children_of(&self.tracks, group));
        }
        let edit = track_hierarchy::plan_ungroup(&self.tracks, &leaving);
        if edit.moves.is_empty() && groups.is_empty() {
            self.status
                .warn("Nothing to ungroup: no grouped track selected.");
            return false;
        }
        let changes = self.membership_changes(&edit, None);
        let routes = match self.routes_after(&changes, leave) {
            Ok(routes) => routes,
            Err(message) => {
                self.status.warn(message);
                return false;
            }
        };
        let moved: Vec<u64> = edit.moves.iter().map(|m| m.0).collect();
        if self.refuse_regroup(&moved, &edit.order, &routes, &groups)
            || self.refuse_removal(&groups)
        {
            return false;
        }
        self.as_one_undo_step(|app| {
            app.set_routes(routes);
            app.apply_hierarchy_edit(&edit);
            if !groups.is_empty() {
                // What else fed a dissolved Group goes to its output too.
                app.delete_tracks(&groups, true);
            }
        });
        true
    }

    /// "Add Automation" on track `parent` (plan 1.8, 1.6 item 5), as one
    /// undo step: on an Instrument, Samples or Bus track, a Linked
    /// Automation Track right below it and its earlier children; on a
    /// Group, a free Automation track as the Group's last track, its route
    /// to Master going to the Group like any track joining it. With
    /// `select` the new track is selected (the recorder passes false: it
    /// must not move where live input goes). Returns its id; `None` for a
    /// kind that takes no automation child.
    pub(crate) fn add_automation_for(&mut self, parent: u64, select: bool) -> Option<u64> {
        let kind = self.kind_of(parent)?;
        if !kind.accepts_child(TrackKind::Automation) {
            return None;
        }
        Some(self.add_automation_child(Some(parent), select))
    }

    /// A free Automation track at the end of the track list, under no
    /// track: where the recorder puts automation of a parameter whose
    /// owner has no track to hang a child on (Master's effects).
    pub(crate) fn add_top_level_automation(&mut self, select: bool) -> u64 {
        self.add_automation_child(None, select)
    }

    fn add_automation_child(&mut self, parent: Option<u64>, select: bool) -> u64 {
        let kind = parent.and_then(|p| self.kind_of(p));
        let id = new_id();
        // The order with the new track right after `parent`'s subtree.
        let mut order = self.track_order();
        let at = match parent {
            Some(parent) => {
                let subtree = track_hierarchy::subtree(&self.tracks, parent);
                order
                    .iter()
                    .rposition(|t| subtree.contains(t))
                    .map_or(order.len(), |last| last + 1)
            }
            None => order.len(),
        };
        order.insert(at, id);
        let joins_group = kind == Some(TrackKind::Group);
        self.as_one_undo_step(|app| {
            let name = app.unique_instrument_name("Automation");
            let idx = app.add_track_unpublished(name, id);
            let track = &mut app.tracks[idx];
            track.kind = TrackKind::Automation;
            track.parent_id = parent;
            track.linked_to = parent.filter(|_| kind.is_some_and(|k| k.links_children()));
            if let (true, Some(parent)) = (joins_group, parent) {
                let change = MembershipChange {
                    track: id,
                    from: None,
                    to: Some(parent),
                };
                // Joining a Group can't close a loop: nothing routes into
                // the new track.
                if let Ok(routes) = app.routes_after(&[change], LeaveMode::Reroute) {
                    app.set_routes(routes);
                }
            }
            // Folded away at once when the Group is folded.
            app.sync_fold_heights();
            app.reorder_tracks(&order);
            app.publish_track_list();
            app.debug_check_hierarchy();
            if select {
                app.selection = Selection::single(id);
            }
        });
        id
    }

    /// A track menu's grouping entry on its targets `ids`.
    pub(crate) fn apply_group_action(&mut self, action: GroupAction, ids: &[u64]) {
        match action {
            GroupAction::Group => {
                self.group_tracks(ids);
            }
            GroupAction::UngroupReroute => {
                self.ungroup_tracks(ids, LeaveMode::Reroute);
            }
            GroupAction::UngroupBreak => {
                self.ungroup_tracks(ids, LeaveMode::Break);
            }
        }
    }

    /// Ctrl/Cmd+G and Ctrl/Cmd+Shift+G on the selected tracks, main window
    /// only, never while a text field has keyboard focus.
    pub(crate) fn handle_group_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use crate::actions::{pressed, Action};
        let action = if pressed(ctx, Action::Group) {
            GroupAction::Group
        } else if pressed(ctx, Action::Ungroup) {
            GroupAction::UngroupReroute
        } else {
            return;
        };
        let ids = self.selection.track_ids().to_vec();
        if !ids.is_empty() {
            self.apply_group_action(action, &ids);
        }
    }

    /// A track drag released at `slot` (plan 1.4), as one undo step: the
    /// dragged block lands there; a track that changes Group has its
    /// connection rerouted (into a Group from the top level: its route to
    /// Master; between Groups: its routes to the old one; out to the top
    /// level: to the old Group's own output). Free Automation tracks
    /// dropped into an Instrument, Samples or Bus track are linked to it
    /// for good (plan 1.8), said in the status bar. A drop that is illegal
    /// for any dragged track (a target that isn't the new parent's own
    /// among them), or would make a routing loop, changes nothing and says
    /// why. Returns whether anything moved.
    /// An instrument plugin dropped on Group `group`: a new Instrument
    /// track playing it, made the Group's last member, as one undo step.
    /// Returns the new track's index.
    pub(crate) fn add_instrument_into_group(
        &mut self,
        group: u64,
        source: &crate::plugin_source::PluginSource,
        display_name: &str,
    ) -> Option<usize> {
        self.as_one_undo_step(|app| {
            let idx = app.add_track_with_plugin(source, display_name);
            let id = app.tracks.get(idx)?.id;
            app.selection = Selection::single(id);
            app.drop_tracks(id, DropSlot::Into(group));
            app.tracks.iter().position(|t| t.id == id)
        })
    }

    pub(crate) fn drop_tracks(&mut self, dragged: u64, slot: DropSlot) -> bool {
        let block = dragged_block(&self.tracks, &self.selection, dragged);
        let edit = match track_hierarchy::plan_drop(&self.tracks, &block, slot) {
            Ok(Some(edit)) => edit,
            Ok(None) => return false,
            Err(refusal) => {
                self.status.warn(self.refusal_message(refusal));
                return false;
            }
        };
        let changes = self.membership_changes(&edit, None);
        let routes = match self.routes_after(&changes, LeaveMode::Reroute) {
            Ok(routes) => routes,
            Err(message) => {
                self.status.warn(message);
                return false;
            }
        };
        if self.refuse_regroup(&block, &edit.order, &routes, &[]) {
            return false;
        }
        let linking: Vec<u64> = edit
            .moves
            .iter()
            .filter(|(_, _, to)| track_hierarchy::link_under(&self.tracks, *to).is_some())
            .map(|(id, _, _)| *id)
            .collect();
        self.as_one_undo_step(|app| {
            app.set_routes(routes);
            app.apply_hierarchy_edit(&edit);
        });
        if let (Some(first), Some(parent)) = (
            linking.first(),
            slot.parent().filter(|_| !linking.is_empty()),
        ) {
            self.status.info(if linking.len() == 1 {
                format!(
                    "'{}' is now linked to '{}' and automates only its parameters.",
                    self.name_of(*first),
                    self.name_of(parent)
                )
            } else {
                format!(
                    "{} automation tracks are now linked to '{}' and automate only its parameters.",
                    linking.len(),
                    self.name_of(parent)
                )
            });
        }
        true
    }
}

/// The tracks a drag of `dragged` carries: the selection when it is part
/// of it, else just it, each with its subtree (a Linked Automation Track
/// never on its own).
pub(crate) fn dragged_block(tracks: &[Track], selection: &Selection, dragged: u64) -> Vec<u64> {
    let picked: Vec<u64> = if selection.contains(dragged) {
        selection.track_ids().to_vec()
    } else {
        vec![dragged]
    };
    track_hierarchy::movable_block(tracks, &picked)
}

#[cfg(test)]
/// The slot under the pointer for a drag of `dragged` over track `row`
/// (`track_hierarchy::drop_slot_at` with the block it carries).
pub(crate) fn drop_slot_for(
    tracks: &[Track],
    selection: &Selection,
    dragged: u64,
    row: u64,
    fraction: f32,
) -> DropSlot {
    let block = dragged_block(tracks, selection, dragged);
    track_hierarchy::drop_slot_at(tracks, &block, row, fraction)
}

/// Whether a drop of `dragged` at `slot` would be refused (the drop
/// indicator then turns into a warning).
pub(crate) fn drop_refused(
    tracks: &[Track],
    selection: &Selection,
    dragged: u64,
    slot: DropSlot,
) -> bool {
    let block = dragged_block(tracks, selection, dragged);
    track_hierarchy::plan_drop(tracks, &block, slot).is_err()
}

#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod tests;
