//! Copying or moving a configured effect to another chain (the drag in the
//! MIDI and audio effects pane, `plans/20261028.EffectDragDrop.md`): the session-model
//! side. Each call is one app undo step; the copy goes through the same
//! rebuild undo uses (`rebuild_effect_slot`), so it has the exact plugin
//! state, a new slot id and the usual load path.

use std::sync::Arc;

use crate::app_freeze::unfreeze_to_edit_message;
use crate::effects::{self, SlotInput};
use crate::lock::LockIgnorePoison;
use crate::ui::effects_ui::offers;
use crate::{DragPayload, EffectChainId, RouteTarget, SlimphonicApp, TrackKind};

/// The chain a plugin of `kind` is added to: a MIDI effect a track's MIDI chain, an audio
/// effect an audio chain; an instrument none.
pub(crate) fn effect_role_of(kind: crate::HostedKind) -> Option<effects::EffectRole> {
    match kind {
        crate::HostedKind::Effect => Some(effects::EffectRole::Audio),
        crate::HostedKind::MidiEffect => Some(effects::EffectRole::Midi),
        crate::HostedKind::Instrument => None,
    }
}

/// Whether the copy modifier is held right now.
pub(crate) fn copy_held(ctx: &egui::Context) -> bool {
    let mods = ctx.input(|i| i.modifiers);
    crate::controls::current().copy_drag(&mods)
}

impl SlimphonicApp {
    /// Each frame a carried effect is held: Escape lets it go, and the cursor
    /// says Move (grabbing hand) or Copy. A row that cannot take it sets
    /// NoDrop later in the frame.
    pub(crate) fn handle_effect_drag(&mut self, ctx: &egui::Context) {
        if !matches!(self.dragging, Some(DragPayload::EffectSlot { .. })) {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.dragging = None;
            return;
        }
        ctx.set_cursor_icon(if copy_held(ctx) {
            egui::CursorIcon::Copy
        } else {
            egui::CursorIcon::Grabbing
        });
    }

    /// The carried effect let go over chain `to`: a copy while the copy
    /// modifier is held at this moment, else a move. A refusal says why in
    /// the status bar.
    pub(crate) fn drop_effect_slot(&mut self, ctx: &egui::Context, to: EffectChainId) {
        let Some(DragPayload::EffectSlot { from, slot_id, .. }) = self.dragging.take() else {
            return;
        };
        if from == to || self.refuse_wrong_block(to, from.role()) {
            return;
        }
        if copy_held(ctx) {
            self.copy_effect_to(from, slot_id, to);
        } else {
            self.move_effect_to(from, slot_id, to);
        }
    }

    /// An exact copy of slot `slot_id` of chain `from`, appended to chain
    /// `to`. Returns whether it was made; a refusal says why in the status
    /// bar.
    pub(crate) fn copy_effect_to(
        &mut self,
        from: EffectChainId,
        slot_id: u64,
        to: EffectChainId,
    ) -> bool {
        self.transfer_effect(from, slot_id, to, false)
    }

    /// `copy_effect_to`, then the original leaves its chain.
    pub(crate) fn move_effect_to(
        &mut self,
        from: EffectChainId,
        slot_id: u64,
        to: EffectChainId,
    ) -> bool {
        self.transfer_effect(from, slot_id, to, true)
    }

    /// Why an effect of `dragged`'s kind does not go on chain `onto`: it is the other kind (a
    /// track's MIDI block holds MIDI effects, its audio block audio effects; Master and a
    /// track that plays no notes have no MIDI block), or the track has no such chain (an audio
    /// effect on a track with no audio).
    fn misplaced_effect_message(
        &self,
        dragged: effects::EffectRole,
        onto: EffectChainId,
    ) -> String {
        let track = onto
            .track_id()
            .and_then(|id| self.tracks.iter().find(|t| t.id == id));
        if dragged == effects::EffectRole::Audio {
            return match track {
                Some(t) if t.is_send_track() => {
                    "Audio effects go on the audio Input Bus that brings this synth's sound back."
                        .to_string()
                }
                Some(t) if t.kind == TrackKind::Automation => {
                    format!("{} takes no effects.", t.name)
                }
                Some(t) if onto.role() == dragged => t
                    .no_effects_reason()
                    .unwrap_or("An audio effect belongs in the audio block")
                    .to_string(),
                _ => "An audio effect belongs in the audio block".to_string(),
            };
        }
        match track {
            Some(t) if crate::track_hierarchy::chain_takes(&self.tracks, t.id, dragged) => {
                "A MIDI effect belongs in the MIDI block".to_string()
            }
            Some(t) => match t.no_effects_reason() {
                Some(reason) => reason.to_string(),
                None if t.kind == crate::TrackKind::Group => {
                    format!(
                        "{} has no instruments below it: it takes no MIDI effects",
                        t.name
                    )
                }
                None => format!("{} plays no notes: it takes no MIDI effects", t.name),
            },
            None => "Master takes no MIDI effects: they go on a track that plays notes".to_string(),
        }
    }

