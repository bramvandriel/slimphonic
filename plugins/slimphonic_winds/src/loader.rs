//! Where the plugin gets its sound sets: `sounds/<instrument>/` beside the folder holding the
//! `.clap` (`piano_core::shared` has the cache, the folder rule and the failure type), and how
//! the chosen one reaches the audio thread. Only the chosen instrument is in memory: `activate`
//! loads it, and a switch loads the new one on a worker thread (`Loader::work`) that builds its
//! engine and hands it over through a mailbox, so the old one sounds until the new one is there
//! and `process` neither allocates nor frees. A set that is missing silences that instrument and
//! is reported.

use crate::params::{FAMILIES, INSTRUMENT_COUNT, TRIM_DB};
use clap_abi::{ClapHost, ClapHostLog, CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_INFO};
use decibel::db_to_gain_f64;
pub(crate) use piano_core::shared::LoadFailure;
use piano_core::SoundSet;
use rt_handoff::Mailbox;
use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use wind_core::Engine;

/// The kinds of set the winds play (the manifest's `kind`).
pub(crate) const KINDS: [piano_core::SetKind; 1] = [piano_core::SetKind::Wind];

/// The sets' folders under `sounds/`, in the order of the Instrument parameter's values.
pub(crate) const SET_DIRS: [&str; INSTRUMENT_COUNT] = [
    "trumpet",
    "tenor_sax",
    "clarinet",
    "flute",
    "bassoon",
    "oboe",
    "horn",
    "tuba",
    "trombone",
    "trumpet_straight",
    "trumpet_harmon",
];

pub(crate) type SetResult = Result<Arc<SoundSet>, LoadFailure>;

pub(crate) fn load_set_in(sounds: &Path, instrument: usize) -> SetResult {
    let start = std::time::Instant::now();
    let (set, decoded) =
        piano_core::shared::load_counted(&sounds.join(SET_DIRS[instrument]), &KINDS)?;
    if decoded {
        eprintln!(
            "Slim Wind Instruments: {} playable in {} ms, {:.1} MB",
            SET_DIRS[instrument],
            start.elapsed().as_millis(),
            set.bytes as f64 / 1e6
        );
    }
    Ok(set)
}

/// An engine that plays `set` as `instrument`: its slurs and its gain.
pub(crate) fn engine(set: Arc<SoundSet>, rate: f64, instrument: usize) -> Engine {
    let mut engine = Engine::new(set, rate);
    engine.set_family(FAMILIES[instrument]);
    engine.set_gain(db_to_gain_f64(TRIM_DB[instrument]) as f32);
    engine
}

/// The set of `instrument`: beside the `.clap` for real, the synthetic one in tests.
pub(crate) fn load_set(instrument: usize) -> SetResult {
    #[cfg(test)]
    {
        crate::test_set::shared_set(instrument)
    }
    #[cfg(not(test))]
    match clap_plugin_support::plugin_path().and_then(piano_core::shared::sounds_dir) {
        Some(dir) => load_set_in(&dir, instrument),
        None => Err(LoadFailure {
            path: "sounds".into(),
            reason: "the host gave no usable plugin path".into(),
            refused: None,
        }),
    }
}

/// Main thread: a failure goes to stderr and to the host's `clap.log` as an error (the Status
/// bar shows it); a set that loaded says so at INFO. Nothing without the host extension; never
/// a panic.
///
/// # Safety
/// `host` is null or the plugin's host, which outlives the plugin.
pub(crate) unsafe fn report(failure: Option<&LoadFailure>, host: *const ClapHost) {
    let log = clap_plugin_support::host_extension::<ClapHostLog>(host, CLAP_EXT_LOG);
    match (failure, log) {
        (Some(failure), log) => {
            eprintln!(
                "Slim Wind Instruments: {} ({})",
                failure.status(),
                failure.reason
            );
            if let Some(log) = log {
                let text = CString::new(failure.status().replace('\0', "")).unwrap_or_default();
                (log.log)(host, CLAP_LOG_ERROR, text.as_ptr());
            }
        }
        (None, Some(log)) => (log.log)(host, CLAP_LOG_INFO, c"Sounds loaded".as_ptr()),
        (None, None) => {}
    }
}

/// An engine on its way to the audio thread, or the one it replaced on its way back to be
/// freed on the main thread. `engine` is `None` for a set that failed to load: silence.
pub(crate) struct Swap {
    pub(crate) engine: Option<Engine>,
    /// The `Loader::generation` it was built in: an `activate` since makes it stale.
    pub(crate) generation: u32,
}

/// `Loader::failed` and `loaded` value for none.
const NONE: u8 = u8::MAX;

/// What the audio thread, the main thread and the loading worker share.
pub(crate) struct Loader {
    /// Worker to audio: the chosen instrument's engine; the engine it replaced comes back.
    pub(crate) install: Mailbox<Swap>,
    /// Worker to audio: an empty carrier the audio thread fills with the engine that rang out
    /// once silent, so that engine too is freed on the main thread.
    pub(crate) release: Mailbox<Swap>,
    rate: AtomicU64,
    /// Bumped by every `activate` (which also sets the rate): what a worker built before it
    /// was built for the old rate.
    generation: AtomicU32,
    /// The instrument the audio thread wants, and the one the worker last built.
    target: AtomicU8,
    loaded: AtomicU8,
    /// The instrument whose set failed to load last, or `NONE`: it sounds no key.
    failed: AtomicU8,
    worker: Mutex<Option<JoinHandle<()>>>,
    /// A worker runs or was asked for.
    busy: AtomicBool,
    /// Audio to main: start a worker.
    spawn: AtomicBool,
    /// Audio to main: `on_main_thread` has something to do (spawn, free, report).
    wake: AtomicBool,
    /// Worker to main, what to `report`: a failed load, or `Some(None)` for the load that
    /// followed one, which takes the error off the panel.
    outcome: Mutex<Option<Option<LoadFailure>>>,
}

