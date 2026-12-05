//! Hierarchy edits worked out before anything changes (plan
//! `20261007-GroupingUngrouping` 1.4, 1.6): a drop, grouping and
//! ungrouping each become a `HierarchyEdit` (the new order plus every
//! membership change), checked against the invariants on a copy, so the
//! app applies all of it or none of it.

use super::{
    ancestors, check_invariants, children_of, close_over_subtrees, find, link_allows, link_under,
    parent_in, subtree, HierarchyNode,
};
use crate::parameters::ParameterId;
use crate::TrackKind;

/// The tracks of `block` whose parent isn't in it: what a move re-parents
/// (the rest follow their parent).
pub(crate) fn block_roots<T: HierarchyNode>(nodes: &[T], block: &[u64]) -> Vec<u64> {
    block
        .iter()
        .copied()
        .filter(|&id| {
            find(nodes, id)
                .and_then(|n| n.parent_id())
                .is_none_or(|p| !block.contains(&p))
        })
        .collect()
}

/// Whether a drag may drop tracks into a track of this kind: a Group
/// always; an Instrument, Samples or Bus track only while the drag
/// `links` (carries free Automation tracks only, which it would link,
/// plan 1.8). Whether each dragged track may land there is `plan_drop`'s.
fn takes_dropped_children(kind: TrackKind, links: bool) -> bool {
    kind == TrackKind::Group || (links && kind.links_children())
}

/// Whether a drag of `block` could link it to a new parent: every track it
/// moves (its roots) is a free Automation track. Only such a drag sees
/// the slots inside an Instrument, Samples or Bus track; any other drag
/// skips them, since nothing else can land there.
pub(crate) fn drag_links<T: HierarchyNode>(nodes: &[T], block: &[u64]) -> bool {
    let roots = block_roots(nodes, block);
    !roots.is_empty()
        && roots.iter().all(|&id| {
            find(nodes, id)
                .is_some_and(|n| n.node_kind() == TrackKind::Automation && n.linked_to().is_none())
        })
}

/// Where a track drag would land (plan 1.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DropSlot {
    /// Onto a parent's header: the dragged tracks become its last
    /// children.
    Into(u64),
    /// Between rows: right above track `before` (`None`: the end of the
    /// list), as children of `parent` (`None`: the top level).
    At {
        parent: Option<u64>,
        before: Option<u64>,
    },
}

impl DropSlot {
    /// The end of the list, at the top level: below every track.
    pub(crate) const END: DropSlot = DropSlot::At {
        parent: None,
        before: None,
    };

    /// The parent the dropped tracks get.
    pub(crate) fn parent(self) -> Option<u64> {
        match self {
            DropSlot::Into(p) => Some(p),
            DropSlot::At { parent, .. } => parent,
        }
    }
}

/// The first track below `id`'s subtree that isn't in `skip`.
fn after_subtree<T: HierarchyNode>(nodes: &[T], id: u64, skip: &[u64]) -> Option<u64> {
    let inside = subtree(nodes, id);
    let last = nodes.iter().rposition(|n| inside.contains(&n.node_id()))?;
    nodes[last + 1..]
        .iter()
        .map(|n| n.node_id())
        .find(|id| !skip.contains(id))
}

/// The slot under the pointer while dragging `block` over track `row`, at
/// `fraction` of its height (0 = its top edge, 1 = its bottom edge). A
/// drop parent's header takes its middle half as "into"; above a row is
/// that row's own level; below a row is the next row's level, so below a
/// parent's last child is outside it (plan 1.4). A drop parent is a Group,
/// or an Instrument, Samples or Bus track while dragging free Automation
/// tracks (`drag_links`). A slot inside a parent that doesn't take this
/// drag (between a track and its Linked Automation Tracks, for any other
/// drag) moves out to just below that parent's subtree.
pub(crate) fn drop_slot_at<T: HierarchyNode>(
    nodes: &[T],
    block: &[u64],
    row: u64,
    fraction: f32,
) -> DropSlot {
    let Some(node) = find(nodes, row) else {
        return DropSlot::END;
    };
    let links = drag_links(nodes, block);
    let is_drop_parent = takes_dropped_children(node.node_kind(), links);
    let (upper, lower) = if is_drop_parent {
        (fraction < 0.25, fraction > 0.75)
    } else {
        (fraction < 0.5, fraction >= 0.5)
    };
    let first_child = children_of(nodes, row).first().copied();
    let slot = if upper {
        DropSlot::At {
            parent: parent_in(nodes, node).map(|p| p.node_id()),
            before: Some(row),
        }
    } else if !lower {
        DropSlot::Into(row)
    } else if let Some(first) = first_child.filter(|_| is_drop_parent) {
        DropSlot::At {
            parent: Some(row),
            before: Some(first),
        }
    } else {
        let next = after_subtree(nodes, row, &[]);
        DropSlot::At {
            parent: next
                .and_then(|n| find(nodes, n))
                .and_then(|n| parent_in(nodes, n))
                .map(|p| p.node_id()),
            before: next,
        }
    };
    lift_out_of_closed_parents(nodes, slot, links)
}

