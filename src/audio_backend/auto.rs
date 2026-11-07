//! The backend the app runs on, chosen from an ordered list: the first
//! candidate that works is selected, a failed `open` moves the selection
//! on once, and it stays there until [`AutoBackend::retry_preferred`].
//! It also keeps the answer to "which backend runs and why" (a
//! [`BackendReport`]) for the Audio popup, the `[smoke]` line and the cost log.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::{AudioBackend, AudioStream, DeviceInfo, StreamCallbacks, StreamRequest};
use crate::audio_input::AudioInputBackend;
use crate::lock::LockIgnorePoison;

/// Which backend runs and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendReport {
    /// The selected backend's name.
    pub backend: String,
    /// The `SLIMPHONIC_BACKEND` value that chose it, when one was set.
    pub forced_by_env: Option<String>,
    /// Each candidate that failed to open: its name and the error.
    pub attempts: Vec<(String, String)>,
    /// The sound library a backend loaded (JACK: `libjack.so.0`).
    pub library_path: Option<String>,
    /// The sound server it connected to.
    pub server: Option<String>,
}

const UNSELECTED: usize = usize::MAX;

/// See the module doc. With one candidate it behaves as that candidate.
pub struct AutoBackend {
    candidates: Vec<Box<dyn AudioBackend>>,
    /// Written only by this type.
    selected: AtomicUsize,
    report: Mutex<BackendReport>,
}

impl AutoBackend {
    /// `forced_by_env`: the `SLIMPHONIC_BACKEND` value, when one was set.
    pub fn new(candidates: Vec<Box<dyn AudioBackend>>, forced_by_env: Option<String>) -> Self {
        assert!(!candidates.is_empty(), "an AutoBackend needs a candidate");
        Self {
            candidates,
            selected: AtomicUsize::new(UNSELECTED),
            report: Mutex::new(BackendReport {
                forced_by_env,
                ..Default::default()
            }),
        }
    }

    /// Forgets the selection and the failed attempts: the next `devices`
    /// or `open` tries the preferred candidate first again.
    #[allow(dead_code)] // the Audio popup's retry (A5b) calls it
    pub fn retry_preferred(&self) {
        self.selected.store(UNSELECTED, Ordering::Relaxed);
        self.report.lock_ignore_poison().attempts.clear();
    }

    /// The selected candidate, or the preferred one before any call chose.
    fn current(&self) -> &dyn AudioBackend {
        let index = self.selected.load(Ordering::Relaxed);
        &*self.candidates[if index == UNSELECTED { 0 } else { index }]
    }

    fn select(&self, index: usize) {
        self.selected.store(index, Ordering::Relaxed);
    }
}

impl AudioBackend for AutoBackend {
    fn name(&self) -> &'static str {
        self.current().name()
    }

    /// Before a selection: the first candidate that lists devices is
    /// selected. Afterwards: the selected one's list, whatever it is.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        if self.selected.load(Ordering::Relaxed) != UNSELECTED {
            return self.current().devices();
        }
        let mut last_error = String::new();
        for (index, candidate) in self.candidates.iter().enumerate() {
            match candidate.devices() {
                Ok(devices) => {
                    self.select(index);
                    return Ok(devices);
                }
                Err(e) => last_error = format!("{}: {e}", candidate.name()),
            }
        }
        Err(last_error)
    }

    /// Opens on the selected candidate. When that fails, the selection moves
    /// to the next candidate, once and for good, and the error is returned
    /// (the callbacks are spent): the caller sees `name()` change and opens
    /// again.
    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        if self.selected.load(Ordering::Relaxed) == UNSELECTED {
            // Choose by listing; a failure here surfaces from `open` below.
            let _ = self.devices();
        }
        let index = match self.selected.load(Ordering::Relaxed) {
            UNSELECTED => 0,
            i => i,
        };
        let candidate = &mut self.candidates[index];
        let name = candidate.name();
        candidate.open(request, callbacks).inspect_err(|e| {
            self.report
                .lock_ignore_poison()
                .attempts
                .push((name.to_string(), e.clone()));
            self.selected.store(
                (index + 1).min(self.candidates.len() - 1),
                Ordering::Relaxed,
            );
        })
    }

    fn startup_buffer(&self) -> Option<u32> {
        self.current().startup_buffer()
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        self.current().inputs()
    }

    fn report(&self) -> BackendReport {
        let mut report = self.report.lock_ignore_poison().clone();
        let inner = self.current().report();
        report.backend = inner.backend;
        report.library_path = inner.library_path;
        report.server = inner.server;
        report
    }
}

#[cfg(test)]
mod tests;
