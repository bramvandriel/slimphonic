//! Per-frame host services for hosted plugins beyond their parameters
//! (`app_tracks::poll_plugin_params`): the `clap.log` drain, and telling
//! each plugin which track it is on.

use crate::plugin_gui::{PluginTrackInfo, TrackRole};
use crate::{plugin_log, SlimphonicApp, TrackKind};

/// The name every plugin on Master's chain is told.
const MASTER_TRACK_NAME: &str = "Master";

impl SlimphonicApp {
    /// Tells every hosted plugin (instrument and effect slots, Master's
    /// chain too) the name, color and kind of its track. Each plugin's
    /// main-thread half notifies it only on a change, so a rename, a
    /// recolor, a newly loaded plugin or a moved effect reaches the plugin
    /// within a frame; an unchanged frame costs one comparison per plugin.
    pub(crate) fn sync_plugin_track_info(&self) {
        for track in &self.tracks {
            let info = PluginTrackInfo {
                name: &track.name,
                color: track.color(),
                role: if track.kind == TrackKind::Bus {
                    TrackRole::Bus
                } else {
                    TrackRole::Track
                },
            };
            track
                .track
                .with_native_gui_mut(|gui| gui.set_track_info(&info));
            for slot in track.track.effects.snapshot() {
                slot.with_native_gui_mut(|gui| gui.set_track_info(&info));
            }
        }
        if let Some(audio) = &self.audio {
            let info = PluginTrackInfo {
                name: MASTER_TRACK_NAME,
                color: None,
                role: TrackRole::Master,
            };
            for slot in audio.master_effects.snapshot() {
                slot.with_native_gui_mut(|gui| gui.set_track_info(&info));
            }
        }
    }

    /// Empties the process-wide `clap.log` queue: everything to stderr
    /// (consecutive repeats collapsed), WARNING and worse to the status
    /// bar through `LogReporter`'s dedupe and rate limit. Once per frame.
    pub(crate) fn drain_plugin_log(&mut self) {
        let dropped = plugin_log::GLOBAL_LOG.take_dropped();
        if dropped > 0 {
            eprintln!("[plugin log] {dropped} message(s) dropped: the queue was full");
        }
        let now = std::time::Instant::now();
        while let Some(message) = plugin_log::GLOBAL_LOG.pop() {
            if let Some(line) = self.plugin_log.stderr_line(&message) {
                eprintln!("{line}");
            }
            if let Some(status) = self.plugin_log.status_for(&message, now) {
                self.status_message = Some(status);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{clap_host, effects, AnyPluginInfo, InstrumentKind};
    use std::sync::Arc;

    /// The instrument and an effect on the same track are told its name
    /// and color after the per-frame sync, and again after a rename or a
    /// recolor.
    #[test]
    fn every_plugin_on_a_track_learns_its_name_and_color() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let handle = app.tracks[idx].track.clone();
        let gate = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Gate");
        if let Some(gate) = gate {
            app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::Clap(Arc::new(gate)), None);
        }
        let slot: Option<Arc<effects::EffectSlot>> = handle.effects.snapshot().first().cloned();
        let seen = |app: &SlimphonicApp| {
            let instrument = app.tracks[idx]
                .track
                .with_clap_main_thread(|main| main.track_info_for_test())
                .flatten()
                .expect("the synth was told");
            if let Some(slot) = &slot {
                let effect = slot
                    .with_clap_main_thread(|main| main.track_info_for_test())
                    .flatten()
                    .expect("the effect was told");
                assert_eq!(effect, instrument, "same track, same info");
            }
            instrument
        };

        app.sync_plugin_track_info();
        let first = seen(&app);
        assert_eq!(first.name, app.tracks[idx].name);
        assert_eq!(first.color, app.tracks[idx].color());
        assert!(
            first.color.is_some(),
            "a loaded instrument track has a color"
        );
        assert_eq!(first.role, TrackRole::Track);

        app.tracks[idx].name = "Renamed".to_string();
        app.set_track_color(idx, Some(egui::Color32::from_rgb(1, 2, 3)));
        app.sync_plugin_track_info();
        let second = seen(&app);
        assert_eq!(second.name, "Renamed");
        assert_eq!(second.color, Some(egui::Color32::from_rgb(1, 2, 3)));
    }
}