    /// Whether an effect of `dragged`'s kind is refused on chain `onto` by a gesture (a drop,
    /// a double-click): the other kind's chain, or a MIDI chain of a track without a MIDI
    /// block. The status bar says why.
    pub(crate) fn refuse_wrong_block(
        &mut self,
        onto: EffectChainId,
        dragged: effects::EffectRole,
    ) -> bool {
        let refused = dragged != onto.role()
            || onto
                .track_id()
                .is_some_and(|id| !crate::track_hierarchy::chain_takes(&self.tracks, id, dragged));
        if refused {
            let why = self.misplaced_effect_message(dragged, onto);
            self.status.warn(why);
        }
        refused
    }

    /// Why chain `id` cannot be edited by a drop, said in the status bar.
    pub(crate) fn refuse_effect_edit(&mut self, id: EffectChainId) -> bool {
        if self.refuse_if_held(id.piece()) {
            return true;
        }
        let Some(track) = id.track_id() else {
            return false;
        };
        let Some(t) = self.tracks.iter().find(|t| t.id == track) else {
            return true;
        };
        if t.kind == TrackKind::Automation {
            self.status.warn(format!("{} takes no effects.", t.name));
            return true;
        }
        if let Some(reason) = t.no_effects_reason() {
            self.status.warn(reason.to_string());
            return true;
        }
        if t.is_frozen_with_effects() {
            self.status.warn(unfreeze_to_edit_message(&t.name));
            return true;
        }
        false
    }

