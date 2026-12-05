//! Slim Meter Bridge's session side: "Add reference track" adding the Bridge to Master with it,
//! the per-frame pass that points a following Bridge at the A/B reference, and the drain of
//! every Bridge's pair tap into its readings. The followed track is runtime only: it reaches
//! the engine as an ordinary sidechain pick (`EffectSlot::sidechain_pick`), is no undo step and
//! never marks the song changed.

use std::sync::Arc;

use crate::effects::{BundledEffectKind, MAX_CHAIN_LEN};
use crate::{plugin_library, plugin_source::PluginSource, InstrumentKind, SlimphonicApp};

const BRIDGE_NAME: &str = "Slim Meter Bridge";

impl SlimphonicApp {
    /// The menu entry and the drop on the drop line: a Reference track, and a Slim Meter
    /// Bridge at the end of Master's chain unless Master has one, all one undo step. A full
    /// chain gets the track alone and the reason on the Status bar.
    pub(crate) fn add_reference_track(&mut self) -> usize {
        self.as_one_undo_step(|app| {
            let idx = app.add_track(InstrumentKind::Reference);
            app.add_meter_bridge_to_master();
            idx
        })
    }

    fn add_meter_bridge_to_master(&mut self) {
        let Some(master) = self.audio.as_ref().map(|a| a.master_effects.clone()) else {
            return;
        };
        let slots = master.snapshot();
        if slots
            .iter()
            .any(|s| s.source.bundled_kind() == Some(BundledEffectKind::MeterBridge))
        {
            return;
        }
        if slots.len() >= MAX_CHAIN_LEN {
            self.status.warn(format!(
                "Master's effect chain is full; the reference was added without {BRIDGE_NAME}."
            ));
            return;
        }
        let path = plugin_library::bundled_plugin("slimphonic_meter_bridge").path();
        let source = PluginSource::clap(&path, crate::BUNDLED_METER_BRIDGE_ID);
        self.load_effect(&master, &source, BRIDGE_NAME, None, None);
    }

    /// Once per frame, after `settle_ab`: every following Bridge compares with the reference
    /// last selected or listened to (none: the song alone), and every Bridge's tap is drained,
    /// window open or not.
    pub(crate) fn settle_meter_bridges(&mut self) {
        let last = self.tracks_view.ab.last();
        let rate = self.audio.as_ref().map_or(0, |a| a.sample_rate);
        let playing = self.audio.as_ref().is_some_and(|a| a.is_playing());
        let settle = |slots: &[Arc<crate::effects::EffectSlot>]| {
            for slot in slots {
                let Some(bridge) = &slot.bridge else {
                    continue;
                };
                if bridge.follows() {
                    bridge.set_followed(last);
                }
                if let Some(tap) = &slot.spectrum_tap {
                    bridge.drain(tap, rate, playing);
                }
            }
        };
        for t in &self.tracks {
            t.track.effects.with_slots(settle);
            t.track.midi_effects.with_slots(settle);
        }
        if let Some(audio) = &self.audio {
            audio.master_effects.with_slots(settle);
        }
    }
}
