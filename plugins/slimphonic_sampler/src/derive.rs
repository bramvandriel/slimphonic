//! The derive worker: everything built from the raw sample off the audio thread (edit toggles
//! baked in, stretch with onset detection, band-limited copies for the cubic path), its second
//! job (the raw sample's ranked onsets for the Slicer, `OnsetStore`), the `DeriveShared`
//! state the worker, the main thread and `process` share, and the thread itself. Owns neither
//! asking for a build nor installing one (`derive_link`), nor resolving slices (`slices`).

use crate::Shared;
use clap_abi::ClapHost;
use clap_plugin_support::request_callback;
use resampling::band_limited_copy;
use rt_handoff::Mailbox;
use sample_asset::{NormalizeMode, OnsetPoint, SampleAsset, SampleAssetChannel, SampleEdits};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use stretch::{stretch_offline, StretchInput, Stretched, TimeMap};

// Derived data: built off the audio thread by the `sampler-derive` worker

/// The anti-aliasing cutoff is quantized to 1/6-octave steps above this
/// floor, so the worker rebuilds about every two semitones of the highest
/// playing note, not on every pitch wobble.
pub(crate) const CUTOFF_FLOOR_HZ: f32 = 20.0;
pub(crate) const CUTOFF_STEPS_PER_OCTAVE: f32 = 6.0;

/// `cutoff_hz` rounded *down* to the 1/6-octave grid: the filter never
/// passes more than the exact cutoff would, so it never under-filters.
pub(crate) fn quantize_cutoff_down(cutoff_hz: f32) -> f32 {
    let cutoff_hz = cutoff_hz.max(CUTOFF_FLOOR_HZ);
    let steps = ((cutoff_hz / CUTOFF_FLOOR_HZ).log2() * CUTOFF_STEPS_PER_OCTAVE).floor();
    (CUTOFF_FLOOR_HZ * (steps / CUTOFF_STEPS_PER_OCTAVE).exp2()).min(cutoff_hz)
}

/// The edit toggles a derived asset is built for (the cached DC offset
/// and normalize gain excluded: those follow from the toggles).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EditToggles {
    pub(crate) reverse: bool,
    pub(crate) swap_stereo: bool,
    pub(crate) remove_dc_offset: bool,
    pub(crate) normalize: Option<NormalizeMode>,
}

impl EditToggles {
    pub(crate) fn of(edits: &SampleEdits) -> Self {
        Self {
            reverse: edits.reverse,
            swap_stereo: edits.swap_stereo,
            remove_dc_offset: edits.remove_dc_offset,
            normalize: edits.normalize,
        }
    }

    /// Sets `asset`'s edits to these toggles and recomputes its caches (a
    /// whole-sample scan, so never on the audio thread); a no-op if they
    /// already match.
    pub(crate) fn apply(self, asset: &mut SampleAsset) {
        if EditToggles::of(&asset.edits) == self {
            return;
        }
        asset.edits.reverse = self.reverse;
        asset.edits.swap_stereo = self.swap_stereo;
        asset.edits.remove_dc_offset = self.remove_dc_offset;
        asset.edits.normalize = self.normalize;
        asset.recompute_caches();
    }
}

/// What `process` asks the worker for: the asset `generation` to build
/// from, the edit toggles, and the band-limit cutoff (`None`: no filtered
/// copies). Never carries the asset itself: see `DeriveShared::source`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeriveRequest {
    pub(crate) generation: u64,
    pub(crate) toggles: EditToggles,
    pub(crate) cutoff_hz: Option<f32>,
    /// The stretch ratio in 1/1024ths (`RATIO_ONE`: not stretched). The one
    /// hysteresis: a tempo change that rounds to the same value rebuilds
    /// nothing.
    pub(crate) ratio_q: u32,
    /// Keep each onset's attack unstretched; `false` whenever not stretched.
    pub(crate) keep_onsets: bool,
    /// Step and Fine in whole cents, baked into the stretch so the length holds; `None` when
    /// not stretching (the voices tune by rate then). Whole cents: a smaller change rebuilds
    /// nothing.
    pub(crate) tune_cents: Option<i32>,
    /// Built in Slicer mode: the asset carries the mirror (C3), so a Mode change rebuilds.
    pub(crate) slicer_mode: bool,
}

