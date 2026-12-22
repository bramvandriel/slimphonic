//! The track hierarchy (plan `20261007-GroupingUngrouping`, section 1.2):
//! which track holds which, derived from each track's `parent_id` alone
//! (no stored child lists), and the invariants every edit keeps. Pure
//! functions over anything that is a `HierarchyNode`, so the rules are
//! tested on hand-built lists and applied to the app's `Track`s alike.
//! Nothing here assumes a maximum depth: only `TrackKind::accepts_child`
//! limits it.

use crate::parameters::ParameterId;
use crate::TrackKind;

mod edits;
pub(crate) use edits::*;

/// What the hierarchy rules need to know about one track.
pub(crate) trait HierarchyNode {
    fn node_id(&self) -> u64;
    fn node_kind(&self) -> TrackKind;
    fn parent_id(&self) -> Option<u64>;
    /// `Some(parent)` for a Linked Automation Track.
    fn linked_to(&self) -> Option<u64>;
    /// Every parameter this track automates.
    fn targets(&self) -> Vec<ParameterId>;
    /// The kind of the one take or send track this node holds: Recording under an audio Input
    /// Bus, Midi under a MIDI Input or MIDI Output Bus, none for every other track.
    fn takes_kind(&self) -> Option<TrackKind> {
        None
    }
}

/// The setters `repair` needs.
pub(crate) trait HierarchyNodeMut: HierarchyNode {
    fn set_parent_id(&mut self, parent: Option<u64>);
    fn set_linked_to(&mut self, linked: Option<u64>);
    /// Drops every automation target a track linked to `parent` may not
    /// have (`link_allows`); returns how many went.
    fn retain_targets_allowed_under(&mut self, parent: u64) -> usize;
}

/// Whether a Linked Automation Track under `parent` may automate `target`
/// (plan 1.2 invariant 3): only the parent's own parameters, its strip
/// knobs, its instrument and its effects; nothing on another track or on
/// Master. The one rule the targets dialog, every target edit, a drop
/// that links and `check_invariants` all use.
pub(crate) fn link_allows(parent: u64, target: ParameterId) -> bool {
    let ParameterId::PluginParam(owner, _) = target;
    owner.track_id() == Some(parent)
}

/// Whether an automation track linked to `linked_to` (`None`: a free
/// one, which may automate anything) may automate `target`.
pub(crate) fn target_allowed(linked_to: Option<u64>, target: ParameterId) -> bool {
    linked_to.is_none_or(|parent| link_allows(parent, target))
}

/// The `linked_to` a track gets under `parent`: the parent itself when
/// its kind links its children (plan 1.8), else none.
pub(crate) fn link_under<T: HierarchyNode>(nodes: &[T], parent: Option<u64>) -> Option<u64> {
    parent.filter(|&p| find(nodes, p).is_some_and(|n| n.node_kind().links_children()))
}

/// A broken hierarchy invariant, naming the first track found breaking it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Violation {
    /// Following `parent_id` from `track` comes back to it.
    ParentCycle { track: u64 },
    /// The parent's kind doesn't take a child of this kind (invariant 2:
    /// this is also what keeps a Group at depth 0).
    NotAccepted { child: u64, parent: u64 },
    /// A child not directly below its parent and earlier siblings
    /// (invariant 1).
    NotContiguous { child: u64 },
    /// `linked_to` set on something that isn't an Automation track held
    /// by that same parent, or a child of a parent that links its
    /// children left unlinked.
    BadLink { track: u64 },
    /// A Linked Automation Track automating something that isn't its
    /// parent's (invariant 3).
    ForeignTarget { track: u64 },
}

fn find<T: HierarchyNode>(nodes: &[T], id: u64) -> Option<&T> {
    nodes.iter().find(|n| n.node_id() == id)
}

/// `node`'s parent when that track is in the list. A parent the song lacks (a Group that has not
/// arrived) leaves the track at the top level while `parent_id` keeps it for the next save, so
/// every reader of the hierarchy asks this, never the raw `parent_id`.
pub(crate) fn parent_in<'a, T: HierarchyNode>(nodes: &'a [T], node: &T) -> Option<&'a T> {
    node.parent_id().and_then(|p| find(nodes, p))
}

/// Whether `parent` holds `child` as its child #`index` of `nodes`: its kind accepts the
/// child's, and a Bus holds a Recording or Instrument child only as the one take track of
/// its Input kind (the first such child; a second one is refused).
pub(crate) fn holds_child<T: HierarchyNode>(nodes: &[T], parent: &T, child: &T) -> bool {
    let kind = child.node_kind();
    if !parent.node_kind().accepts_child(kind) {
        return false;
    }
    if parent.node_kind() != TrackKind::Bus || kind == TrackKind::Automation {
        return true;
    }
    parent.takes_kind() == Some(kind)
        && nodes
            .iter()
            .find(|n| {
                n.parent_id() == Some(parent.node_id()) && n.node_kind() != TrackKind::Automation
            })
            .is_some_and(|first| first.node_id() == child.node_id())
}