    fn transfer_effect(
        &mut self,
        from: EffectChainId,
        slot_id: u64,
        to: EffectChainId,
        remove_original: bool,
    ) -> bool {
        if from == to || self.refuse_effect_edit(to) || self.refuse_effect_edit(from) {
            return false;
        }
        let (Some(source_chain), Some(target_chain)) =
            (self.effect_chain(from), self.effect_chain(to))
        else {
            return false;
        };
        let Some(original) = source_chain
            .snapshot()
            .into_iter()
            .find(|s| s.id == slot_id)
        else {
            return false;
        };
        if self.refuse_full_chain(&target_chain) {
            return false;
        }
        let target = match to.track_id() {
            None => RouteTarget::Master,
            Some(id) => RouteTarget::Track(id),
        };
        // A slot in a MIDI effects chain takes no sidechain and no MIDI source.
        let takes_sources = to.role() == effects::EffectRole::Audio;
        let sidechain = takes_sources
            .then(|| self.connectable_source(SlotInput::Sidechain, &original, from, target))
            .flatten();
        let midi = takes_sources
            .then(|| self.connectable_source(SlotInput::Midi, &original, from, target))
            .flatten();

        let saved = self.capture_effect(&original);
        let restored = crate::app_undo::RestoredEffect {
            id: effects::fresh_effect_id(),
            source: original.source.clone(),
            display_name: original.display_name.clone(),
            bypassed: original.is_bypassed(),
            sidechain_source: None,
            midi_source: None,
            follows: original.follows_reference(),
            params: saved.params,
            state: saved.state,
            state_path: saved.state_path,
            missing: original.missing.as_deref().cloned().map(Arc::new),
        };
        let copy = match restored.missing.clone() {
            Some(missing) => {
                let mut slot = Self::missing_effect_slot(missing);
                effects::EffectSlot::reuse_id(&mut slot, restored.id);
                slot.set_bypassed(restored.bypassed);
                slot
            }
            None => match self.rebuild_effect_slot(&restored, to.role()) {
                Ok(slot) => slot,
                Err(e) => {
                    self.status
                        .error(format!("Failed to load {}: {e}", restored.display_name));
                    return false;
                }
            },
        };

        // Only now is it certain to happen.
        self.push_app_undo();
        if let Some(track) = self.effect_chain(to).as_ref().and_then(|c| c.track()) {
            Self::keep_for_incoming(track, &original.source, &self.web_catalog.prefs);
        }
        for (kind, source) in [(SlotInput::Sidechain, sidechain), (SlotInput::Midi, midi)] {
            let Some(source) = source else {
                continue;
            };
            if self.kind_of(source).is_none() || target == RouteTarget::Track(source) {
                // A waiting pick has no cable to make. "This track": the notes of the track
                // the copy sits on, no rope.
                copy.set_source(kind, Some(source));
                continue;
            }
            let added = self.connect_route(source, target, 0.0);
            if self.routes_between(source, target) {
                copy.set_source(kind, Some(source));
                if added {
                    self.show_new_rope(source, target);
                }
            }
        }
        let appended = copy.clone();
        target_chain.edit(|slots| slots.push(appended));

        if remove_original {
            self.stash_outgoing_effect(from, &original);
            if original.embedded_gui.lock_ignore_poison().is_some() {
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            original.close_editor();
            let removed = source_chain.edit(|slots| {
                let at = slots.iter().position(|s| s.id == slot_id)?;
                Some(slots.remove(at))
            });
            drop(removed);
            self.follow_moved_effect(from.slot_owner(slot_id), to.slot_owner(copy.id), to);
        }
        self.stage_routes();
        true
    }

    /// The automation aimed at `old` follows the effect to its new slot `new` on chain `to`.
    /// A free lane's targets and the controller links always follow; a linked lane follows,
    /// moving under the destination track with its clips, only when all its targets aim at
    /// the effect and the destination can hold a linked lane; else its targets stay and read
    /// "removed". The user's own doing, no notice.
    fn follow_moved_effect(
        &mut self,
        old: crate::parameters::ParameterOwner,
        new: crate::parameters::ParameterOwner,
        to: EffectChainId,
    ) {
        let dest_links = to.track_id().filter(|&id| {
            self.tracks
                .iter()
                .any(|t| t.id == id && t.kind.links_children())
        });
        let aimed = |t: &crate::AutomationTarget| t.saved.target.owner() == old;
        let lanes: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.automation_targets.iter().any(aimed))
            .map(|t| t.id)
            .collect();
        for lane_id in lanes {
            let Some(idx) = self.tracks.iter().position(|t| t.id == lane_id) else {
                continue;
            };
            let track = &mut self.tracks[idx];
            let parent = track.linked_to;
            let only = track.automation_targets.iter().all(aimed);
            if parent.is_some() && !(only && dest_links.is_some()) {
                continue;
            }
            for target in &mut track.automation_targets {
                target.saved.target.re_own(old, new);
            }
            let (Some(parent), Some(dest)) = (parent, dest_links) else {
                continue;
            };
            // A drop takes a free lane aiming at the destination's own parameters and links it.
            self.tracks[idx].linked_to = None;
            let slot = crate::track_hierarchy::DropSlot::Into(dest);
            // The drop reads the lane's resolved targets.
            self.rematch_targets();
            match crate::track_hierarchy::plan_drop(&self.tracks, &[lane_id], slot) {
                Ok(Some(edit)) => self.apply_hierarchy_edit(&edit),
                _ => {
                    let track = &mut self.tracks[idx];
                    track.linked_to = Some(parent);
                    for target in &mut track.automation_targets {
                        target.saved.target.re_own(new, old);
                    }
                }
            }
        }
        for link in &mut self.links {
            link.saved.target.re_own(old, new);
        }
        self.rematch_targets();
        // The list shows the parameter by its new track's and effect's name.
        for lane in 0..self.tracks.len() {
            for t in 0..self.tracks[lane].automation_targets.len() {
                let target = &self.tracks[lane].automation_targets[t];
                if let Some(saved) = target
                    .id
                    .filter(|_| target.saved.target.owner() == new)
                    .and_then(|id| self.saved_target(id))
                {
                    self.tracks[lane].automation_targets[t].saved = saved;
                }
            }
        }
        for k in 0..self.links.len() {
            let link = &self.links[k];
            if let Some(saved) = link
                .active
                .then_some(link.target)
                .filter(|_| link.saved.target.owner() == new)
                .and_then(|id| self.saved_target(id))
            {
                self.links[k].saved = saved;
            }
        }
    }

