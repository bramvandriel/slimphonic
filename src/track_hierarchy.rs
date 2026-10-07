//! The track hierarchy (plan `20261007-GroupingUngrouping`, section 1.2):
//! which track holds which, derived from each track's `parent_id` alone
//! (no stored child lists), and the invariants every edit keeps. Pure
//! functions over anything that is a `HierarchyNode`, so the rules are
//! tested on hand-built lists and applied to the app's `Track`s alike.
//! Nothing here assumes a maximum depth: only `TrackKind::accepts_child`
//! limits it.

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
    /// For every parameter this track automates, the track it belongs to
    /// (`None` for one on no track: a Master effect).
    fn target_tracks(&self) -> Vec<Option<u64>>;
}

/// The setters `repair` needs.
pub(crate) trait HierarchyNodeMut: HierarchyNode {
    fn set_parent_id(&mut self, parent: Option<u64>);
    fn set_linked_to(&mut self, linked: Option<u64>);
    /// Drops every automation target not on track `owner`; returns how
    /// many went.
    fn retain_targets_on(&mut self, owner: u64) -> usize;
}

/// A broken hierarchy invariant, naming the first track found breaking it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Violation {
    /// `parent_id` names a track that isn't in the list.
    MissingParent { child: u64, parent: u64 },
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