/// `id`'s ancestors, nearest first. Stops at a missing parent, and on a
/// cycle (never loops).
pub(crate) fn ancestors<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    let mut chain = Vec::new();
    let mut current = find(nodes, id).and_then(|n| n.parent_id());
    while let Some(parent) = current {
        if parent == id || chain.contains(&parent) || find(nodes, parent).is_none() {
            break;
        }
        chain.push(parent);
        current = find(nodes, parent).and_then(|n| n.parent_id());
    }
    chain
}

/// `id`'s colour: its own pick, else its parent's resolved colour (the
/// `parent_id`, or `linked_to` for a Linked Automation Track; a Group in a
/// Group inherits too), else its own name colour, else `None` (neutral).
/// `pick` and `name` read a node's two own colours.
pub(crate) fn resolved_color<T: HierarchyNode, C: Copy>(
    nodes: &[T],
    id: u64,
    pick: &impl Fn(&T) -> Option<C>,
    name: &impl Fn(&T) -> Option<C>,
) -> Option<C> {
    fn walk<T: HierarchyNode, C: Copy>(
        nodes: &[T],
        id: u64,
        pick: &impl Fn(&T) -> Option<C>,
        name: &impl Fn(&T) -> Option<C>,
        seen: &mut Vec<u64>,
    ) -> Option<C> {
        let node = find(nodes, id)?;
        if seen.contains(&id) {
            return None;
        }
        seen.push(id);
        pick(node)
            .or_else(|| {
                let parent = node.parent_id().or(node.linked_to())?;
                walk(nodes, parent, pick, name, seen)
            })
            .or_else(|| name(node))
    }
    walk(nodes, id, pick, name, &mut Vec::new())
}

/// How many levels below the top `id` sits (0 = top level): the
/// indentation rendering's input (plan 1.9, `ui/tracks/indent.rs`).
pub(crate) fn depth<T: HierarchyNode>(nodes: &[T], id: u64) -> usize {
    ancestors(nodes, id).len()
}

/// `id`'s direct children, top to bottom.
pub(crate) fn children_of<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    nodes
        .iter()
        .filter(|n| n.parent_id() == Some(id) && n.node_id() != id)
        .map(|n| n.node_id())
        .collect()
}

/// `id` and every track below it, top to bottom (contiguous while the
/// invariants hold).
pub(crate) fn subtree<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    close_over_subtrees(nodes, &[id])
}

/// Every Instrument track below `id` (not `id` itself), top to bottom:
/// what a Group's MIDI clips play.
pub(crate) fn instruments_below<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    subtree(nodes, id)
        .into_iter()
        .filter(|&t| t != id && find(nodes, t).is_some_and(|n| n.node_kind().plays_notes()))
        .collect()
}

/// Most instruments one MIDI destination reaches: a Group holding more
/// plays its first ones, so a clip, a held key or a CC never fans out
/// without bound.
pub(crate) const MAX_MIDI_DESTINATION: usize = 16;

/// Every instrument a MIDI destination `id` reaches, uncapped: an
/// Instrument track itself, every Instrument track below a Group, nothing
/// for any other kind. [`midi_destination`] is this capped; the length
/// alone says how many a cap left out.
pub(crate) fn midi_destination_uncapped<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    match find(nodes, id).map(|n| n.node_kind()) {
        Some(kind) if kind.plays_notes() => vec![id],
        Some(TrackKind::Group) => instruments_below(nodes, id),
        _ => Vec::new(),
    }
}

/// The Instrument tracks whatever is aimed at `id` sounds through, top to
/// bottom: the track itself, every Instrument below a Group (at most
/// [`MAX_MIDI_DESTINATION`]), nothing for any other kind. The one answer
/// every MIDI site asks (clip playback, live input, the audition, a
/// clip's CC lanes, lit keys, note names), so a Group and an Instrument
/// take the same path.
pub(crate) fn midi_destination<T: HierarchyNode>(nodes: &[T], id: u64) -> Vec<u64> {
    let mut ids = midi_destination_uncapped(nodes, id);
    ids.truncate(MAX_MIDI_DESTINATION);
    ids
}

/// Whether `id` takes MIDI clips on its lane: it has a MIDI destination
/// (an Instrument track, or a Group with at least one Instrument track
/// below it). Every MIDI-clip site asks this, never the kind alone (the
/// `supports_sample_clips` precedent).
pub(crate) fn accepts_midi_clips<T: HierarchyNode>(nodes: &[T], id: u64) -> bool {
    !midi_destination(nodes, id).is_empty()
}

/// Whether `id` has a chain of `role` that takes an effect (`TrackKind::chain_takes`); the
/// MIDI chain is an Instrument track's, or a Group's with an instrument below it.
pub(crate) fn chain_takes<T: HierarchyNode>(
    nodes: &[T],
    id: u64,
    role: crate::effects::EffectRole,
) -> bool {
    find(nodes, id).is_some_and(|n| {
        n.node_kind()
            .chain_takes(accepts_midi_clips(nodes, id), role)
    })
}

/// Every track id for which [`accepts_midi_clips`] holds.
pub(crate) fn midi_lane_ids<T: HierarchyNode>(nodes: &[T]) -> std::collections::HashSet<u64> {
    nodes
        .iter()
        .map(|n| n.node_id())
        .filter(|&id| accepts_midi_clips(nodes, id))
        .collect()
}

