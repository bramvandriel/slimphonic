//! Runs the busy job slot (`app_state/busy.rs`): the GUI-thread operations that pause the
//! window (project open and save, Revert, a sample or kit load, a MIDI import, Clean Up) are
//! queued by their entry points and run here, at the start of the frame after the one that
//! showed the busy cursor. Code that is not a user's click (the command line, the crash
//! reopen, the tests) calls the operations directly.

use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::SlimphonicApp;
use eframe::egui;

impl SlimphonicApp {
    /// Queues `job` behind the busy cursor.
    pub(crate) fn queue_busy_job(&mut self, job: BusyJob) {
        self.dialogs.busy.run_when_shown(job);
    }

    /// Start of a frame: runs what the last frame queued, oldest first.
    pub(crate) fn run_busy_jobs(&mut self, ctx: &egui::Context) {
        for job in self.dialogs.busy.take_due() {
            self.run_busy_job(ctx, job);
        }
    }

    fn run_busy_job(&mut self, ctx: &egui::Context, job: BusyJob) {
        match job {
            BusyJob::OpenProject(dir) => self.open_project_reporting(dir),
            BusyJob::Save(then) => match self.save_project(SaveTier::Manual) {
                Ok(issues) => match then {
                    AfterSave::Nothing => self.post_save_result(issues),
                    AfterSave::Quit => self.quit_now(ctx),
                    AfterSave::NewProject => self.start_blank_project(),
                    AfterSave::Open(dir) => self.open_project_reporting(dir),
                },
                Err(e) => self.status.error(format!("Save failed: {e}")),
            },
            BusyJob::SaveAs(dir) => {
                let saved = self.save_project_as(dir);
                let started = saved.is_ok() && std::mem::take(&mut self.save.new_after_save);
                match saved {
                    Ok(_) if started => self.start_blank_project(),
                    Ok(issues) => self.post_save_result(issues),
                    Err(e) => self.status.error(format!("Save failed: {e}")),
                }
            }
            BusyJob::Revert(version) => {
                if let Err(e) = self.revert_to(&version) {
                    self.status.error(format!("Revert failed: {e}"));
                }
            }
            BusyJob::LoadSample { track_id, path } => {
                if let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) {
                    self.load_wav_as_sampler(idx, &path);
                }
            }
            BusyJob::SamplerTrackWithSample(path) => {
                self.add_instrument_track_with_sample(&path);
            }
            BusyJob::ImportMidi(path) => {
                if let Err(e) = self.import_midi_file(&path) {
                    self.status.error(e);
                }
            }
            BusyJob::CleanUp => {
                let result = self.cleanup_unused_samples();
                self.sample_dir_cache.clear();
                self.preview_decoder.clear();
                match result {
                    Ok(removed) => self
                        .status
                        .info(format!("Removed {removed} unused sample file(s).")),
                    Err(skipped) => self.status.warn(skipped),
                }
            }
            BusyJob::Kit(job) => job.run(ctx),
        }
    }
}
