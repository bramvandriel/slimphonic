//! Loading in the background: each pick gets a number and a thread that waits for the one
//! before, which the pick has cancelled. The engine reaches the audio thread through a mailbox,
//! and the one it replaced comes back to be freed on such a thread.

use crate::load::{self, Description, Progress};
use clap_abi::ClapHost;
use region_engine::Engine;
use rt_handoff::Mailbox;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// An engine on its way to the audio thread (`None`: the empty path), with what that needs to
/// take it; on the way back, the engine it replaced.
pub(crate) struct Swap {
    pub engine: Option<Engine>,
    pub seq: u64,
    /// The file's controller values.
    pub controls: [f32; 128],
}

/// The latest pick's load.
#[derive(Default)]
pub(crate) struct Job {
    pub cancel: Arc<AtomicBool>,
    pub progress: Arc<Progress>,
}

#[derive(Default)]
pub(crate) struct Loader {
    pub install: Mailbox<Swap>,
    /// The latest pick's number, 0 before the first.
    pub seq: AtomicU64,
    /// The last pick the worker is done with.
    pub finished: AtomicU64,
    /// The pick whose engine the audio thread has taken.
    pub installed: AtomicU64,
    /// Audio to main: `on_main_thread` has something to do.
    pub wake: AtomicBool,
    job: Mutex<Job>,
    /// What the worker found, until the main thread takes it.
    found: Mutex<Option<(u64, Result<Description, String>)>>,
    last: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Loader {
    pub(crate) fn job(&self) -> MutexGuard<'_, Job> {
        lock(&self.job)
    }

    /// Main thread: loads `path` (of an `.sf2`, the preset of number `preset`), cancelling
    /// the load before it.
    pub(crate) fn start(self: &Arc<Self>, path: String, preset: u32, host: *const ClapHost) {
        let job = Job::default();
        let (cancel, progress) = (job.cancel.clone(), job.progress.clone());
        std::mem::replace(&mut *self.job(), job)
            .cancel
            .store(true, Ordering::Relaxed);
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let (loader, host) = (self.clone(), host as usize);
        let spawned = self.spawn(move || {
            // What the audio thread handed back goes before the next one is built.
            loader.install.collect_retired();
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let result = if path.is_empty() {
                Ok((None, Description::default()))
            } else {
                let path = Path::new(&path);
                std::panic::catch_unwind(|| load::load(path, preset, &cancel, &progress))
                    .unwrap_or_else(|_| Err("the loader failed".into()))
                    .map(|(engine, found)| (Some(engine), found))
            };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            loader.install.collect_retired();
            let (engine, result) = match result {
                Ok((engine, found)) => (Some((engine, found.controls)), Ok(found)),
                Err(why) => (None, Err(why)),
            };
            // Before the offer: the main thread looks for it once the engine is taken.
            *lock(&loader.found) = Some((seq, result));
            if let Some((engine, controls)) = engine {
                loader.install.offer(Box::new(Swap {
                    engine,
                    seq,
                    controls,
                }));
            }
            loader.finished.store(seq, Ordering::SeqCst);
            let host = host as *const ClapHost;
            // SAFETY: `destroy` joins this thread, so the host still has the plugin.
            unsafe {
                if !host.is_null() {
                    ((*host).request_process)(host);
                }
                clap_plugin_support::request_callback(host);
            }
        });
        if let Err(e) = spawned {
            *lock(&self.found) = Some((seq, Err(format!("no loading thread: {e}"))));
            self.finished.store(seq, Ordering::SeqCst);
        }
    }

    /// What the latest load found: a failure at once, a success once its engine is taken.
    pub(crate) fn take_found(&self) -> Option<Result<Description, String>> {
        let seq = self.seq.load(Ordering::SeqCst);
        let installed = self.installed.load(Ordering::SeqCst) == seq;
        lock(&self.found)
            .take_if(|(of, result)| *of == seq && (result.is_err() || installed))
            .map(|(_, result)| result)
    }

    /// What the latest load found when it went well, its engine taken or not.
    pub(crate) fn found_latest(&self) -> Option<Description> {
        let seq = self.seq.load(Ordering::SeqCst);
        match &*lock(&self.found) {
            Some((of, Ok(found))) if *of == seq => Some(found.clone()),
            _ => None,
        }
    }

    /// Frees the engine the audio thread handed back, off the main thread.
    pub(crate) fn free(self: &Arc<Self>) {
        let loader = self.clone();
        if self
            .spawn(move || loader.install.collect_retired())
            .is_err()
        {
            self.install.collect_retired();
        }
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let mut last = lock(&self.last);
        let before = last.take();
        let thread = std::thread::Builder::new().name("soundfont-load".into());
        *last = Some(thread.spawn(move || {
            if let Some(before) = before {
                let _ = before.join();
            }
            job();
        })?);
        Ok(())
    }

    /// Main thread: until every load is done or given up.
    pub(crate) fn join(&self) {
        let last = lock(&self.last).take();
        if let Some(last) = last {
            let _ = last.join();
        }
    }

    pub(crate) fn cancel(&self) {
        self.job().cancel.store(true, Ordering::Relaxed);
    }
}