/// How many levels below the top `id` sits (0 = top level): the
/// indentation rendering's input (plan 1.9), not drawn yet.
#[cfg_attr(not(test), allow(dead_code))]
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
/// invariant 4, are `routing_graph`'s).
pub(crate) fn check_invariants<T: HierarchyNode>(nodes: &[T]) -> Result<(), Violation> {
    for node in nodes {
        let id = node.node_id();
        let Some(parent_id) = node.parent_id() else {
            if node.linked_to().is_some() {
                return Err(Violation::BadLink { track: id });
            }
            continue;
        };
        let Some(parent) = find(nodes, parent_id) else {
            return Err(Violation::MissingParent {
                child: id,
                parent: parent_id,
            });
        };
        if parent_id == id || ancestors(nodes, parent_id).contains(&id) {
            return Err(Violation::ParentCycle { track: id });
        }
        if !parent.node_kind().accepts_child(node.node_kind()) {
            return Err(Violation::NotAccepted {
                child: id,
                parent: parent_id,
            });
        }
        let wants_link = parent.node_kind().links_children();
        if node.linked_to() != wants_link.then_some(parent_id) {
            return Err(Violation::BadLink { track: id });
        }
        if node.linked_to().is_some() && node.target_tracks().iter().any(|t| *t != Some(parent_id))
        {
            return Err(Violation::ForeignTarget { track: id });
        }
    }
    // Contiguity: a child's row is right below its parent or below an
    // earlier member of the parent's subtree.
    for (i, node) in nodes.iter().enumerate() {
        let Some(parent) = node.parent_id() else {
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
/// or otherwise foreign project: a missing, refusing or cyclic parent is
/// dropped (the track goes to the top level), links follow the parent,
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
        let Some(parent_id) = nodes[i].parent_id() else {
            continue;
        };
        let problem = match find(nodes, parent_id) {
            None => Some("its parent track no longer exists"),
            Some(_) if parent_id == id || ancestors(nodes, parent_id).contains(&id) => {
                Some("its parent chain loops back to itself")
            }
            Some(parent) if !parent.node_kind().accepts_child(nodes[i].node_kind()) => {
                Some("its parent can't hold this kind of track")
            }
            Some(_) => None,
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
            let dropped = nodes[i].retain_targets_on(parent);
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
    fn target_tracks(&self) -> Vec<Option<u64>> {
        self.automation_targets
            .iter()
            .map(|crate::parameters::ParameterId::PluginParam(owner, _)| owner.track_id())
            .collect()
    }
}

impl HierarchyNodeMut for crate::Track {
    fn set_parent_id(&mut self, parent: Option<u64>) {
        self.parent_id = parent;
    }
    fn set_linked_to(&mut self, linked: Option<u64>) {
        self.linked_to = linked;
    }
    fn retain_targets_on(&mut self, owner: u64) -> usize {
        let before = self.automation_targets.len();
        self.automation_targets
            .retain(|crate::parameters::ParameterId::PluginParam(o, _)| {
                o.track_id() == Some(owner)
            });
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
        pub(crate) targets: Vec<Option<u64>>,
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
        fn target_tracks(&self) -> Vec<Option<u64>> {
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
        fn retain_targets_on(&mut self, owner: u64) -> usize {
            let before = self.targets.len();
            self.targets.retain(|t| *t == Some(owner));
            before - self.targets.len()
        }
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
            targets: vec![Some(parent)],
        }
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
    fn which_kinds_hold_which() {
        use TrackKind::*;
        for parent in [Instrument, Sample, Bus] {
            assert!(parent.accepts_child(Automation));
            assert!(parent.links_children());
            for child in [Instrument, Sample, Bus, Recording] {
                assert!(!parent.accepts_child(child));
            }
        }
        for parent in [Recording, Automation] {
            for child in [Instrument, Bus, Sample, Recording, Automation] {
                assert!(!parent.accepts_child(child), "{parent:?} holds nothing");
            }
        }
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
            Err(Violation::MissingParent {
                child: 2,
                parent: 99
            })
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
        nodes[4].targets = vec![Some(4), Some(1)];
        assert_eq!(
            check_invariants(&nodes),
            Err(Violation::ForeignTarget { track: 5 })
        );
        nodes[4].targets = vec![None];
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
                ..top(4, TrackKind::Bus) // missing parent
            },
            Node {
                parent: Some(1),
                linked: None,
                targets: vec![Some(1), Some(4)],
                ..top(5, TrackKind::Automation) // unlinked, foreign target
            },
            Node {
                parent: Some(4),
                ..top(6, TrackKind::Sample) // a Bus can't hold a Sample
            },
        ];
        let report = repair(&mut broken, |n| n.id.to_string());
        assert!(report.len() >= 4, "{report:?}");
        assert_eq!(check_invariants(&broken), Ok(()));
        assert_eq!(ids(&broken), vec![1, 3, 5, 4, 6]);
        assert_eq!(broken[2].targets, vec![Some(1)]);
        assert_eq!(broken[3].parent, None);
    }

    #[test]
    fn a_block_drop_carries_subtrees_and_never_splits_one() {
        let nodes = sample_tree();
        let drop = |sel: &[u64], row: u64, f: f32| {
            let block = movable_block(&nodes, sel);
            plan_drop(&nodes, &block, drop_slot_at(&nodes, row, f))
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
            out.iter_mut().find(|n| n.id == id).unwrap().parent = parent;
        }
        out.sort_by_key(|n| edit.order.iter().position(|id| *id == n.id));
        out
    }

    #[test]
    fn random_edits_and_undos_never_break_the_invariants() {
        let mut rng = Rng(0x5eed_1234_abcd_0001);
        let mut next_id = 100;
        for _round in 0..200 {
            let mut nodes = sample_tree();
            let mut history: Vec<Vec<Node>> = Vec::new();
            for _step in 0..30 {
                if nodes.is_empty() {
                    break;
                }
                let pick = |rng: &mut Rng, nodes: &[Node]| nodes[rng.below(nodes.len())].id;
                let before = nodes.clone();
                match rng.below(8) {
                    0 | 1 => {
                        // A drop of a random selection under the pointer.
                        let sel: Vec<u64> = (0..1 + rng.below(3))
                            .map(|_| pick(&mut rng, &nodes))
                            .collect();
                        let block = movable_block(&nodes, &sel);
                        let row = pick(&mut rng, &nodes);
                        let f = rng.below(100) as f32 / 100.0;
                        let slot = drop_slot_at(&nodes, row, f);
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
    }
}
