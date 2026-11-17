//! The Slicer's slice table as the plugin owns it: the settings (`sample_asset::SliceTable`,
//! saved in `clap.state`), resolving them on the main thread against the sample and its
//! ranked onsets (each start snapped back to a zero crossing), the base key written once per
//! sample, handing the result to `process` through a `Mailbox` tagged with the asset
//! generation, and `com.slimphonic.sampler.slices`. Owns no playback (S4c reads
//! `PlayedSlices`) and no onset detection (`derive`).

use crate::derive::lock;
use crate::note_names::names_signature;
use crate::{AudioState, Plugin, Shared};
use clap_abi::*;
use clap_plugin_support::{request_callback, request_process};
use sample_asset::{
    zero_crossing_near, CrossingSearch, OnsetPoint, SampleAsset, SliceMethod, SliceTable,
    MAX_SLICES, SLICE_SNAP_WINDOW_SECS,
};
use std::sync::atomic::{AtomicU32, Ordering};

/// What a resolve reads besides the table, onsets and sample: when one of them moves, the
/// table is resolved again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolveInputs {
    sample_tempo: f32,
    play_start: f32,
    play_end: f32,
    slicer: bool,
    remove_dc: bool,
}

impl ResolveInputs {
    pub(crate) fn of(params: &crate::params::Params) -> Self {
        Self {
            sample_tempo: params.sample_tempo.get(),
            play_start: params.play_start.get(),
            play_end: params.play_end.get(),
            slicer: params.slicer_mode(),
            remove_dc: params.remove_dc.get() >= 0.5,
        }
    }
}

/// The inputs of the last resolve, as atomics, so `process` and a flush compare them without
/// a lock. Written by the main thread only; a torn read only asks for one resolve too many.
pub(crate) struct ResolvedFor {
    sample_tempo: AtomicF32,
    play_start: AtomicF32,
    play_end: AtomicF32,
    /// Bit 0 Slicer mode, bit 1 Remove DC.
    flags: AtomicU32,
}

impl ResolvedFor {
    pub(crate) fn new() -> Self {
        Self {
            sample_tempo: AtomicF32::new(f32::NAN),
            play_start: AtomicF32::new(f32::NAN),
            play_end: AtomicF32::new(f32::NAN),
            flags: AtomicU32::new(0),
        }
    }

    fn flags_of(inputs: &ResolveInputs) -> u32 {
        u32::from(inputs.slicer) | u32::from(inputs.remove_dc) << 1
    }

    fn store(&self, inputs: &ResolveInputs) {
        self.sample_tempo.set(inputs.sample_tempo);
        self.play_start.set(inputs.play_start);
        self.play_end.set(inputs.play_end);
        self.flags.store(Self::flags_of(inputs), Ordering::Relaxed);
    }

    fn matches(&self, inputs: &ResolveInputs) -> bool {
        self.sample_tempo.get().to_bits() == inputs.sample_tempo.to_bits()
            && self.play_start.get().to_bits() == inputs.play_start.to_bits()
            && self.play_end.get().to_bits() == inputs.play_end.to_bits()
            && self.flags.load(Ordering::Relaxed) == Self::flags_of(inputs)
    }
}

/// One slice as a note-on will play it: fractions of the edit-applied, unstretched sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PlayedSlice {
    /// The stored point snapped back to a zero crossing.
    pub(crate) start: f32,
    /// The next slice's start, or Play End.
    pub(crate) end: f32,
    /// Linear, from the slice's dB.
    pub(crate) gain: f32,
    /// Semitones.
    pub(crate) pitch: f32,
    pub(crate) reverse: bool,
}

/// Each key's slice, `NO_SLICE` for none.
const NO_SLICE: u8 = u8::MAX;

/// A resolved table on its way to `process`, and installed there: fixed-size, so a note-on
/// reads one entry and nothing in it is freed on the audio thread.
#[derive(Debug, PartialEq)]
pub(crate) struct PlayedSlices {
    /// The `AudioState::asset_generation` it was resolved for.
    pub(crate) generation: u64,
    slices: [PlayedSlice; MAX_SLICES],
    count: usize,
    by_key: [u8; 128],
}

