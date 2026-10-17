//! Export (`plans/20261017.Export.md`): the session side of an offline
//! render. The engine half is `audio::render`; the dialog comes later.

use crate::SlimphonicApp;

/// What `prepare_render` found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RenderPrep {
    /// The first hosted plugin that can only run in real time (CLAP
    /// `clap.render`): the render must pace itself at 1x for it
    /// (`audio::RenderJob::paced_by`).
    pub paced_by: Option<String>,
}

impl SlimphonicApp {
    /// Export, before `AudioEngine::begin_render` and with the transport
    /// stopped: puts every hosted plugin (instrument slots and every
    /// effect chain, Master's included) in its offline render mode (CLAP
    /// `clap.render`, VST3 `kOffline` through a restart cycle), so the
    /// cycle's dry blocks never reach the file. The master clip's 8x is the
    /// engine's own (`begin_render`). Call `restore_after_render` once
    /// `poll_render` reported the end, however it ended.
    // The Export dialog (plan unit E5) is the first caller.
    #[allow(dead_code)]
    pub(crate) fn prepare_render(&mut self) -> RenderPrep {
        self.switch_plugins_render_mode(true)
    }

    /// Export, after `AudioEngine::poll_render`: every plugin back to
    /// real-time mode. A plugin that never went offline is left alone.
    #[allow(dead_code)]
    pub(crate) fn restore_after_render(&mut self) {
        self.switch_plugins_render_mode(false);
    }

    fn switch_plugins_render_mode(&mut self, offline: bool) -> RenderPrep {
        let heartbeat = self
            .audio
            .as_ref()
            .filter(|audio| audio.has_stream())
            .map(|audio| audio.heartbeat_counter());
        let mut prep = RenderPrep::default();
        let mut note = |name: &str, hard_realtime: bool| {
            if hard_realtime && prep.paced_by.is_none() {
                prep.paced_by = Some(name.to_string());
            }
        };
        for track in &self.tracks {
            let hard = track.track.set_render_offline(offline, heartbeat);
            let name = track
                .slot
                .handle()
                .map_or_else(|| track.name.clone(), |handle| handle.display_name.clone());
            note(&name, hard);
            for slot in track.track.effects.snapshot() {
                note(
                    &slot.display_name,
                    slot.set_render_offline(offline, heartbeat),
                );
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                note(
                    &slot.display_name,
                    slot.set_render_offline(offline, heartbeat),
                );
            }
        }
        prep
    }

    /// Why Export can't start now, if it can't: a take records (or the
    /// Record button would start one), which a render would cut off.
    // The File menu's Export item (plan unit E5) is the first caller.
    #[allow(dead_code)]
    pub(crate) fn export_blocked_reason(&self) -> Option<&'static str> {
        if self.recording || self.take_running() {
            return Some("Stop recording before exporting.");
        }
        if self.audio.as_ref().is_some_and(|a| a.is_rendering()) {
            return Some("An export is already running.");
        }
        None
    }
}

/// Shared by the `#[ignore]`d live tests that render a third-party
/// instrument offline (`live_host_ext_tests`, `vst3_host::restart_tests`).
#[cfg(test)]
pub(crate) mod live_support {
    use crate::audio_backend::fake::FakeBackend;
    use crate::SlimphonicApp;

    /// A held C4 for one beat through `instrument` on a track, rendered with
    /// the plugin in offline mode (`prepare_render`) and then back
    /// (`restore_after_render`). Returns the rendered samples.
    pub(crate) fn render_note_offline(
        instrument: Box<dyn crate::instrument::Instrument>,
    ) -> Vec<f32> {
        let (backend, _driver) = FakeBackend::new((48_000, 48_000), 0);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let track = app.tracks[idx].track.clone();
        track.set_instrument(Some(instrument));
        track.set_output_gain(80.0);
        track.set_routes_to_master(true);
        app.audio.as_ref().unwrap().commit_routes();
        track.set_midi_notes(vec![crate::audio::PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
        }]);
        let prep = app.prepare_render();
        let dir =
            std::env::temp_dir().join(format!("slimphonic-live-render-{}", std::process::id()));
        let audio = app.audio.as_mut().unwrap();
        audio
            .begin_render(crate::audio::RenderJob {
                start_beats: 0.0,
                end_beats: 1.0,
                tail: crate::audio::TailMode::Cut,
                temp_dir: dir,
                paced_by: prep.paced_by,
            })
            .expect("the render starts");
        let end = audio.wait_render().expect("a render ran");
        let rendered = end.result.expect("rendered");
        let bytes = std::fs::read(&rendered.master).unwrap();
        rendered.remove_files();
        app.restore_after_render();
        bytes[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::audio_backend::fake::FakeBackend;
    use crate::SlimphonicApp;

    #[test]
    fn recording_blocks_export() {
        let (backend, _driver) = FakeBackend::new((48_000, 48_000), 0);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        assert_eq!(app.export_blocked_reason(), None);
        app.recording = true;
        assert!(app.export_blocked_reason().is_some());
        app.recording = false;
        assert_eq!(app.export_blocked_reason(), None);
    }
}
