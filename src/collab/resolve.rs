//! The routing resolver: from the song as it is in memory, which cables, sidechain picks,
//! MIDI-source picks and group parents are in effect, and which are only waiting, removed,
//! refused or cut to break a loop. It reads a view and returns a `Resolved`; it never changes
//! the song, so a reference that is not in effect now stays stored and takes effect when its
//! target arrives. A loop, in routes plus sidechain taps or in parents, is cut at the edge leaving the
//! highest track id of the loop, whatever the track order.

use crate::routing_graph::reaches;
use crate::track_hierarchy::{holds_child, HierarchyNode};
use crate::{ClipKind, RouteEdge, RouteTarget, TrackKind};

/// One effect slot's picks as stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct SlotView {
    pub(crate) id: u64,
    /// A slot of the MIDI effects chain: it takes neither a sidechain nor a MIDI source.
    pub(crate) midi_chain: bool,
    pub(crate) sidechain: Option<u64>,
    pub(crate) midi: Option<u64>,
}

/// One track's references as stored.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct TrackView {
    pub(crate) id: u64,
    pub(crate) kind: TrackKind,
    /// What `Track::child_track_kind` says (the hierarchy rules need it).
    pub(crate) takes_kind: Option<TrackKind>,
    pub(crate) parent_id: Option<u64>,
    pub(crate) routes: Vec<RouteEdge>,
    pub(crate) slots: Vec<SlotView>,
    /// An Input Bus: the Output Bus its hardware rope returns from, as stored.
    pub(crate) returns_from: Option<u64>,
    pub(crate) input_bus: bool,
    pub(crate) output_bus: bool,
    /// A Recording track: the track its input is taken from, as stored.
    pub(crate) input_from: Option<u64>,
}

impl HierarchyNode for TrackView {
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
        None
    }
    fn targets(&self) -> Vec<crate::parameters::ParameterId> {
        Vec::new()
    }
    fn takes_kind(&self) -> Option<TrackKind> {
        self.takes_kind
    }
}

/// An automation target that is not in effect: where it sits and what its saved owner is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct TargetView {
    /// The automation track holding it and its place in that lane.
    pub(crate) lane: u64,
    pub(crate) index: usize,
    /// The owner's track (`None`: a Master effect) and effect slot (`None`: a strip or an
    /// instrument).
    pub(crate) track: Option<u64>,
    pub(crate) slot: Option<u64>,
}

/// A clip as the library names it: its kind and id (ids are only unique within a kind).
pub(crate) type ClipId = (ClipKind, u64);

/// Everything `resolve` reads.
#[derive(Clone, Copy, Default)]
pub(crate) struct Model<'a> {
    pub(crate) tracks: &'a [TrackView],
    pub(crate) master_slots: &'a [SlotView],
    /// Ids of tracks known to be removed (tombstones).
    pub(crate) removed: &'a [u64],
    /// Names for labels, including those of tracks not in the song yet.
    pub(crate) names: &'a [(u64, String)],
    /// Edges `(from, to)` that close loops with the others but are never cut or reported:
    /// take feeds, which the song computes rather than stores.
    pub(crate) fixed: &'a [(u64, u64)],
    /// The clips in the libraries.
    pub(crate) clips: &'a [ClipId],
    /// Clips known to be removed (tombstones).
    pub(crate) removed_clips: &'a [ClipId],
    /// Every clip placement: the lane it sits on (Master for the tempo row) and its clip.
    pub(crate) placements: &'a [(RouteTarget, ClipId)],
    /// Every automation target not in effect.
    pub(crate) targets: &'a [TargetView],
}

/// A reference in effect, none stored, or one stored and not in effect (see `Resolved::unresolved`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Pick {
    #[default]
    None,
    Is(u64),
    Unresolved,
}

impl Pick {
    /// The id the audio thread is given: only a pick in effect has one.
    pub(crate) fn in_effect(self) -> Option<u64> {
        match self {
            Pick::Is(id) => Some(id),
            Pick::None | Pick::Unresolved => None,
        }
    }
}

