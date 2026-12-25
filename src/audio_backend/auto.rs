//! The backend the app runs on, chosen from an ordered list: the first
//! candidate that works is selected, a failed `open` moves the selection
//! on once, and it stays there until [`AutoBackend::retry_preferred`].
//! It also keeps the answer to "which backend runs and why" (a
//! [`BackendReport`]) for the Audio popup, the `[smoke]` line and the cost log.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::{AudioBackend, AudioStream, BackendId, DeviceInfo, StreamCallbacks, StreamRequest};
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
    /// The name of the first backend `Auto` tries: when it differs from `backend` under
    /// `Auto`, the session runs on a fallback.
    pub preferred: String,
}

/// Which candidates the selection may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendPolicy {
    /// Walk the auto order; a failed open advances to the next.
    Auto,
    /// Exactly the candidate of this name: a failed open is an error, never a fallback.
    Only(&'static str),
}

const UNSELECTED: usize = usize::MAX;

/// See the module doc. With one candidate it behaves as that candidate.
pub struct AutoBackend {
    candidates: Vec<Box<dyn AudioBackend>>,
    /// Indices into `candidates`, most preferred first: what `Auto` walks. A candidate
    /// outside it is only ever used under `Only`.
    auto_order: Vec<usize>,
    policy: BackendPolicy,
    /// Backends that could not even be built (JACK without libjack), with the error.
    unavailable: Vec<(String, String)>,
    /// An index into `candidates`. Written only by this type.
    selected: AtomicUsize,
    /// How many times a failure moved the selection on.
    fallbacks: AtomicU32,
    /// `stay_on_driver`, for one `open`.
    stay: bool,
    report: Mutex<BackendReport>,
}

impl AutoBackend {
    /// `forced_by_env`: the `SLIMPHONIC_BACKEND` value, when one was set. The auto order
    /// is every candidate, in the order given.
    pub fn new(candidates: Vec<Box<dyn AudioBackend>>, forced_by_env: Option<String>) -> Self {
        assert!(!candidates.is_empty(), "an AutoBackend needs a candidate");
        Self {
            auto_order: (0..candidates.len()).collect(),
            candidates,
            policy: BackendPolicy::Auto,
            unavailable: Vec::new(),
            selected: AtomicUsize::new(UNSELECTED),
            fallbacks: AtomicU32::new(0),
            stay: false,
            report: Mutex::new(BackendReport {
                forced_by_env,
                ..Default::default()
            }),
        }
    }

    /// What `Auto` walks, as indices into the candidates.
    pub fn with_auto_order(mut self, order: Vec<usize>) -> Self {
        assert!(!order.is_empty() && order.iter().all(|&i| i < self.candidates.len()));
        self.auto_order = order;
        self
    }

    pub fn with_policy(mut self, policy: BackendPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// A backend that could not be built: listed in the report's attempts, never selected.
    pub fn with_unavailable(mut self, name: &str, error: String) -> Self {
        self.unavailable.push((name.to_string(), error));
        self
    }

    /// What `Auto` walks now: the driver backend only once a driver is picked.
    fn auto_candidates(&self) -> Vec<usize> {
        let picked = self.picked_driver().is_some();
        let ready = |&i: &usize| picked || self.candidates[i].name() != BackendId::Driver.name();
        self.auto_order.iter().copied().filter(ready).collect()
    }

    /// The candidates the policy may use, most preferred first. The driver backend pinned is
    /// `Auto`: a lost driver never means silence.
    fn order(&self) -> Vec<usize> {
        match self.policy {
            BackendPolicy::Auto => self.auto_candidates(),
            BackendPolicy::Only(name) if name == BackendId::Driver.name() => self.auto_candidates(),
            BackendPolicy::Only(name) => self
                .candidates
                .iter()
                .position(|c| c.name() == name)
                .into_iter()
                .collect(),
        }
    }

    /// The selected candidate, or the preferred one before any call chose.
    fn current_index(&self) -> usize {
        match self.selected.load(Ordering::Relaxed) {
            UNSELECTED => self.order().first().copied().unwrap_or(0),
            index => index,
        }
    }

    fn current(&self) -> &dyn AudioBackend {
        &*self.candidates[self.current_index()]
    }

    fn select(&self, index: usize) {
        self.selected.store(index, Ordering::Relaxed);
    }

    fn count_fallbacks(&self, advanced: usize) {
        self.fallbacks.fetch_add(advanced as u32, Ordering::Relaxed);
    }

    /// The candidate at `index` failed with `why`: the selection moves to the next one of the
    /// order, for good. A pinned candidate has no next.
    fn move_on(&self, index: usize, why: &str) {
        let failed = (self.candidates[index].name().to_string(), why.to_string());
        self.report.lock_ignore_poison().attempts.push(failed);
        let order = self.order();
        let position = order.iter().position(|&i| i == index).unwrap_or(0);
        let next = (position + 1).min(order.len() - 1);
        self.count_fallbacks(next - position);
        self.select(order[next]);
    }
}

impl AudioBackend for AutoBackend {
    fn name(&self) -> &'static str {
        self.current().name()
    }

