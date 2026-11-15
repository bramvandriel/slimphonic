//! Handing a new sample to `process`: the `SamplerSwap` that carries asset, voice pool,
//! generation and resolved slice table over the `Shared::swap` mailbox and back for the main
//! thread to free, and the voice pool built for it. Owns neither decoding (`sample_source`)
//! nor the derive worker (`derive`) nor resolving (`slices`).

use crate::derive::lock;
use crate::derive::{build_derived, DeriveRequest, Derived, RATIO_ONE};
use crate::params::{Params, MAX_POLYPHONY};
use crate::slices::PlayedSlices;
use crate::{AudioState, Shared};
use resampling::{SincBank, VoicePool};
use sample_asset::SampleAsset;
use sample_asset::SliceMethod;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A new sample on its way from `state_load` (main thread) to `process`
/// through `Shared::swap`, with a voice pool built for it off the audio
/// thread; after the swap the same box carries the replaced asset and
/// pool back, to be freed on the main thread.
pub(crate) struct SamplerSwap {
    /// See `DeriveShared` for this `Arc`'s ownership chain.
    pub(crate) asset: Arc<SampleAsset>,
    pub(crate) voice_pool: VoicePool,
    /// The new `AudioState::asset_generation`.
    pub(crate) generation: u64,
    /// On the way in, a Slicer's mirrored build (`None` in Playback mode); on the way back,
    /// the derived data built for the replaced asset, freed with it on the main thread.
    pub(crate) derived: Option<Box<Derived>>,
    /// The table resolved for this sample, so a note in the first block plays its slices; on
    /// the way back, the table it replaced.
    pub(crate) slices: Box<PlayedSlices>,
    /// `None` on the way in; on the way back, the table a waiting one made stale: this
    /// swap's own (a `set` for this sample overtook it) or one for an older sample.
    pub(crate) superseded_slices: Option<Box<PlayedSlices>>,
}

/// Live `SamplerSwap`s, so a test can prove none leak.
#[cfg(test)]
pub(crate) static LIVE_SWAPS: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
impl Drop for SamplerSwap {
    fn drop(&mut self) {
        LIVE_SWAPS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A voice pool that never reallocates: `MAX_POLYPHONY` sounding voices and as many fading
/// ones (Slicer mode's fading steals, C2), limited to `polyphony`. With fading steals off
/// (Playback mode) the extra room is never used: a steal cuts at the limit as before. Built off
/// the audio thread.
pub(crate) fn new_voice_pool(
    sample_rate: f64,
    polyphony: usize,
    bank: &Arc<SincBank>,
    keep_tempo: bool,
) -> VoicePool {
    let mut pool = VoicePool::with_fading_room(MAX_POLYPHONY as usize, sample_rate as f32);
    pool.set_sinc_bank(Some(bank.clone()));
    pool.set_active_limit(polyphony);
    // One stretcher per voice that may sound while Keys keep tempo is on (the pool caps them at
    // `KEEP_TEMPO_VOICES`); the scratch and the
    // common latency are there either way, so a voice started before a restart still lines up.
    pool.enable_keep_tempo(
        sample_rate.round() as u32,
        if keep_tempo { polyphony } else { 0 },
    );
    pool
}

impl AudioState {
    /// Installs `swap`'s asset and pool, leaving the replaced ones in
    /// `swap` for the caller to retire. Swaps and field writes only: no
    /// allocation, no free.
    pub(crate) fn install(&mut self, swap: &mut SamplerSwap, params: &Params) {
        std::mem::swap(&mut self.asset, &mut swap.asset);
        std::mem::swap(&mut self.voice_pool, &mut swap.voice_pool);
        std::mem::swap(&mut self.asset_generation, &mut swap.generation);
        // Built for the old asset: goes back with it.
        std::mem::swap(&mut self.derived, &mut swap.derived);
        std::mem::swap(&mut self.slices, &mut swap.slices);
        // A table waiting for this sample was resolved after the one the swap carries (C1).
        let generation = self.asset_generation;
        if let Some(waiting) = self.slices_waiting.take_if(|w| w.generation <= generation) {
            swap.superseded_slices = Some(if waiting.generation == generation {
                std::mem::replace(&mut self.slices, waiting)
            } else {
                waiting
            });
        }
        self.requested = None;
        self.voice_pool.set_sample_rate(self.sample_rate as f32);
        self.voice_pool_capacity = params.polyphony_limit();
        self.voice_pool.set_active_limit(self.voice_pool_capacity);
    }
}

impl Shared {
    /// Installs a pending new sample, if `process`/`activate` may take one.
    /// Audio-thread state; the caller holds `audio`.
    pub(crate) fn install_pending_swap(&self, audio: &mut AudioState) -> bool {
        let Some(mut swap) = self.swap.take() else {
            return false;
        };
        audio.install(&mut swap, &self.params);
        self.swap.retire(swap);
        true
    }

    /// Hands a newly decoded sample to `process`, with its slice table resolved. Main thread.
    pub(crate) fn offer_asset(&self, mut asset: SampleAsset) {
        self.params.edit_toggles().apply(&mut asset);
        let asset = Arc::new(asset);
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        // The worker's clone first, so a request for this generation always
        // finds its asset.
        *lock(&self.derive.source) = Some((generation, asset.clone()));
        // A Sampler slicing by onsets has them before its first block (and an export's);
        // every other one pays for the detector only when it is asked for (C10).
        if self.params.slicer_mode() && lock(&self.slices).table.method() == SliceMethod::Onsets {
            self.derive.find_onsets(generation);
        }
        let slices = self.resolve_slices(generation, &asset);
        // A Slicer has its mirror from its first block (and an export's), so a reversed slice
        // is reversed from frame 0 (C3): unstretched, since the song's tempo is the audio
        // thread's to know; a stretch is asked for at the first block's end as on any build.
        let slicer_request = DeriveRequest {
            generation,
            toggles: self.params.edit_toggles(),
            cutoff_hz: None,
            ratio_q: RATIO_ONE,
            keep_onsets: false,
            slicer_mode: true,
        };
        // Unstretched, so never abandoned.
        let derived = if self.params.slicer_mode() {
            build_derived(slicer_request, &asset, &|| false).map(Box::new)
        } else {
            None
        };
        #[cfg(test)]
        LIVE_SWAPS.fetch_add(1, Ordering::Relaxed);
        self.swap.offer(Box::new(SamplerSwap {
            asset,
            voice_pool: new_voice_pool(
                self.sample_rate(),
                self.params.polyphony_limit(),
                &self.sinc_bank,
                self.params.keep_tempo_active(),
            ),
            generation,
            derived,
            slices,
            superseded_slices: None,
        }));
    }
}
