//! Loading in the background: each pick gets a number and a thread that waits for the one
//! before, which the pick has cancelled. The engine reaches the audio thread through a mailbox,
//! and the one it replaced comes back to be freed on such a thread.

use crate::load::{self, Cache, Description, Progress, Request};
use clap_abi::ClapHost;
use region_engine::{Engine, Region};
use rt_handoff::Mailbox;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// An engine on its way to the audio thread (`None`: the empty request), with what that needs
/// to take it; on the way back, the engine it replaced.
pub struct Swap {
    pub(crate) engine: Option<Engine>,
    pub(crate) seq: u64,
    /// The file's controller values.
    pub controls: [f32; 128],
}

/// The latest pick's load.
#[derive(Default)]
pub struct Job {
    pub cancel: Arc<AtomicBool>,
    pub progress: Arc<Progress>,
}

#[derive(Default)]
pub struct Loader {
    pub(crate) install: Mailbox<Swap>,
    /// The latest pick's number, 0 before the first.
    pub(crate) seq: AtomicU64,
    /// The last pick the worker is done with.
    finished: AtomicU64,
    /// The pick whose engine the audio thread has taken.
    pub(crate) installed: AtomicU64,
    /// Audio to main: there is something for [`Loader::take_found`] or [`Loader::free`].
    pub wake: AtomicBool,
    job: Mutex<Job>,
    /// What the worker found, until the main thread takes it.
    found: Mutex<Option<(u64, Result<Description, String>)>>,
    last: Mutex<Option<JoinHandle<()>>>,
    pub(crate) cache: Cache,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Loader {
    pub fn job(&self) -> MutexGuard<'_, Job> {
        lock(&self.job)
    }

    /// Whether the latest pick is still being read.
    pub fn loading(&self) -> bool {
        self.finished.load(Ordering::SeqCst) != self.seq.load(Ordering::SeqCst)
    }

    /// Whether an engine waits for the audio thread.
    pub fn has_offer(&self) -> bool {
        self.install.has_offer()
    }

    /// Main thread: loads `request`, cancelling the load before it. `reduce` has a parsed
    /// `.sfz` first: what it takes out is not read, decoded or missed. `edit` has the
    /// regions, the single files' the last and in their order, before they are indexed, and
    /// that `.sfz`. `done` runs on the loading thread once there is news.
    pub fn start(
        self: &Arc<Self>,
        request: Request,
        reduce: impl FnOnce(&mut sfz::SfzInstrument) + Send + 'static,
        edit: impl FnOnce(&mut Vec<Region>, Option<&sfz::SfzInstrument>) + Send + 'static,
        done: impl FnOnce() + Send + 'static,
    ) {
        let job = Job::default();
        let (cancel, progress) = (job.cancel.clone(), job.progress.clone());
        std::mem::replace(&mut *self.job(), job)
            .cancel
            .store(true, Ordering::Relaxed);
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let loader = self.clone();
        let spawned = self.spawn(move || {
            // What the audio thread handed back goes before the next one is built.
            loader.install.collect_retired();
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let result = if request.instrument.is_none() && request.files.is_empty() {
                Ok((None, Description::default()))
            } else {
                let cache = &loader.cache;
                let load = || load::load(&request, reduce, edit, cache, &cancel, &progress);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(load))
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
            done();
        });
        if let Err(e) = spawned {
            *lock(&self.found) = Some((seq, Err(format!("no loading thread: {e}"))));
            self.finished.store(seq, Ordering::SeqCst);
        }
    }

    /// What the latest load found: a failure at once, a success once its engine is taken.
    pub fn take_found(&self) -> Option<Result<Description, String>> {
        let seq = self.seq.load(Ordering::SeqCst);
        let installed = self.installed.load(Ordering::SeqCst) == seq;
        lock(&self.found)
            .take_if(|(of, result)| *of == seq && (result.is_err() || installed))
            .map(|(_, result)| result)
    }

    /// What the latest load found when it went well, its engine taken or not.
    pub fn found_latest(&self) -> Option<Description> {
        let seq = self.seq.load(Ordering::SeqCst);
        match &*lock(&self.found) {
            Some((of, Ok(found))) if *of == seq => Some(found.clone()),
            _ => None,
        }
    }

    /// Audio thread: hands `swap` back and asks for [`Loader::free`].
    pub(crate) fn retire(&self, swap: Box<Swap>) {
        self.install.retire(swap);
        self.wake.store(true, Ordering::Release);
    }

    /// Frees the engine the audio thread handed back since the last call, off the main thread.
    pub fn free(self: &Arc<Self>) {
        if !self.wake.swap(false, Ordering::AcqRel) {
            return;
        }
        let loader = self.clone();
        if self
            .spawn(move || loader.install.collect_retired())
            .is_err()
        {
            self.install.collect_retired();
        }
    }

    /// A `done` for [`Loader::start`] in a plugin: asks `host` (null: none) for a block and a
    /// callback.
    ///
    /// # Safety
    /// The plugin's `destroy` joins the loader, so the host still has the plugin.
    pub unsafe fn wake_host(host: *const ClapHost) -> impl FnOnce() + Send + 'static {
        let host = host as usize;
        move || {
            let host = host as *const ClapHost;
            // SAFETY: as the caller promised.
            unsafe {
                if !host.is_null() {
                    ((*host).request_process)(host);
                }
                clap_plugin_support::request_callback(host);
            }
        }
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let mut last = lock(&self.last);
        let before = last.take();
        let thread = std::thread::Builder::new().name("region-load".into());
        *last = Some(thread.spawn(move || {
            if let Some(before) = before {
                let _ = before.join();
            }
            job();
        })?);
        Ok(())
    }

    /// Main thread: until every load is done or given up.
    pub fn join(&self) {
        let last = lock(&self.last).take();
        if let Some(last) = last {
            let _ = last.join();
        }
    }

    pub fn cancel(&self) {
        self.job().cancel.store(true, Ordering::Relaxed);
    }
}
