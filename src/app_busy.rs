//! Runs the busy job slot (`app_state/busy.rs`): the GUI-thread operations that pause the
//! window (project open and save, Revert, a sample or kit load, a MIDI import, Clean Up) are
//! queued by their entry points and run here, at the start of the frame after the one that
//! showed the busy cursor. Code that is not a user's click (the command line, the crash
//! reopen, the tests) calls the operations directly.

use crate::app_routing::plural;
use crate::app_state::{AfterSave, BusyJob, SaveFormat, SaveTier};
use crate::app_versions::keep_name;
use crate::plugin_source::PluginSource;
use crate::SlimphonicApp;
use eframe::egui;

impl SlimphonicApp {
    /// Queues `job` behind the busy cursor.
    pub(crate) fn queue_busy_job(&mut self, job: BusyJob) {
        self.dialogs.busy.run_when_shown(job);
    }

    /// Runs `work` at the start of the next frame, behind the busy cursor. Take owned data and
    /// ids into it; whatever followed the call in this frame belongs inside it.
    pub(crate) fn run_busy(
        &mut self,
        work: impl FnOnce(&mut SlimphonicApp, &egui::Context) + Send + 'static,
    ) {
        self.queue_busy_job(BusyJob::Run(Box::new(work)));
    }

    /// Start of a frame: runs what the last frame queued, oldest first.
    pub(crate) fn run_busy_jobs(&mut self, ctx: &egui::Context) {
        for job in self.dialogs.busy.take_due() {
            self.run_busy_job(ctx, job);
        }
    }

    fn run_busy_job(&mut self, ctx: &egui::Context, job: BusyJob) {
        match job {
            BusyJob::OpenProject(dir) => {
                self.open_project_reporting(dir);
            }
            BusyJob::Save(then) => {
                self.save.keep_next_version = keep_name(Some(&then));
                let saved = self.save_project(SaveTier::Manual);
                self.save.keep_next_version = None;
                match saved {
                    Ok(issues)
                        if matches!(then, AfterSave::Nothing | AfterSave::KeepVersion(_)) =>
                    {
                        self.post_saved(issues, Some(&then))
                    }
                    Ok(_) => self.leave_unless_diverged(ctx, then),
                    Err(e) => self.status.error(format!("Save failed: {e}")),
                }
            }
            BusyJob::SaveAs(path, name, samples, format) => {
                let before = std::mem::replace(&mut self.save.samples, samples);
                self.save.keep_next_version = keep_name(self.save.after_save_as.as_ref());
                let saved = match format {
                    SaveFormat::Folder => self.save_project_as_into(path, None, Some(&name)),
                    SaveFormat::Package => self.save_project_as_package(path, Some(&name)),
                };
                self.save.keep_next_version = None;
                if saved.is_err() {
                    self.save.samples = before;
                }
                let then = self.save.after_save_as.take();
                match (saved, then) {
                    (Ok(_), Some(AfterSave::Quit)) => self.quit_now(ctx),
                    (Ok(_), Some(AfterSave::NewProject)) => self.start_blank_project(),
                    (Ok(issues), then) => self.post_saved(issues, then.as_ref()),
                    (Err(e), _) => self.status.error(format!("Save failed: {e}")),
                }
            }
            BusyJob::Revert(version) => {
                if let Err(e) = self.revert_to(&version) {
                    self.status.error(format!("Revert failed: {e}"));
                }
            }
            BusyJob::Run(work) => work(self, ctx),
            BusyJob::Kit(job) => job.run(ctx, self.audio.as_ref().map(|a| a.heartbeat_counter())),
        }
    }

    /// What a leave does once the song is written (or needs no writing).
    pub(crate) fn finish_leaving(&mut self, ctx: &egui::Context, then: AfterSave) {
        match then {
            AfterSave::Nothing | AfterSave::KeepVersion(_) => {}
            AfterSave::Quit => self.quit_now(ctx),
            AfterSave::NewProject => self.start_blank_project(),
            AfterSave::Open(dir) => {
                self.open_project_reporting(dir);
            }
        }
    }

    /// A MIDI file into the library, behind the busy cursor.
    pub(crate) fn import_midi_busy(&mut self, path: std::path::PathBuf) {
        self.run_busy(move |app, _| {
            if let Err(e) = app.import_midi_file(&path) {
                app.status.error(e);
            }
        });
    }

    /// Clean Up's work and its status line.
    pub(crate) fn clean_up_reporting(&mut self) {
        let listed = self.sample_library.len();
        let result = self.cleanup_unused_samples();
        let entries = listed - self.sample_library.len();
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        match result {
            Ok(files) => (self.status).info(format!(
                "Removed {} from the list, {} from the song's folder.",
                plural(entries, "unused sample", "unused samples"),
                plural(files, "file", "files")
            )),
            Err(skipped) => self.status.warn(skipped),
        }
    }

    /// A new Instrument track with this plugin, behind the busy cursor.
    pub(crate) fn add_track_with_plugin_busy(&mut self, source: PluginSource, name: String) {
        self.run_busy(move |app, _| {
            app.add_track_with_plugin(&source, &name);
        });
    }

    /// The plugin as the instrument of track `track_id` (gone by then: nothing happens), behind
    /// the busy cursor.
    pub(crate) fn change_instrument_busy(
        &mut self,
        track_id: u64,
        source: PluginSource,
        name: String,
    ) {
        // The swap names the track after the plugin: its Lane's name.
        use crate::project::pieces::PieceName;
        for piece in [PieceName::Sound(track_id), PieceName::Lane(track_id)] {
            if self.refuse_if_held(piece) {
                return;
            }
        }
        self.run_busy(move |app, _| {
            if let Some(idx) = app.tracks.iter().position(|t| t.id == track_id) {
                app.change_instrument_to_plugin(idx, &source, &name);
            }
        });
    }
}
