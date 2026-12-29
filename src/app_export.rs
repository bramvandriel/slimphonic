//! Export (`plans/20261017.Export.md`): the session side of an offline
//! render. The engine half is `audio::render`; the dialog is
//! `ui/export_ui.rs`, which holds the state these methods advance.

use crate::audio::{RenderEnd, RenderError, RenderJob};
use crate::export_pipeline::ExportRequest;
use crate::export_pipeline::{ExportInputs, ExportJob};
use crate::ui::export_ui::{
    ConvertRun, DoneReport, ExportChoices, ExportContext, ExportDialog, LoadRun, PassRun,
    RenderRun, ReportSpot, Stage,
};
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

    /// A render ended: the plugins go back to real time (when they went offline) BEFORE the
    /// device stream reopens, so no live callback meets a plugin still in its offline mode.
    /// The note a late restart leaves is warned. `None` only without an engine.
    pub(crate) fn reopen_after_render(
        &mut self,
        ended: crate::audio::EndedRender,
        offline_plugins: bool,
    ) -> Option<RenderEnd> {
        if offline_plugins {
            if let Some(note) = self.restore_after_render() {
                self.status.warn(note);
            }
        }
        Some(self.audio.as_mut()?.reopen_after_render(ended))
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
            for slot in track.track.effect_slots() {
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
    ///
    /// Known, accepted (2026-11-13): a restart still pending after `RESTART_WAIT` can overlap
    /// the render's first blocks; the user gets the note returned below. A sandboxed plugin that
    /// stalls through the render fails the export by name (`audio::note_stalled_plugin`), so
    /// no file from a stalled plugin is written silently.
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
            for slot in track.track.effect_slots() {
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
    /// editors and, when an Input Bus has live external audio and the dialog says so, records
    /// it in real time first (`begin_real_time_pass`); then switches the plugins offline
    /// (High-quality render) and starts the render. A render that cannot start leaves the
    /// dialog at setup with the reason.
    pub(crate) fn begin_export_from(&mut self, dlg: &mut ExportDialog, info: &ExportContext) {
        let request = dlg.choices.request(info);
        // Remembered whether or not the render goes through.
        if let Err(e) = crate::settings::save_export_settings(&dlg.choices.to_settings()) {
            eprintln!("[export] settings not saved: {e}");
            self.status
                .error(format!("The export choices were not saved: {e}"));
        }
        if let Err(refusal) = self.refuse_inside_a_read_only_song(&request.out_dir) {
            dlg.notice = Some(refusal);
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&request.out_dir) {
            dlg.notice = Some(format!(
                "Could not create {}: {e}",
                request.out_dir.display()
            ));
            return;
        }
        self.begin_run(dlg, info, request);
    }

    /// The Check button: the export's own job with no formats, no stems and the master on, so
    /// the render is measured and nothing is written. Its scratch folder is in the system's
    /// temp folder, never the user's output folder, and goes when the check ends, however.
    pub(crate) fn begin_check_from(&mut self, dlg: &mut ExportDialog, info: &ExportContext) {
        let scratch = check_scratch_dir();
        let mut request = dlg.choices.request(info);
        request.formats.clear();
        request.stems.clear();
        request.master = true;
        request.out_dir = scratch.clone();
        dlg.check_scratch = Some(scratch);
        self.begin_run(dlg, info, request);
        if matches!(dlg.stage, Stage::Setup) {
            dlg.clear_check_scratch();
        }
    }

    /// The stages after the request is made: the real-time pass when the dialog asks for it,
    /// else the render.
    fn begin_run(&mut self, dlg: &mut ExportDialog, info: &ExportContext, request: ExportRequest) {
        let (start_beats, end_beats) = dlg.choices.range_beats(info);
        self.stop_all();
        self.close_editors_for_render();
        let live = self.live_input_buses();
        if dlg.choices.real_time_first && !live.is_empty() {
            match self.begin_real_time_pass(&live, &dlg.choices, end_beats) {
                Ok(pass) => {
                    dlg.notice = None;
                    dlg.stage = Stage::RealTime(PassRun {
                        pass,
                        request,
                        start_beats,
                        end_beats,
                        fraction: 0.0,
                        cancelling: false,
                    });
                }
                Err(e) => dlg.notice = Some(e),
            }
            return;
        }
        dlg.stage = self.start_render(dlg, request, (start_beats, end_beats), None);
    }

    /// The offline render: plugins offline, the job handed to the engine. The stage it leaves
    /// the dialog in: `Rendering`, or `Setup` with the reason when it cannot start. `pass`
    /// is the real-time pass whose takes the render plays; it is undone when the render ends.
    fn start_render(
        &mut self,
        dlg: &mut ExportDialog,
        request: ExportRequest,
        (start_beats, end_beats): (f64, f64),
        pass: Option<ExportPass>,
    ) -> Stage {
        if let Some(fraction) = self.soundfonts_loading() {
            return Stage::Loading(LoadRun {
                request,
                range: (start_beats, end_beats),
                pass,
                fraction,
                cancelling: false,
            });
        }
        let offline_plugins = dlg.choices.high_quality;
        let mut restart_note = self.finish_pending_clip_renders();
        if pass.is_some() {
            // The take tracks were just unmuted: the engine hears it before the render starts.
            self.push_mutes_to_engine();
        }
        let paced_by = if offline_plugins {
            let prep = self.prepare_render();
            restart_note = restart_note.or(prep.note);
            prep.paced_by
        } else {
            None
        };
        // A check has no stems, whatever the checklist says.
        let with_stems = !request.stems.is_empty();
        let job = RenderJob {
            start_beats,
            end_beats,
            tail: dlg.choices.tail,
            temp_dir: crate::audio::render_temp_dir(&request.out_dir),
            master: request.master,
            stems: if with_stems {
                dlg.choices.stem_tracks()
            } else {
                Vec::new()
            },
            stems_through_master: dlg.choices.stems_through_master && with_stems,
            paced_by,
        };
        let started = self
            .begin_render_on_project_map(|audio| audio.begin_render(job))
            .unwrap_or_else(|| Err("There is no audio engine to render with.".to_string()));
        match started {
            Ok(progress) => {
                dlg.notice = restart_note;
                Stage::Rendering(RenderRun {
                    progress,
                    request,
                    start_beats,
                    offline_plugins,
                    cancelling: false,
                    pass,
                })
            }
            Err(e) => {
                if offline_plugins {
                    self.restore_after_render();
                }
                if let Some(pass) = pass {
                    self.end_export_pass(pass);
                }
                dlg.notice = Some(e);
                Stage::Setup
            }
        }
    }

    /// The Cancel button while a render or the output stage runs.
    pub(crate) fn cancel_export_run(&mut self, dlg: &mut ExportDialog) {
        match &mut dlg.stage {
            Stage::RealTime(run) => run.cancelling = true,
            Stage::Loading(run) => run.cancelling = true,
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

    /// Quit, mid-export: cancels the running export and lets the same polls that end a
    /// cancelled one finish it (a real-time pass's take tracks and files removed, the render
    /// thread joined, its temporary folder gone), so nothing of the export is saved or left
    /// behind. `false` when it has not ended within `EXPORT_ABANDON_WAIT`.
    pub(crate) fn abandon_export(&mut self) -> bool {
        let Some(mut dlg) = self.export_dialog.take() else {
            return true;
        };
        self.cancel_export_run(&mut dlg);
        self.export_dialog = Some(dlg);
        let give_up = std::time::Instant::now() + EXPORT_ABANDON_WAIT;
        while self.export_dialog.as_ref().is_some_and(|d| d.is_running()) {
            if std::time::Instant::now() >= give_up {
                return false;
            }
            self.poll_export();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        true
    }

    /// Once a frame: moves a running export on, from the render to the
    /// output stage to the report.
    pub(crate) fn poll_export(&mut self) {
        let Some(mut dlg) = self.export_dialog.take() else {
            return;
        };
        dlg.stage = match std::mem::replace(&mut dlg.stage, Stage::Setup) {
            Stage::RealTime(run) => self.poll_pass_stage(&mut dlg, run),
            Stage::Loading(run) => self.poll_load_stage(&mut dlg, run),
            Stage::Rendering(run) => self.poll_render_stage(&mut dlg, run),
            Stage::Converting(run) => Self::poll_convert_stage(&mut dlg, run),
            other => other,
        };
        if matches!(dlg.stage, Stage::Setup | Stage::Done(_)) {
            dlg.clear_check_scratch();
        }
        self.export_dialog = Some(dlg);
    }

    /// Waiting for the SoundFonts: the render starts once none loads.
    fn poll_load_stage(&mut self, dlg: &mut ExportDialog, mut run: LoadRun) -> Stage {
        if run.cancelling {
            if let Some(pass) = run.pass {
                self.end_export_pass(pass);
            }
            dlg.notice = Some("Export cancelled.".to_string());
            return Stage::Setup;
        }
        match self.soundfonts_loading() {
            Some(fraction) => {
                run.fraction = fraction;
                Stage::Loading(run)
            }
            None => self.start_render(dlg, run.request, run.range, run.pass),
        }
    }

    fn poll_render_stage(&mut self, dlg: &mut ExportDialog, run: RenderRun) -> Stage {
        let folder = run.request.out_dir.clone();
        let Some(ended) = self.audio.as_mut().and_then(|audio| audio.end_render()) else {
            return Stage::Rendering(run);
        };
        let Some(end) = self.reopen_after_render(ended, run.offline_plugins) else {
            return Stage::Rendering(run);
        };
        if let Some(pass) = run.pass {
            let secs = pass.secs;
            self.end_export_pass(pass);
            if end.result.is_ok() {
                self.status.info(format!(
                    "Exported with external hardware (real-time pass {secs} s)"
                ));
            }
        }
        if let Some(e) = &end.stream_error {
            self.status
                .error(format!("The audio device could not be reopened: {e}"));
        }
        let (lost_blocks, bad_audio_blocks) = (end.lost_blocks(), end.bad_audio_blocks());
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
                    bad_audio_blocks,
                    request: run.request,
                    start_beats: run.start_beats,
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
                bad_audio_blocks,
                folder,
                start_beats: run.start_beats,
                render_rate: 0,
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
            bad_audio_blocks: run.bad_audio_blocks,
            folder: run.request.out_dir,
            start_beats: run.start_beats,
            render_rate: run.rendered.sample_rate,
        })
    }

    /// A click on a report value: the playhead goes to `frame` of the render, which began at
    /// the range start and ran at the render's rate (the song's seconds, so the engine's rate
    /// does not matter), and the Status bar says where.
    pub(crate) fn jump_to_export_frame(
        &mut self,
        report: &DoneReport,
        info: &ExportContext,
        spot: ReportSpot,
        frame: u64,
    ) {
        let map = self.project_map();
        let secs =
            map.seconds_at(report.start_beats) + frame as f64 / report.render_rate.max(1) as f64;
        let beat = map.beat_at(secs);
        self.seek_transport(beat as f32);
        let bar = (beat / info.bar_beats.max(0.01) as f64).floor();
        let in_bar = beat - bar * info.bar_beats as f64;
        self.status.info(format!(
            "Playhead at {}, bar {}, beat {}",
            spot.name(),
            bar as i64 + 1,
            in_bar.floor() as i64 + 1
        ));
    }

    /// Why Export can't start now, if it can't: a take records (or the
    /// Record button would start one), which a render would cut off.
    pub(crate) fn export_blocked_reason(&self) -> Option<&'static str> {
        if self.recording || self.takes.take_running() {
            return Some("Stop recording before exporting.");
        }
        if self.audio.as_ref().is_some_and(|a| a.is_rendering()) {
            return Some("An export is already running.");
        }
        if self.hardware_buses.measurement.is_some() {
            return Some("Measuring latency: wait for it to finish.");
        }
        None
    }
}

/// Where a check's temporary render goes: a folder of its own in the system's temp folder.
pub(crate) fn check_scratch_dir() -> std::path::PathBuf {
    static CHECKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("slimphonic-check-{}-{n}", std::process::id()))
}

/// How long a quit waits for a cancelled export to wind down.
const EXPORT_ABANDON_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long the take tracks may take to connect to their inputs before the pass is given up.
const PASS_CONNECT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a started pass waits for a take to begin once the transport plays.
const PASS_START_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a stopped pass waits for its takes' files to be written and placed.
const PASS_FINISH_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// The tail the real-time pass keeps recording after the range when the export rings out:
/// the hardware's own ring-out is not known, and the pass runs at 1x.
const PASS_RING_OUT_SECS: f64 = 4.0;

/// The real-time pass of an export with external hardware (D16, D20): each live Input Bus's
/// take track records the range plus its tail while it plays muted, then the offline render
/// plays those takes, then every trace of the pass is removed.
pub(crate) struct ExportPass {
    takes: Vec<PassTake>,
    /// Where the transport stops: the range end plus the tail.
    stop_beat: f64,
    phase: PassPhase,
    /// Why the pass ends without a render, once it does.
    abort: Option<String>,
    /// The pass's length, set when it ends.
    pub(crate) secs: u64,
    /// The undo history before the pass made any take track.
    undo_mark: crate::app_state::UndoMark,
    /// Whether the song's loop was on before the pass turned it off: an audio take wraps at the
    /// loop range, and the pass must run on to its stop beat.
    loop_was_on: bool,
}

enum PassPhase {
    /// Waiting for the take tracks' inputs to connect.
    Connecting(std::time::Instant),
    /// The transport plays and the takes record, since this instant.
    Recording(std::time::Instant),
    /// The transport stopped; waiting for the takes to be written and placed.
    Finishing(std::time::Instant),
}

/// One take track of the pass, with what it had before.
struct PassTake {
    track_id: u64,
    muted_before: bool,
    arm_before: crate::ArmState,
    /// The sample instances on it before the pass; the others are the pass's.
    clips_before: Vec<u64>,
    started: bool,
    /// The pass made this take track (its Bus had none); it is removed again.
    created: bool,
}

impl SlimphonicApp {
    /// Stage one of an export with live external audio: makes the take track of every Input
    /// Bus in `live`, mutes it (a take records muted) and waits for it to connect; the
    /// recording itself starts in `poll_pass_stage`.
    fn begin_real_time_pass(
        &mut self,
        live: &[u64],
        choices: &ExportChoices,
        end_beats: f64,
    ) -> Result<ExportPass, String> {
        if self.audio.is_none() {
            return Err("There is no audio engine to record with.".to_string());
        }
        let map = self.project_map();
        let tail = match choices.tail {
            crate::audio::TailMode::Cut => 0.0,
            crate::audio::TailMode::RingOut => PASS_RING_OUT_SECS,
        };
        let stop_beat = map.beat_at(map.seconds_at(end_beats) + tail);
        let mut takes = Vec::new();
        let undo_mark = self.undo_mark();
        for &bus in live {
            let created = self.take_track_idx(bus).is_none();
            let Some(track_id) = self.ensure_child_track(bus) else {
                continue;
            };
            let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) else {
                continue;
            };
            takes.push(PassTake {
                track_id,
                muted_before: track.muted,
                arm_before: track
                    .audio_input
                    .as_ref()
                    .map_or(crate::ArmState::Off, |b| b.arm),
                clips_before: track.sample_instances.iter().map(|i| i.id).collect(),
                started: false,
                created,
            });
            track.muted = true;
        }
        if takes.is_empty() {
            return Err("No Input Bus can record.".to_string());
        }
        Ok(ExportPass {
            takes,
            stop_beat,
            phase: PassPhase::Connecting(std::time::Instant::now()),
            abort: None,
            secs: 0,
            undo_mark,
            loop_was_on: self.song_loop.enabled,
        })
    }

    /// Once a frame while the real-time pass runs: connects, records, stops at the end and
    /// hands over to the render, or ends the pass with the reason (a Stop, Cancel, a take that
    /// never starts) and the project as it was.
    pub(crate) fn poll_pass_stage(&mut self, dlg: &mut ExportDialog, mut run: PassRun) -> Stage {
        if run.cancelling && run.pass.abort.is_none() {
            run.pass.abort = Some("Export cancelled.".to_string());
        }
        match run.pass.phase {
            PassPhase::Connecting(since) => {
                if run.pass.abort.is_some() {
                    // Nothing was recorded.
                } else if self.pass_takes_connected(&run.pass) {
                    self.start_pass_recording(&mut run);
                } else if since.elapsed() >= PASS_CONNECT_WAIT {
                    run.pass.abort =
                        Some("The external hardware's input did not connect.".to_string());
                }
                if run.pass.abort.is_some() {
                    self.end_export_pass(run.pass);
                    dlg.notice = Some("The real-time pass did not start.".to_string());
                    return Stage::Setup;
                }
            }
            PassPhase::Recording(since) => self.poll_pass_recording(&mut run, since),
            PassPhase::Finishing(_) => {}
        }
        let PassPhase::Finishing(since) = run.pass.phase else {
            return Stage::RealTime(run);
        };
        let writing = run
            .pass
            .takes
            .iter()
            .any(|t| self.takes.active_takes.contains_key(&t.track_id));
        if writing && since.elapsed() < PASS_FINISH_WAIT {
            return Stage::RealTime(run);
        }
        self.conclude_pass(dlg, run)
    }

    fn pass_takes_connected(&self, pass: &ExportPass) -> bool {
        pass.takes.iter().all(|take| {
            self.tracks
                .iter()
                .find(|t| t.id == take.track_id)
                .is_some_and(|t| t.track.input_capture().is_some())
        })
    }

    /// Arms every take track for one take and plays from the range start. No count-in: it
    /// would only lengthen a pass nobody listens to.
    fn start_pass_recording(&mut self, run: &mut PassRun) {
        self.song_loop.enabled = false;
        if let Some(audio) = &self.audio {
            self.push_song_loop(audio);
        }
        self.seek_transport(run.start_beats as f32);
        for take in &run.pass.takes {
            if let Some(idx) = self.tracks.iter().position(|t| t.id == take.track_id) {
                self.set_track_arm(idx, crate::ArmState::RecordNow);
            }
        }
        self.begin_playing();
        run.pass.phase = PassPhase::Recording(std::time::Instant::now());
    }

    fn poll_pass_recording(&mut self, run: &mut PassRun, since: std::time::Instant) {
        let pass = &mut run.pass;
        for take in &mut pass.takes {
            take.started |= self.takes.active_takes.contains_key(&take.track_id);
        }
        if pass.abort.is_none() {
            if !self.playing {
                pass.abort = Some("The real-time pass was stopped.".to_string());
            } else if since.elapsed() >= PASS_START_WAIT && pass.takes.iter().any(|t| !t.started) {
                pass.abort = Some("A take of the external hardware did not start.".to_string());
            }
        }
        // The engine's own position: the GUI's copy is refreshed once a frame elsewhere.
        let playhead = self
            .audio
            .as_ref()
            .map_or(pass.stop_beat, |a| f64::from(a.playhead_beats()));
        let span = (pass.stop_beat - run.start_beats).max(1e-6);
        run.fraction = ((playhead - run.start_beats) / span).clamp(0.0, 1.0) as f32;
        if pass.abort.is_some() || playhead >= pass.stop_beat {
            if self.playing {
                self.pause_transport();
            }
            pass.secs = since.elapsed().as_secs();
            pass.phase = PassPhase::Finishing(std::time::Instant::now());
        }
    }

    /// The takes are placed: the render plays them, or the pass ends without one.
    fn conclude_pass(&mut self, dlg: &mut ExportDialog, run: PassRun) -> Stage {
        let PassRun {
            mut pass,
            request,
            start_beats,
            end_beats,
            ..
        } = run;
        self.stop_all();
        let recorded = pass
            .takes
            .iter()
            .all(|t| !self.new_take_clips(t).is_empty());
        if let Some(why) = pass.abort.take() {
            self.end_export_pass(pass);
            dlg.notice = Some(why);
            return Stage::Setup;
        }
        if !recorded {
            self.end_export_pass(pass);
            dlg.notice = Some("The external hardware recorded nothing.".to_string());
            return Stage::Setup;
        }
        for take in &pass.takes {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == take.track_id) {
                track.muted = false;
            }
        }
        self.start_render(dlg, request, (start_beats, end_beats), Some(pass))
    }

    /// The sample ids of the takes the pass recorded on `take`'s track.
    fn new_take_clips(&self, take: &PassTake) -> Vec<u64> {
        self.tracks
            .iter()
            .find(|t| t.id == take.track_id)
            .map(|t| {
                t.sample_instances
                    .iter()
                    .filter(|i| !take.clips_before.contains(&i.id))
                    .map(|i| i.sample_id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Puts every take track back (Mute, arm) and removes the pass's takes and their files, and
    /// the take tracks it made, undo history included.
    fn end_export_pass(&mut self, pass: ExportPass) {
        self.song_loop.enabled = pass.loop_was_on;
        if let Some(audio) = &self.audio {
            self.push_song_loop(audio);
        }
        let made_tracks = pass.takes.iter().any(|t| t.created);
        for take in pass.takes {
            let new = self.new_take_clips(&take);
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == take.track_id) {
                track.muted = take.muted_before;
                if let Some(binding) = track.audio_input.as_mut() {
                    binding.arm = take.arm_before;
                }
            }
            for sample_id in new {
                self.discard_take_sample_clip(sample_id);
            }
            if take.created {
                if let Some(idx) = self.tracks.iter().position(|t| t.id == take.track_id) {
                    self.remove_track(idx);
                }
            }
        }
        // The steps that made and removed the tracks go too: the history is as it was found.
        while made_tracks && self.made_step_since(pass.undo_mark) {
            self.cancel_pending_undo();
        }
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
        let (backend, _driver) = FakeBackend::new((48_000, 48_000));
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
            bypass: false,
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

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn quitting_mid_render_ends_the_render_and_removes_its_temporary_folder() {
        use crate::ui::export_ui::{ExportDialog, RenderRun, Stage};
        let scratch = Scratch(
            std::env::temp_dir().join(format!("slimphonic-abandon-export-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&scratch.0);
        let (backend, _driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let temp_dir = crate::audio::render_temp_dir(&scratch.0);
        let progress = app
            .audio
            .as_mut()
            .unwrap()
            .begin_render(crate::audio::RenderJob {
                start_beats: 0.0,
                end_beats: 100_000.0,
                tail: crate::audio::TailMode::Cut,
                temp_dir: temp_dir.clone(),
                master: true,
                stems: Vec::new(),
                stems_through_master: false,
                paced_by: None,
            })
            .expect("the render starts");
        assert!(temp_dir.exists());
        let mut dlg = ExportDialog::new(&Default::default(), &app.export_context());
        dlg.stage = Stage::Rendering(RenderRun {
            progress,
            start_beats: 0.0,
            request: crate::export_pipeline::ExportRequest {
                formats: Vec::new(),
                sample_rate: 48_000,
                dither: crate::export_pipeline::DitherMode::Off,
                normalise: crate::export_pipeline::Normalise::Off,
                tags: Default::default(),
                out_dir: scratch.0.clone(),
                name: "x".to_string(),
                master: true,
                stems: Vec::new(),
            },
            offline_plugins: false,
            cancelling: false,
            pass: None,
        });
        app.export_dialog = Some(dlg);
        assert!(app.abandon_export());
        assert!(!app.audio.as_ref().unwrap().is_rendering());
        assert!(!temp_dir.exists(), "the render's folder is gone");
        assert!(
            app.abandon_export(),
            "nothing running is nothing to wait for"
        );
    }

    #[test]
    fn recording_blocks_export() {
        let (backend, _driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        assert_eq!(app.export_blocked_reason(), None);
        app.recording = true;
        assert!(app.export_blocked_reason().is_some());
        app.recording = false;
        assert_eq!(app.export_blocked_reason(), None);
    }
}