/// Every track in `ids` or below one of them, top to bottom, each once:
/// what selecting a parent implies for a delete.
pub(crate) fn close_over_subtrees<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> Vec<u64> {
    nodes
        .iter()
        .map(|n| n.node_id())
        .filter(|&id| ids.contains(&id) || ancestors(nodes, id).iter().any(|a| ids.contains(a)))
        .collect()
}

/// What a drag of `ids` actually moves, top to bottom: their subtrees,
/// minus a Linked Automation Track whose parent stays put (it never moves
/// on its own). A grouped track moves alone; where it lands decides its
/// membership (`plan_drop`).
pub(crate) fn movable_block<T: HierarchyNode>(nodes: &[T], ids: &[u64]) -> Vec<u64> {
    let closed = close_over_subtrees(nodes, ids);
    let mut block: Vec<u64> = Vec::with_capacity(closed.len());
    // Top to bottom, so a parent is decided before its children (while
    // the invariants hold); repeated until stable in case they don't.
    let mut candidates = closed;
    loop {
        block.clear();
        for &id in &candidates {
            let node = find(nodes, id);
            let parent = node.and_then(|n| n.parent_id());
            let linked = node.is_some_and(|n| n.linked_to().is_some());
            if !linked || parent.is_none_or(|p| block.contains(&p) || find(nodes, p).is_none()) {
                block.push(id);
            }
        }
        if block.len() == candidates.len() {
            return block;
        }
        candidates = block.clone();
    }
}

/// Checks invariants 1-3 of the plan's section 1.2 (routing cycles,
/// invariant 4, are `routing_graph`'s). A parent the song lacks is no violation (a linked track's is): the track
/// shows at the top level (`parent_in`).
pub(crate) fn check_invariants<T: HierarchyNode>(nodes: &[T]) -> Result<(), Violation> {
    for node in nodes {
        let id = node.node_id();
        let Some(parent) = parent_in(nodes, node) else {
            if node.linked_to().is_some() {
                return Err(Violation::BadLink { track: id });
            }
            continue;
        };
        let parent_id = parent.node_id();
        if parent_id == id || ancestors(nodes, parent_id).contains(&id) {
            return Err(Violation::ParentCycle { track: id });
        }
        if !holds_child(nodes, parent, node) {
            return Err(Violation::NotAccepted {
                child: id,
                parent: parent_id,
            });
        }
        let wants_link = parent.node_kind().links_children();
        if node.linked_to() != wants_link.then_some(parent_id) {
            return Err(Violation::BadLink { track: id });
        }
        if node.linked_to().is_some() && !node.targets().iter().all(|&t| link_allows(parent_id, t))
        {
            return Err(Violation::ForeignTarget { track: id });
        }
    }
    // Contiguity: a child's row is right below its parent or below an
    // earlier member of the parent's subtree.
    for (i, node) in nodes.iter().enumerate() {
        let Some(parent) = parent_in(nodes, node).map(|p| p.node_id()) else {
            continue;
        };
        let above_ok = i > 0 && {
            let above = nodes[i - 1].node_id();
            above == parent || ancestors(nodes, above).contains(&parent)
        };
        if !above_ok {
            return Err(Violation::NotContiguous {
                child: node.node_id(),
            });
        }
    }
    Ok(())
}

/// Every track top to bottom in hierarchy order: each top-level track in
/// its current order, followed by its children (recursively) in theirs.
/// The order that makes a valid hierarchy contiguous.
pub(crate) fn preorder<T: HierarchyNode>(nodes: &[T]) -> Vec<u64> {
    fn visit<T: HierarchyNode>(nodes: &[T], id: u64, out: &mut Vec<u64>) {
        if out.contains(&id) {
            return;
        }
        out.push(id);
        for child in children_of(nodes, id) {
            visit(nodes, child, out);
        }
    }
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        let parent_present = node
            .parent_id()
            .is_some_and(|p| find(nodes, p).is_some() && p != node.node_id());
        if !parent_present {
            visit(nodes, node.node_id(), &mut out);
        }
    }
    // Anything only reachable through a cycle (`repair` breaks those
    // first; this just never drops a track).
    for node in nodes {
        if !out.contains(&node.node_id()) {
            out.push(node.node_id());
        }
    }
    out
}