impl Loader {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            install: Mailbox::new(),
            release: Mailbox::new(),
            rate: AtomicU64::new(48_000f64.to_bits()),
            generation: AtomicU32::new(0),
            target: AtomicU8::new(0),
            loaded: AtomicU8::new(0),
            failed: AtomicU8::new(NONE),
            worker: Mutex::new(None),
            busy: AtomicBool::new(false),
            spawn: AtomicBool::new(false),
            wake: AtomicBool::new(false),
            outcome: Mutex::new(None),
        })
    }

    /// Main thread, from `activate`: `instrument` plays at `rate` (its set loaded, or not).
    /// Whatever a worker built or offered before is stale.
    pub(crate) fn start_at(&self, instrument: usize, rate: f64, loaded: bool) {
        self.rate.store(rate.to_bits(), Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.target.store(instrument as u8, Ordering::SeqCst);
        self.loaded.store(instrument as u8, Ordering::SeqCst);
        self.failed.store(
            if loaded { NONE } else { instrument as u8 },
            Ordering::SeqCst,
        );
        self.install.collect_retired();
        self.release.collect_retired();
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Whether the set of `instrument` failed to load the last time it was asked for.
    pub(crate) fn failed(&self, instrument: usize) -> bool {
        self.failed.load(Ordering::Relaxed) == instrument as u8
    }

    /// Audio thread: an engine built for an earlier `activate` was dropped; builds the wanted
    /// one again.
    pub(crate) fn reload(&self) {
        self.loaded.store(NONE, Ordering::SeqCst);
        if !self.busy.swap(true, Ordering::SeqCst) {
            self.spawn.store(true, Ordering::Release);
            self.wake.store(true, Ordering::Release);
        }
    }

    /// Main thread: waits for the worker that may still run (a plugin is never destroyed under it).
    pub(crate) fn join_worker(&self) {
        let handle = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// Audio thread: the instrument the parameter now asks for; starts a worker when it is not
    /// the one already asked for.
    pub(crate) fn want(&self, instrument: usize) {
        if self.target.swap(instrument as u8, Ordering::SeqCst) != instrument as u8
            && !self.busy.swap(true, Ordering::SeqCst)
        {
            self.spawn.store(true, Ordering::Release);
            self.wake.store(true, Ordering::Release);
        }
    }

    /// Audio thread: the engines the audio thread handed back, a load that is still to come or
    /// an offer not yet taken keep the plugin awake.
    pub(crate) fn pending(&self) -> bool {
        self.busy.load(Ordering::Acquire) || self.install.has_offer()
    }

    /// Audio thread: tells the main thread there is something to free.
    pub(crate) fn wake_main(&self) {
        self.wake.store(true, Ordering::Release);
    }

    /// Audio thread, after `process`: whether to call `request_callback`.
    pub(crate) fn take_wake(&self) -> bool {
        self.wake.swap(false, Ordering::AcqRel)
    }

    /// What the worker has for `report`.
    pub(crate) fn take_outcome(&self) -> Option<Option<LoadFailure>> {
        self.outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Main thread, `on_main_thread`: frees what the audio thread handed back, reports what the
    /// worker loaded or not and starts it when asked.
    ///
    /// # Safety
    /// `host` is null or the plugin's host.
    pub(crate) unsafe fn serve(self: &Arc<Self>, host: *const ClapHost) {
        self.install.collect_retired();
        self.release.collect_retired();
        if let Some(failure) = self.take_outcome() {
            report(failure.as_ref(), host);
        }
        if self.spawn.swap(false, Ordering::AcqRel) {
            // The last worker has finished (`busy` was clear): joining it is instant.
            self.join_worker();
            let loader = self.clone();
            match std::thread::Builder::new()
                .name("winds-load".into())
                .spawn(move || loader.work())
            {
                Ok(handle) => {
                    *self.worker.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle)
                }
                Err(e) => {
                    eprintln!("Slim Wind Instruments: no loading thread ({e})");
                    self.busy.store(false, Ordering::SeqCst);
                }
            }
        }
    }

    /// The worker: builds the engine of the instrument asked for until none is left to build.
    fn work(&self) {
        loop {
            loop {
                let want = self.target.load(Ordering::SeqCst);
                if want == self.loaded.load(Ordering::SeqCst) {
                    break;
                }
                let generation = self.generation();
                let rate = f64::from_bits(self.rate.load(Ordering::Relaxed));
                let instrument = usize::from(want);
                let engine = load_set(instrument).map(|set| engine(set, rate, instrument));
                let (engine, failure) = match engine {
                    Ok(engine) => (Some(engine), None),
                    Err(failure) => (None, Some(failure)),
                };
                let failed = if failure.is_some() { want } else { NONE };
                let was_failed = self.failed.swap(failed, Ordering::SeqCst) != NONE;
                if failure.is_some() || was_failed {
                    *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(failure);
                }
                // `loaded` before the offer: a stale offer's `reload` must come after it.
                self.loaded.store(want, Ordering::SeqCst);
                self.release.offer(Box::new(Swap {
                    engine: None,
                    generation,
                }));
                self.install.offer(Box::new(Swap { engine, generation }));
            }
            // A request that came in after the last look but before `busy` fell is not lost.
            self.busy.store(false, Ordering::SeqCst);
            if self.target.load(Ordering::SeqCst) == self.loaded.load(Ordering::SeqCst)
                || self.busy.swap(true, Ordering::SeqCst)
            {
                return;
            }
        }
    }
}