/// `DeriveRequest::ratio_q` for a ratio of 1.
pub(crate) const RATIO_ONE: u32 = 1024;

/// Filtered finite copies of each channel of the edit-applied signal,
/// each wrapped in an edit-free mono `SampleAsset` so `LoopedSampleSource`
/// loops over the filtered data with the same frame indices.
pub(crate) struct BandLimited {
    pub(crate) cutoff_hz: f32,
    pub(crate) left: SampleAsset,
    pub(crate) right: SampleAsset,
}

/// A finished build, handed to `process` through `DeriveShared::results`.
pub(crate) struct Derived {
    pub(crate) request: DeriveRequest,
    /// The edit-applied asset, caches computed. Built in Slicer mode it is the sample (frames
    /// `0..L`) followed by its mirror (`L..2L`, the same frames backwards), and so are the
    /// band-limited copies: a reversed slice is an ordinary one played forward in the mirror.
    pub(crate) asset: SampleAsset,
    /// The sample's own length in frames (L), after edits and stretch: what every fraction of
    /// the sample becomes frames of, never `asset`'s length.
    pub(crate) sample_frames: usize,
    pub(crate) band: Option<BandLimited>,
    /// Where the unstretched frames landed in `asset`; `None` when not
    /// stretched.
    pub(crate) map: Option<TimeMap>,
}

impl Derived {
    /// Whether `asset` carries the mirror: every build made in Slicer mode, none other.
    pub(crate) fn mirrored(&self) -> bool {
        self.request.slicer_mode
    }
}

/// `asset` followed by its frames backwards, as a new asset with no edits: the mirror
/// appended. Made after edits, stretch and band-limiting, which never see the mirror.
pub(crate) fn with_mirror(asset: &SampleAsset) -> SampleAsset {
    let channels = usize::from(asset.channels.max(1));
    let forward = asset.raw_data();
    let mut data = Vec::with_capacity(forward.len() * 2);
    data.extend_from_slice(forward);
    for frame in forward.chunks_exact(channels).rev() {
        data.extend_from_slice(frame);
    }
    #[cfg(test)]
    LIVE_MIRRORS.fetch_add(1, Ordering::Relaxed);
    SampleAsset::new(asset.channels, asset.sample_rate, data)
}

/// Mirrored assets alive (each band copy counts), so a test can prove they are freed.
#[cfg(test)]
pub(crate) static LIVE_MIRRORS: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
impl Drop for Derived {
    fn drop(&mut self) {
        if self.mirrored() {
            let assets = 1 + if self.band.is_some() { 2 } else { 0 };
            LIVE_MIRRORS.fetch_sub(assets, Ordering::Relaxed);
        }
    }
}

pub(crate) fn build_band_limited_asset(
    asset: &SampleAsset,
    channel: usize,
    cutoff_hz: f32,
    sample_rate: f32,
) -> SampleAsset {
    let raw = SampleAssetChannel { asset, channel };
    let filtered = band_limited_copy(&raw, cutoff_hz, sample_rate);
    SampleAsset::new(1, asset.sample_rate, filtered)
}

/// The edit-applied signal of `asset` as plain interleaved samples.
pub(crate) fn bake_edits(asset: &SampleAsset) -> Vec<f32> {
    let channels = asset.channels as usize;
    let mut baked = Vec::with_capacity(asset.frame_count() * channels);
    for frame in 0..asset.frame_count() as i64 {
        for channel in 0..channels {
            baked.push(asset.read_edited(channel, frame));
        }
    }
    baked
}

/// `stretched` resampled to exactly `frames` frames (its pitch moves by the length ratio),
/// with its map's output side scaled to match. The integer rate pair holds the pitch within
/// 0.04 cent.
fn retuned(stretched: Stretched, channels: usize, rate: u32, frames: usize) -> (Vec<f32>, TimeMap) {
    let have = stretched.samples.len() / channels.max(1);
    if have == 0 || frames == 0 {
        return (stretched.samples, stretched.map);
    }
    let in_rate = (f64::from(rate) * have as f64 / frames as f64)
        .round()
        .max(1.0) as u32;
    let mut samples = resampling::batch::convert(channels, in_rate, rate, &stretched.samples);
    samples.resize(frames * channels, 0.0);
    (samples, stretched.map.scaled_to(frames))
}

