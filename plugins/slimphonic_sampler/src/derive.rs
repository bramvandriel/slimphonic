//! The derive worker: everything built from the raw sample off the audio thread (edit toggles
//! baked in, stretch with onset detection, band-limited copies for the cubic path), the
//! `DeriveShared` mailbox the worker and `process` share, and the thread itself. Owns
//! neither asking for a build nor installing one (`derive_link`).

use crate::Shared;
use resampling::band_limited_copy;
use rt_handoff::Mailbox;
use sample_asset::{NormalizeMode, SampleAsset, SampleAssetChannel, SampleEdits};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use stretch::{stretch_offline, StretchInput, TimeMap};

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
}

/// `DeriveRequest::ratio_q` for a ratio of 1, and the range a stretch
/// ratio is held to (0.25..=4, what `stretch_offline` accepts).
pub(crate) const RATIO_ONE: u32 = 1024;
pub(crate) const RATIO_MIN: u32 = 256;
pub(crate) const RATIO_MAX: u32 = 4096;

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
    /// The edit-applied asset, caches computed.
    pub(crate) asset: SampleAsset,
    pub(crate) band: Option<BandLimited>,
    /// Where the unstretched frames landed in `asset`; `None` when not
    /// stretched.
    pub(crate) map: Option<TimeMap>,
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
    if request.ratio_q != RATIO_ONE {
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
        let stretched = stretch_offline(&input, ratio, &onsets, newer_request_waiting)?;
        asset = SampleAsset::new(asset.channels, asset.sample_rate, stretched.samples);
        map = Some(stretched.map);
    } else if !asset.edits_are_identity() {
        // The installed asset reads raw: the audio thread's interpolators then take the
        // contiguous fast path instead of applying the edits per sample.
        asset = SampleAsset::new(asset.channels, asset.sample_rate, bake_edits(&asset));
    }
    let band = request.cutoff_hz.map(|cutoff_hz| {
        let right = if asset.channels >= 2 { 1 } else { 0 };
        let rate = asset.sample_rate as f32;
        BandLimited {
            cutoff_hz,
            left: build_band_limited_asset(&asset, 0, cutoff_hz, rate),
            right: build_band_limited_asset(&asset, right, cutoff_hz, rate),
        }
    });
    Some(Derived {
        request,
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
}

/// Builds `process` installed, so a test can prove they arrive.
#[cfg(test)]
pub(crate) static INSTALLED_BUILDS: AtomicU64 = AtomicU64::new(0);

/// Worker threads alive, so a test can prove `destroy` joins its own.
#[cfg(test)]
pub(crate) static LIVE_WORKERS: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

/// The `sampler-derive` thread: parks while idle; `process` unparks it
/// after leaving a new request, `destroy` after setting `shutdown`.
pub(crate) fn derive_worker(shared: Arc<DeriveShared>) {
    #[cfg(test)]
    LIVE_WORKERS.fetch_add(1, Ordering::Relaxed);
    loop {
        shared.results.collect_retired();
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        let Some(request) = lock(&shared.request).take() else {
            std::thread::park();
            continue;
        };
        let source = lock(&shared.source).clone();
        match source {
            Some((generation, asset)) if generation == request.generation => {
                let waiting = || lock(&shared.request).is_some();
                if let Some(derived) = build_derived(request, &asset, &waiting) {
                    shared.results.offer(Box::new(derived));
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
        let Ok(handle) = std::thread::Builder::new()
            .name("sampler-derive".to_string())
            .spawn(move || derive_worker(derive))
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