    /// The track `original` takes its input of `kind` from, if the copy on
    /// `target` can keep it: not downstream of it (that would loop) and a kind the input
    /// offers. A note source that is the original's own track ("This track") becomes the
    /// target's own track when that plays notes, and is dropped otherwise; a note source that
    /// is the target itself is its own track too.
    fn connectable_source(
        &self,
        kind: SlotInput,
        original: &effects::EffectSlot,
        from: EffectChainId,
        target: RouteTarget,
    ) -> Option<u64> {
        let source = original.chosen(kind)?;
        // A pick whose track is not in the song is carried: it resolves when the track arrives.
        let Some(source_kind) = self.kind_of(source) else {
            return Some(source);
        };
        if !offers(kind, source_kind) {
            return None;
        }
        if kind == SlotInput::Midi {
            let own = from.track_id() == Some(source);
            if own || target == RouteTarget::Track(source) {
                return match target {
                    RouteTarget::Track(to) => self
                        .kind_of(to)
                        .is_some_and(|k| k.plays_notes())
                        .then_some(to),
                    RouteTarget::Master => None,
                };
            }
        }
        match target {
            RouteTarget::Master => Some(source),
            RouteTarget::Track(to) => {
                if self.routes_between(source, target) {
                    return Some(source);
                }
                let loops =
                    crate::routing_graph::would_create_cycle(&self.connection_edges(), source, to);
                (!loops).then_some(source)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::missing_plugin::MissingPlugin;
    use crate::parameters::{ParameterId, ParameterOwner};
    use crate::{audio, AnyPluginInfo, InstrumentKind};
    use eframe::egui;

    struct Rig {
        app: SlimphonicApp,
        _driver: FakeDriver,
    }

    fn clap(plugin_dir: &str, file: &str) -> AnyPluginInfo {
        let path = crate::plugin_library::bundled_clap(plugin_dir, file);
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        AnyPluginInfo::from_arc(Arc::new(info))
    }

    /// Three Instrument tracks `a`, `b`, `c`; `a` holds a Delay and a Gate
    /// (turned to recognisable values, the Gate bypassed). Nothing is routed.
    fn rig() -> (Rig, [u64; 3]) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let mut ids = [0; 3];
        for id in &mut ids {
            let idx = app.add_empty_instrument_track();
            *id = app.tracks[idx].id;
        }
        let chain = app.tracks[0].track.clone();
        app.add_effect_to_chain(&chain.effects, &clap("slimphonic_delay", "delay.clap"));
        app.add_effect_to_chain(&chain.effects, &clap("slimphonic_gate", "gate.clap"));
        let slots = chain.effects.snapshot();
        let last = slots[1].controls.len() - 1;
        // The Delay's Time L: a number, so a fraction of its range is stored as set.
        let time_l = &slots[0].controls[1];
        time_l.value.set(time_l.max() * 0.37);
        slots[1].controls[last]
            .value
            .set(slots[1].controls[last].max() * 0.61);
        slots[1].set_bypassed(true);
        // No stream ticks here to deliver the changes to the plugins.
        slots.iter().for_each(|s| drop(s.save_state(None)));
        app.undo.undo_stack.clear();
        (
            Rig {
                app,
                _driver: driver,
            },
            ids,
        )
    }

    impl Rig {
        fn slots(&self, id: EffectChainId) -> Vec<Arc<effects::EffectSlot>> {
            self.app.effect_chain(id).unwrap().snapshot()
        }
    }

    fn values(slot: &effects::EffectSlot) -> Vec<f32> {
        slot.controls.iter().map(|c| c.value.get()).collect()
    }

    fn track(id: u64) -> EffectChainId {
        EffectChainId::Track(id)
    }

    fn frozen(tap: audio::TapPoint) -> crate::Frozen {
        crate::Frozen {
            tap,
            ..crate::Frozen::stub()
        }
    }

    #[test]
    fn a_copy_has_the_same_params_state_and_bypass_and_a_new_slot_id() {
        let (mut r, [a, b, _]) = rig();
        let gate = r.slots(track(a))[1].clone();
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert_ne!(copy.id, gate.id);
        assert_eq!(copy.display_name, gate.display_name);
        assert!(copy.is_bypassed());
        assert_eq!(values(&copy), values(&gate));
        assert_eq!(r.slots(track(a)).len(), 2, "the original stays");
        assert_eq!(r.app.undo.undo_stack.len(), 1);
    }

    #[test]
    fn a_move_removes_the_original_and_appends_to_the_target_in_one_undo_step() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        assert_eq!(r.slots(track(a)).len(), 1);
        assert!(r.slots(track(a)).iter().all(|s| s.id != delay.id));
        let moved = r.slots(track(b));
        assert_eq!(moved.len(), 1);
        assert_eq!(values(&moved[0]), values(&delay));
        assert_eq!(r.app.undo.undo_stack.len(), 1);
    }

    #[test]
    fn undo_and_redo_of_a_move_and_of_a_copy() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let want = values(&delay);
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        r.app.undo();
        let back = r.slots(track(a));
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].id, delay.id, "the same slot id, at its place");
        assert_eq!(values(&back[0]), want);
        assert!(r.slots(track(b)).is_empty());
        r.app.redo();
        assert_eq!(r.slots(track(a)).len(), 1);
        assert_eq!(values(&r.slots(track(b))[0]), want);

        let gate = r.slots(track(a))[0].clone();
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        assert_eq!(r.slots(track(b)).len(), 2);
        r.app.undo();
        assert_eq!(r.slots(track(b)).len(), 1);
        assert_eq!(r.slots(track(a)).len(), 1, "the copy left the original");
        r.app.redo();
        assert_eq!(r.slots(track(b)).len(), 2);
        assert_eq!(r.slots(track(a)).len(), 1);
    }

    #[test]
    fn the_sidechain_is_kept_with_a_new_gain_zero_route_and_the_rope_shown() {
        let (mut r, [a, b, c]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_live(crate::effects::SlotInput::Sidechain, Some(c));
        assert!(!r.app.routes_between(c, RouteTarget::Track(b)));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert_eq!(copy.chosen(SlotInput::Sidechain), Some(c));
        let edge = r.app.tracks[2]
            .route_targets
            .iter()
            .find(|e| e.target == RouteTarget::Track(b))
            .expect("the new route");
        assert_eq!(edge.gain, 0.0);
        let rope = r.app.new_rope.as_ref().expect("the rope");
        assert_eq!((rope.source_id, rope.target), (c, RouteTarget::Track(b)));
        r.app.undo();
        assert!(
            !r.app.routes_between(c, RouteTarget::Track(b)),
            "undone with it"
        );
    }

    #[test]
    fn moving_an_effect_to_another_track_carries_its_chosen_pick() {
        let (mut r, [a, b, c]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_live(crate::effects::SlotInput::Sidechain, Some(c));
        assert!(r.app.move_effect_to(track(a), gate.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        assert_eq!(moved.chosen(SlotInput::Sidechain), Some(c));
        assert_eq!(
            moved.sidechain_source(),
            Some(c),
            "in effect in the same step"
        );
    }

    #[test]
    fn moving_an_effect_carries_a_waiting_pick() {
        let (mut r, [a, b, _]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_source(SlotInput::Sidechain, Some(987_654));
        assert!(r.app.move_effect_to(track(a), gate.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        assert_eq!(moved.chosen(SlotInput::Sidechain), Some(987_654));
        assert_eq!(
            moved.sidechain_source(),
            None,
            "not in effect until it arrives"
        );
    }

    #[test]
    fn a_sidechained_compressor_copied_where_its_source_cannot_follow_compresses_on_its_own_input()
    {
        let (mut r, [a, b, c]) = rig();
        let gate = r.slots(track(a))[1].clone();
        // c is fed by b, so c as a source for a copy on b would loop.
        assert!(r.app.connect_route(b, RouteTarget::Track(c), 1.0));
        gate.set_live(SlotInput::Sidechain, Some(c));
        let follows = |slot: &effects::EffectSlot| {
            effects::find_control(&slot.controls, effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM)
                .expect("the Gate's hidden Sidechain param")
                .value
                .get()
        };
        assert_eq!(follows(&gate), 1.0);
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert_eq!(copy.chosen(SlotInput::Sidechain), None);
        assert_eq!(copy.sidechain_source(), None);
        assert_eq!(follows(&copy), 0.0);
    }

    #[test]
    fn a_sidechain_from_the_target_itself_or_downstream_is_dropped() {
        let (mut r, [a, b, c]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_live(crate::effects::SlotInput::Sidechain, Some(b));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        assert_eq!(
            r.slots(track(b))
                .pop()
                .unwrap()
                .chosen(SlotInput::Sidechain),
            None
        );
        // c is fed by b, so c as a source for b would loop.
        assert!(r.app.connect_route(b, RouteTarget::Track(c), 1.0));
        gate.set_live(crate::effects::SlotInput::Sidechain, Some(c));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        assert_eq!(
            r.slots(track(b))
                .pop()
                .unwrap()
                .chosen(SlotInput::Sidechain),
            None
        );
        assert!(!r.app.routes_between(c, RouteTarget::Track(b)));
    }

    #[test]
    fn the_midi_source_follows_the_same_rule() {
        let (mut r, [a, b, c]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_live(crate::effects::SlotInput::Midi, Some(c));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert_eq!(copy.chosen(SlotInput::Midi), Some(c));
        assert!(r.app.routes_between(c, RouteTarget::Track(b)));
        // A Bus is not an offered MIDI source.
        let bus = r.app.add_track(InstrumentKind::Bus);
        let bus_id = r.app.tracks[bus].id;
        gate.set_live(crate::effects::SlotInput::Midi, Some(bus_id));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        assert_eq!(
            r.slots(track(b)).pop().unwrap().chosen(SlotInput::Midi),
            None
        );
        // The target itself is its own track ("This track"): no rope.
        gate.set_live(crate::effects::SlotInput::Midi, Some(b));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        assert_eq!(
            r.slots(track(b)).pop().unwrap().chosen(SlotInput::Midi),
            Some(b)
        );
        assert!(!r.app.routes_between(b, RouteTarget::Track(b)));
    }

    #[test]
    fn this_track_means_the_new_tracks_own_notes_after_a_copy_or_a_move() {
        let (mut r, [a, b, _]) = rig();
        let gate = r.slots(track(a))[1].clone();
        gate.set_live(crate::effects::SlotInput::Midi, Some(a));
        assert!(r.app.copy_effect_to(track(a), gate.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert_eq!(
            copy.chosen(SlotInput::Midi),
            Some(b),
            "the new track's own notes"
        );
        assert!(!r.app.routes_between(a, RouteTarget::Track(b)), "no rope");
        assert_eq!(
            gate.chosen(SlotInput::Midi),
            Some(a),
            "the original keeps its own"
        );
        // A track that plays no notes, and Master, cannot keep it.
        let bus = r.app.add_track(InstrumentKind::Bus);
        let bus_id = r.app.tracks[bus].id;
        assert!(r.app.copy_effect_to(track(a), gate.id, track(bus_id)));
        assert_eq!(
            r.slots(track(bus_id))
                .pop()
                .unwrap()
                .chosen(SlotInput::Midi),
            None
        );
        assert!(r
            .app
            .copy_effect_to(track(a), gate.id, EffectChainId::Master));
        let master = r.app.effect_chain(EffectChainId::Master).unwrap();
        assert_eq!(
            master.snapshot().pop().unwrap().chosen(SlotInput::Midi),
            None
        );
        assert!(r.app.move_effect_to(track(a), gate.id, track(b)));
        assert_eq!(
            r.slots(track(b)).pop().unwrap().chosen(SlotInput::Midi),
            Some(b)
        );
    }

    /// An Automation track's id, aimed at `ids`; linked under `parent` when given.
    fn lane(r: &mut Rig, parent: Option<u64>, ids: Vec<ParameterId>) -> u64 {
        let idx = r.app.add_automation_track();
        let id = r.app.tracks[idx].id;
        r.app.tracks[idx].parent_id = parent;
        r.app.tracks[idx].linked_to = parent;
        r.app.aim_lane(idx, ids);
        let order = crate::track_hierarchy::preorder(&r.app.tracks);
        r.app.reorder_tracks(&order);
        id
    }

    fn on(track_id: u64, slot: &effects::EffectSlot, parameter: usize) -> ParameterId {
        ParameterId::PluginParam(ParameterOwner::TrackEffect(track_id, slot.id), parameter)
    }

    fn lane_index(r: &Rig, id: u64) -> usize {
        r.app.tracks.iter().position(|t| t.id == id).unwrap()
    }

    fn assert_sound(r: &Rig) {
        assert_eq!(
            crate::track_hierarchy::check_invariants(&r.app.tracks),
            Ok(())
        );
    }

    #[test]
    fn a_free_lanes_targets_follow_a_moved_effect_and_still_automate_it() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let lane_id = lane(&mut r, None, vec![on(a, &delay, 1)]);
        let at = lane_index(&r, b);
        r.app.tracks[at].name = "Second".to_string();
        let before = r.app.tracks[lane_index(&r, lane_id)].automation_targets[0]
            .saved
            .name
            .clone();
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert!(
            lane.live_targets().eq([on(b, &moved, 1)]),
            "same parameter, new slot"
        );
        assert_ne!(
            lane.automation_targets[0].saved.name, before,
            "the new track's name"
        );
        assert!(r.app.routing_view().target_whys().is_empty());
        assert_sound(&r);
    }

    #[test]
    fn a_linked_lane_that_targets_only_the_moved_effect_moves_under_the_new_track_with_its_clips() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let lane_id = lane(&mut r, Some(a), vec![on(a, &delay, 0), on(a, &delay, 1)]);
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert_eq!((lane.parent_id, lane.linked_to), (Some(b), Some(b)));
        assert!(lane.live_targets().eq([on(b, &moved, 0), on(b, &moved, 1)]));
        assert_sound(&r);
    }

    #[test]
    fn a_linked_lane_with_another_target_stays_and_its_moved_targets_read_removed() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let gate = r.slots(track(a))[1].clone();
        let lane_id = lane(&mut r, Some(a), vec![on(a, &delay, 0), on(a, &gate, 0)]);
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert_eq!(lane.linked_to, Some(a));
        assert_eq!(lane.automation_targets.len(), 2);
        assert!(lane.live_targets().eq([on(a, &gate, 0)]));
        let whys = r.app.routing_view().target_whys();
        assert_eq!(whys.len(), 1);
        assert_eq!(whys[0].2, "removed");
        assert_sound(&r);
    }

    #[test]
    fn a_linked_lane_does_not_follow_to_master_or_onto_a_group() {
        let (mut r, [a, _, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let gate = r.slots(track(a))[1].clone();
        let group = r.app.add_track(InstrumentKind::Bus);
        r.app.tracks[group].kind = TrackKind::Group;
        let group_id = r.app.tracks[group].id;
        let lane_id = lane(&mut r, Some(a), vec![on(a, &delay, 0)]);
        let other_id = lane(&mut r, Some(a), vec![on(a, &gate, 0)]);
        assert!(r
            .app
            .move_effect_to(track(a), delay.id, EffectChainId::Master));
        assert!(r.app.move_effect_to(track(a), gate.id, track(group_id)));
        for id in [lane_id, other_id] {
            let lane = &r.app.tracks[lane_index(&r, id)];
            assert_eq!(lane.linked_to, Some(a));
            assert!(lane.live_targets().next().is_none(), "reads removed");
        }
        assert_sound(&r);
    }

    #[test]
    fn a_free_lane_follows_to_master() {
        let (mut r, [a, _, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let lane_id = lane(&mut r, None, vec![on(a, &delay, 1)]);
        assert!(r
            .app
            .move_effect_to(track(a), delay.id, EffectChainId::Master));
        let moved = r.slots(EffectChainId::Master).pop().unwrap();
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert!(lane.live_targets().eq([ParameterId::PluginParam(
            ParameterOwner::MasterEffect(moved.id),
            1
        )]));
        assert_sound(&r);
    }

    #[test]
    fn two_lanes_are_decided_each_on_its_own() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let gate = r.slots(track(a))[1].clone();
        let free_id = lane(&mut r, None, vec![on(a, &delay, 0)]);
        let linked_id = lane(&mut r, Some(a), vec![on(a, &delay, 1), on(a, &gate, 0)]);
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        assert!(r.app.tracks[lane_index(&r, free_id)]
            .live_targets()
            .eq([on(b, &moved, 0)]));
        let linked = &r.app.tracks[lane_index(&r, linked_id)];
        assert_eq!(linked.linked_to, Some(a));
        assert!(linked.live_targets().eq([on(a, &gate, 0)]));
        assert_sound(&r);
    }

    #[test]
    fn controller_links_follow_a_moved_effect() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let gate = r.slots(track(a))[1].clone();
        r.app.links = vec![
            r.app.link_on("Pad:Pad MIDI 1", on(a, &delay, 0), 1),
            r.app.link_on("Pad:Pad MIDI 1", on(a, &gate, 0), 2),
        ];
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        let moved = r.slots(track(b)).pop().unwrap();
        assert_eq!(r.app.links.len(), 2);
        assert!(r.app.links[0].active);
        assert_eq!(r.app.links[0].target, on(b, &moved, 0));
        assert_eq!(r.app.links[1].target, on(a, &gate, 0));
        assert_eq!(r.app.status.text(), None, "no popup, no warning");
    }

    #[test]
    fn a_copy_gets_no_automation() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let lane_id = lane(&mut r, None, vec![on(a, &delay, 0)]);
        let i = lane_index(&r, lane_id);
        r.app.links = vec![r.app.link_on("Pad:Pad MIDI 1", on(a, &delay, 0), 1)];
        assert!(r.app.copy_effect_to(track(a), delay.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert!(r.app.tracks[i].live_targets().eq([on(a, &delay, 0)]));
        assert_eq!(r.app.tracks[i].automation_targets.len(), 1);
        assert_eq!(r.app.links.len(), 1);
        assert_eq!(r.app.links[0].target, on(a, &delay, 0));
        assert_ne!(r.app.links[0].target, on(b, &copy, 0));
    }

    #[test]
    fn undo_of_the_move_restores_targets_links_and_the_lanes_place_in_one_step() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let lane_id = lane(&mut r, Some(a), vec![on(a, &delay, 0)]);
        r.app.links = vec![r.app.link_on("Pad:Pad MIDI 1", on(a, &delay, 1), 1)];
        r.app.undo.undo_stack.clear();
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        assert_eq!(r.app.undo.undo_stack.len(), 1);
        let moved = r.slots(track(b)).pop().unwrap();
        r.app.undo();
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert_eq!((lane.parent_id, lane.linked_to), (Some(a), Some(a)));
        assert!(lane.live_targets().eq([on(a, &delay, 0)]));
        assert_eq!(r.app.links[0].target, on(a, &delay, 1));
        assert_sound(&r);
        r.app.redo();
        let lane = &r.app.tracks[lane_index(&r, lane_id)];
        assert_eq!(lane.linked_to, Some(b));
        assert_eq!(
            r.app.links[0].saved.target.owner(),
            ParameterOwner::TrackEffect(b, r.slots(track(b)).pop().unwrap().id)
        );
        let _ = moved;
        assert_sound(&r);
    }

    #[test]
    fn moving_an_effect_with_a_live_link_leaves_an_earlier_error_showing() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        let target = ParameterId::PluginParam(ParameterOwner::TrackEffect(a, delay.id), 0);
        r.app.links = vec![r.app.link_on("Pad:Pad MIDI 1", target, 1)];
        r.app.status.error("Save failed");
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        assert_eq!(r.app.status.text(), Some("Save failed"));
        assert_eq!(r.app.links.len(), 1, "the link follows the effect");
    }

    #[test]
    fn frozen_tracks_refuse_both_ways() {
        let (mut r, [a, b, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        r.app.tracks[1].frozen = Some(frozen(audio::TapPoint::Wet));
        let name = r.app.tracks[1].name.clone();
        assert!(!r.app.copy_effect_to(track(a), delay.id, track(b)));
        assert_eq!(
            r.app.status.text().map(str::to_string),
            Some(unfreeze_to_edit_message(&name))
        );
        r.app.tracks[1].frozen = None;
        assert!(r.app.copy_effect_to(track(a), delay.id, track(b)));
        r.app.tracks[0].frozen = Some(frozen(audio::TapPoint::Wet));
        let moved = r.slots(track(b))[0].id;
        assert!(!r.app.move_effect_to(track(b), moved, track(a)));
        let name = r.app.tracks[0].name.clone();
        assert!(!r.app.move_effect_to(track(a), delay.id, track(b)));
        assert_eq!(
            r.app.status.text().map(str::to_string),
            Some(unfreeze_to_edit_message(&name))
        );
        assert_eq!(r.slots(track(a)).len(), 2);
        // A dry freeze leaves the effects editable.
        r.app.tracks[0].frozen = Some(frozen(audio::TapPoint::Dry));
        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
    }

    #[test]
    fn master_takes_a_copy_and_an_automation_track_refuses() {
        let (mut r, [a, _, _]) = rig();
        let delay = r.slots(track(a))[0].clone();
        assert!(r
            .app
            .copy_effect_to(track(a), delay.id, EffectChainId::Master));
        assert_eq!(r.slots(EffectChainId::Master).len(), 1);
        assert!(r
            .app
            .move_effect_to(track(a), delay.id, EffectChainId::Master));
        assert_eq!(r.slots(EffectChainId::Master).len(), 2);
        let gate = r.slots(track(a))[0].clone();
        let auto = r.app.add_track(InstrumentKind::Bus);
        r.app.tracks[auto].kind = TrackKind::Automation;
        let auto_id = r.app.tracks[auto].id;
        assert!(!r.app.copy_effect_to(track(a), gate.id, track(auto_id)));
        assert!(!r.app.move_effect_to(track(a), gate.id, track(auto_id)));
        assert_eq!(r.slots(track(a)).len(), 1);
        assert!(
            !r.app.copy_effect_to(track(a), gate.id, track(a)),
            "same chain"
        );
    }

    #[test]
    fn a_missing_placeholder_copies_as_a_placeholder() {
        let (mut r, [a, b, _]) = rig();
        let gate = r.slots(track(a))[1].clone();
        let saved = r.app.capture_effect(&gate);
        let missing = Arc::new(MissingPlugin::failed(
            &gate.source,
            &gate.display_name,
            saved,
            "gone".to_string(),
        ));
        let placeholder = SlimphonicApp::missing_effect_slot(missing);
        placeholder.set_bypassed(true);
        r.app.tracks[0]
            .track
            .effects
            .edit(|slots| slots.push(placeholder.clone()));
        assert!(r.app.copy_effect_to(track(a), placeholder.id, track(b)));
        let copy = r.slots(track(b)).pop().unwrap();
        assert!(copy.missing.is_some());
        assert_ne!(copy.id, placeholder.id);
        assert!(copy.is_bypassed());
        assert_eq!(copy.display_name, placeholder.display_name);
    }
}
