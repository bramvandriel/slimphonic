//! Export (`plans/20261017.Export.md`): the session side of an offline
//! render. The engine half is `audio::render`; the dialog is
//! `ui/export_ui.rs`, which holds the state these methods advance.

use crate::audio::{RenderError, RenderJob};
use crate::export_pipeline::{ExportInputs, ExportJob};
use crate::ui::export_ui::{ConvertRun, DoneReport, ExportContext, ExportDialog, RenderRun, Stage};
use crate::SlimphonicApp;

/// What `prepare_render` found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RenderPrep {
    /// The first hosted plugin that can only run in real time (CLAP
    /// `clap.render`): the render must pace itself at 1x for it
    /// (`audio::RenderJob::paced_by`).
    pub paced_by: Option<String>,
    /// Plugins that were still restarting when the wait ran out (the
    /// render goes ahead anyway), for the Export footer.
    pub note: Option<String>,
}

/// The longest the switch waits, in all, for the plugins' restarts a mode
/// change asked for.
const RESTART_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

impl SlimphonicApp {
    /// Export, before `AudioEngine::begin_render` and with the transport
    /// stopped: puts every hosted plugin (instrument slots and every
    /// effect chain, Master's included) in its offline render mode (CLAP
    /// `clap.render`, VST3 `kOffline` through a restart cycle), so the
    /// cycle's dry blocks never reach the file. The master clip's 8x is the
    /// engine's own (`begin_render`). Call `restore_after_render` once
    /// `poll_render` reported the end, however it ended.
    pub(crate) fn prepare_render(&mut self) -> RenderPrep {
        self.switch_plugins_render_mode(true)
    }

    /// Export, after `AudioEngine::poll_render`: every plugin back to
    /// real-time mode. A plugin that never went offline is left alone.
    /// Returns the note `RenderPrep::note` carries.
    pub(crate) fn restore_after_render(&mut self) -> Option<String> {
        self.switch_plugins_render_mode(false).note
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
        prep.note = self.finish_pending_restarts();
        prep
    }