fn lift_out_of_closed_parents<T: HierarchyNode>(
    nodes: &[T],
    mut slot: DropSlot,
    links: bool,
) -> DropSlot {
    // Each step moves one level up, so the depth bounds it.
    for _ in 0..=nodes.len() {
        let DropSlot::At {
            parent: Some(parent),
            ..
        } = slot
        else {
            return slot;
        };
        match find(nodes, parent) {
            Some(p) if !takes_dropped_children(p.node_kind(), links) => {
                slot = DropSlot::At {
                    parent: parent_in(nodes, p).map(|g| g.node_id()),
                    before: after_subtree(nodes, parent, &[]),
                };
            }
            _ => return slot,
        }
    }
    slot
}

/// A hierarchy edit worked out but not applied: the new order (every
/// track id, top to bottom, a new Group's included) and each track whose
/// parent changes, as `(track, old parent, new parent)`. Routing follows
/// those membership changes (`routing_graph::membership_routes`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct HierarchyEdit {
    pub(crate) order: Vec<u64>,
    pub(crate) moves: Vec<(u64, Option<u64>, Option<u64>)>,
}

/// Why a grouping edit or a drop can't happen; nothing changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Refusal {
    /// `parent` doesn't take `child` (a Group into a Group, a track into
    /// an Instrument).
    ParentRefuses { child: u64, parent: u64 },
    /// A free Automation track dropped onto an Instrument, Samples or Bus
    /// track `parent` automates something that isn't `parent`'s own, so
    /// it can't be linked to it (plan 1.8).
    ForeignTargets { track: u64, parent: u64 },
    /// Grouping is offered only for top-level tracks.
    HasParent { track: u64 },
    /// A Group can't be grouped.
    IsAGroup { track: u64 },
    /// A track no Group takes (`TrackKind::is_target`: a Reference) can't be grouped.
    NotGroupable { track: u64 },
}

/// A copy of a node with an edit applied, for checking the result before
/// touching the real tracks.
struct Simulated {
    id: u64,
    kind: TrackKind,
    parent: Option<u64>,
    linked: Option<u64>,
    targets: Vec<ParameterId>,
    takes: Option<TrackKind>,
}

impl HierarchyNode for Simulated {
    fn node_id(&self) -> u64 {
        self.id
    }
    fn node_kind(&self) -> TrackKind {
        self.kind
    }
    fn parent_id(&self) -> Option<u64> {
        self.parent
    }
    fn linked_to(&self) -> Option<u64> {
        self.linked
    }
    fn targets(&self) -> Vec<ParameterId> {
        self.targets.clone()
    }
    fn takes_kind(&self) -> Option<TrackKind> {
        self.takes
    }
}

/// `nodes` after `edit`, plus `extra` (a new Group) when given.
fn simulate<T: HierarchyNode>(
    nodes: &[T],
    edit: &HierarchyEdit,
    extra: Option<(u64, TrackKind)>,
) -> Vec<Simulated> {
    let mut out: Vec<Simulated> = nodes
        .iter()
        .map(|n| Simulated {
            id: n.node_id(),
            kind: n.node_kind(),
            parent: n.parent_id(),
            linked: n.linked_to(),
            targets: n.targets(),
            takes: n.takes_kind(),
        })
        .chain(extra.map(|(id, kind)| Simulated {
            id,
            kind,
            parent: None,
            linked: None,
            targets: Vec::new(),
            takes: None,
        }))
        .collect();
    for &(id, _, parent) in &edit.moves {
        let linked = link_under(&out, parent);
        if let Some(n) = out.iter_mut().find(|n| n.id == id) {
            n.parent = parent;
            n.linked = linked;
        }
    }
    out.sort_by_key(|n| edit.order.iter().position(|id| *id == n.id));
    out
}

fn order_of<T: HierarchyNode>(nodes: &[T]) -> Vec<u64> {
    nodes.iter().map(|n| n.node_id()).collect()
}

