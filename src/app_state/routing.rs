//! The app's one computed view of the routing (`collab::resolve`): which cables, sidechain and
//! MIDI-source picks and group parents are in effect. The engine's publisher
//! (`SlimphonicApp::stage_routes`) reads it; it is recomputed only when what it reads changed.
//! Memory only: never saved, never in an undo snapshot.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::collab::resolve::{
    label, resolve, Model, Reference, Resolved, ResolvedSlot, SlotView, TrackView, Unresolved,
};
use crate::effects::{EffectSlot, SlotInput};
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
    /// Tracks the song's pieces say were deleted.
    removed: Vec<u64>,
}

fn slot_view(slot: &EffectSlot, midi_chain: bool) -> SlotView {
    SlotView {
        midi_chain,
        sidechain: slot.chosen(SlotInput::Sidechain),
        midi: slot.chosen(SlotInput::Midi),
    }
}

impl RoutingView {
    pub(crate) fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// The tracks the opened song marks as deleted; empty for a new song.
    pub(crate) fn set_removed(&mut self, removed: Vec<u64>) {
        self.removed = removed;
    }

    #[cfg(test)]
    pub(crate) fn removed(&self) -> &[u64] {
        &self.removed
    }

    /// The cables of track `id` that are in effect, in stored order; none for an unknown id.
    pub(crate) fn routes_of(&self, id: u64) -> &[RouteEdge] {
        self.resolved.track(id).map_or(&[], |t| &t.routes)
    }

    /// The references stored on `owner` that are not in effect, each with the user's reason.
    pub(crate) fn unresolved_for(
        &self,
        owner: RouteTarget,
    ) -> impl Iterator<Item = (&Unresolved, String)> + '_ {
        self.resolved
            .unresolved
            .iter()
            .filter(move |u| u.owner == owner)
            .map(|u| (u, label(&self.model(), u)))
    }

    /// `owner`'s cut cables as (target id, reason), only those to `to` when given.
    pub(crate) fn cut_cables(&self, owner: u64, to: Option<u64>) -> Vec<(u64, String)> {
        self.unresolved_for(RouteTarget::Track(owner))
            .filter(|(u, _)| u.what == Reference::Route && to.is_none_or(|t| t == u.target))
            .map(|(u, why)| (u.target, why))
            .collect()
    }

    /// Makes every slot's sources in effect the resolved picks: the only way a source reaches
    /// the audio thread. Runs every frame; a slot already in agreement is left alone.
    pub(crate) fn publish_picks(&self, app: &SlimphonicApp) {
        let publish = |slots: &[Arc<EffectSlot>],
                       resolved: &mut dyn Iterator<Item = &ResolvedSlot>| {
            for (slot, r) in slots.iter().zip(resolved) {
                slot.publish_sources(r.sidechain.in_effect(), r.midi.in_effect());
            }
        };
        // A track's resolved slots are its audio chain's, then its MIDI chain's.
        for (t, r) in app.tracks.iter().zip(&self.resolved.tracks) {
            let mut picks = r.slots.iter();
            t.track.effects.with_slots(|s| publish(s, &mut picks));
            t.track.midi_effects.with_slots(|s| publish(s, &mut picks));
        }
        if let Some(audio) = &app.audio {
            let mut picks = self.resolved.master_slots.iter();
            audio.master_effects.with_slots(|s| publish(s, &mut picks));
        }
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
        let mut view = RoutingView {
            removed: app.routing.borrow().removed.clone(),
            ..Default::default()
        };
        view.gather(app);
        resolve(&view.model())
    }

    fn model(&self) -> Model<'_> {
        Model {
            tracks: &self.tracks,
            master_slots: &self.master_slots,
            removed: &self.removed,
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
        self.removed.hash(&mut h);
        h.finish()
    }
}

impl SlimphonicApp {
    /// The routing view, brought up to date first so a reader never sees one older than the
    /// model (the refresh resolves only when its hash key changed). Never call it while a
    /// `routing` borrow is held: the refresh needs it mutably.
    pub(crate) fn routing_view(&self) -> std::cell::Ref<'_, RoutingView> {
        self.refresh_routing();
        self.routing.borrow()
    }

    /// Only the refresh, for a reader that then borrows `self.routing` alone.
    pub(crate) fn refresh_routing(&self) {
        self.routing.borrow_mut().refresh(self);
    }
}
