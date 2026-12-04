//! The app's one computed view of the routing (`collab::resolve`): which cables, sidechain and
//! MIDI-source picks and group parents are in effect. The engine's publisher
//! (`SlimphonicApp::stage_routes`) reads it; it is recomputed only when what it reads changed.
//! Memory only: never saved, never in an undo snapshot.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::collab::resolve::{
    label, resolve, ClipId, Model, Reference, Resolved, ResolvedSlot, SlotView, TargetView,
    TrackView, Unresolved,
};
use crate::effects::{EffectSlot, SlotInput};
use crate::{ClipKind, RouteEdge, RouteTarget, SlimphonicApp};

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
    /// The library's clips, the clips the song's pieces say were deleted, and every placement.
    clips: Vec<ClipId>,
    removed_clips: Vec<ClipId>,
    placements: Vec<(RouteTarget, ClipId)>,
    targets: Vec<TargetView>,
}

fn slot_view(slot: &EffectSlot, midi_chain: bool) -> SlotView {
    SlotView {
        id: slot.id,
        midi_chain,
        sidechain: slot.chosen(SlotInput::Sidechain),
        midi: slot.chosen(SlotInput::Midi),
    }
}

impl RoutingView {
    pub(crate) fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// The tracks and clips the opened song marks as deleted; empty for a new song.
    pub(crate) fn set_removed(&mut self, removed: Vec<u64>, removed_clips: Vec<ClipId>) {
        self.removed = removed;
        self.removed_clips = removed_clips;
    }

    /// Track `id` was deleted in this session: what names it reads "removed", not "waiting".
    pub(crate) fn mark_removed(&mut self, id: u64) {
        if !self.removed.contains(&id) {
            self.removed.push(id);
        }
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

    /// Every clip placements wait for, with the user's reason: what a stub is labelled with.
    pub(crate) fn waiting_clips(&self) -> Vec<(ClipKind, u64, String)> {
        let mut out: Vec<(ClipKind, u64, String)> = Vec::new();
        for u in &self.resolved.unresolved {
            let Reference::ClipPlacement(kind) = u.what else {
                continue;
            };
            if !out.iter().any(|(k, id, _)| (*k, *id) == (kind, u.target)) {
                out.push((kind, u.target, label(&self.model(), u)));
            }
        }
        out
    }

    /// Every automation target not in effect as (lane track, place in the lane, reason).
    pub(crate) fn target_whys(&self) -> Vec<(u64, usize, String)> {
        let model = self.model();
        let whys = self.resolved.unresolved.iter();
        let whys = whys.filter_map(|u| match (u.owner, u.what) {
            (RouteTarget::Track(lane), Reference::AutomationTarget { index }) => {
                Some((lane, index, label(&model, u)))
            }
            _ => None,
        });
        whys.collect()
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
            removed_clips: app.routing.borrow().removed_clips.clone(),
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
            clips: &self.clips,
            removed_clips: &self.removed_clips,
            placements: &self.placements,
            targets: &self.targets,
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
                    returns_from: None,
                    input_bus: false,
                    output_bus: false,
                    input_from: None,
                });
                self.names.push((t.id, String::new()));
            }
            let view = &mut self.tracks[i];
            view.id = t.id;
            view.kind = t.kind;
            view.takes_kind = t.child_track_kind();
            view.parent_id = t.parent_id;
            view.returns_from = t.returns_from;
            view.input_bus = t.is_input_bus();
            view.output_bus = t.sends_to_hardware();
            view.input_from = t.audio_input.as_ref().and_then(|b| b.source_track_id());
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
        self.clips.clear();
        self.clips
            .extend(app.midi_library.iter().map(|c| (ClipKind::Midi, c.id)));
        self.clips
            .extend(app.sample_library.iter().map(|c| (ClipKind::Sample, c.id)));
        self.clips.extend(
            app.automation_library
                .iter()
                .map(|c| (ClipKind::Automation, c.id)),
        );
        self.placements.clear();
        for t in tracks {
            let owner = RouteTarget::Track(t.id);
            let midi = t.midi_instances.iter().map(|i| (ClipKind::Midi, i.midi_id));
            let sample = (t.sample_instances.iter()).map(|i| (ClipKind::Sample, i.sample_id));
            let automation =
                (t.automation_instances.iter()).map(|i| (ClipKind::Automation, i.clip_id));
            self.placements
                .extend(midi.chain(sample).chain(automation).map(|c| (owner, c)));
        }
        // The tempo row has no track: Master stands in for its owner.
        let row = (app.tempo_row.instances.iter())
            .map(|i| (RouteTarget::Master, (ClipKind::Automation, i.clip_id)));
        self.placements.extend(row);
        self.targets.clear();
        for t in tracks {
            for (index, target) in t.automation_targets.iter().enumerate() {
                if target.id.is_none() {
                    let owner = target.saved.target.owner();
                    self.targets.push(TargetView {
                        lane: t.id,
                        index,
                        track: owner.track_id(),
                        slot: owner.slot_id(),
                    });
                }
            }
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
                t.returns_from,
                (t.input_bus, t.output_bus),
                t.input_from,
            )
                .hash(&mut h);
            t.routes.len().hash(&mut h);
            for e in &t.routes {
                (e.target, e.gain.to_bits()).hash(&mut h);
            }
            t.slots.len().hash(&mut h);
            for s in &t.slots {
                (s.id, s.midi_chain, s.sidechain, s.midi).hash(&mut h);
            }
        }
        self.master_slots
            .iter()
            .for_each(|s| (s.id, s.midi_chain, s.sidechain, s.midi).hash(&mut h));
        self.fixed.hash(&mut h);
        self.names.hash(&mut h);
        self.removed.hash(&mut h);
        (
            &self.clips,
            &self.removed_clips,
            &self.placements,
            &self.targets,
        )
            .hash(&mut h);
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