/// Makes a hierarchy valid with the smallest changes, for a hand-edited
/// or otherwise foreign project: a refusing or cyclic parent is dropped
/// (the track goes to the top level; a parent the song lacks stays stored,
/// see `parent_in`), links follow the parent,
/// a linked track's foreign targets are dropped, and children are moved
/// directly below their parent. Returns a description of each repair,
/// naming tracks through `name`. Leaves a valid list untouched.
pub(crate) fn repair<T: HierarchyNodeMut>(
    nodes: &mut [T],
    name: impl Fn(&T) -> String,
) -> Vec<String> {
    let mut report = Vec::new();
    for i in 0..nodes.len() {
        let id = nodes[i].node_id();
        let Some(parent) = parent_in(nodes, &nodes[i]) else {
            continue;
        };
        let parent_id = parent.node_id();
        let problem = if parent_id == id || ancestors(nodes, parent_id).contains(&id) {
            Some("its parent chain loops back to itself")
        } else if !holds_child(nodes, parent, &nodes[i]) {
            Some("its parent can't hold this kind of track")
        } else {
            None
        };
        if let Some(problem) = problem {
            report.push(format!(
                "track '{}': {problem}; moved to the top level",
                name(&nodes[i])
            ));
            nodes[i].set_parent_id(None);
        }
    }
    for i in 0..nodes.len() {
        let wanted = nodes[i]
            .parent_id()
            .filter(|p| find(nodes, *p).is_some_and(|parent| parent.node_kind().links_children()));
        if nodes[i].linked_to() != wanted {
            report.push(format!(
                "track '{}': its automation link didn't match its parent; {}",
                name(&nodes[i]),
                if wanted.is_some() {
                    "linked to its parent"
                } else {
                    "unlinked"
                }
            ));
            nodes[i].set_linked_to(wanted);
        }
        if let Some(parent) = wanted {
            let dropped = nodes[i].retain_targets_allowed_under(parent);
            if dropped > 0 {
                report.push(format!(
                    "track '{}': {dropped} automation target(s) not on its parent were dropped",
                    name(&nodes[i])
                ));
            }
        }
    }
    let order = preorder(nodes);
    let current: Vec<u64> = nodes.iter().map(|n| n.node_id()).collect();
    if order != current {
        report.push("tracks were moved so every child sits directly below its parent".to_string());
        nodes.sort_by_key(|n| order.iter().position(|id| *id == n.node_id()));
    }
    report
}

impl HierarchyNode for crate::Track {
    fn node_id(&self) -> u64 {
        self.id
    }
    fn node_kind(&self) -> TrackKind {
        self.kind
    }
    fn parent_id(&self) -> Option<u64> {
        self.parent_id
    }
    fn linked_to(&self) -> Option<u64> {
        self.linked_to
    }
    fn targets(&self) -> Vec<ParameterId> {
        self.live_targets().collect()
    }
    fn takes_kind(&self) -> Option<TrackKind> {
        self.child_track_kind()
    }
}