/// The worker's whole job for one request: O(sample length), off the
/// audio thread. Always from the raw `source`, never a previous build.
/// `None`: a newer request arrived while stretching, so this build is
/// abandoned.
pub(crate) fn build_derived(
    request: DeriveRequest,
    source: &SampleAsset,
    newer_request_waiting: &dyn Fn() -> bool,
) -> Option<Derived> {
    let mut asset = source.clone();
    request.toggles.apply(&mut asset);
    let mut map = None;
    let tune = request.tune_cents.unwrap_or(0);
    if request.ratio_q != RATIO_ONE || tune != 0 {
        let baked = bake_edits(&asset);
        let channels = asset.channels as usize;
        let onsets = if request.keep_onsets {
            let mono = onsets::mono_of(&baked, channels);
            onsets::detect(&mono, asset.sample_rate, &onsets::Config::DEFAULT)
        } else {
            Vec::new()
        };
        let input = StretchInput {
            interleaved: &baked,
            channels,
            sample_rate: asset.sample_rate,
        };
        let ratio = request.ratio_q as f64 / RATIO_ONE as f64;
        // Stretch by ratio * pitch, then resample back to the length the ratio alone gives:
        // the pitch moves, the length does not. Past `RATIO_RANGE` the stretch is clamped and
        // so is the pitch (the length stays right).
        let pitch = (f64::from(tune) / 1200.0).exp2();
        let stretched = stretch_offline(&input, ratio * pitch, &onsets, newer_request_waiting)?;
        let target =
            (input.interleaved.len() / channels.max(1)) as f64 * stretch::bounded_ratio(ratio);
        // A build overtaken during the stretch is dropped, never handed on without its tune.
        if tune != 0 && newer_request_waiting() {
            return None;
        }
        let (samples, stretch_map) = if tune == 0 {
            (stretched.samples, stretched.map)
        } else {
            retuned(
                stretched,
                channels,
                asset.sample_rate,
                target.round() as usize,
            )
        };
        asset = SampleAsset::new(asset.channels, asset.sample_rate, samples);
        map = Some(stretch_map);
    } else if !asset.edits_are_identity() || request.slicer_mode {
        // The installed asset reads raw: the audio thread's interpolators then take the
        // contiguous fast path instead of applying the edits per sample. A mirror is made of
        // the baked frames.
        asset = SampleAsset::new(asset.channels, asset.sample_rate, bake_edits(&asset));
    }
    // The filters are causal: each copy is filtered forward, then mirrored, never the
    // mirrored buffer filtered.
    let mut band = request.cutoff_hz.map(|cutoff_hz| {
        let right = if asset.channels >= 2 { 1 } else { 0 };
        let rate = asset.sample_rate as f32;
        BandLimited {
            cutoff_hz,
            left: build_band_limited_asset(&asset, 0, cutoff_hz, rate),
            right: build_band_limited_asset(&asset, right, cutoff_hz, rate),
        }
    });
    let sample_frames = asset.frame_count();
    if request.slicer_mode {
        asset = with_mirror(&asset);
        if let Some(band) = band.as_mut() {
            band.left = with_mirror(&band.left);
            band.right = with_mirror(&band.right);
        }
    }
    Some(Derived {
        request,
        sample_frames,
        asset,
        band,
        map,
    })
}

/// A mutex lock that shrugs off poisoning, as the host's `LockIgnorePoison`.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the audio thread, the worker and the main thread share for
/// derived data.
///
/// Ownership of the raw asset (`Arc<SampleAsset>`), so the audio thread
/// never runs its final drop:
/// - `offer_asset` (main thread) creates it and makes two clones: one for
///   `process`, inside the `SamplerSwap`; one for the worker, in `source`.
/// - `process`'s clone leaves only by being swapped back into the
///   `SamplerSwap` it retires, which the main thread frees.
/// - `source` is replaced only by the main thread; the worker's own
///   temporary clones drop on the worker.
pub(crate) struct DeriveShared {
    /// The latest request. `process` only `try_lock`s it (a miss retries
    /// next block); the worker holds it only to copy the request out.
    pub(crate) request: Mutex<Option<DeriveRequest>>,
    /// The raw asset of the latest generation. Main thread and worker only.
    pub(crate) source: Mutex<Option<(u64, Arc<SampleAsset>)>>,
    /// Worker to `process`. The worker also frees what `process` retires
    /// (`collect_retired` before each build and before parking).
    pub(crate) results: Mailbox<Derived>,
    pub(crate) shutdown: AtomicBool,
    /// The raw sample's ranked onsets. Main thread and worker.
    pub(crate) onsets: Mutex<OnsetStore>,
    /// Detector runs, so a test can tell whether a load paid for one.
    #[cfg(test)]
    pub(crate) detector_runs: AtomicU64,
    /// Builds the worker started, so a test can tell an edit started none.
    #[cfg(test)]
    pub(crate) worker_builds: AtomicU64,
    /// The request whose build panicked last, until a later build succeeds: an offline render
    /// does not wait for it (`offline_build`).
    pub(crate) failed: Mutex<Option<DeriveRequest>>,
    /// Set by the first failed build of a burst (reported once), cleared by the next success.
    pub(crate) failure_reported: AtomicBool,
    /// Failure lines sent to the host, so a test can tell a burst said it once.
    #[cfg(test)]
    pub(crate) failure_reports: AtomicU64,
}