impl PlayedSlices {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.count
    }

    /// The slice `key` plays, if any.
    pub(crate) fn for_key(&self, key: u8) -> Option<&PlayedSlice> {
        let index = *self.by_key.get(usize::from(key))?;
        self.slices[..self.count].get(usize::from(index))
    }
}

/// What the last resolve gave, for `get_slices`.
#[derive(Default)]
struct LastResolve {
    generation: u64,
    info: ClapSamplerSlicesInfo,
    slices: Vec<ClapSamplerSlice>,
}

/// Main-thread slice state, behind `Shared::slices`.
#[derive(Default)]
pub(crate) struct SliceMain {
    /// What the user set, plus the base key the plugin picks once per sample.
    pub(crate) table: SliceTable,
    last: LastResolve,
    /// A generation's DC offset of its raw mono sum, measured once.
    dc: Option<(u64, f32)>,
}

impl SliceMain {
    /// The keys the last resolve gave a slice, with each slice's number from 1, in order.
    pub(crate) fn named_keys(&self) -> impl Iterator<Item = (i16, usize)> + '_ {
        (self.last.slices.iter().enumerate())
            .filter(|(_, slice)| (0..128).contains(&slice.key))
            .map(|(i, slice)| (slice.key as i16, i + 1))
    }

    fn dc_of(&mut self, generation: u64, asset: &SampleAsset) -> f32 {
        match self.dc {
            Some((g, dc)) if g == generation => dc,
            _ => {
                let data = asset.raw_data();
                let mean =
                    data.iter().map(|&s| f64::from(s)).sum::<f64>() / data.len().max(1) as f64;
                self.dc = Some((generation, mean as f32));
                mean as f32
            }
        }
    }
}

/// `frame` moved back to the nearest zero crossing of `asset`'s raw mono sum less `dc`,
/// at most `window` frames; read over that window alone.
fn snap_back(asset: &SampleAsset, dc: f32, frame: usize, window: usize) -> usize {
    let channels = usize::from(asset.channels).max(1);
    // One frame before the window, so its first frame has the sample before it.
    let base = frame.saturating_sub(window + 1);
    let raw = &asset.raw_data()[base * channels..(frame + 1) * channels];
    let mono = onsets::mono_of(raw, channels);
    base + zero_crossing_near(&mono, dc, frame - base, window, CrossingSearch::Backward)
}

impl Shared {
    /// The table's settings as `SliceTable::to_bytes` writes them. Main thread.
    pub(crate) fn slice_settings(&self) -> Vec<u8> {
        lock(&self.slices).table.to_bytes()
    }

    /// Replaces the settings from `bytes`, resolves them and hands them to `process`; `false`,
    /// nothing changed, unless every value reads as valid. Main thread.
    pub(crate) fn set_slice_settings(&self, bytes: &[u8]) -> bool {
        let (table, dropped) = SliceTable::from_bytes(bytes);
        if dropped > 0 {
            return false;
        }
        lock(&self.slices).table = table;
        self.publish_slices();
        true
    }