/// Why a stored reference is not in effect.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Why {
    /// The id is not a track in the song and not removed: it may still arrive.
    Waiting,
    Removed,
    /// Cut to break a loop.
    Loop,
    /// The kinds forbid it; the text is the user's reason.
    NotAllowed(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Reference {
    Route,
    Parent,
    Sidechain {
        slot: usize,
    },
    MidiSource {
        slot: usize,
    },
    /// A clip placement whose clip is not in the library: drawn as a stub, never played.
    ClipPlacement(ClipKind),
    /// An automation target (its place in the lane) whose track, effect or plugin is not there.
    AutomationTarget {
        index: usize,
    },
    /// An Input Bus's hardware rope whose Output Bus is missing, no longer one, already
    /// returns to a lower Input Bus or closes a loop of ropes and take feeds alone.
    HardwareRope,
    /// A Recording track's input taken from a track that is missing or no longer routes here.
    RecordingInput,
}

/// One stored reference that is not in effect.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Unresolved {
    /// The track holding the reference, or Master for a Master effect's pick.
    pub(crate) owner: RouteTarget,
    pub(crate) what: Reference,
    /// The id it names.
    pub(crate) target: u64,
    pub(crate) why: Why,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct ResolvedSlot {
    pub(crate) sidechain: Pick,
    pub(crate) midi: Pick,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct ResolvedTrack {
    pub(crate) id: u64,
    pub(crate) parent: Pick,
    /// The edges in effect in stored order.
    pub(crate) routes: Vec<RouteEdge>,
    pub(crate) slots: Vec<ResolvedSlot>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Resolved {
    /// In the input's track order.
    pub(crate) tracks: Vec<ResolvedTrack>,
    pub(crate) master_slots: Vec<ResolvedSlot>,
    pub(crate) unresolved: Vec<Unresolved>,
}

impl Resolved {
    /// A track's entry.
    pub(crate) fn track(&self, id: u64) -> Option<&ResolvedTrack> {
        self.tracks.iter().find(|t| t.id == id)
    }
}

/// The user's text for an unresolved reference.
pub(crate) fn label(model: &Model, u: &Unresolved) -> String {
    match u.why {
        Why::Waiting if matches!(u.what, Reference::ClipPlacement(_)) => {
            "waiting for clip".to_string()
        }
        Why::Waiting if matches!(u.what, Reference::AutomationTarget { .. }) => {
            "waiting".to_string()
        }
        Why::Waiting => match model.names.iter().find(|(id, _)| *id == u.target) {
            Some((_, name)) => format!("waiting for {name}"),
            None => format!("waiting for track {}", u.target),
        },
        Why::Removed => "removed".to_string(),
        Why::Loop => "would close a loop".to_string(),
        Why::NotAllowed(text) => text.to_string(),
    }
}

/// Decides every reference of `model`. Pure: same model, same answer, whatever its track order.
pub(crate) fn resolve(model: &Model) -> Resolved {
    let mut unresolved = Vec::new();
    // Ids in order, so every choice below is the same whatever the track order.
    let mut order: Vec<usize> = (0..model.tracks.len()).collect();
    order.sort_by_key(|&i| model.tracks[i].id);
    let exists = |id: u64| model.tracks.iter().any(|t| t.id == id);
    let missing = |id: u64| {
        if model.removed.contains(&id) {
            Why::Removed
        } else {
            Why::Waiting
        }
    };

    for &(owner, clip) in model.placements {
        if !model.clips.contains(&clip) {
            unresolved.push(Unresolved {
                owner,
                what: Reference::ClipPlacement(clip.0),
                target: clip.1,
                why: if model.removed_clips.contains(&clip) {
                    Why::Removed
                } else {
                    Why::Waiting
                },
            });
        }
    }

    // A target whose track is gone, or whose effect slot is gone from a live chain, is removed
    // when the song says so (a tombstone) or the slot was there; anything else may still arrive.
    for t in model.targets {
        let slots = match t.track {
            Some(id) => model
                .tracks
                .iter()
                .find(|n| n.id == id)
                .map(|n| &n.slots[..]),
            None => Some(model.master_slots),
        };
        let why = match (slots, t.slot) {
            (None, _) => missing(t.track.unwrap_or_default()),
            (Some(slots), Some(id)) if slots.iter().all(|s| s.id != id) => Why::Removed,
            _ => Why::Waiting,
        };
        unresolved.push(Unresolved {
            owner: RouteTarget::Track(t.lane),
            what: Reference::AutomationTarget { index: t.index },
            target: t.track.or(t.slot).unwrap_or_default(),
            why,
        });
    }

    // Hardware ropes and inputs from a track: stored on the holder, in effect while their
    // source is there and fits. A rope that fits joins the loop checks below as an edge (an uncut one against cables); of two
    // ropes from one Output Bus the lower holder id keeps it (`order` runs by id).
    let mut rope_edges: Vec<Edge> = Vec::new();
    for &i in &order {
        let t = &model.tracks[i];
        let owner = RouteTarget::Track(t.id);
        let source = |id: u64| model.tracks.iter().find(|n| n.id == id);
        let rope = t.returns_from.filter(|_| t.input_bus).and_then(|from| {
            let why = match source(from) {
                None => missing(from),
                Some(n) if !n.output_bus => {
                    Why::NotAllowed("it no longer returns from an Output Bus")
                }
                Some(_) if rope_edges.iter().any(|e| e.from == from) => {
                    Why::NotAllowed("its Output Bus already returns to another Input Bus")
                }
                Some(_) => {
                    rope_edges.push(Edge::new(from, t.id, Slot::Rope));
                    return None;
                }
            };
            Some((Reference::HardwareRope, from, why))
        });
        let input = t.input_from.and_then(|from| {
            let why = match source(from) {
                None => missing(from),
                Some(n) if !n.routes.iter().any(|e| e.target == owner) => {
                    Why::NotAllowed("the rope its input comes from is gone")
                }
                Some(_) => return None,
            };
            Some((Reference::RecordingInput, from, why))
        });
        for (what, target, why) in rope.into_iter().chain(input) {
            unresolved.push(Unresolved {
                owner,
                what,
                target,
                why,
            });
        }
    }

    // Parents: missing, refusing, then loops.
    let mut parents: Vec<Option<u64>> = vec![None; model.tracks.len()];
    let mut parent_edges: Vec<Edge> = Vec::new();
    for &i in &order {
        let t = &model.tracks[i];
        let Some(p) = t.parent_id else { continue };
        let owner = RouteTarget::Track(t.id);
        let refused = |why| Unresolved {
            owner,
            what: Reference::Parent,
            target: p,
            why,
        };
        match model.tracks.iter().find(|n| n.id == p) {
            None => unresolved.push(refused(missing(p))),
            Some(parent) if p != t.id && !holds_child(model.tracks, parent, t) => unresolved.push(
                refused(Why::NotAllowed("its parent can't hold this kind of track")),
            ),
            Some(_) => {
                parent_edges.push(Edge::new(t.id, p, Slot::Parent(i)));
                parents[i] = Some(p);
            }
        }
    }
    for e in cut_cycles(&parent_edges) {
        let Slot::Parent(i) = e.slot else { continue };
        parents[i] = None;
        unresolved.push(Unresolved {
            owner: RouteTarget::Track(e.from),
            what: Reference::Parent,
            target: e.to,
            why: Why::Loop,
        });
    }

    // Routes: stored edges to tracks that exist, sidechain taps.
    let mut edges: Vec<Edge> = Vec::new();
    for &i in &order {
        let t = &model.tracks[i];
        for (k, e) in t.routes.iter().enumerate() {
            match e.target {
                RouteTarget::Track(to) if !exists(to) => unresolved.push(Unresolved {
                    owner: RouteTarget::Track(t.id),
                    what: Reference::Route,
                    target: to,
                    why: missing(to),
                }),
                // A Reference takes no cable (`TrackKind::is_target`).
                RouteTarget::Track(to)
                    if model
                        .tracks
                        .iter()
                        .any(|x| x.id == to && !x.kind.is_target()) =>
                {
                    unresolved.push(Unresolved {
                        owner: RouteTarget::Track(t.id),
                        what: Reference::Route,
                        target: to,
                        why: Why::NotAllowed("a reference track takes no cable"),
                    })
                }
                RouteTarget::Track(to) => edges.push(Edge::new(t.id, to, Slot::Route(i, k))),
                RouteTarget::Master => {}
            }
        }
        for (s, slot) in t.slots.iter().enumerate() {
            if let Some(src) = slot
                .sidechain
                .filter(|&src| exists(src) && !slot.midi_chain)
            {
                edges.push(Edge::new(src, t.id, Slot::Tap(i, s)));
            }
        }
    }
    edges.extend(
        model
            .fixed
            .iter()
            .map(|&(from, to)| Edge::new(from, to, Slot::Fixed)),
    );
    let mut cut_routes: Vec<(usize, usize)> = Vec::new();
    let mut cut_taps: Vec<(usize, usize)> = Vec::new();
    // A rope is a physical patch: it only records what is wired outside the computer, so the
    // cable that closes a loop with it is the one cut. Pass 1 sees the ropes as uncut edges.
    let mut with_ropes = edges.clone();
    with_ropes.extend((rope_edges.iter()).map(|e| Edge::new(e.from, e.to, Slot::Fixed)));
    let cuts: Vec<Edge> = cut_cycles(&with_ropes);
    for e in &cuts {
        match e.slot {
            Slot::Route(i, k) => {
                cut_routes.push((i, k));
                unresolved.push(Unresolved {
                    owner: RouteTarget::Track(e.from),
                    what: Reference::Route,
                    target: e.to,
                    why: Why::Loop,
                });
            }
            Slot::Tap(i, s) => {
                cut_taps.push((i, s));
                unresolved.push(Unresolved {
                    owner: RouteTarget::Track(e.to),
                    what: Reference::Sidechain { slot: s },
                    target: e.from,
                    why: Why::Loop,
                });
            }
            Slot::Parent(_) | Slot::Fixed | Slot::Rope => {}
        }
    }
    // Pass 2: a loop left now is made of ropes and take feeds only; a rope of it is cut.
    let mut left: Vec<Edge> = (edges.iter().filter(|e| !cuts.contains(e)))
        .map(|e| Edge::new(e.from, e.to, Slot::Fixed))
        .collect();
    left.extend(rope_edges);
    for e in cut_cycles(&left) {
        unresolved.push(Unresolved {
            owner: RouteTarget::Track(e.to),
            what: Reference::HardwareRope,
            target: e.from,
            why: Why::Loop,
        });
    }

    let mut tracks: Vec<ResolvedTrack> = Vec::new();
    for (i, t) in model.tracks.iter().enumerate() {
        let mut routes: Vec<RouteEdge> = Vec::new();
        for (k, e) in t.routes.iter().enumerate() {
            let in_effect = match e.target {
                RouteTarget::Master => true,
                RouteTarget::Track(to) => {
                    exists(to)
                        && !cut_routes.contains(&(i, k))
                        && !model
                            .tracks
                            .iter()
                            .any(|x| x.id == to && !x.kind.is_target())
                }
            };
            if in_effect {
                routes.push(*e);
            }
        }
        tracks.push(ResolvedTrack {
            id: t.id,
            parent: match (t.parent_id, parents[i]) {
                (None, _) => Pick::None,
                (Some(_), Some(p)) => Pick::Is(p),
                (Some(_), None) => Pick::Unresolved,
            },
            routes,
            slots: Vec::new(),
        });
    }

    // Slot picks. A MIDI pick needs its source to route to the owner now (`sync_midi_inputs`).
    let routes_to = |source: u64, owner: RouteTarget| {
        let Some(s) = tracks.iter().find(|t| t.id == source) else {
            return false;
        };
        if owner == RouteTarget::Track(source) {
            model
                .tracks
                .iter()
                .any(|t| t.id == source && t.kind.plays_notes())
        } else {
            s.routes.iter().any(|e| e.target == owner)
        }
    };
    let mut slot_picks = |owner: RouteTarget,
                          slots: &[SlotView],
                          taps_cut: &[(usize, usize)],
                          i: usize| {
        let mut out = Vec::new();
        for (s, slot) in slots.iter().enumerate() {
            let mut resolved = ResolvedSlot::default();
            let mut check = |what, src: Option<u64>, allowed: Option<Why>| -> Pick {
                let Some(src) = src else { return Pick::None };
                let why = if let Some(why) = allowed {
                    why
                } else if !exists(src) {
                    missing(src)
                } else if what == (Reference::Sidechain { slot: s }) && taps_cut.contains(&(i, s)) {
                    return Pick::Unresolved;
                } else {
                    return Pick::Is(src);
                };
                unresolved.push(Unresolved {
                    owner,
                    what,
                    target: src,
                    why,
                });
                Pick::Unresolved
            };
            let chain = slot.midi_chain.then_some(Why::NotAllowed(
                "a MIDI effect takes no sidechain or MIDI source",
            ));
            resolved.sidechain = check(Reference::Sidechain { slot: s }, slot.sidechain, chain);
            let midi_why = chain.or_else(|| {
                let src = slot.midi?;
                (exists(src) && !routes_to(src, owner))
                    .then_some(Why::NotAllowed("its MIDI source no longer routes here"))
            });
            resolved.midi = check(Reference::MidiSource { slot: s }, slot.midi, midi_why);
            out.push(resolved);
        }
        out
    };
    let track_slots: Vec<Vec<ResolvedSlot>> = model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| slot_picks(RouteTarget::Track(t.id), &t.slots, &cut_taps, i))
        .collect();
    let master_slots = slot_picks(RouteTarget::Master, model.master_slots, &[], 0);
    for (track, slots) in tracks.iter_mut().zip(track_slots) {
        track.slots = slots;
    }
    Resolved {
        tracks,
        master_slots,
        unresolved,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Slot {
    Parent(usize),
    Route(usize, usize),
    Tap(usize, usize),
    /// An Input Bus's hardware rope, from its Output Bus (`from`) to the holder (`to`).
    Rope,
    /// A computed edge (`Model::fixed`): closes loops, is never cut.
    Fixed,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Edge {
    from: u64,
    to: u64,
    slot: Slot,
}

impl Edge {
    fn new(from: u64, to: u64, slot: Slot) -> Edge {
        Edge { from, to, slot }
    }
    fn cuttable(&self) -> bool {
        !matches!(self.slot, Slot::Fixed)
    }
}

/// The edges to cut so none of `edges` is on a loop: of each loop through a cuttable edge, the
/// cuttable edge leaving the highest track id, repeated until none is left. A loop of fixed
/// edges alone is left alone. `edges` must be built in track-id order for the answer
/// not to depend on the track order.
fn cut_cycles(edges: &[Edge]) -> Vec<Edge> {
    // Only an edge inside a strongly connected component can be on a loop, so a loop-free song
    // never reaches the per-edge search below.
    let mut alive = edges_in_components(edges);
    let mut cut = Vec::new();
    while let Some((start, cycle)) = alive
        .iter()
        .filter(|e| e.cuttable())
        .find_map(|e| loop_through(&alive, e).map(|c| (*e, c)))
    {
        let worst = cycle
            .iter()
            .filter(|e| e.cuttable())
            .max_by_key(|e| e.from)
            .copied()
            .unwrap_or(start);
        // One edge, not every edge equal to it: a parallel route and tap are cut one at a time.
        let at = alive
            .iter()
            .position(|e| *e == worst)
            .expect("it came from alive");
        alive.remove(at);
        cut.push(worst);
    }
    cut
}

/// The edges of `edges` (order kept) whose two ends lie in one strongly connected component:
/// the self-loops and every edge that can be on a loop. Iterative Tarjan.
fn edges_in_components(edges: &[Edge]) -> Vec<Edge> {
    let mut ids: Vec<u64> = edges.iter().flat_map(|e| [e.from, e.to]).collect();
    ids.sort_unstable();
    ids.dedup();
    let at = |id: u64| ids.binary_search(&id).unwrap_or_else(|i| i);
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for e in edges {
        out[at(e.from)].push(at(e.to));
    }
    const NEW: usize = usize::MAX;
    let (mut index, mut low) = (vec![NEW; ids.len()], vec![0; ids.len()]);
    let (mut on_stack, mut component) = (vec![false; ids.len()], vec![NEW; ids.len()]);
    let (mut stack, mut calls): (Vec<usize>, Vec<(usize, usize)>) = (Vec::new(), Vec::new());
    let (mut counter, mut components) = (0, 0);
    for root in 0..ids.len() {
        if index[root] != NEW {
            continue;
        }
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(root);
        on_stack[root] = true;
        calls.push((root, 0));
        while let Some(&(v, next)) = calls.last() {
            if let Some(&w) = out[v].get(next) {
                if let Some(top) = calls.last_mut() {
                    top.1 += 1;
                }
                if index[w] == NEW {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    calls.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            calls.pop();
            if low[v] == index[v] {
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component[w] = components;
                    if w == v {
                        break;
                    }
                }
                components += 1;
            }
            if let Some(&(parent, _)) = calls.last() {
                low[parent] = low[parent].min(low[v]);
            }
        }
    }
    edges
        .iter()
        .filter(|e| component[at(e.from)] == component[at(e.to)])
        .copied()
        .collect()
}

// How many loop searches ran on this thread (tests count them).
#[cfg(test)]
thread_local! {
    static LOOP_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn loop_searches() -> usize {
    LOOP_SEARCHES.with(std::cell::Cell::get)
}

/// The loop `edge` lies on, as its edges, if any: the edges of a path back from its end to its start.
fn loop_through(alive: &[Edge], edge: &Edge) -> Option<Vec<Edge>> {
    #[cfg(test)]
    LOOP_SEARCHES.with(|n| n.set(n.get() + 1));
    let pairs: Vec<(u64, u64)> = alive.iter().map(|e| (e.from, e.to)).collect();
    if edge.from != edge.to && !reaches(&pairs, edge.to, edge.from) {
        return None;
    }
    // Walk one path from the end back to the start, breadth first, keeping the edges.
    let mut path: Vec<(u64, Vec<Edge>)> = vec![(edge.to, vec![*edge])];
    let mut seen = vec![edge.to];
    let mut at = 0;
    while at < path.len() {
        let (node, so_far) = path[at].clone();
        at += 1;
        if node == edge.from {
            return Some(so_far);
        }
        for e in alive.iter().filter(|e| e.from == node) {
            if seen.contains(&e.to) {
                continue;
            }
            seen.push(e.to);
            let mut next = so_far.clone();
            next.push(*e);
            path.push((e.to, next));
        }
    }
    None
}