/// The ranked onsets of one generation of the raw sample, and the generation the worker is
/// asked to find them for.
#[derive(Default)]
pub(crate) struct OnsetStore {
    /// The generation `found` belongs to.
    generation: u64,
    found: Option<Arc<Vec<OnsetPoint>>>,
    /// The worker's next onset job.
    wanted: Option<u64>,
}

/// Every candidate onset of `asset`'s raw mono sum, its frame as a fraction of the sample.
pub(crate) fn ranked_onsets(asset: &SampleAsset) -> Vec<OnsetPoint> {
    let mono = onsets::mono_of(asset.raw_data(), usize::from(asset.channels));
    let frames = mono.len().max(1) as f64;
    onsets::detect_ranked(&mono, &onsets::Config::DEFAULT)
        .into_iter()
        .map(|o| OnsetPoint {
            position: (o.frame as f64 / frames) as f32,
            strength: o.strength,
        })
        .collect()
}

impl DeriveShared {
    /// The ranked onsets of `generation`, if found.
    pub(crate) fn onsets_for(&self, generation: u64) -> Option<Arc<Vec<OnsetPoint>>> {
        let store = lock(&self.onsets);
        (store.generation == generation)
            .then(|| store.found.clone())
            .flatten()
    }

    /// Leaves the worker an onset job for `generation`; the caller unparks it.
    pub(crate) fn want_onsets(&self, generation: u64) {
        lock(&self.onsets).wanted = Some(generation);
    }

    /// Finds `generation`'s ranked onsets unless they are there or its asset was replaced:
    /// O(sample length), so on the worker, or the main thread at a Slicer's load (C10).
    /// `true` when it found them now.
    pub(crate) fn find_onsets(&self, generation: u64) -> bool {
        let source = lock(&self.source).clone();
        let Some((current, asset)) = source else {
            return false;
        };
        if current != generation || self.onsets_for(generation).is_some() {
            return false;
        }
        let found = Arc::new(ranked_onsets(&asset));
        #[cfg(test)]
        self.detector_runs.fetch_add(1, Ordering::Relaxed);
        let mut store = lock(&self.onsets);
        // A newer sample's onsets, found meanwhile on the other thread, stay.
        if generation < store.generation {
            return false;
        }
        store.generation = generation;
        store.found = Some(found);
        true
    }
}

impl DeriveShared {
    /// A build for `request` panicked: remembered so an offline render stops waiting for it,
    /// and said once per burst (until a build succeeds) on the host's log, which the app
    /// shows on the Status bar. `clap.log` is `[thread-safe]`.
    fn build_failed(&self, request: DeriveRequest, host: &WorkerHost) {
        *lock(&self.failed) = Some(request);
        if self.failure_reported.swap(true, Ordering::Relaxed) {
            return;
        }
        #[cfg(test)]
        self.failure_reports.fetch_add(1, Ordering::Relaxed);
        const TEXT: &std::ffi::CStr =
            c"preparing the filtered sample failed; notes above the root play unfiltered";
        // SAFETY: see `WorkerHost`.
        unsafe {
            if let Some(log) = clap_plugin_support::host_extension::<clap_abi::ClapHostLog>(
                host.0,
                clap_abi::CLAP_EXT_LOG,
            ) {
                (log.log)(host.0, clap_abi::CLAP_LOG_ERROR, TEXT.as_ptr());
            }
        }
    }
}

