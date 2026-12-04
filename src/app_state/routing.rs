//! The app's one computed view of the routing (`collab::resolve`): which cables, sidechain and
//! MIDI-source picks and group parents are in effect. The engine's publisher
//! (`SlimphonicApp::stage_routes`) reads it; it is recomputed only when what it reads changed.
//! Memory only: never saved, never in an undo snapshot.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::collab::resolve::{
    label, resolve, Model, Reference, Resolved, SlotView, TrackView, Unresolved,
};
use crate::effects::EffectSlot;
use crate::{RouteEdge, RouteTarget, SlimphonicApp};

// How many times a view resolved on this thread (tests count them).
#[cfg(test)]
thread_local! {
    static RESOLVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn resolves() -> usize {
    RESOLVES.with(std::cell::Cell::get)
}

/// The resolved routing and what it was resolved from. The buffers are the model's inputs,
/// refilled in place every refresh so a frame without an edit allocates nothing.
#[derive(Default)]
pub(crate) struct RoutingView {
    resolved: Resolved,
    /// Hash of the inputs `resolved` was computed from; none before the first refresh.
    key: Option<u64>,
    tracks: Vec<TrackView>,
    master_slots: Vec<SlotView>,
    fixed: Vec<(u64, u64)>,
    names: Vec<(u64, String)>,
}

fn slot_view(slot: &EffectSlot, midi_chain: bool) -> SlotView {
    SlotView {
        midi_chain,
        sidechain: slot.sidechain_source(),
        midi: slot.midi_source(),
    }
}

impl RoutingView {
    pub(crate) fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// The cables of track `id` that are in effect, in stored order; none for an unknown id.
    pub(crate) fn routes_of(&self, id: u64) -> &[RouteEdge] {
        self.resolved.track(id).map_or(&[], |t| &t.routes)
    }

    /// Whether anything leaves track `id` (a cable in effect).
    pub(crate) fn has_routes(&self, id: u64) -> bool {
        !self.routes_of(id).is_empty()
    }

    /// The cables stored on track `id` that are not in effect, as (target, why).
    pub(crate) fn unresolved_routes(&self, id: u64) -> Vec<(u64, String)> {
        self.unresolved_of(RouteTarget::Track(id), |what| what == Reference::Route)
            .map(|(u, text)| (u.target, text))
            .collect()
    }

    /// The slot picks of `owner` (`slot` indexes its audio chain, then its MIDI chain) that are
    /// not in effect, as (slot, is the MIDI pick, why).
    pub(crate) fn unresolved_picks(&self, owner: RouteTarget) -> Vec<(usize, bool, String)> {
        self.unresolved_of(owner, |what| {
            matches!(
                what,
                Reference::Sidechain { .. } | Reference::MidiSource { .. }
            )
        })
        .filter_map(|(u, text)| match u.what {
            Reference::Sidechain { slot } => Some((slot, false, text)),
            Reference::MidiSource { slot } => Some((slot, true, text)),
            _ => None,
        })
        .collect()
    }

    fn unresolved_of<'a>(
        &'a self,
        owner: RouteTarget,
        wanted: impl Fn(Reference) -> bool + 'a,
    ) -> impl Iterator<Item = (&'a Unresolved, String)> + 'a {
        self.resolved
            .unresolved
            .iter()
            .filter(move |u| u.owner == owner && wanted(u.what))
            .map(|u| (u, label(&self.model(), u)))
    }

    /// Re-resolves when the song's references differ from the last refresh. An unchanged
    /// song costs one pass over the tracks, their routes and slot picks to refill the buffers
    /// and hash them: no allocation, no resolve.
    pub(crate) fn refresh(&mut self, app: &SlimphonicApp) {
        self.gather(app);
        let key = self.key_of_inputs();
        if self.key == Some(key) {
            return;
        }
        self.resolved = resolve(&self.model());
        self.key = Some(key);
        #[cfg(test)]
        RESOLVES.with(|n| n.set(n.get() + 1));
    }

    /// A resolve of the song as it is now, from nothing cached (what the cache must equal).
    #[cfg(test)]
    pub(crate) fn fresh(app: &SlimphonicApp) -> Resolved {
        let mut view = RoutingView::default();
        view.gather(app);
        resolve(&view.model())
    }

    fn model(&self) -> Model<'_> {
        Model {
            tracks: &self.tracks,
            master_slots: &self.master_slots,
            removed: &[],
            names: &self.names,
            fixed: &self.fixed,
            // Grouping still stores the member's cable to its Group; B6a2-6 turns this on.
            derive_member_cables: false,
        }
    }

    /// The model's inputs from the app. A track's slots are its audio chain's, then its MIDI
    /// chain's (`SlotView::midi_chain`).
    fn gather(&mut self, app: &SlimphonicApp) {
        let tracks = &app.tracks;
        self.tracks.truncate(tracks.len());
        self.names.truncate(tracks.len());
        for (i, t) in tracks.iter().enumerate() {
            if i == self.tracks.len() {
                self.tracks.push(TrackView {
                    id: t.id,
                    kind: t.kind,
                    takes_kind: None,
                    parent_id: None,
                    routes: Vec::new(),
                    slots: Vec::new(),
                });
                self.names.push((t.id, String::new()));
            }
            let view = &mut self.tracks[i];
            view.id = t.id;
            view.kind = t.kind;
            view.takes_kind = t.child_track_kind();
            view.parent_id = t.parent_id;
            view.routes.clear();
            view.routes.extend_from_slice(&t.route_targets);
            view.slots.clear();
            t.track.effects.with_slots(|slots| {
                view.slots.extend(slots.iter().map(|s| slot_view(s, false)));
            });
            t.track.midi_effects.with_slots(|slots| {
                view.slots.extend(slots.iter().map(|s| slot_view(s, true)));
            });
            let name = &mut self.names[i];
            name.0 = t.id;
            name.1.clear();
            name.1.push_str(&t.name);
        }
        self.master_slots.clear();
        if let Some(audio) = &app.audio {
            audio.master_effects.with_slots(|slots| {
                self.master_slots
                    .extend(slots.iter().map(|s| slot_view(s, false)));
            });
        }
        // The edges the song computes: a take feeding its Input Bus and a hardware rope. Sorted
        // so the loop cut does not depend on the track order.
        self.fixed.clear();
        app.extend_take_feeds(&mut self.fixed);
        app.extend_hardware_ropes(&mut self.fixed);
        self.fixed.sort_unstable();
    }

    fn key_of_inputs(&self) -> u64 {
        let mut h = DefaultHasher::new();
        for t in &self.tracks {
            (
                t.id,
                t.kind as u8,
                t.takes_kind.map(|k| k as u8),
                t.parent_id,
            )
                .hash(&mut h);
            t.routes.len().hash(&mut h);
            for e in &t.routes {
                (e.target, e.gain.to_bits()).hash(&mut h);
            }
            t.slots.len().hash(&mut h);
            for s in &t.slots {
                (s.midi_chain, s.sidechain, s.midi).hash(&mut h);
            }
        }
        self.master_slots
            .iter()
            .for_each(|s| (s.midi_chain, s.sidechain, s.midi).hash(&mut h));
        self.fixed.hash(&mut h);
        self.names.hash(&mut h);
        h.finish()
    }
}

impl SlimphonicApp {
    /// The routing view, brought up to date first: the GUI draws after edits in the same frame,
    /// so a reader never sees a view older than the model. Re-resolving happens only when the
    /// song's references changed (the refresh keys on a hash), so the first reader after an edit
    /// pays for it and the rest of the frame finds the view current. Never call it while a
    /// `routing` borrow is held: the refresh needs it mutably.
    pub(crate) fn routing_view(&self) -> std::cell::Ref<'_, RoutingView> {
        self.refresh_routing();
        self.routing.borrow()
    }

    /// Only the refresh, for a reader that borrows `self.routing` itself (a closure that holds
    /// other fields mutably cannot call `routing_view`, which borrows the whole app).
    pub(crate) fn refresh_routing(&self) {
        self.routing.borrow_mut().refresh(self);
    }
}
