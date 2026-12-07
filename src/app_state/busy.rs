//! The busy job slot: work that blocks the GUI thread (a project open, a save, a kit import)
//! is queued here instead of run on the spot, so the frame that queues it can show the busy
//! cursor and the next frame, which runs it, finds the cursor already on screen. While the
//! GUI thread is blocked nothing is drawn, and the desktop keeps the last cursor it was given.
//! The jobs are data; `app_busy.rs` runs them. The cursor is set by one end-of-pass hook that
//! egui calls for every viewport (`install`), so no window draws it by hand.

use crate::lock::LockIgnorePoison;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What a queued save does once it has written.
pub(crate) enum AfterSave {
    Nothing,
    /// The quit dialog's "save, then quit".
    Quit,
    /// The New question's "save, then start the new project".
    NewProject,
    /// The Open question's "save, then open this folder".
    Open(PathBuf),
}

/// What a `BusyJob::Run` does with the app.
pub(crate) type AppWork = Box<dyn FnOnce(&mut crate::SlimphonicApp, &egui::Context) + Send>;

/// One slow operation, with what it needs; `SlimphonicApp::run_busy_job` runs it.
pub(crate) enum BusyJob {
    OpenProject(PathBuf),
    /// A Manual save of the project's own folder.
    Save(AfterSave),
    /// A Full save (the autosave's, no Revert entry) of a saved song that is being left.
    LeaveSave(AfterSave),
    /// A Save As to the `<name>.slimphonic` path, as a folder or a package, under the song name
    /// as typed, with the Samples row's choice (kept only if it saves).
    SaveAs(
        PathBuf,
        String,
        crate::project::SamplesChoice,
        crate::app_state::SaveFormat,
    ),
    Revert(crate::app_versions::Version),
    /// Any other slow GUI-thread call, run with the app once the cursor is shown. It carries
    /// owned data and track or chain ids, never indices: the job runs a frame after the click.
    Run(AppWork),
    /// A Drum Kit or Groovebox window's kit import or file drop (needs no app state).
    Kit(crate::ui::drumkit_ui::KitJob),
}

/// The queue and the flag the cursor hook reads. Cloned into egui's data, so a panel that has
/// only a `Context` (a plugin editor) can queue too (`Busy::of`).
#[derive(Clone, Default)]
pub(crate) struct Busy {
    jobs: Arc<Mutex<VecDeque<BusyJob>>>,
    waiting: Arc<AtomicBool>,
}

fn data_id() -> egui::Id {
    egui::Id::new("busy_job_slot")
}

impl Busy {
    /// Makes this slot the one `ctx`'s panels reach and puts the busy cursor on every viewport
    /// while a job waits. The hook runs after each pass's widgets, so it wins over a hover
    /// cursor set earlier in the pass.
    pub(crate) fn install(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(data_id(), self.clone()));
        let waiting = self.waiting.clone();
        ctx.on_end_pass(
            "busy cursor",
            Arc::new(move |ui| {
                if waiting.load(Ordering::Relaxed) {
                    // The next frame runs the job; it must come without further input.
                    ui.ctx().request_repaint();
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Wait);
                }
            }),
        );
    }

    /// The slot installed on `ctx`, if any (a bare `Context` in a panel test has none).
    pub(crate) fn of(ctx: &egui::Context) -> Option<Busy> {
        ctx.data(|d| d.get_temp(data_id()))
    }

    /// Queues `job` for the start of the next frame; the end of this pass shows the cursor
    /// and asks for that frame.
    pub(crate) fn run_when_shown(&self, job: BusyJob) {
        self.jobs.lock_ignore_poison().push_back(job);
        self.waiting.store(true, Ordering::Relaxed);
    }

    /// Every queued job, oldest first; the cursor goes back to normal. A job queued while
    /// these run waits for the next frame.
    pub(crate) fn take_due(&self) -> Vec<BusyJob> {
        self.waiting.store(false, Ordering::Relaxed);
        self.jobs.lock_ignore_poison().drain(..).collect()
    }
}