/// A drop of `block` (a `movable_block`) at `slot`. `Ok(None)` when
/// nothing would change (a drop onto the block itself); `Err` when any
/// dragged track can't land there, which rejects the whole drop (plan
/// default 1). The block's roots take the slot's parent, their subtrees
/// follow, and the block keeps its visual order.
pub(crate) fn plan_drop<T: HierarchyNode>(
    nodes: &[T],
    block: &[u64],
    slot: DropSlot,
) -> Result<Option<HierarchyEdit>, Refusal> {
    if block.is_empty() {
        return Ok(None);
    }
    let order = order_of(nodes);
    let parent = slot.parent();
    let before = match slot {
        DropSlot::Into(p) => after_subtree(nodes, p, block),
        // Right above a dragged track: above the next one that stays.
        DropSlot::At { before, .. } => before.and_then(|b| {
            let at = order.iter().position(|id| *id == b)?;
            order[at..].iter().copied().find(|id| !block.contains(id))
        }),
    };
    if let Some(p) = parent {
        // Into the block itself (a Group onto its own child): no move.
        if block.contains(&p) || ancestors(nodes, p).iter().any(|a| block.contains(a)) {
            return Ok(None);
        }
    }
    let roots = block_roots(nodes, block);
    if let Some(p) = parent {
        for &root in &roots {
            if let Some(refusal) = landing_refusal(nodes, root, p) {
                return Err(refusal);
            }
        }
    }
    let new_order = crate::track_selection::insert_block(&order, block, before);
    let moves: Vec<(u64, Option<u64>, Option<u64>)> = roots
        .iter()
        .filter_map(|&root| {
            let old = find(nodes, root)?.parent_id();
            (old != parent).then_some((root, old, parent))
        })
        .collect();
    if new_order == order && moves.is_empty() {
        return Ok(None);
    }
    let edit = HierarchyEdit {
        order: new_order,
        moves,
    };
    // A slot that doesn't fit its parent (only a hand-made one): no move.
    if check_invariants(&simulate(nodes, &edit, None)).is_err() {
        return Ok(None);
    }
    Ok(Some(edit))
}

/// Why track `root` can't be dropped into `parent`, if it can't: a Group
/// takes every kind it accepts; an Instrument, Samples or Bus track takes
/// a free Automation track automating nothing but its own parameters
/// (`link_allows`), which the drop then links to it for good (plan 1.8);
/// nothing else takes a dropped track.
pub(crate) fn landing_refusal<T: HierarchyNode>(
    nodes: &[T],
    root: u64,
    parent: u64,
) -> Option<Refusal> {
    let refuses = Some(Refusal::ParentRefuses {
        child: root,
        parent,
    });
    let (Some(r), Some(p)) = (find(nodes, root), find(nodes, parent)) else {
        return refuses;
    };
    let kind = p.node_kind();
    if !kind.accepts_child(r.node_kind()) {
        return refuses;
    }
    if kind == TrackKind::Group {
        return None;
    }
    // A take track is made by arming its Input Bus, never dropped there.
    if r.node_kind() != TrackKind::Automation {
        return refuses;
    }
    if !kind.links_children() || r.linked_to().is_some() {
        return refuses;
    }
    if r.targets().iter().all(|&t| link_allows(parent, t)) {
        None
    } else {
        Some(Refusal::ForeignTargets {
            track: root,
            parent,
        })
    }
}

/// The tracks of `ids` not below another one of them, top to bottom: a
/// selected parent implies its children, and each track is handled once.
pub(crate) fn outermost<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> Vec<u64> {
    nodes
        .iter()
        .map(|n| n.node_id())
        .filter(|id| ids.contains(id) && !ancestors(nodes, *id).iter().any(|a| ids.contains(a)))
        .collect()
}

/// Why `ids` can't be grouped, if they can't: Group is offered only when
/// every one is top level and not itself a Group (plan default 5).
pub(crate) fn group_refusal<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> Option<Refusal> {
    outermost(nodes, ids).into_iter().find_map(|id| {
        let node = find(nodes, id)?;
        if node.node_kind() == TrackKind::Group {
            Some(Refusal::IsAGroup { track: id })
        } else if !node.node_kind().is_target() {
            Some(Refusal::NotGroupable { track: id })
        } else if parent_in(nodes, node).is_some() {
            Some(Refusal::HasParent { track: id })
        } else {
            None
        }
    })
}