    /// Resolves the table for `generation`'s raw `asset`: the ranked onsets when the
    /// Onsets method in Slicer mode needs them (asking the worker when they are not there:
    /// until then Play Start alone, a provisional table), each start snapped back, the base
    /// key written at the first complete resolve in Slicer mode. Main thread.
    pub(crate) fn resolve_slices(&self, generation: u64, asset: &SampleAsset) -> Box<PlayedSlices> {
        #[cfg(test)]
        self.resolves.fetch_add(1, Ordering::Relaxed);
        let inputs = ResolveInputs::of(&self.params);
        let mut main = lock(&self.slices);
        let wants_onsets = inputs.slicer && main.table.method() == SliceMethod::Onsets;
        let onsets = self.derive.onsets_for(generation);
        let provisional = wants_onsets && onsets.is_none();
        if provisional {
            self.want_onsets(generation);
        }
        let points: &[OnsetPoint] = onsets.as_deref().map_or(&[], |v| v);
        let frames = asset.frame_count();
        let rate = asset.sample_rate.max(1);
        let resolved = main.table.resolve(
            points,
            frames as f32 / rate as f32,
            inputs.sample_tempo,
            inputs.play_start,
            inputs.play_end,
        );
        if inputs.slicer
            && !provisional
            && main.table.base_key().is_none()
            && !resolved.slices.is_empty()
        {
            main.table.set_base_key(Some(resolved.base_key));
        }

        let dc = if inputs.remove_dc {
            main.dc_of(generation, asset)
        } else {
            0.0
        };
        let window = (SLICE_SNAP_WINDOW_SECS * rate as f32).round() as usize;
        let mut starts = [0.0f32; MAX_SLICES];
        let mut previous: Option<usize> = None;
        for (start, slice) in starts.iter_mut().zip(&resolved.slices) {
            *start = slice.start;
            if frames == 0 {
                continue;
            }
            // Floor: the snapped start is never later than the stored point.
            let from = ((f64::from(slice.start) * frames as f64) as usize).min(frames - 1);
            // Never back past the slice before.
            let room = previous.map_or(window, |p| window.min(from.saturating_sub(p + 1)));
            let snapped = snap_back(asset, dc, from, room);
            previous = Some(snapped);
            *start = (snapped as f64 / frames as f64) as f32;
        }

        let count = resolved.slices.len().min(MAX_SLICES);
        let mut played = Box::new(PlayedSlices {
            generation,
            slices: [PlayedSlice::default(); MAX_SLICES],
            count,
            by_key: [NO_SLICE; 128],
        });
        let mut reported = Vec::with_capacity(count);
        for (i, slice) in resolved.slices.iter().take(count).enumerate() {
            let end = if i + 1 < count {
                starts[i + 1]
            } else {
                slice.end
            };
            played.slices[i] = PlayedSlice {
                start: starts[i],
                end,
                gain: decibel::db_to_gain(slice.gain_db),
                pitch: slice.pitch,
                reverse: slice.reverse,
            };
            if let Some(key) = slice.key {
                played.by_key[usize::from(key)] = i as u8;
            }
            reported.push(ClapSamplerSlice {
                point: slice.start,
                start: starts[i],
                end,
                key: slice.key.map_or(-1, i32::from),
                gain_db: slice.gain_db,
                pitch: slice.pitch,
                reverse: slice.reverse,
                manual: slice.manual,
                active: slice.active,
            });
        }
        main.last = LastResolve {
            generation,
            info: ClapSamplerSlicesInfo {
                count: count as u32,
                over_max: resolved.over_max as u32,
                keys_over_127: resolved.keys_over_127 as u32,
                base_key: u32::from(resolved.base_key),
                provisional,
            },
            slices: reported,
        };
        self.resolved_for.store(&inputs);
        let names = names_signature(inputs.slicer, main.named_keys().map(|(key, _)| key));
        drop(main);
        self.report_note_names(names);
        played
    }

    /// Resolves the table for the sample `process` has or is about to get and hands it over,
    /// then asks the host to process, so a sleeping Sampler installs it at once. Main thread.
    pub(crate) fn publish_slices(&self) {
        let Some((generation, asset)) = lock(&self.derive.source).clone() else {
            return;
        };
        let played = self.resolve_slices(generation, &asset);
        self.slice_install.collect_retired();
        self.slice_install.offer(played);
        // SAFETY: the host outlives the plugin; `[thread-safe]`.
        unsafe { request_process(self.host.load(Ordering::Relaxed)) };
    }

    /// Asks the worker for `generation`'s ranked onsets. Main thread.
    fn want_onsets(&self, generation: u64) {
        self.derive.want_onsets(generation);
        if let Some(worker) = self.worker_thread.get() {
            worker.unpark();
        }
    }

