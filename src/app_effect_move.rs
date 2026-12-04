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

    /// Why an effect of `dragged`'s kind does not go on chain `onto`, which is the other
    /// kind: a track's MIDI block holds MIDI effects, its audio block audio effects; Master
    /// and a track that plays no notes have no MIDI block.
    fn misplaced_effect_message(
        &self,
        dragged: effects::EffectRole,
        onto: EffectChainId,
    ) -> String {
        if dragged == effects::EffectRole::Audio {
            return "An audio effect belongs in the audio block".to_string();
        }
        match onto
            .track_id()
            .and_then(|id| self.tracks.iter().find(|t| t.id == id))
        {
            Some(t) if crate::track_hierarchy::takes_midi_effects(&self.tracks, t.id) => {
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
        let midi_block = onto
            .track_id()
            .is_some_and(|id| crate::track_hierarchy::takes_midi_effects(&self.tracks, id));
        let refused =
            dragged != onto.role() || (onto.role() == effects::EffectRole::Midi && !midi_block);
        if refused {
            let why = self.misplaced_effect_message(dragged, onto);
            self.status.warn(why);
        }
        refused
    }

    /// Why chain `id` cannot be edited by a drop, said in the status bar.
    pub(crate) fn refuse_effect_edit(&mut self, id: EffectChainId) -> bool {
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
        if target_chain.snapshot().len() >= effects::MAX_CHAIN_LEN {
            self.status.warn(format!(
                "Effect chain is full (max {}).",
                effects::MAX_CHAIN_LEN
            ));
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
            params: saved.params,
            state: saved.state,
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
            // The copy has a new slot id, so lane targets do not follow it: they stay on the
            // original's slot and read "removed"; its controller links go. The move is the
            // user's own doing, no notice.
            let owner = from.slot_owner(slot_id);
            self.drop_links_aimed_at(|o| o == owner);
        }
        self.stage_routes();
        true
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

    #[test]
    fn a_move_cuts_links_aimed_at_the_effect_keeps_its_targets_as_removed_and_a_copy_never_gets_them(
    ) {
        let (mut r, [a, b, _]) = rig();
        let auto = r.app.add_track(InstrumentKind::Bus);
        r.app.tracks[auto].kind = TrackKind::Automation;
        let delay = r.slots(track(a))[0].clone();
        let gate = r.slots(track(a))[1].clone();
        let aimed = |slot: &effects::EffectSlot| {
            ParameterId::PluginParam(ParameterOwner::TrackEffect(a, slot.id), 0)
        };
        r.app.aim_lane(auto, vec![aimed(&delay), aimed(&gate)]);
        r.app.links = vec![
            r.app.link_on("Pad:Pad MIDI 1", aimed(&delay), 1),
            r.app.link_on("Pad:Pad MIDI 1", aimed(&gate), 1),
        ];

        assert!(r.app.copy_effect_to(track(a), delay.id, track(b)));
        assert_eq!(r.app.tracks[auto].automation_targets.len(), 2);
        assert_eq!(r.app.links.len(), 2);
        let copy = r.slots(track(b)).pop().unwrap();
        assert!(r.app.links.iter().all(|l| {
            let ParameterId::PluginParam(o, _) = l.target;
            o != ParameterOwner::TrackEffect(b, copy.id)
        }));

        assert!(r.app.move_effect_to(track(a), delay.id, track(b)));
        assert!(r.app.tracks[auto].live_targets().eq([aimed(&gate)]));
        assert_eq!(
            r.app.tracks[auto].automation_targets.len(),
            2,
            "the moved effect's target stays on its old slot"
        );
        let whys = r.app.routing_view().target_whys();
        assert_eq!(whys.len(), 1);
        assert_eq!(whys[0].2, "removed");
        assert_eq!(r.app.links.len(), 1);
        assert_eq!(r.app.links[0].target, aimed(&gate));
        assert_eq!(r.app.status.text(), None, "no popup, no warning");
        r.app.undo();
        assert_eq!(r.app.tracks[auto].automation_targets.len(), 2);
        assert_eq!(r.app.links.len(), 2);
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
        assert!(r.app.links.is_empty());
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