    /// Before a selection: the first candidate of the order that lists devices is
    /// selected. Afterwards: the selected one's list, whatever it is.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        if self.selected.load(Ordering::Relaxed) != UNSELECTED {
            return self.current().devices();
        }
        let order = self.order();
        let mut failed = Vec::new();
        let mut last_error = match self.policy {
            BackendPolicy::Only(name) if order.is_empty() => format!("{name} is not available"),
            _ => String::new(),
        };
        for (position, &index) in order.iter().enumerate() {
            let candidate = &self.candidates[index];
            match candidate.devices() {
                Ok(devices) => {
                    self.select(index);
                    self.count_fallbacks(position);
                    self.report.lock_ignore_poison().attempts.extend(failed);
                    return Ok(devices);
                }
                Err(e) => {
                    last_error = format!("{}: {e}", candidate.name());
                    failed.push((candidate.name().to_string(), e));
                }
            }
        }
        Err(last_error)
    }

    /// Opens on the selected candidate. When that fails under `Auto`, the selection moves
    /// to the next candidate of the order, once and for good, and the error is returned
    /// (the callbacks are spent): the caller sees `name()` change and opens again. Under
    /// `Only` the error is all there is.
    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        let stay = std::mem::take(&mut self.stay);
        if self.selected.load(Ordering::Relaxed) == UNSELECTED {
            // Choose by listing; a failure here surfaces from `open` below.
            let _ = self.devices();
        }
        if self.order().is_empty() {
            return Err("the chosen backend is not available".to_string());
        }
        let index = self.current_index();
        let candidate = &mut self.candidates[index];
        let name = candidate.name();
        let opened = candidate.open(request, callbacks);
        match &opened {
            // The candidate works now: its earlier failures are history.
            Ok(_) => self
                .report
                .lock_ignore_poison()
                .attempts
                .retain(|(failed, _)| failed != name),
            Err(_) if stay => {}
            Err(e) => self.move_on(index, e),
        }
        opened
    }

    fn startup_buffer(&self) -> Option<u32> {
        self.current().startup_buffer()
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        self.current().inputs()
    }

    fn outputs(&self) -> Vec<super::OutputDevice> {
        self.current().outputs()
    }

    fn report(&self) -> BackendReport {
        let mut report = self.report.lock_ignore_poison().clone();
        let inner = self.current().report();
        report.backend = inner.backend;
        report.library_path = inner.library_path;
        report.server = inner.server;
        let mut attempts = self.unavailable.clone();
        attempts.append(&mut report.attempts);
        report.attempts = attempts;
        report.preferred = self
            .auto_candidates()
            .first()
            .map(|&i| self.candidates[i].name().to_string())
            .unwrap_or_default();
        report
    }

    /// Forgets the selection and the failed attempts: the next `devices`
    /// or `open` tries the preferred candidate first again.
    fn retry_preferred(&mut self) {
        self.policy = BackendPolicy::Auto;
        self.selected.store(UNSELECTED, Ordering::Relaxed);
        self.report.lock_ignore_poison().attempts.clear();
    }

    fn set_policy(&mut self, policy: BackendPolicy) -> Result<(), String> {
        if let BackendPolicy::Only(name) = policy {
            if !self.candidates.iter().any(|c| c.name() == name) {
                return Err(match self.unavailable.iter().find(|(n, _)| n == name) {
                    Some((_, error)) => format!("{name} is not available: {error}"),
                    None => format!("{name} is not available"),
                });
            }
        }
        self.policy = policy;
        self.selected.store(UNSELECTED, Ordering::Relaxed);
        self.report.lock_ignore_poison().attempts.clear();
        Ok(())
    }

    /// Pins the selection to the named candidate when the policy allows it, without walking
    /// the order: the way back to the backend that was running.
    fn reselect(&mut self, name: &str) {
        let order = self.order();
        if let Some(index) = order
            .into_iter()
            .find(|&i| self.candidates[i].name() == name)
        {
            self.select(index);
        }
    }

    fn policy(&self) -> BackendPolicy {
        self.policy
    }

    fn fallback_count(&self) -> u32 {
        self.fallbacks.load(Ordering::Relaxed)
    }

    fn drivers(&self) -> Vec<String> {
        self.candidates.iter().flat_map(|c| c.drivers()).collect()
    }

    fn picked_driver(&self) -> Option<String> {
        self.candidates.iter().find_map(|c| c.picked_driver())
    }

    fn pick_driver(&mut self, name: Option<String>) {
        for candidate in &mut self.candidates {
            candidate.pick_driver(name.clone());
        }
    }

    fn follow_driver(&mut self) {
        self.candidates.iter_mut().for_each(|c| c.follow_driver());
    }

    fn stay_on_driver(&mut self) {
        self.stay = true;
    }

    fn give_up_driver(&mut self, why: &str) {
        let index = self.current_index();
        self.candidates[index].give_up_driver(why);
        self.move_on(index, why);
    }
}

#[cfg(test)]
mod tests;