    /// Any thread: when the params a resolve reads moved since the last one, asks for
    /// `on_main_thread` (once) to resolve again.
    pub(crate) fn request_resolve_if_stale(&self) {
        if !self.resolved_for.matches(&ResolveInputs::of(&self.params))
            && !self.slices_callback_pending.swap(true, Ordering::AcqRel)
        {
            // SAFETY: the host outlives the plugin; `[thread-safe]`.
            unsafe { request_callback(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Main thread: resolves again when the params moved, or when a provisional table's
    /// onsets have arrived.
    pub(crate) fn refresh_slices(&self) {
        self.slices_callback_pending.store(false, Ordering::Release);
        let stale_inputs = !self.resolved_for.matches(&ResolveInputs::of(&self.params));
        let onsets_arrived = {
            let main = lock(&self.slices);
            main.last.info.provisional && self.derive.onsets_for(main.last.generation).is_some()
        };
        if stale_inputs || onsets_arrived {
            self.publish_slices();
        }
    }

    /// Audio thread, at block start: takes a resolved table. One for the installed sample
    /// replaces the installed table; one for an older sample is retired; one for a sample
    /// whose swap has not been taken yet waits for it (`AudioState::slices_waiting`). Moves
    /// only. `true` when something was retired for the main thread to free.
    pub(crate) fn install_slices(&self, audio: &mut AudioState) -> bool {
        let Some(new) = self.slice_install.take() else {
            return false;
        };
        let retired = match new.generation.cmp(&audio.asset_generation) {
            std::cmp::Ordering::Equal => Some(std::mem::replace(&mut audio.slices, new)),
            std::cmp::Ordering::Less => Some(new),
            std::cmp::Ordering::Greater => audio.slices_waiting.replace(new),
        };
        match retired {
            Some(old) => {
                self.slice_install.retire(old);
                true
            }
            None => false,
        }
    }
}

// com.slimphonic.sampler.slices

unsafe extern "C" fn slices_get_settings(
    plugin: *const ClapPlugin,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let bytes = Plugin::shared_of(plugin).slice_settings();
        if !out.is_null() {
            let n = bytes.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
        }
        bytes.len() as u32
    })
}

unsafe extern "C" fn slices_set_settings(
    plugin: *const ClapPlugin,
    bytes: *const u8,
    len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if bytes.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(bytes, len as usize);
        Plugin::shared_of(plugin).set_slice_settings(bytes)
    })
}

unsafe extern "C" fn slices_get_slices(
    plugin: *const ClapPlugin,
    info: *mut ClapSamplerSlicesInfo,
    out: *mut ClapSamplerSlice,
    capacity: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let main = lock(&Plugin::shared_of(plugin).slices);
        *info = main.last.info;
        if !out.is_null() {
            let n = main.last.slices.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(main.last.slices.as_ptr(), out, n);
        }
        true
    })
}

unsafe extern "C" fn slices_get_onsets(
    plugin: *const ClapPlugin,
    out: *mut ClapSamplerOnset,
    capacity: u32,
) -> i32 {
    clap_abi::ffi_guard(-1, || {
        let shared = Plugin::shared_of(plugin);
        let Some(generation) = lock(&shared.derive.source).as_ref().map(|(g, _)| *g) else {
            return 0;
        };
        let Some(onsets) = shared.derive.onsets_for(generation) else {
            shared.want_onsets(generation);
            return -1;
        };
        if !out.is_null() {
            for (slot, onset) in (0..capacity as usize).zip(onsets.iter()) {
                *out.add(slot) = ClapSamplerOnset {
                    position: onset.position,
                    strength: onset.strength,
                };
            }
        }
        onsets.len().min(i32::MAX as usize) as i32
    })
}

pub(crate) static SAMPLER_SLICES_EXT: ClapPluginSamplerSlices = ClapPluginSamplerSlices {
    get_settings: slices_get_settings,
    set_settings: slices_set_settings,
    get_slices: slices_get_slices,
    get_onsets: slices_get_onsets,
};