/// Grouping `ids` under a new Group `group_id` (not in `nodes` yet): the
/// Group takes the topmost one's place, and the grouped tracks, each with
/// its subtree, gather right below it in their visual order (plan 1.6).
pub(crate) fn plan_group<T: HierarchyNode>(
    nodes: &[T],
    ids: &[u64],
    group_id: u64,
) -> Result<HierarchyEdit, Refusal> {
    if let Some(refusal) = group_refusal(nodes, ids) {
        return Err(refusal);
    }
    let roots = outermost(nodes, ids);
    let block = close_over_subtrees(nodes, &roots);
    let order = order_of(nodes);
    let first = order.iter().position(|id| block.contains(id));
    let kept_above = first.map_or(0, |at| {
        order[..at].iter().filter(|id| !block.contains(id)).count()
    });
    let rest: Vec<u64> = order
        .iter()
        .copied()
        .filter(|id| !block.contains(id))
        .collect();
    let mut new_order = rest[..kept_above].to_vec();
    new_order.push(group_id);
    new_order.extend(&block);
    new_order.extend(&rest[kept_above..]);
    let edit = HierarchyEdit {
        order: new_order,
        moves: roots.iter().map(|&r| (r, None, Some(group_id))).collect(),
    };
    debug_assert_eq!(
        check_invariants(&simulate(nodes, &edit, Some((group_id, TrackKind::Group)))),
        Ok(())
    );
    Ok(edit)
}

/// The Group each of `ids` belongs to, for the ones that are a Group's
/// own grouped track: `(track, group)`, top to bottom, outermost only.
pub(crate) fn grouped<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> Vec<(u64, u64)> {
    outermost(nodes, ids)
        .into_iter()
        .filter_map(|id| {
            let parent = find(nodes, id)?.parent_id()?;
            (find(nodes, parent)?.node_kind() == TrackKind::Group).then_some((id, parent))
        })
        .collect()
}