/// The host, for the worker's `request_callback` (`[thread-safe]`) once onsets are found.
pub(crate) struct WorkerHost(pub(crate) *const ClapHost);
// SAFETY: the host outlives the plugin and its worker, which `destroy` joins; the worker only
// calls the host's thread-safe `request_callback` through it.
unsafe impl Send for WorkerHost {}

/// Builds `process` installed, so a test can prove they arrive.
#[cfg(test)]
pub(crate) static INSTALLED_BUILDS: AtomicU64 = AtomicU64::new(0);

/// How many of the next builds a test makes panic.
#[cfg(test)]
pub(crate) static PANIC_BUILDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Worker threads alive, so a test can prove `destroy` joins its own.
#[cfg(test)]
pub(crate) static LIVE_WORKERS: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

/// The `sampler-derive` thread: parks while idle; `process` unparks it
/// after leaving a new request, the main thread after leaving an onset job, `destroy` after
/// setting `shutdown`.
pub(crate) fn derive_worker(shared: Arc<DeriveShared>, host: WorkerHost) {
    #[cfg(test)]
    LIVE_WORKERS.fetch_add(1, Ordering::Relaxed);
    loop {
        shared.results.collect_retired();
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        let onset_job = lock(&shared.onsets).wanted.take();
        let request = lock(&shared.request).take();
        if onset_job.is_none() && request.is_none() {
            std::thread::park();
            continue;
        }
        if let Some(generation) = onset_job {
            if shared.find_onsets(generation) {
                // SAFETY: see `WorkerHost`.
                unsafe { request_callback(host.0) };
            }
        }
        let Some(request) = request else {
            continue;
        };
        let source = lock(&shared.source).clone();
        match source {
            Some((generation, asset)) if generation == request.generation => {
                let waiting = || lock(&shared.request).is_some();
                #[cfg(test)]
                shared.worker_builds.fetch_add(1, Ordering::Relaxed);
                // A panic must not end the thread: later notes would play unfiltered for the
                // rest of the session. Safe to go on: a build owns all it touches and `offer`
                // publishes a result whole, so a failed one leaves nothing half written.
                let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(test)]
                    // Only this thread writes the counter while a test runs.
                    if PANIC_BUILDS.load(Ordering::SeqCst) > 0 {
                        PANIC_BUILDS.fetch_sub(1, Ordering::SeqCst);
                        panic!("a build made to fail by a test");
                    }
                    build_derived(request, &asset, &waiting)
                }));
                match built {
                    Ok(Some(derived)) => {
                        shared.results.offer(Box::new(derived));
                        shared.failure_reported.store(false, Ordering::Relaxed);
                        *lock(&shared.failed) = None;
                    }
                    Ok(None) => {}
                    Err(_) => shared.build_failed(request, &host),
                }
            }
            // Stale: a newer asset is on its way, and `process` asks again
            // once it has installed it.
            Some((generation, _)) if generation > request.generation => {}
            // The asset for this generation isn't published yet (it always
            // is before its swap is offered, so this is only a safety net).
            _ => {
                let mut slot = lock(&shared.request);
                if slot.is_none() {
                    *slot = Some(request);
                }
                drop(slot);
                std::thread::park_timeout(std::time::Duration::from_millis(5));
            }
        }
    }
    #[cfg(test)]
    LIVE_WORKERS.fetch_sub(1, Ordering::Relaxed);
}

impl Shared {
    /// Starts the `sampler-derive` worker. Main thread, from `init`.
    pub(crate) fn start_worker(&self) -> bool {
        let derive = self.derive.clone();
        let host = WorkerHost(self.host.load(Ordering::Relaxed));
        let Ok(handle) = std::thread::Builder::new()
            .name("sampler-derive".to_string())
            .spawn(move || derive_worker(derive, host))
        else {
            return false;
        };
        let _ = self.worker_thread.set(handle.thread().clone());
        *lock(&self.worker) = Some(handle);
        true
    }

    /// Stops and joins the worker. Main thread, from `Drop` (in `destroy`).
    pub(crate) fn stop_worker(&self) {
        self.derive.shutdown.store(true, Ordering::Release);
        if let Some(handle) = lock(&self.worker).take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}