    /// A plugin that changes its latency for the render asks the host to
    /// restart it (CLAP `request_restart`); the per-frame pass would run
    /// that later, perhaps after the render began. Runs the pending ones
    /// here instead, through the same path, for at most `RESTART_WAIT`.
    /// The names of those still pending, as a note.
    fn finish_pending_restarts(&mut self) -> Option<String> {
        let started = std::time::Instant::now();
        loop {
            self.service_plugin_callbacks();
            let pending = self.plugins_awaiting_restart();
            if pending.is_empty() {
                return None;
            }
            if started.elapsed() >= RESTART_WAIT {
                return Some(format!(
                    "{} did not finish restarting for the render.",
                    pending.join(", ")
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn plugins_awaiting_restart(&self) -> Vec<String> {
        use crate::plugin_readouts::ATTENTION_RESTART;
        let mut names = Vec::new();
        let slot_pending = |names: &mut Vec<String>, slot: &crate::effects::EffectSlot| {
            if slot.readouts.attention_pending() & ATTENTION_RESTART != 0 {
                names.push(slot.display_name.clone());
            }
        };
        for track in &self.tracks {
            if track.track.instrument_readouts().attention_pending() & ATTENTION_RESTART != 0 {
                names.push(
                    track
                        .slot
                        .handle()
                        .map_or_else(|| track.name.clone(), |handle| handle.display_name.clone()),
                );
            }
            for slot in track.track.effects.snapshot() {
                slot_pending(&mut names, &slot);
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                slot_pending(&mut names, &slot);
            }
        }
        names
    }

    /// Export clicked and confirmed: stops the transport, hides the plugin
    /// editors, switches the plugins offline (High-quality render) and starts
    /// the render. A render that cannot start leaves the dialog at setup with
    /// the reason.
    pub(crate) fn begin_export_from(&mut self, dlg: &mut ExportDialog, info: &ExportContext) {
        let request = dlg.choices.request(info);
        let (start_beats, end_beats) = dlg.choices.range_beats(info);
        // Remembered whether or not the render goes through.
        if let Err(e) = crate::settings::save_export_settings(&dlg.choices.to_settings()) {
            eprintln!("[export] settings not saved: {e}");
        }
        if let Err(e) = std::fs::create_dir_all(&request.out_dir) {
            dlg.notice = Some(format!(
                "Could not create {}: {e}",
                request.out_dir.display()
            ));
            return;
        }
        self.stop_all();
        self.close_editor();
        let offline_plugins = dlg.choices.high_quality;
        let mut restart_note = self.finish_pending_clip_renders();
        let paced_by = if offline_plugins {
            let prep = self.prepare_render();
            restart_note = restart_note.or(prep.note);
            prep.paced_by
        } else {
            None
        };
        let job = RenderJob {
            start_beats,
            end_beats,
            tail: dlg.choices.tail,
            temp_dir: crate::audio::render_temp_dir(&request.out_dir),
            master: request.master,
            stems: dlg.choices.stem_tracks(),
            stems_through_master: dlg.choices.stems_through_master,
            paced_by,
        };
        let started = match self.audio.as_mut() {
            Some(audio) => audio.begin_render(job),
            None => Err("There is no audio engine to render with.".to_string()),
        };
        match started {
            Ok(progress) => {
                dlg.notice = restart_note;
                dlg.stage = Stage::Rendering(RenderRun {
                    progress,
                    request,
                    offline_plugins,
                    cancelling: false,
                });
            }
            Err(e) => {
                if offline_plugins {
                    self.restore_after_render();
                }
                dlg.notice = Some(e);
                dlg.stage = Stage::Setup;
            }
        }
    }

    /// The Cancel button while a render or the output stage runs.
    pub(crate) fn cancel_export_run(&mut self, dlg: &mut ExportDialog) {
        match &mut dlg.stage {
            Stage::Rendering(run) => {
                run.progress.cancel();
                run.cancelling = true;
            }
            Stage::Converting(run) => {
                run.job.cancel();
                run.cancelling = true;
            }
            _ => {}
        }
    }

    /// Once a frame: moves a running export on, from the render to the
    /// output stage to the report.
    pub(crate) fn poll_export(&mut self) {
        let Some(mut dlg) = self.export_dialog.take() else {
            return;
        };
        dlg.stage = match std::mem::replace(&mut dlg.stage, Stage::Setup) {
            Stage::Rendering(run) => self.poll_render_stage(&mut dlg, run),
            Stage::Converting(run) => Self::poll_convert_stage(&mut dlg, run),
            other => other,
        };
        self.export_dialog = Some(dlg);
    }

    fn poll_render_stage(&mut self, dlg: &mut ExportDialog, run: RenderRun) -> Stage {
        let folder = run.request.out_dir.clone();
        let Some(end) = self.audio.as_mut().and_then(|audio| audio.poll_render()) else {
            return Stage::Rendering(run);
        };
        if run.offline_plugins {
            if let Some(note) = self.restore_after_render() {
                self.status_message = Some(note);
            }
        }
        if let Some(e) = &end.stream_error {
            self.status_message = Some(format!("The audio device could not be reopened: {e}"));
        }
        let lost_blocks = end.lost_blocks();
        match end.result {
            Ok(rendered) => {
                eprintln!(
                    "[export] rendered {} frames ({} of tail), {} frames of latency trimmed, in {:.1} s",
                    rendered.frames,
                    rendered.tail_frames(),
                    rendered.latency_frames,
                    rendered.elapsed.as_secs_f64()
                );
                let job = ExportJob::start(run.request.clone(), ExportInputs::from(&rendered));
                Stage::Converting(ConvertRun {
                    job,
                    rendered,
                    lost_blocks,
                    request: run.request,
                    cancelling: false,
                })
            }
            Err(RenderError::Cancelled) => {
                dlg.notice = Some("Export cancelled.".to_string());
                Stage::Setup
            }
            Err(RenderError::Failed(why)) => Stage::Done(DoneReport {
                result: None,
                error: Some(format!("The render failed: {why}")),
                lost_blocks,
                folder,
            }),
        }
    }

    fn poll_convert_stage(dlg: &mut ExportDialog, mut run: ConvertRun) -> Stage {
        let Some(result) = run.job.poll() else {
            return Stage::Converting(run);
        };
        run.rendered.remove_files();
        if result.cancelled {
            dlg.notice = Some("Export cancelled.".to_string());
            return Stage::Setup;
        }
        Stage::Done(DoneReport {
            result: Some(result),
            error: None,
            lost_blocks: run.lost_blocks,
            folder: run.request.out_dir,
        })
    }

    /// Why Export can't start now, if it can't: a take records (or the
    /// Record button would start one), which a render would cut off.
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
            release_velocity: 64,
            expressions: Default::default(),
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
                master: true,
                stems: Vec::new(),
                stems_through_master: false,
                paced_by: prep.paced_by,
            })
            .expect("the render starts");
        let end = audio.wait_render().expect("a render ran");
        let rendered = end.result.expect("rendered");
        let bytes = std::fs::read(rendered.master.as_ref().unwrap()).unwrap();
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