/// Ungrouping `ids`: each one that is a Group's own grouped track goes to
/// the top level with its subtree, right below what stays of its Group,
/// keeping their visual order (plan 1.6). Other tracks in `ids` are left
/// alone.
pub(crate) fn plan_ungroup<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> HierarchyEdit {
    let mut order = order_of(nodes);
    let mut moves = Vec::new();
    let leaving = grouped(nodes, ids);
    let mut groups: Vec<u64> = Vec::new();
    for (_, g) in &leaving {
        if !groups.contains(g) {
            groups.push(*g);
        }
    }
    for group in groups {
        let members: Vec<u64> = leaving
            .iter()
            .filter(|(_, g)| *g == group)
            .map(|(id, _)| *id)
            .collect();
        let block = close_over_subtrees(nodes, &members);
        let staying = subtree(nodes, group);
        let rest: Vec<u64> = order
            .iter()
            .copied()
            .filter(|id| !block.contains(id))
            .collect();
        let last = rest.iter().rposition(|id| staying.contains(id));
        let before = last.and_then(|at| rest.get(at + 1).copied());
        order = crate::track_selection::insert_block(&order, &block, before);
        moves.extend(members.iter().map(|&m| (m, Some(group), None)));
    }
    HierarchyEdit { order, moves }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{linked, on, on_master, top, Node};
    use super::*;
    use crate::parameters::ParameterOwner;

    fn member(id: u64, kind: TrackKind, group: u64) -> Node {
        Node {
            parent: Some(group),
            ..top(id, kind)
        }
    }

    /// 1 Instrument, 10 Group (+11 Instrument (+12 linked), 13 Sample),
    /// 2 Bus (+3 linked), 4 Sample, 20 Group (+21 Recording).
    fn grouped_tree() -> Vec<Node> {
        vec![
            top(1, TrackKind::Instrument),
            top(10, TrackKind::Group),
            member(11, TrackKind::Instrument, 10),
            linked(12, 11),
            member(13, TrackKind::Sample, 10),
            top(2, TrackKind::Bus),
            linked(3, 2),
            top(4, TrackKind::Sample),
            top(20, TrackKind::Group),
            member(21, TrackKind::Recording, 20),
        ]
    }

    /// `nodes` with `edit` applied the way the app applies it.
    fn apply(nodes: &[Node], edit: &HierarchyEdit) -> Vec<Node> {
        let mut out = nodes.to_vec();
        for &(id, _, parent) in &edit.moves {
            let linked = link_under(&out, parent);
            let node = out.iter_mut().find(|n| n.id == id).unwrap();
            node.parent = parent;
            node.linked = linked;
        }
        out.sort_by_key(|n| edit.order.iter().position(|id| *id == n.id));
        out
    }

    fn ids(nodes: &[Node]) -> Vec<u64> {
        nodes.iter().map(|n| n.id).collect()
    }

    fn parent(nodes: &[Node], id: u64) -> Option<u64> {
        nodes.iter().find(|n| n.id == id).unwrap().parent
    }

    #[test]
    fn a_group_holds_every_kind_but_group_and_stays_at_the_top_level() {
        use TrackKind::*;
        for kind in [Instrument, Bus, Sample, Recording, Automation] {
            assert!(Group.accepts_child(kind));
            assert!(!kind.accepts_child(Group));
        }
        assert!(!Group.accepts_child(Group));
        assert!(!Group.links_children());
        assert_eq!(super::super::check_invariants(&grouped_tree()), Ok(()));
        let mut nested = grouped_tree();
        nested[8].parent = Some(10);
        assert!(super::super::check_invariants(&nested).is_err());
    }

    #[test]
    fn grouping_adjacent_tracks_puts_the_group_in_their_place() {
        let nodes = vec![
            top(1, TrackKind::Instrument),
            top(2, TrackKind::Sample),
            top(3, TrackKind::Bus),
            top(4, TrackKind::Recording),
        ];
        let edit = plan_group(&nodes, &[2, 3], 99).unwrap();
        assert_eq!(edit.order, vec![1, 99, 2, 3, 4]);
        assert_eq!(edit.moves, vec![(2, None, Some(99)), (3, None, Some(99))]);
    }

    #[test]
    fn grouping_scattered_tracks_gathers_them_below_the_topmost_in_visual_order() {
        // Selected 7, 2, 5 (in that click order) of 1..=8, 2 with a
        // linked child.
        let mut nodes: Vec<Node> = (1..=8).map(|id| top(id, TrackKind::Instrument)).collect();
        nodes.insert(2, linked(30, 2));
        let edit = plan_group(&nodes, &[7, 2, 5, 30], 99).unwrap();
        assert_eq!(edit.order, vec![1, 99, 2, 30, 5, 7, 3, 4, 6, 8]);
        assert_eq!(
            edit.moves,
            vec![
                (2, None, Some(99)),
                (5, None, Some(99)),
                (7, None, Some(99))
            ],
            "the linked child follows its parent; it isn't grouped itself"
        );
    }

    #[test]
    fn group_is_offered_only_for_top_level_non_group_tracks() {
        let nodes = grouped_tree();
        assert_eq!(group_refusal(&nodes, &[1, 2, 4]), None);
        assert_eq!(
            group_refusal(&nodes, &[1, 10]),
            Some(Refusal::IsAGroup { track: 10 })
        );
        assert_eq!(
            group_refusal(&nodes, &[1, 13]),
            Some(Refusal::HasParent { track: 13 })
        );
        // A linked child selected with its parent is implied, not refused.
        assert_eq!(group_refusal(&nodes, &[2, 3]), None);
        assert!(plan_group(&nodes, &[13], 99).is_err());
    }

    #[test]
    fn ungrouping_lands_below_the_group_and_keeps_order() {
        let nodes = grouped_tree();
        let edit = plan_ungroup(&nodes, &[11]);
        assert_eq!(edit.moves, vec![(11, Some(10), None)]);
        let after = apply(&nodes, &edit);
        assert_eq!(ids(&after), vec![1, 10, 13, 11, 12, 2, 3, 4, 20, 21]);
        assert_eq!(super::super::check_invariants(&after), Ok(()));
        // Both members, and one of another group, in one go.
        let edit = plan_ungroup(&nodes, &[13, 21, 11, 4]);
        let after = apply(&nodes, &edit);
        assert_eq!(ids(&after), vec![1, 10, 11, 12, 13, 2, 3, 4, 20, 21]);
        assert_eq!(parent(&after, 11), None);
        assert_eq!(parent(&after, 21), None);
        assert_eq!(parent(&after, 12), Some(11), "a linked child stays linked");
        assert_eq!(edit.moves.len(), 3, "track 4 isn't grouped: left alone");
        // A linked track's parent isn't a Group: nothing to ungroup.
        assert!(plan_ungroup(&nodes, &[12]).moves.is_empty());
    }

    #[test]
    fn the_slot_under_the_pointer() {
        let nodes = grouped_tree();
        let at = |parent, before| DropSlot::At { parent, before };
        // A Group header: top quarter above it, middle into it, bottom
        // quarter before its first child.
        assert_eq!(drop_slot_at(&nodes, &[], 10, 0.1), at(None, Some(10)));
        assert_eq!(drop_slot_at(&nodes, &[], 10, 0.5), DropSlot::Into(10));
        assert_eq!(drop_slot_at(&nodes, &[], 10, 0.9), at(Some(10), Some(11)));
        // Between two children.
        assert_eq!(drop_slot_at(&nodes, &[], 13, 0.2), at(Some(10), Some(13)));
        // Below a group's last child: outside, at the top level.
        assert_eq!(drop_slot_at(&nodes, &[], 13, 0.8), at(None, Some(2)));
        assert_eq!(drop_slot_at(&nodes, &[], 21, 0.8), DropSlot::END);
        // An empty group's bottom quarter: below it, top level.
        let mut empty = grouped_tree();
        empty.pop();
        assert_eq!(drop_slot_at(&empty, &[], 20, 0.9), DropSlot::END);
        // Between a track and its linked child: below the whole subtree.
        assert_eq!(drop_slot_at(&nodes, &[], 2, 0.8), at(None, Some(4)));
        assert_eq!(drop_slot_at(&nodes, &[], 3, 0.1), at(None, Some(4)));
        // Inside a group, between an Instrument and its linked child:
        // below that subtree, still in the group.
        assert_eq!(drop_slot_at(&nodes, &[], 12, 0.2), at(Some(10), Some(13)));
        assert_eq!(drop_slot_at(&nodes, &[], 11, 0.7), at(Some(10), Some(13)));
        // A plain row's halves.
        assert_eq!(drop_slot_at(&nodes, &[], 4, 0.3), at(None, Some(4)));
        assert_eq!(drop_slot_at(&nodes, &[], 4, 0.6), at(None, Some(20)));
    }

    fn drop(nodes: &[Node], sel: &[u64], slot: DropSlot) -> Result<Option<Vec<Node>>, Refusal> {
        let block = super::super::movable_block(nodes, sel);
        Ok(plan_drop(nodes, &block, slot)?.map(|edit| {
            let after = apply(nodes, &edit);
            assert_eq!(super::super::check_invariants(&after), Ok(()));
            after
        }))
    }

    #[test]
    fn dropping_onto_a_group_header_appends_to_its_children() {
        let nodes = grouped_tree();
        let after = drop(&nodes, &[4], DropSlot::Into(10)).unwrap().unwrap();
        assert_eq!(ids(&after), vec![1, 10, 11, 12, 13, 4, 2, 3, 20, 21]);
        assert_eq!(parent(&after, 4), Some(10));
        // A Bus carries its linked child into the group.
        let after = drop(&nodes, &[2], DropSlot::Into(20)).unwrap().unwrap();
        assert_eq!(ids(&after), vec![1, 10, 11, 12, 13, 4, 20, 21, 2, 3]);
        assert_eq!(parent(&after, 2), Some(20));
        assert_eq!(parent(&after, 3), Some(2));
    }

    #[test]
    fn dropping_between_children_joins_the_group_there() {
        let nodes = grouped_tree();
        let slot = DropSlot::At {
            parent: Some(10),
            before: Some(13),
        };
        let after = drop(&nodes, &[1], slot).unwrap().unwrap();
        assert_eq!(ids(&after), vec![10, 11, 12, 1, 13, 2, 3, 4, 20, 21]);
        assert_eq!(parent(&after, 1), Some(10));
    }

    #[test]
    fn a_child_dropped_at_the_top_level_leaves_its_group() {
        let nodes = grouped_tree();
        let slot = DropSlot::At {
            parent: None,
            before: Some(1),
        };
        let block = super::super::movable_block(&nodes, &[11]);
        let edit = plan_drop(&nodes, &block, slot).unwrap().unwrap();
        assert_eq!(edit.moves, vec![(11, Some(10), None)]);
        let after = apply(&nodes, &edit);
        assert_eq!(ids(&after), vec![11, 12, 1, 10, 13, 2, 3, 4, 20, 21]);
        // Just below its group's last child is outside too.
        let after = drop(&nodes, &[11], drop_slot_at(&nodes, &[], 13, 0.9))
            .unwrap()
            .unwrap();
        assert_eq!(ids(&after), vec![1, 10, 13, 11, 12, 2, 3, 4, 20, 21]);
        assert_eq!(parent(&after, 11), None);
    }

    #[test]
    fn a_child_dropped_into_another_group_moves_there() {
        let nodes = grouped_tree();
        let block = super::super::movable_block(&nodes, &[13]);
        let edit = plan_drop(&nodes, &block, DropSlot::Into(20))
            .unwrap()
            .unwrap();
        assert_eq!(edit.moves, vec![(13, Some(10), Some(20))]);
        let after = apply(&nodes, &edit);
        assert_eq!(ids(&after), vec![1, 10, 11, 12, 2, 3, 4, 20, 21, 13]);
    }

    #[test]
    fn moving_a_group_moves_its_children() {
        let nodes = grouped_tree();
        let after = drop(&nodes, &[10], DropSlot::END).unwrap().unwrap();
        assert_eq!(ids(&after), vec![1, 2, 3, 4, 20, 21, 10, 11, 12, 13]);
        // Selecting a Group and one of its children handles each once.
        let after2 = drop(&nodes, &[13, 10], DropSlot::END).unwrap().unwrap();
        assert_eq!(ids(&after2), ids(&after));
        assert_eq!(parent(&after2, 13), Some(10), "still a member");
        // Into itself (its own child's slot): nothing happens.
        let inside = DropSlot::At {
            parent: Some(10),
            before: Some(13),
        };
        assert_eq!(drop(&nodes, &[10], inside), Ok(None));
    }

    #[test]
    fn an_illegal_drop_rejects_the_whole_selection() {
        let nodes = grouped_tree();
        // A Group into a Group, alone or with a legal track.
        assert_eq!(
            drop(&nodes, &[20], DropSlot::Into(10)),
            Err(Refusal::ParentRefuses {
                child: 20,
                parent: 10
            })
        );
        assert_eq!(
            drop(&nodes, &[4, 20], DropSlot::Into(10)),
            Err(Refusal::ParentRefuses {
                child: 20,
                parent: 10
            })
        );
        // Into an Instrument: only a free Automation track lands there.
        assert_eq!(
            drop(&nodes, &[4], DropSlot::Into(1)),
            Err(Refusal::ParentRefuses {
                child: 4,
                parent: 1
            })
        );
        // Between a group's children, a group can't land either.
        let slot = DropSlot::At {
            parent: Some(10),
            before: Some(13),
        };
        assert!(drop(&nodes, &[20], slot).is_err());
    }

    #[test]
    fn the_plans_gather_example_still_holds_at_the_top_level() {
        // Ten top-level tracks; select 6, 2, 7; drop between 3 and 4.
        let nodes: Vec<Node> = (1..=10).map(|id| top(id, TrackKind::Bus)).collect();
        let slot = drop_slot_at(&nodes, &[], 4, 0.2);
        let after = drop(&nodes, &[6, 2, 7], slot).unwrap().unwrap();
        assert_eq!(ids(&after), vec![1, 3, 2, 6, 7, 4, 5, 8, 9, 10]);
    }

    #[test]
    fn a_linked_track_never_moves_on_its_own() {
        let nodes = grouped_tree();
        assert_eq!(drop(&nodes, &[12], DropSlot::END), Ok(None));
        assert_eq!(drop(&nodes, &[3], DropSlot::Into(10)), Ok(None));
    }

    /// A free Automation track automating `targets`.
    fn free_auto(id: u64, targets: Vec<ParameterId>) -> Node {
        Node {
            targets,
            ..top(id, TrackKind::Automation)
        }
    }

    fn instrument_param(track: u64) -> ParameterId {
        ParameterId::PluginParam(ParameterOwner::Instrument(track), 3)
    }

    fn effect_param(track: u64) -> ParameterId {
        ParameterId::PluginParam(ParameterOwner::TrackEffect(track, 77), 0)
    }

    /// `grouped_tree` plus free Automation tracks: 30 (no targets), 31 (on
    /// track 1's instrument and effect), 32 (on track 2's Volume), 33 (on
    /// a Master effect), and 34, a free one inside Group 10.
    fn tree_with_free_automation() -> Vec<Node> {
        let mut nodes = grouped_tree();
        let in_group = Node {
            parent: Some(10),
            ..free_auto(34, vec![instrument_param(11)])
        };
        // After 13, the Group's last member.
        nodes.insert(5, in_group);
        nodes.extend([
            free_auto(30, Vec::new()),
            free_auto(31, vec![instrument_param(1), effect_param(1)]),
            free_auto(32, vec![on(2)]),
            free_auto(33, vec![on_master()]),
        ]);
        assert_eq!(super::super::check_invariants(&nodes), Ok(()));
        nodes
    }

    fn linked_to(nodes: &[Node], id: u64) -> Option<u64> {
        nodes.iter().find(|n| n.id == id).unwrap().linked
    }

    #[test]
    fn only_a_drag_of_free_automation_tracks_sees_the_slots_inside_a_track() {
        let nodes = tree_with_free_automation();
        assert!(drag_links(&nodes, &[30]));
        assert!(drag_links(&nodes, &[30, 32]));
        assert!(drag_links(&nodes, &[34]), "a free one in a Group too");
        assert!(!drag_links(&nodes, &[30, 4]), "not with a Sample along");
        assert!(!drag_links(&nodes, &[]));
        // Over the Instrument's middle: into it for automation, a plain
        // half for anything else.
        assert_eq!(drop_slot_at(&nodes, &[30], 1, 0.5), DropSlot::Into(1));
        assert_eq!(
            drop_slot_at(&nodes, &[4], 1, 0.5),
            DropSlot::At {
                parent: None,
                before: Some(10)
            }
        );
        // Between a Bus and its linked child: inside it for automation,
        // below its subtree for anything else.
        assert_eq!(
            drop_slot_at(&nodes, &[30], 3, 0.2),
            DropSlot::At {
                parent: Some(2),
                before: Some(3)
            }
        );
        assert_eq!(
            drop_slot_at(&nodes, &[4], 3, 0.2),
            DropSlot::At {
                parent: None,
                before: Some(4)
            }
        );
        // Below a parent's last linked child: outside it.
        assert_eq!(
            drop_slot_at(&nodes, &[30], 3, 0.8),
            DropSlot::At {
                parent: None,
                before: Some(4)
            }
        );
        // A Recording track is never a drop parent; a Sample is.
        assert_ne!(drop_slot_at(&nodes, &[30], 21, 0.5), DropSlot::Into(21));
        assert_eq!(drop_slot_at(&nodes, &[30], 4, 0.5), DropSlot::Into(4));
    }

    #[test]
    fn a_free_automation_track_dropped_onto_its_parent_is_linked() {
        let nodes = tree_with_free_automation();
        // No targets, onto the Bus header: its last child, linked.
        let after = drop(&nodes, &[30], DropSlot::Into(2)).unwrap().unwrap();
        assert_eq!(parent(&after, 30), Some(2));
        assert_eq!(linked_to(&after, 30), Some(2));
        let at = after.iter().position(|n| n.id == 30).unwrap();
        assert_eq!(after[at - 1].id, 3, "below the existing linked child");
        // Targets on the Instrument's own instrument and effect: linked.
        let after = drop(&nodes, &[31], DropSlot::Into(1)).unwrap().unwrap();
        assert_eq!(linked_to(&after, 31), Some(1));
        assert_eq!(ids(&after)[..2], [1, 31]);
        // Between a Bus and its linked child: linked there.
        let slot = drop_slot_at(&nodes, &[32], 3, 0.2);
        let after = drop(&nodes, &[32], slot).unwrap().unwrap();
        assert_eq!(linked_to(&after, 32), Some(2));
        let at = after.iter().position(|n| n.id == 32).unwrap();
        assert_eq!((after[at - 1].id, after[at + 1].id), (2, 3));
        // A Sample track takes one too.
        let after = drop(&nodes, &[30], DropSlot::Into(4)).unwrap().unwrap();
        assert_eq!(linked_to(&after, 30), Some(4));
        // A free one in a Group, onto an Instrument in that Group: linked
        // there, two levels down.
        let after = drop(&nodes, &[34], DropSlot::Into(11)).unwrap().unwrap();
        assert_eq!(linked_to(&after, 34), Some(11));
        assert_eq!(super::super::depth(&after, 34), 2);
        // Several at once.
        let after = drop(&nodes, &[30, 32], DropSlot::Into(2)).unwrap().unwrap();
        assert_eq!(
            (linked_to(&after, 30), linked_to(&after, 32)),
            (Some(2), Some(2))
        );
    }

    #[test]
    fn a_drop_that_would_link_foreign_targets_is_refused_whole() {
        let nodes = tree_with_free_automation();
        assert_eq!(
            drop(&nodes, &[32], DropSlot::Into(1)),
            Err(Refusal::ForeignTargets {
                track: 32,
                parent: 1
            })
        );
        assert_eq!(
            drop(&nodes, &[33], DropSlot::Into(2)),
            Err(Refusal::ForeignTargets {
                track: 33,
                parent: 2
            }),
            "a Master effect isn't the Bus's"
        );
        assert_eq!(
            drop(&nodes, &[31], DropSlot::Into(2)),
            Err(Refusal::ForeignTargets {
                track: 31,
                parent: 2
            })
        );
        // One foreign track rejects the whole selection.
        assert!(drop(&nodes, &[30, 32], DropSlot::Into(1)).is_err());
        // A Recording track takes nothing, a Group keeps it free.
        assert_eq!(
            drop(&nodes, &[30], DropSlot::Into(21)),
            Err(Refusal::ParentRefuses {
                child: 30,
                parent: 21
            })
        );
        let after = drop(&nodes, &[32], DropSlot::Into(20)).unwrap().unwrap();
        assert_eq!(parent(&after, 32), Some(20));
        assert_eq!(linked_to(&after, 32), None, "free in a Group");
        // Anything but an Automation track is refused by a track.
        assert!(drop(&nodes, &[4], DropSlot::Into(2)).is_err());
    }

    #[test]
    fn a_linked_track_with_a_foreign_target_breaks_invariant_3() {
        let mut nodes = tree_with_free_automation();
        let three = nodes.iter_mut().find(|n| n.id == 3).unwrap();
        three.targets = vec![on(2), instrument_param(2), effect_param(2)];
        assert_eq!(super::super::check_invariants(&nodes), Ok(()));
        let three = nodes.iter_mut().find(|n| n.id == 3).unwrap();
        three.targets.push(instrument_param(1));
        assert_eq!(
            super::super::check_invariants(&nodes),
            Err(super::super::Violation::ForeignTarget { track: 3 })
        );
    }
}
