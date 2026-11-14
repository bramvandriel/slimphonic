//! `TrackGraph`: the track list and every connection between tracks,
//! published to the audio thread as one value. A structural edit that
//! touches both (deleting a Bus and rerouting what fed it) is then seen
//! by the audio thread all at once or not at all, never as a block with
//! the Bus gone but its sources still pointing at it (plan
//! `20261007-GroupingUngrouping`, invariant 5).
//!
//! The GUI stages each track's outgoing connections on its own
//! `TrackHandle` (`set_route_targets`, `set_routes_to_master`,
//! `set_master_gain`), which the audio thread never reads; a
//! `AudioEngine::commit_routes` (or any track-list edit) turns the staged
//! routes of every listed track into one `TrackGraph` and publishes it.

use super::*;
use std::sync::Weak;

/// One track's outgoing connections as the GUI staged them. Targets are
/// held weakly: a staged route must never keep a deleted track alive.
#[derive(Clone)]
pub(super) struct StagedRoutes {
    pub(super) to_tracks: Vec<(Weak<TrackHandle>, f32)>,
    pub(super) to_master: bool,
    /// Gain (0..100) on the direct-to-master connection.
    pub(super) master_gain: f32,
    /// The Input Bus an Output Bus returns to through the hardware (latency only).
    pub(super) returns_to: Option<u64>,
    /// The Group whose MIDI chain output this instrument plays (`set_note_group`).
    pub(super) note_group: Option<Weak<TrackHandle>>,
    /// This track is a Group (`set_is_group`).
    pub(super) is_group: bool,
}

impl Default for StagedRoutes {
    /// A new track goes straight to Master at full gain.
    fn default() -> Self {
        Self {
            to_tracks: Vec::new(),
            to_master: true,
            master_gain: 100.0,
            returns_to: None,
            note_group: None,
            is_group: false,
        }
    }
}

/// One track's outgoing connections in a published graph.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct GraphRoutes {
    /// Indices into `TrackGraph::tracks`, each with its 0..100 gain.
    pub to_tracks: Vec<(usize, f32)>,
    /// The direct-to-master connection's 0..100 gain, if there is one.
    pub to_master: Option<f32>,
    /// The Input Bus (by id) this Output Bus returns to through the hardware: an edge for
    /// plugin-delay compensation only, never for audio.
    pub returns_to: Option<u64>,
    /// Index of the Group whose notes, after the Group's MIDI chain, this instrument plays:
    /// an order-free link, since the Group's chain runs before any track renders.
    pub note_group: Option<usize>,
    /// A Group: its MIDI chain's latency is its members', never its own.
    pub is_group: bool,
}

/// The track list, in mixer order, and `routes[i]` for `tracks[i]`.
#[derive(Clone, Default)]
pub struct TrackGraph {
    pub tracks: Vec<Arc<TrackHandle>>,
    pub routes: Vec<GraphRoutes>,
}

impl TrackGraph {
    /// The graph of `tracks` with every track's staged routes; a staged
    /// route to a track not in `tracks` is left out.
    pub(super) fn build(tracks: Vec<Arc<TrackHandle>>) -> Self {
        let index_of = |target: &Weak<TrackHandle>| {
            tracks
                .iter()
                .position(|t| std::ptr::eq(Arc::as_ptr(t), target.as_ptr()))
        };
        let routes = tracks
            .iter()
            .map(|track| {
                let staged = track.staged_routes.lock_ignore_poison();
                GraphRoutes {
                    to_tracks: staged
                        .to_tracks
                        .iter()
                        .filter_map(|(target, gain)| index_of(target).map(|j| (j, *gain)))
                        .collect(),
                    to_master: staged.to_master.then_some(staged.master_gain),
                    returns_to: staged.returns_to,
                    note_group: staged.note_group.as_ref().and_then(index_of),
                    is_group: staged.is_group,
                }
            })
            .collect();
        Self { tracks, routes }
    }

    /// Same tracks (by identity), same order, same routes.
    pub(super) fn same(a: &TrackGraph, b: &TrackGraph) -> bool {
        a.routes == b.routes
            && a.tracks.len() == b.tracks.len()
            && a.tracks
                .iter()
                .zip(&b.tracks)
                .all(|(x, y)| Arc::ptr_eq(x, y))
    }
}

impl EngineShared {
    /// Publishes `tracks` with their staged routes, if anything changed.
    pub(super) fn publish_tracks(&self, tracks: Vec<Arc<TrackHandle>>) {
        self.tracks
            .publish_if_changed(TrackGraph::build(tracks), TrackGraph::same);
    }

    /// The track list last published (GUI side).
    pub(super) fn published_tracks(&self) -> Vec<Arc<TrackHandle>> {
        self.tracks.with_published(|graph| graph.tracks.clone())
    }

    /// Republishes the current track list with every track's staged
    /// routes.
    pub(super) fn commit_routes(&self) {
        self.publish_tracks(self.published_tracks());
    }
}

impl AudioEngine {
    /// A new track's handle, not published yet: for an edit that adds a
    /// track and changes routes together (creating a Group), published in
    /// one piece by `set_track_order`.
    pub fn new_track_handle(&self, id: u64) -> Arc<TrackHandle> {
        let handle = TrackHandle::new(id);
        // A new track has nothing to reset from an earlier Stop.
        handle.reset_applied.store(
            self.shared.reset_generation.load(Ordering::Acquire),
            Ordering::Relaxed,
        );
        handle.panic_applied.store(
            self.shared.panic_generation.load(Ordering::Acquire),
            Ordering::Relaxed,
        );
        handle
    }

    /// How many track graphs were published so far.
    #[cfg(test)]
    pub fn track_graph_publishes(&self) -> usize {
        self.shared.tracks.offer_count()
    }

    /// The track graph last published, as each track's id, the ids it is
    /// routed to and whether it goes to master.
    #[cfg(test)]
    pub fn published_routes(&self) -> Vec<(u64, Vec<u64>, bool)> {
        self.shared.tracks.with_published(|graph| {
            graph
                .tracks
                .iter()
                .zip(&graph.routes)
                .map(|(track, routes)| {
                    let to = routes
                        .to_tracks
                        .iter()
                        .map(|(j, _)| graph.tracks[*j].id())
                        .collect();
                    (track.id(), to, routes.to_master.is_some())
                })
                .collect()
        })
    }
}