impl HierarchyNodeMut for crate::Track {
    fn set_parent_id(&mut self, parent: Option<u64>) {
        self.parent_id = parent;
    }
    fn set_linked_to(&mut self, linked: Option<u64>) {
        self.linked_to = linked;
    }
    fn retain_targets_allowed_under(&mut self, parent: u64) -> usize {
        let before = self.automation_targets.len();
        self.automation_targets
            .retain(|t| t.id.is_none_or(|id| link_allows(parent, id)));
        before - self.automation_targets.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A hand-built track for the hierarchy rules.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct Node {
        pub(crate) id: u64,
        pub(crate) kind: TrackKind,
        pub(crate) parent: Option<u64>,
        pub(crate) linked: Option<u64>,
        pub(crate) targets: Vec<ParameterId>,
    }

    impl HierarchyNode for Node {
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
    }

    impl HierarchyNodeMut for Node {
        fn set_parent_id(&mut self, parent: Option<u64>) {
            self.parent = parent;
        }
        fn set_linked_to(&mut self, linked: Option<u64>) {
            self.linked = linked;
        }
        fn retain_targets_allowed_under(&mut self, parent: u64) -> usize {
            let before = self.targets.len();
            self.targets.retain(|&t| link_allows(parent, t));
            before - self.targets.len()
        }
    }

    /// A parameter on track `track` (its Volume).
    pub(crate) fn on(track: u64) -> ParameterId {
        ParameterId::PluginParam(crate::parameters::ParameterOwner::TrackStrip(track), 0)
    }

    /// A parameter of a Master effect.
    pub(crate) fn on_master() -> ParameterId {
        ParameterId::PluginParam(crate::parameters::ParameterOwner::MasterEffect(1), 0)
    }

    pub(crate) fn top(id: u64, kind: TrackKind) -> Node {
        Node {
            id,
            kind,
            parent: None,
            linked: None,
            targets: Vec::new(),
        }
    }

    /// A Linked Automation Track under `parent`, automating it.
    pub(crate) fn linked(id: u64, parent: u64) -> Node {
        Node {
            id,
            kind: TrackKind::Automation,
            parent: Some(parent),
            linked: Some(parent),
            targets: vec![on(parent)],
        }
    }

    /// Colours as small numbers: a pick table and a name table by id.
    fn resolve(nodes: &[Node], id: u64, picks: &[(u64, u8)], names: &[(u64, u8)]) -> Option<u8> {
        let look =
            |table: &[(u64, u8)], n: &Node| table.iter().find(|(i, _)| *i == n.id).map(|(_, c)| *c);
        resolved_color(nodes, id, &|n| look(picks, n), &|n| look(names, n))
    }

    #[test]
    fn a_drop_lifted_out_of_a_closed_parent_lands_at_the_top_when_its_parent_is_missing() {
        // 1 Bus (its parent 42 is not in the song) > 2 linked; 3 Instrument dragged over the
        // top of 2: out of the Bus, to where the Bus shows, the top level.
        let nodes = [
            Node {
                parent: Some(42),
                ..top(1, TrackKind::Bus)
            },
            linked(2, 1),
            top(3, TrackKind::Instrument),
        ];
        assert_eq!(
            drop_slot_at(&nodes, &[3], 2, 0.25),
            DropSlot::At {
                parent: None,
                before: Some(3)
            }
        );
    }

    #[test]
    fn a_child_takes_its_parents_colour_unless_it_has_its_own_pick() {
        // 1 Group (name colour 10) > 2 Instrument, 3 Instrument (pick 30),
        // 4 Group; 5 Instrument (name 50) > 6 linked; 7 top-level Bus.
        let mut nodes = vec![
            top(1, TrackKind::Group),
            top(2, TrackKind::Instrument),
            top(3, TrackKind::Instrument),
            top(4, TrackKind::Group),
            top(5, TrackKind::Instrument),
            linked(6, 5),
            top(7, TrackKind::Bus),
        ];
        for n in &mut nodes[1..4] {
            n.parent = Some(1);
        }
        let names = [(1, 10), (2, 20), (4, 40), (5, 50)];
        let picks = [(3, 30)];
        let of = |id| resolve(&nodes, id, &picks, &names);
        assert_eq!(of(1), Some(10));
        assert_eq!(of(2), Some(10), "a member takes the Group's colour");
        assert_eq!(of(3), Some(30), "its own pick wins");
        assert_eq!(of(4), Some(10), "a Group inside a Group inherits too");
        assert_eq!(of(6), Some(50), "a linked track takes its host's colour");
        assert_eq!(of(7), None, "a top-level Bus with no pick is neutral");
        assert_eq!(resolve(&nodes, 2, &[(1, 99)], &names), Some(99));
        assert_eq!(
            resolve(&nodes, 2, &[], &[(2, 20)]),
            Some(20),
            "own name last"
        );
    }

    fn ids(nodes: &[Node]) -> Vec<u64> {
        nodes.iter().map(|n| n.id).collect()
    }

    /// 1 Instrument (+2, 3 linked), 4 Bus (+5 linked), 6 Sample, 7 free
    /// Automation, 8 Recording.
    pub(crate) fn sample_tree() -> Vec<Node> {
        vec![
            top(1, TrackKind::Instrument),
            linked(2, 1),
            linked(3, 1),
            top(4, TrackKind::Bus),
            linked(5, 4),
            top(6, TrackKind::Sample),
            top(7, TrackKind::Automation),
            top(8, TrackKind::Recording),
        ]
    }

    #[test]
    fn depth_children_and_subtree_follow_parent_ids() {
        let nodes = sample_tree();
        assert_eq!(depth(&nodes, 1), 0);
        assert_eq!(depth(&nodes, 3), 1);
        assert_eq!(children_of(&nodes, 1), vec![2, 3]);
        assert_eq!(children_of(&nodes, 6), Vec::<u64>::new());
        assert_eq!(subtree(&nodes, 1), vec![1, 2, 3]);
        assert_eq!(subtree(&nodes, 4), vec![4, 5]);
        assert_eq!(subtree(&nodes, 2), vec![2]);
        assert_eq!(close_over_subtrees(&nodes, &[4, 1, 5]), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn depth_is_not_limited_to_two_levels() {
        // A rule that allowed it: depth comes only from the chain.
        let nodes = vec![
            top(1, TrackKind::Bus),
            Node {
                parent: Some(1),
                ..top(2, TrackKind::Bus)
            },
            Node {
                parent: Some(2),
                ..top(3, TrackKind::Bus)
            },
            Node {
                parent: Some(3),
                ..top(4, TrackKind::Bus)
            },
        ];
        assert_eq!(depth(&nodes, 4), 3);
        assert_eq!(subtree(&nodes, 2), vec![2, 3, 4]);
        assert_eq!(preorder(&nodes), vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_parent_cycle_never_loops() {
        let nodes = vec![
            Node {
                parent: Some(2),
                ..top(1, TrackKind::Bus)
            },
            Node {
                parent: Some(1),
                ..top(2, TrackKind::Bus)
            },
        ];
        assert_eq!(ancestors(&nodes, 1), vec![2]);
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::ParentCycle { track: 1 })
        );
        assert_eq!(preorder(&nodes).len(), 2);
        let mut repaired = nodes.clone();
        repair(&mut repaired, |n| n.id.to_string());
        assert_eq!(check_invariants(&repaired), Ok(()));
    }

    #[test]
    fn a_linked_track_may_automate_only_its_parents_own_parameters() {
        use crate::parameters::{strip, ParameterOwner};
        let p = |owner, index| ParameterId::PluginParam(owner, index);
        let parent = 5;
        // The parent's strip knobs, instrument and effects, whatever kind
        // the parent is (the dialog lists only the knobs it has).
        for index in [
            strip::VOLUME,
            strip::PAN,
            strip::INPUT_GAIN,
            strip::INPUT_PAN,
        ] {
            assert!(link_allows(
                parent,
                p(ParameterOwner::TrackStrip(parent), index)
            ));
        }
        assert!(link_allows(
            parent,
            p(ParameterOwner::Instrument(parent), 12)
        ));
        assert!(link_allows(
            parent,
            p(ParameterOwner::TrackEffect(parent, 3), 0)
        ));
        // Another track's anything, and Master's effects: refused. "Last
        // tweaked" is just one of these, so it is refused unless it is the
        // parent's own.
        for other in [
            p(ParameterOwner::TrackStrip(6), strip::VOLUME),
            p(ParameterOwner::Instrument(6), 0),
            p(ParameterOwner::TrackEffect(6, 3), 0),
            p(ParameterOwner::MasterEffect(3), 0),
        ] {
            assert!(!link_allows(parent, other), "{other:?}");
            assert!(!target_allowed(Some(parent), other));
            assert!(target_allowed(None, other), "a free track takes anything");
        }
    }

    #[test]
    fn link_follows_the_parents_kind() {
        let mut nodes = sample_tree();
        nodes.push(top(9, TrackKind::Group));
        assert_eq!(link_under(&nodes, Some(1)), Some(1));
        assert_eq!(link_under(&nodes, Some(4)), Some(4));
        assert_eq!(link_under(&nodes, Some(6)), Some(6));
        assert_eq!(link_under(&nodes, Some(9)), None, "a Group's stay free");
        assert_eq!(link_under(&nodes, Some(8)), None);
        assert_eq!(link_under(&nodes, None), None);
    }

    #[test]
    fn which_kinds_hold_which() {
        use TrackKind::*;
        for parent in [Instrument, Sample, Bus] {
            assert!(parent.accepts_child(Automation));
            assert!(parent.links_children());
        }
        for parent in [Instrument, Sample] {
            for child in [Instrument, Sample, Bus, Recording] {
                assert!(!parent.accepts_child(child));
            }
        }
        // A Bus also holds the take track of an Input Bus (`holds_child` narrows it).
        assert!(Bus.accepts_child(Recording) && Bus.accepts_child(Midi));
        assert!(!Bus.accepts_child(Instrument));
        assert!(!Bus.accepts_child(Sample) && !Bus.accepts_child(Bus));
        for parent in [Recording, Automation, Midi] {
            for child in [Instrument, Bus, Sample, Recording, Automation, Midi] {
                assert!(!parent.accepts_child(child), "{parent:?} holds nothing");
            }
        }
    }

    /// A track for the take-track rule: `takes` is what a Bus of the Input kind holds.
    #[derive(Clone)]
    struct TakeNode {
        id: u64,
        kind: TrackKind,
        parent: Option<u64>,
        takes: Option<TrackKind>,
    }

    impl HierarchyNode for TakeNode {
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
            self.parent
        }
        fn targets(&self) -> Vec<ParameterId> {
            Vec::new()
        }
        fn takes_kind(&self) -> Option<TrackKind> {
            self.takes
        }
    }

    #[test]
    fn an_input_bus_holds_at_most_one_take_track_of_its_signal() {
        let node = |id, kind, parent, takes| TakeNode {
            id,
            kind,
            parent,
            takes,
        };
        let audio_bus = node(1, TrackKind::Bus, None, Some(TrackKind::Recording));
        let take = node(2, TrackKind::Recording, Some(1), None);
        assert_eq!(check_invariants(&[audio_bus.clone(), take.clone()]), Ok(()));
        // A second one is refused, and so is the wrong kind for the Bus's signal.
        let second = node(3, TrackKind::Recording, Some(1), None);
        assert_eq!(
            check_invariants(&[audio_bus.clone(), take.clone(), second]),
            Err(Violation::NotAccepted {
                child: 3,
                parent: 1
            })
        );
        let midi_take = node(3, TrackKind::Midi, Some(1), None);
        assert_eq!(
            check_invariants(&[audio_bus, midi_take]),
            Err(Violation::NotAccepted {
                child: 3,
                parent: 1
            })
        );
        // A plain Bus and an Output Bus hold none.
        let plain = node(1, TrackKind::Bus, None, None);
        assert_eq!(
            check_invariants(&[plain, take]),
            Err(Violation::NotAccepted {
                child: 2,
                parent: 1
            })
        );
    }

    #[test]
    fn a_midi_track_is_its_own_midi_destination_and_takes_clips_without_an_instrument() {
        let mut in_group = top(3, TrackKind::Midi);
        in_group.parent = Some(2);
        let nodes = [top(1, TrackKind::Midi), top(2, TrackKind::Group), in_group];
        assert_eq!(midi_destination(&nodes, 1), vec![1]);
        assert!(accepts_midi_clips(&nodes, 1));
        assert_eq!(midi_destination(&nodes, 2), vec![3], "a Group reaches it");
        assert!(TrackKind::Midi.takes_midi_clips_without_instrument());
        assert!(!TrackKind::Instrument.takes_midi_clips_without_instrument());
    }

    #[test]
    fn a_valid_tree_passes() {
        assert_eq!(check_invariants(&sample_tree()), Ok(()));
    }

    #[test]
    fn each_violation_is_caught() {
        let mut nodes = sample_tree();
        nodes[1].parent = Some(99);
        nodes[1].linked = Some(99);
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::BadLink { track: 2 }),
            "a parent that is not in the list leaves the track top level, and top level takes no link"
        );

        let mut nodes = sample_tree();
        nodes[5] = Node {
            parent: Some(4),
            ..top(6, TrackKind::Sample)
        };
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::NotAccepted {
                child: 6,
                parent: 4
            })
        );

        // A child above its parent: ..., 8 (child of 6), 6, 7.
        let mut nodes = sample_tree();
        nodes[7] = linked(8, 6);
        nodes.swap(6, 7);
        nodes.swap(5, 6);
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::NotContiguous { child: 8 })
        );

        let mut nodes = sample_tree();
        nodes.swap(2, 3); // 1, 2, 4, 3(child of 1), 5, ...
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::NotContiguous { child: 3 })
        );

        let mut nodes = sample_tree();
        nodes[6].linked = Some(1); // a free automation track claiming a link
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::BadLink { track: 7 })
        );
        let mut nodes = sample_tree();
        nodes[2].linked = None; // a child of an Instrument must be linked
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::BadLink { track: 3 })
        );

        let mut nodes = sample_tree();
        nodes[4].targets = vec![on(4), on(1)];
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::ForeignTarget { track: 5 })
        );
        nodes[4].targets = vec![on_master()];
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::ForeignTarget { track: 5 }),
            "a Master effect isn't the parent's either"
        );
    }

    #[test]
    fn repair_makes_any_broken_tree_valid_and_leaves_a_valid_one_alone() {
        let mut valid = sample_tree();
        assert!(repair(&mut valid, |n| n.id.to_string()).is_empty());
        assert_eq!(valid, sample_tree());

        let mut broken = vec![
            linked(3, 1),                  // above its parent
            top(1, TrackKind::Instrument), //
            Node {
                parent: Some(42),
                ..top(4, TrackKind::Bus) // missing parent: stays stored, top level meanwhile
            },
            Node {
                parent: Some(1),
                linked: None,
                targets: vec![on(1), on(4)],
                ..top(5, TrackKind::Automation) // unlinked, foreign target
            },
            Node {
                parent: Some(4),
                ..top(6, TrackKind::Sample) // a Bus can't hold a Sample
            },
        ];
        let report = repair(&mut broken, |n| n.id.to_string());
        assert!(report.len() >= 3, "{report:?}");
        assert_eq!(check_invariants(&broken), Ok(()));
        assert_eq!(ids(&broken), vec![1, 3, 5, 4, 6]);
        assert_eq!(broken[2].targets, vec![on(1)]);
        assert_eq!(broken[3].parent, Some(42));
    }

    #[test]
    fn a_block_drop_carries_subtrees_and_never_splits_one() {
        let nodes = sample_tree();
        let drop = |sel: &[u64], row: u64, f: f32| {
            let block = movable_block(&nodes, sel);
            plan_drop(&nodes, &block, drop_slot_at(&nodes, &block, row, f))
                .unwrap()
                .map(|edit| edit.order)
        };
        // Dragging the Bus carries its linked child.
        assert_eq!(movable_block(&nodes, &[4]), vec![4, 5]);
        // Onto the Sample's lower half: after it.
        assert_eq!(drop(&[4], 6, 0.8), Some(vec![1, 2, 3, 6, 4, 5, 7, 8]));
        // Between the Instrument and its children: after its subtree,
        // where the Bus already is.
        assert_eq!(drop(&[4], 3, 0.2), None);
        // Above the Instrument.
        assert_eq!(drop(&[4], 1, 0.2), Some(vec![4, 5, 1, 2, 3, 6, 7, 8]));
        // The Sample between the Bus and its child: below the Bus subtree.
        assert_eq!(drop(&[6], 5, 0.3), None);
    }

    #[test]
    fn a_linked_track_never_moves_on_its_own() {
        let nodes = sample_tree();
        assert_eq!(movable_block(&nodes, &[2]), Vec::<u64>::new());
        // Selected with an unrelated track: only that one moves.
        assert_eq!(movable_block(&nodes, &[2, 6]), vec![6]);
        // Selected with its parent: moves with it, once.
        assert_eq!(movable_block(&nodes, &[2, 1]), vec![1, 2, 3]);
    }

    /// A seeded xorshift, so a failure replays.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    /// `nodes` after `edit`, applied the way the app applies it, with a
    /// new Group `group` added when given.
    fn apply_edit(nodes: &[Node], edit: &HierarchyEdit, group: Option<u64>) -> Vec<Node> {
        let mut out = nodes.to_vec();
        out.extend(group.map(|g| top(g, TrackKind::Group)));
        for &(id, _, parent) in &edit.moves {
            let linked = link_under(&out, parent);
            let node = out.iter_mut().find(|n| n.id == id).unwrap();
            node.parent = parent;
            node.linked = linked;
        }
        out.sort_by_key(|n| edit.order.iter().position(|id| *id == n.id));
        out
    }

    #[test]
    fn random_edits_and_undos_never_break_the_invariants() {
        let mut rng = Rng(0x5eed_1234_abcd_0001);
        let mut next_id = 100;
        let mut links_made = 0;
        for _round in 0..200 {
            let mut nodes = sample_tree();
            let mut history: Vec<Vec<Node>> = Vec::new();
            for _step in 0..30 {
                if nodes.is_empty() {
                    break;
                }
                let pick = |rng: &mut Rng, nodes: &[Node]| nodes[rng.below(nodes.len())].id;
                let before = nodes.clone();
                match rng.below(11) {
                    0 | 1 => {
                        // A drop of a random selection under the pointer.
                        let sel: Vec<u64> = (0..1 + rng.below(3))
                            .map(|_| pick(&mut rng, &nodes))
                            .collect();
                        let block = movable_block(&nodes, &sel);
                        let row = pick(&mut rng, &nodes);
                        let f = rng.below(100) as f32 / 100.0;
                        let slot = drop_slot_at(&nodes, &block, row, f);
                        if let Ok(Some(edit)) = plan_drop(&nodes, &block, slot) {
                            nodes = apply_edit(&nodes, &edit, None);
                        }
                    }
                    2 => {
                        let sel = vec![pick(&mut rng, &nodes)];
                        let gone = close_over_subtrees(&nodes, &sel);
                        nodes.retain(|n| !gone.contains(&n.id));
                    }
                    3 => {
                        // Add a parent with a linked child, or a plain track.
                        let id = next_id;
                        next_id += 2;
                        nodes.push(top(id, TrackKind::Bus));
                        if rng.below(2) == 0 {
                            nodes.push(linked(id + 1, id));
                        }
                    }
                    4 => {
                        let sel: Vec<u64> = (0..1 + rng.below(3))
                            .map(|_| pick(&mut rng, &nodes))
                            .collect();
                        let group = next_id;
                        next_id += 1;
                        if let Ok(edit) = plan_group(&nodes, &sel, group) {
                            nodes = apply_edit(&nodes, &edit, Some(group));
                        }
                    }
                    5 => {
                        let sel = vec![pick(&mut rng, &nodes)];
                        let edit = plan_ungroup(&nodes, &sel);
                        nodes = apply_edit(&nodes, &edit, None);
                    }
                    6 => {
                        // A Group deleted, its tracks kept.
                        let id = pick(&mut rng, &nodes);
                        if nodes
                            .iter()
                            .any(|n| n.id == id && n.kind == TrackKind::Group)
                        {
                            let members = children_of(&nodes, id);
                            let edit = plan_ungroup(&nodes, &members);
                            nodes = apply_edit(&nodes, &edit, None);
                            nodes.retain(|n| n.id != id);
                        }
                    }
                    8 => {
                        // Add Automation on a random track: linked under an
                        // Instrument/Samples/Bus, free as a Group's last
                        // child, nothing on other kinds.
                        let parent = pick(&mut rng, &nodes);
                        let kind = nodes.iter().find(|n| n.id == parent).unwrap().kind;
                        if kind.accepts_child(TrackKind::Automation) {
                            let id = next_id;
                            next_id += 1;
                            let linked = link_under(&nodes, Some(parent));
                            let at = nodes
                                .iter()
                                .rposition(|n| subtree(&nodes, parent).contains(&n.id))
                                .unwrap();
                            nodes.insert(
                                at + 1,
                                Node {
                                    id,
                                    kind: TrackKind::Automation,
                                    parent: Some(parent),
                                    linked,
                                    targets: if linked.is_some() {
                                        vec![on(parent)]
                                    } else {
                                        Vec::new()
                                    },
                                },
                            );
                        }
                    }
                    9 => {
                        // A free Automation track on some track's (or
                        // Master's) parameter, or on none.
                        let id = next_id;
                        next_id += 1;
                        let target = match rng.below(3) {
                            0 => Vec::new(),
                            1 => vec![on_master()],
                            _ => vec![on(pick(&mut rng, &nodes))],
                        };
                        nodes.push(Node {
                            targets: target,
                            ..top(id, TrackKind::Automation)
                        });
                    }
                    10 => {
                        // A free Automation track dropped onto a random
                        // track's header: linked when that track takes it.
                        let free: Vec<u64> = nodes
                            .iter()
                            .filter(|n| n.kind == TrackKind::Automation && n.linked.is_none())
                            .map(|n| n.id)
                            .collect();
                        if !free.is_empty() {
                            let dragged = free[rng.below(free.len())];
                            let block = movable_block(&nodes, &[dragged]);
                            let row = pick(&mut rng, &nodes);
                            let slot = drop_slot_at(&nodes, &block, row, 0.5);
                            if let Ok(Some(edit)) = plan_drop(&nodes, &block, slot) {
                                nodes = apply_edit(&nodes, &edit, None);
                                links_made += usize::from(
                                    nodes.iter().any(|n| n.id == dragged && n.linked.is_some()),
                                );
                            }
                        }
                    }
                    _ => {
                        if let Some(previous) = history.pop() {
                            nodes = previous;
                        }
                        assert_eq!(check_invariants(&nodes), Ok(()), "{:?}", ids(&nodes));
                        continue;
                    }
                }
                if nodes != before {
                    history.push(before);
                }
                assert_eq!(check_invariants(&nodes), Ok(()), "{:?}", ids(&nodes));
            }
        }
        assert!(links_made > 0, "the run links some drops");
    }
}
