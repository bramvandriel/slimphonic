//! The bundled Sampler, a CLAP instrument in Rust built on
//! `crates/resampling`/`sample_asset`. No native GUI: every parameter is
//! reachable through `clap.params`, a sample is loaded through
//! `clap.state`, and a short default sine tone plays until one is. Raw
//! ABI structs come from `crates/clap_abi`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap sampler
//!
//! Real-time safety: every parameter is a plain atomic read fresh each
//! block. A new sample is decoded on the main thread (`state_load`) and
//! handed to `process` through an `rt_handoff::Mailbox`; the replaced one
//! comes back to `on_main_thread` to be freed, so `process` never
//! allocates or frees for it (see `Shared`). Whole-sample work
//! (the edit toggles' rescan, the cubic path's band-limited copies) runs
//! on a per-instance `sampler-derive` worker thread and reaches `process`
//! through a second `Mailbox` (see `DeriveShared`).
//! `clap.note-ports`/`clap.voice-info` are implemented honestly even
//! though Slimphonic's host only partly exercises them: voice-info reports
//! the Polyphony setting against the pool's fixed capacity, and a change
//! reaches the host's `changed` on the main thread (see
//! `Shared::report_voice_info`).

use resampling::{
    anti_alias_cutoff_hz, band_limited_copy, AdsrParams, InterpolationQuality, SincBank, VoicePool,
};
use rt_handoff::Mailbox;
use sample_asset::{
    LoopMode, LoopSettings, LoopedSampleSource, MarkerSet, NormalizeMode, SampleAsset,
    SampleAssetChannel, SampleEdits,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use stretch::{stretch_offline, StretchInput, TimeMap};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;
use clap_plugin_support::{
    apply_f64_values, does_nothing, ext, ext_lookup, host_extension, note_events, param_values,
    read_f64_values, request_callback, returns_true, stream_read_exact, stream_write_all,
    transport_tempo, write_c_string, Instance, LatencyCell, NoteEvent, NoteMatch, ParamSpec,
    PluginInfo, PluginLatency, PluginParams,
};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// Parameter identity: a flat list.

const PARAM_ROOT_KEY: u32 = 0;
const PARAM_KEYBOARD_TRACKING: u32 = 1;
const PARAM_COARSE_TUNE: u32 = 2;
const PARAM_FINE_TUNE: u32 = 3;
const PARAM_INTERP_QUALITY: u32 = 4;
const PARAM_POLYPHONY: u32 = 5;
// Names match `ADSR_PARAM_NAMES` in `src/ui/widgets.rs` exactly, so the
// generic instrument editor shows the ADSR knob cluster.
const PARAM_ATTACK: u32 = 6;
const PARAM_ATTACK_TENSION: u32 = 7;
const PARAM_HOLD: u32 = 8;
const PARAM_DECAY: u32 = 9;
const PARAM_DECAY_TENSION: u32 = 10;
const PARAM_SUSTAIN: u32 = 11;
const PARAM_RELEASE: u32 = 12;
const PARAM_RELEASE_TENSION: u32 = 13;
const PARAM_LOOP_MODE: u32 = 14;
const PARAM_LOOP_START: u32 = 15;
const PARAM_LOOP_END: u32 = 16;
const PARAM_LOOP_CROSSFADE: u32 = 17;
const PARAM_REVERSE: u32 = 18;
const PARAM_SWAP_STEREO: u32 = 19;
const PARAM_REMOVE_DC: u32 = 20;
const PARAM_NORMALIZE_MODE: u32 = 21;
const PARAM_OUTPUT_GAIN: u32 = 22;
/// Fraction (0..1) of the edit-applied sample a note starts from. Read once
/// at note-on into that voice's playhead.
const PARAM_PLAY_START: u32 = 23;
/// Shows/hides the AHDSR cluster and actually enables envelope shaping;
/// off gives every voice a fixed minimal-click gate envelope. See
/// `Params::envelope_params`.
const PARAM_ENVELOPE_ACTIVE: u32 = 24;
/// Fraction (0..1) of the edit-applied sample where a note stops sounding.
const PARAM_PLAY_END: u32 = 25;
const PARAM_STRETCH: u32 = 26;
const PARAM_SAMPLE_TEMPO: u32 = 27;
const PARAM_KEEP_ONSETS: u32 = 28;
const PARAM_KEYS_KEEP_TEMPO: u32 = 29;
/// How the envelope's Decay and Release fall: 0 linear, 1 exponential
/// (`resampling::Fall`).
const PARAM_ENVELOPE_CURVE: u32 = 30;
/// Milliseconds a note waits before it starts at all, sample and envelope
/// together (SFZ's `delay`, `VoicePool::delay_newest`).
const PARAM_START_DELAY: u32 = 31;
const PARAM_COUNT: u32 = 32;

/// A hard ceiling against runaway CPU from pathological input, not a
/// default anyone reaches; not exposed in the Sampler's panel.
const MAX_POLYPHONY: f64 = 128.0;
/// High enough that ordinary playing never notices, well below
/// `MAX_POLYPHONY`.
const DEFAULT_POLYPHONY: f64 = 64.0;

fn interp_quality_from_param(v: f32) -> InterpolationQuality {
    match v.round() as i64 {
        0 => InterpolationQuality::None,
        2 => InterpolationQuality::Sinc,
        _ => InterpolationQuality::Cubic,
    }
}

fn loop_mode_from_param(v: f32) -> LoopMode {
    match v.round() as i64 {
        1 => LoopMode::Forward,
        2 => LoopMode::PingPong,
        3 => LoopMode::UntilRelease,
        _ => LoopMode::Off,
    }
}

/// The largest usable crossfade for a loop of `loop_len` frames:
/// everything short of the whole loop. The tail and head windows only
/// collapse onto the same samples at `crossfade_len == loop_len`; an
/// earlier `loop_len / 2` cap silently discarded anything above 50%.
fn max_crossfade_len(loop_len: usize) -> usize {
    loop_len.saturating_sub(1)
}

fn normalize_mode_from_param(v: f32) -> Option<NormalizeMode> {
    match v.round() as i64 {
        1 => Some(NormalizeMode::Peak { target_dbfs: -0.1 }),
        2 => Some(NormalizeMode::Rms { target_dbfs: -18.0 }),
        _ => None,
    }
}

// Default built-in tone, used until a real sample is loaded.

const DEFAULT_TONE_SAMPLE_RATE: u32 = 48_000;
const DEFAULT_TONE_HZ: f32 = 440.0;
const DEFAULT_TONE_SECONDS: f32 = 1.0;

fn build_default_tone_asset() -> SampleAsset {
    let n = (DEFAULT_TONE_SAMPLE_RATE as f32 * DEFAULT_TONE_SECONDS) as usize;
    let data: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / DEFAULT_TONE_SAMPLE_RATE as f32;
            // A short fade-out so the one-shot doesn't end in a click.
            let fade_start = n - (DEFAULT_TONE_SAMPLE_RATE as usize / 20);
            let fade = if i > fade_start {
                1.0 - (i - fade_start) as f32 / (n - fade_start) as f32
            } else {
                1.0
            };
            (2.0 * std::f32::consts::PI * DEFAULT_TONE_HZ * t).sin() * 0.5 * fade
        })
        .collect();
    SampleAsset::new(1, DEFAULT_TONE_SAMPLE_RATE, data)
}

/// Loads any supported file, keeping mono mono (3+ channels keep the
/// first two): `audio_decode::decode_mono_or_stereo`, shared with the app.
fn load_audio_file(path: &str) -> Result<SampleAsset, String> {
    let decoded = audio_decode::decode_mono_or_stereo(std::path::Path::new(path))?;
    Ok(SampleAsset::new(
        decoded.channels,
        decoded.sample_rate,
        decoded.samples,
    ))
}

// Derived data: built off the audio thread by the `sampler-derive` worker

/// The anti-aliasing cutoff is quantized to 1/6-octave steps above this
/// floor, so the worker rebuilds about every two semitones of the highest
/// playing note, not on every pitch wobble.
const CUTOFF_FLOOR_HZ: f32 = 20.0;
const CUTOFF_STEPS_PER_OCTAVE: f32 = 6.0;

/// `cutoff_hz` rounded *down* to the 1/6-octave grid: the filter never
/// passes more than the exact cutoff would, so it never under-filters.
fn quantize_cutoff_down(cutoff_hz: f32) -> f32 {
    let cutoff_hz = cutoff_hz.max(CUTOFF_FLOOR_HZ);
    let steps = ((cutoff_hz / CUTOFF_FLOOR_HZ).log2() * CUTOFF_STEPS_PER_OCTAVE).floor();
    (CUTOFF_FLOOR_HZ * (steps / CUTOFF_STEPS_PER_OCTAVE).exp2()).min(cutoff_hz)
}

/// The edit toggles a derived asset is built for (the cached DC offset
/// and normalize gain excluded: those follow from the toggles).
#[derive(Clone, Copy, Debug, PartialEq)]
struct EditToggles {
    reverse: bool,
    swap_stereo: bool,
    remove_dc_offset: bool,
    normalize: Option<NormalizeMode>,
}

impl EditToggles {
    fn of(edits: &SampleEdits) -> Self {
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
    fn apply(self, asset: &mut SampleAsset) {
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
struct DeriveRequest {
    generation: u64,
    toggles: EditToggles,
    cutoff_hz: Option<f32>,
    /// The stretch ratio in 1/1024ths (`RATIO_ONE`: not stretched). The one
    /// hysteresis: a tempo change that rounds to the same value rebuilds
    /// nothing.
    ratio_q: u32,
    /// Keep each onset's attack unstretched; `false` whenever not stretched.
    keep_onsets: bool,
}

/// `DeriveRequest::ratio_q` for a ratio of 1, and the range a stretch
/// ratio is held to (0.25..=4, what `stretch_offline` accepts).
const RATIO_ONE: u32 = 1024;
const RATIO_MIN: u32 = 256;
const RATIO_MAX: u32 = 4096;

/// Filtered finite copies of each channel of the edit-applied signal,
/// each wrapped in an edit-free mono `SampleAsset` so `LoopedSampleSource`
/// loops over the filtered data with the same frame indices.
struct BandLimited {
    cutoff_hz: f32,
    left: SampleAsset,
    right: SampleAsset,
}

/// A finished build, handed to `process` through `DeriveShared::results`.
struct Derived {
    request: DeriveRequest,
    /// The edit-applied asset, caches computed.
    asset: SampleAsset,
    band: Option<BandLimited>,
    /// Where the unstretched frames landed in `asset`; `None` when not
    /// stretched.
    map: Option<TimeMap>,
}

fn build_band_limited_asset(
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
fn bake_edits(asset: &SampleAsset) -> Vec<f32> {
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
fn build_derived(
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
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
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
struct DeriveShared {
    /// The latest request. `process` only `try_lock`s it (a miss retries
    /// next block); the worker holds it only to copy the request out.
    request: Mutex<Option<DeriveRequest>>,
    /// The raw asset of the latest generation. Main thread and worker only.
    source: Mutex<Option<(u64, Arc<SampleAsset>)>>,
    /// Worker to `process`. The worker also frees what `process` retires
    /// (`collect_retired` before each build and before parking).
    results: Mailbox<Derived>,
    shutdown: AtomicBool,
}

/// Builds `process` installed, so a test can prove they arrive.
#[cfg(test)]
static INSTALLED_BUILDS: AtomicU64 = AtomicU64::new(0);

/// Worker threads alive, so a test can prove `destroy` joins its own.
#[cfg(test)]
static LIVE_WORKERS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The `sampler-derive` thread: parks while idle; `process` unparks it
/// after leaving a new request, `destroy` after setting `shutdown`.
fn derive_worker(shared: Arc<DeriveShared>) {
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

// Plugin state

/// One bucketed event within a block, kept in event-order alongside its
/// own sample offset (`AudioState::segments`) so the block renders
/// in offset-aligned segments: a note starts or stops at its exact
/// sample. At module scope so `segments` can live on `AudioState` and be
/// drained rather than reallocated every block.
enum Pending {
    // The note's normalized velocity, carried to the voice's gain.
    NoteOn {
        key: u8,
        note_id: i64,
        velocity: f32,
    },
    NoteOff(NoteMatch),
    Choke(NoteMatch),
}

/// The voices a host's address names. Voices carry a key and a note id but no
/// channel (one set of voices for the instrument), so the channel is not
/// matched.
fn addressed(note: NoteMatch) -> impl Fn(u8, i64) -> bool {
    move |key, note_id| {
        note.key.is_none_or(|k| k == key) && note.note_id.is_none_or(|id| i64::from(id) == note_id)
    }
}

/// Every parameter as an atomic: written by param events and
/// `params_flush` (either thread) and by `state_load` (main thread), read
/// fresh each block by `process` and by the main-thread getters.
struct Params {
    root_key: AtomicF32,
    keyboard_tracking: AtomicF32,
    coarse_tune: AtomicF32,
    fine_tune: AtomicF32,
    interp_quality: AtomicF32,
    polyphony: AtomicF32,
    attack: AtomicF32,
    attack_tension: AtomicF32,
    hold: AtomicF32,
    decay: AtomicF32,
    decay_tension: AtomicF32,
    sustain: AtomicF32,
    release: AtomicF32,
    release_tension: AtomicF32,
    loop_mode: AtomicF32,
    loop_start: AtomicF32,
    loop_end: AtomicF32,
    loop_crossfade: AtomicF32,
    reverse: AtomicF32,
    swap_stereo: AtomicF32,
    remove_dc: AtomicF32,
    normalize_mode: AtomicF32,
    output_gain_db: AtomicF32,
    play_start: AtomicF32,
    play_end: AtomicF32,
    envelope_active: AtomicF32,
    stretch: AtomicF32,
    sample_tempo: AtomicF32,
    keep_onsets: AtomicF32,
    keys_keep_tempo: AtomicF32,
    envelope_curve: AtomicF32,
    start_delay: AtomicF32,
}

/// C4 (MIDI 60), matching `TEST_NOTE` on the host side.
const DEFAULT_ROOT_KEY: f32 = 60.0;

/// Every parameter in id order: name, range, flags and default, the one
/// table `clap.params` and `Params::new` read.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Root Key", 0.0, 127.0, DEFAULT_ROOT_KEY as f64).stepped(),
    ParamSpec::new("Keyboard Tracking", 0.0, 1.0, 1.0).stepped(),
    ParamSpec::new("Coarse Tune", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::new("Fine Tune", -100.0, 100.0, 0.0),
    // 0=None (nearest-neighbor), 1=Cubic, 2=Sinc.
    ParamSpec::new("Interpolation", 0.0, 2.0, 2.0).stepped(),
    ParamSpec::new("Polyphony", 1.0, MAX_POLYPHONY, DEFAULT_POLYPHONY).stepped(),
    // Attack/Hold/Decay/Release in milliseconds (what the shared knob
    // cluster assumes), converted at the DSP boundary. The maxima (32s,
    // Hold 4s) are the knob curve's reference ceilings. The defaults play a
    // new sample as the Browser does: no fade in (the envelope's 1 ms
    // minimum), full level, and the shortest Release an exponential fall
    // plays without a click (`envelope::MIN_EXP_STAGE_SECS`, 10 ms).
    ParamSpec::new("Attack", 0.0, 32_000.0, 0.0),
    ParamSpec::new("Attack Tension", -1.0, 1.0, 0.0),
    ParamSpec::new("Hold", 0.0, 4_000.0, 0.0),
    ParamSpec::new("Decay", 0.0, 32_000.0, 2.0),
    ParamSpec::new("Decay Tension", -1.0, 1.0, 0.0),
    ParamSpec::new("Sustain", 0.0, 1.0, 1.0),
    ParamSpec::new("Release", 0.0, 32_000.0, 10.0),
    ParamSpec::new("Release Tension", -1.0, 1.0, 0.0),
    // 0=Off, 1=Forward, 2=PingPong, 3=UntilRelease.
    ParamSpec::new("Loop Mode", 0.0, 3.0, 0.0).stepped(),
    // A normalized fraction of the loaded sample's length, since a fixed
    // CLAP range can't depend on which sample is loaded.
    ParamSpec::new("Loop Start", 0.0, 1.0, 0.0),
    ParamSpec::new("Loop End", 0.0, 1.0, 1.0),
    ParamSpec::new("Loop Crossfade", 0.0, 1.0, 0.0),
    ParamSpec::new("Reverse", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Swap Stereo", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Remove DC Offset", 0.0, 1.0, 0.0).stepped(),
    // 0=Off, 1=Peak (-0.1dBFS), 2=RMS (-18dBFS), fixed targets.
    ParamSpec::new("Normalize", 0.0, 2.0, 0.0).stepped(),
    ParamSpec::new("Output Gain", -12.0, 6.0, 0.0),
    ParamSpec::new("Play Start", 0.0, 1.0, 0.0),
    ParamSpec::new("Envelope", 0.0, 1.0, 1.0).stepped(),
    ParamSpec::new("Play End", 0.0, 1.0, 1.0),
    // Play the sample at the song's tempo, given the tempo it was made at.
    ParamSpec::new("Stretch", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Sample Tempo", 40.0, 300.0, 120.0),
    ParamSpec::new("Keep Onsets", 0.0, 1.0, 1.0).stepped(),
    // With Stretch on, every key plays at the song tempo at its own pitch (adds latency).
    ParamSpec::new("Keys Keep Tempo", 0.0, 1.0, 0.0).stepped(),
    // Exponential by default: how sampled sounds die away.
    ParamSpec::new("Envelope Curve", 0.0, 1.0, 1.0).stepped(),
    // Hold's knob curve over a 1 s ceiling.
    ParamSpec::new("Start Delay", 0.0, 1_000.0, 0.0),
];

impl Params {
    fn new() -> Self {
        let default = |id: u32| AtomicF32::new(PARAM_SPECS[id as usize].default as f32);
        Self {
            root_key: default(PARAM_ROOT_KEY),
            keyboard_tracking: default(PARAM_KEYBOARD_TRACKING),
            coarse_tune: default(PARAM_COARSE_TUNE),
            fine_tune: default(PARAM_FINE_TUNE),
            interp_quality: default(PARAM_INTERP_QUALITY),
            polyphony: default(PARAM_POLYPHONY),
            attack: default(PARAM_ATTACK),
            attack_tension: default(PARAM_ATTACK_TENSION),
            hold: default(PARAM_HOLD),
            decay: default(PARAM_DECAY),
            decay_tension: default(PARAM_DECAY_TENSION),
            sustain: default(PARAM_SUSTAIN),
            release: default(PARAM_RELEASE),
            release_tension: default(PARAM_RELEASE_TENSION),
            loop_mode: default(PARAM_LOOP_MODE),
            loop_start: default(PARAM_LOOP_START),
            loop_end: default(PARAM_LOOP_END),
            loop_crossfade: default(PARAM_LOOP_CROSSFADE),
            reverse: default(PARAM_REVERSE),
            swap_stereo: default(PARAM_SWAP_STEREO),
            remove_dc: default(PARAM_REMOVE_DC),
            normalize_mode: default(PARAM_NORMALIZE_MODE),
            output_gain_db: default(PARAM_OUTPUT_GAIN),
            play_start: default(PARAM_PLAY_START),
            play_end: default(PARAM_PLAY_END),
            envelope_active: default(PARAM_ENVELOPE_ACTIVE),
            stretch: default(PARAM_STRETCH),
            sample_tempo: default(PARAM_SAMPLE_TEMPO),
            keep_onsets: default(PARAM_KEEP_ONSETS),
            keys_keep_tempo: default(PARAM_KEYS_KEEP_TEMPO),
            envelope_curve: default(PARAM_ENVELOPE_CURVE),
            start_delay: default(PARAM_START_DELAY),
        }
    }

    /// The frames a note waits before it starts, at `sample_rate`.
    fn start_delay_frames(&self, sample_rate: f64) -> usize {
        (self.start_delay.get().max(0.0) as f64 / 1000.0 * sample_rate).round() as usize
    }
    /// Keys keep tempo only works on a stretched sample.
    fn keep_tempo_active(&self) -> bool {
        self.stretch.get() >= 0.5 && self.keys_keep_tempo.get() >= 0.5
    }

    /// How many voices may sound at once, from `PARAM_POLYPHONY`.
    fn polyphony_limit(&self) -> usize {
        self.polyphony
            .get()
            .round()
            .clamp(1.0, MAX_POLYPHONY as f32) as usize
    }

    /// `AdsrParams` is in seconds; the params are stored in milliseconds
    /// (what the shared knob cluster assumes), converted here.
    fn envelope_params(&self) -> AdsrParams {
        if self.envelope_active.get() < 0.5 {
            // Envelope off: near-instant attack, full sustain. Release is never
            // reached (note-off is sent ungated), so a note-off can't choke the
            // sample early; it plays to its end.
            return AdsrParams {
                delay_secs: 0.0,
                fall: resampling::Fall::Linear,
                attack_secs: 0.001,
                attack_tension: 0.0,
                hold_secs: 0.0,
                decay_secs: 0.001,
                decay_tension: 0.0,
                sustain_level: 1.0,
                release_secs: 0.005,
                release_tension: 0.0,
            };
        }
        AdsrParams {
            delay_secs: 0.0,
            fall: if self.envelope_curve.get() >= 0.5 {
                resampling::Fall::Exponential
            } else {
                resampling::Fall::Linear
            },
            attack_secs: self.attack.get().max(0.0) / 1000.0,
            attack_tension: self.attack_tension.get(),
            hold_secs: self.hold.get().max(0.0) / 1000.0,
            decay_secs: self.decay.get().max(0.0) / 1000.0,
            decay_tension: self.decay_tension.get(),
            sustain_level: self.sustain.get().clamp(0.0, 1.0),
            release_secs: self.release.get().max(0.0) / 1000.0,
            release_tension: self.release_tension.get(),
        }
    }

    /// The edit toggles as the params currently set them.
    fn edit_toggles(&self) -> EditToggles {
        EditToggles {
            reverse: self.reverse.get() >= 0.5,
            swap_stereo: self.swap_stereo.get() >= 0.5,
            remove_dc_offset: self.remove_dc.get() >= 0.5,
            normalize: normalize_mode_from_param(self.normalize_mode.get()),
        }
    }

    /// The current value of param `id`.
    fn value(&self, id: u32) -> Option<f64> {
        Some(match id {
            PARAM_ROOT_KEY => self.root_key.get() as f64,
            PARAM_KEYBOARD_TRACKING => self.keyboard_tracking.get() as f64,
            PARAM_COARSE_TUNE => self.coarse_tune.get() as f64,
            PARAM_FINE_TUNE => self.fine_tune.get() as f64,
            PARAM_INTERP_QUALITY => self.interp_quality.get() as f64,
            PARAM_POLYPHONY => self.polyphony.get() as f64,
            PARAM_ATTACK => self.attack.get() as f64,
            PARAM_ATTACK_TENSION => self.attack_tension.get() as f64,
            PARAM_HOLD => self.hold.get() as f64,
            PARAM_DECAY => self.decay.get() as f64,
            PARAM_DECAY_TENSION => self.decay_tension.get() as f64,
            PARAM_SUSTAIN => self.sustain.get() as f64,
            PARAM_RELEASE => self.release.get() as f64,
            PARAM_RELEASE_TENSION => self.release_tension.get() as f64,
            PARAM_LOOP_MODE => self.loop_mode.get() as f64,
            PARAM_LOOP_START => self.loop_start.get() as f64,
            PARAM_LOOP_END => self.loop_end.get() as f64,
            PARAM_LOOP_CROSSFADE => self.loop_crossfade.get() as f64,
            PARAM_REVERSE => self.reverse.get() as f64,
            PARAM_SWAP_STEREO => self.swap_stereo.get() as f64,
            PARAM_REMOVE_DC => self.remove_dc.get() as f64,
            PARAM_NORMALIZE_MODE => self.normalize_mode.get() as f64,
            PARAM_OUTPUT_GAIN => self.output_gain_db.get() as f64,
            PARAM_PLAY_START => self.play_start.get() as f64,
            PARAM_PLAY_END => self.play_end.get() as f64,
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.get() as f64,
            PARAM_STRETCH => self.stretch.get() as f64,
            PARAM_SAMPLE_TEMPO => self.sample_tempo.get() as f64,
            PARAM_KEEP_ONSETS => self.keep_onsets.get() as f64,
            PARAM_KEYS_KEEP_TEMPO => self.keys_keep_tempo.get() as f64,
            PARAM_ENVELOPE_CURVE => self.envelope_curve.get() as f64,
            PARAM_START_DELAY => self.start_delay.get() as f64,
            _ => return None,
        })
    }

    fn set_value(&self, id: u32, value: f64) {
        let v = value as f32;
        match id {
            PARAM_ROOT_KEY => self.root_key.set(v),
            PARAM_KEYBOARD_TRACKING => self.keyboard_tracking.set(v),
            PARAM_COARSE_TUNE => self.coarse_tune.set(v),
            PARAM_FINE_TUNE => self.fine_tune.set(v),
            PARAM_INTERP_QUALITY => self.interp_quality.set(v),
            PARAM_POLYPHONY => self.polyphony.set(v),
            PARAM_ATTACK => self.attack.set(v),
            PARAM_ATTACK_TENSION => self.attack_tension.set(v),
            PARAM_HOLD => self.hold.set(v),
            PARAM_DECAY => self.decay.set(v),
            PARAM_DECAY_TENSION => self.decay_tension.set(v),
            PARAM_SUSTAIN => self.sustain.set(v),
            PARAM_RELEASE => self.release.set(v),
            PARAM_RELEASE_TENSION => self.release_tension.set(v),
            PARAM_LOOP_MODE => self.loop_mode.set(v),
            PARAM_LOOP_START => self.loop_start.set(v),
            PARAM_LOOP_END => self.loop_end.set(v),
            PARAM_LOOP_CROSSFADE => self.loop_crossfade.set(v),
            PARAM_REVERSE => self.reverse.set(v),
            PARAM_SWAP_STEREO => self.swap_stereo.set(v),
            PARAM_REMOVE_DC => self.remove_dc.set(v),
            PARAM_NORMALIZE_MODE => self.normalize_mode.set(v),
            PARAM_OUTPUT_GAIN => self.output_gain_db.set(v),
            PARAM_PLAY_START => self.play_start.set(v),
            PARAM_PLAY_END => self.play_end.set(v),
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.set(v),
            PARAM_STRETCH => self.stretch.set(v),
            PARAM_SAMPLE_TEMPO => self.sample_tempo.set(v),
            PARAM_KEEP_ONSETS => self.keep_onsets.set(v),
            PARAM_KEYS_KEEP_TEMPO => self.keys_keep_tempo.set(v),
            PARAM_ENVELOPE_CURVE => self.envelope_curve.set(v.round().clamp(0.0, 1.0)),
            PARAM_START_DELAY => self.start_delay.set(v.max(0.0)),
            _ => {}
        }
    }
}

/// A new sample on its way from `state_load` (main thread) to `process`
/// through `Shared::swap`, with a voice pool built for it off the audio
/// thread; after the swap the same box carries the replaced asset and
/// pool back, to be freed on the main thread.
struct SamplerSwap {
    /// See `DeriveShared` for this `Arc`'s ownership chain.
    asset: Arc<SampleAsset>,
    voice_pool: VoicePool,
    /// The new `AudioState::asset_generation`.
    generation: u64,
    /// `None` on the way in; on the way back, the derived data built for
    /// the replaced asset, freed with it on the main thread.
    derived: Option<Box<Derived>>,
}

/// Live `SamplerSwap`s, so a test can prove none leak.
#[cfg(test)]
static LIVE_SWAPS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
impl Drop for SamplerSwap {
    fn drop(&mut self) {
        LIVE_SWAPS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What both threads touch: atomics, a `Mutex` only the main thread
/// locks, and the handoff mailbox.
struct Shared {
    params: Params,
    /// The rate `activate` last got (`f64` bits), for main-thread callers.
    sample_rate_bits: AtomicU64,
    /// The path last loaded, persisted by `clap.state`; `None` while
    /// playing the default tone or raw PCM. Main thread only.
    sample_path: Mutex<Option<String>>,
    swap: Mailbox<SamplerSwap>,
    /// Main thread only: the last generation handed out.
    next_generation: AtomicU64,
    /// The host, for `request_callback` and its `clap.voice-info`.
    host: AtomicPtr<ClapHost>,
    /// The latency `clap.latency` reports: Keys keep tempo's while it is on with Stretch, else 0.
    latency: LatencyCell,
    /// What Keys keep tempo costs at the rate `activate` last got.
    keep_tempo_latency: AtomicU32,
    /// `activate` has run: a latency change asks the host to restart only from then on.
    activated: AtomicBool,
    /// The host's `clap.voice-info`, looked up in `init`; null if it has
    /// none.
    host_voice_info: AtomicPtr<ClapHostVoiceInfo>,
    /// The voice count the host last got, from `get` or `changed`.
    reported_voice_count: AtomicU32,
    /// A callback is requested to report a voice-count change, so
    /// `process` doesn't ask again every block until it runs.
    voice_info_callback_pending: AtomicBool,
    derive: Arc<DeriveShared>,
    /// The Sinc kernels every voice pool reads, built once with the instance (main thread).
    sinc_bank: Arc<SincBank>,
    /// The worker, for `process` to unpark; set once in `init`.
    worker_thread: OnceLock<std::thread::Thread>,
    /// Main thread only: joined when `Shared` drops (in `destroy`).
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.value(id)
    }

    fn set_value(&self, id: u32, value: f64) {
        self.params.set_value(id, value)
    }

    /// `flush` may run on the audio thread, so a Polyphony change is
    /// reported from `on_main_thread`.
    fn after_flush_or_load(&self) {
        self.request_voice_info_report();
        self.sync_latency();
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_ROOT_KEY => format!("{}", value.round() as i32),
            PARAM_KEYBOARD_TRACKING
            | PARAM_REVERSE
            | PARAM_SWAP_STEREO
            | PARAM_REMOVE_DC
            | PARAM_ENVELOPE_ACTIVE
            | PARAM_STRETCH
            | PARAM_KEEP_ONSETS
            | PARAM_KEYS_KEEP_TEMPO => if value >= 0.5 { "On" } else { "Off" }.to_string(),
            PARAM_COARSE_TUNE => format!("{:+} st", value.round() as i32),
            PARAM_FINE_TUNE => format!("{value:+.0} ct"),
            PARAM_INTERP_QUALITY => ["None", "Cubic", "Sinc"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_POLYPHONY => format!("{}", value.round() as i32),
            PARAM_ATTACK | PARAM_HOLD | PARAM_DECAY | PARAM_RELEASE | PARAM_START_DELAY => {
                format!("{value:.1} ms")
            }
            PARAM_ENVELOPE_CURVE => if value >= 0.5 { "Exp" } else { "Lin" }.to_string(),
            PARAM_ATTACK_TENSION | PARAM_DECAY_TENSION | PARAM_RELEASE_TENSION => {
                format!("{value:+.2}")
            }
            PARAM_SUSTAIN => format!("{:.0}%", value * 100.0),
            PARAM_LOOP_MODE => ["Off", "Forward", "Ping-Pong", "Until Release"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_LOOP_START | PARAM_LOOP_END | PARAM_LOOP_CROSSFADE | PARAM_PLAY_START
            | PARAM_PLAY_END => {
                format!("{:.1}%", value * 100.0)
            }
            PARAM_NORMALIZE_MODE => ["Off", "Peak", "RMS"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_OUTPUT_GAIN => format!("{value:+.1} dB"),
            PARAM_SAMPLE_TEMPO => format!("{value:.1} BPM"),
            _ => return None,
        })
    }
}

/// The worker is stopped and joined before the rest of the instance is
/// freed.
impl Drop for Shared {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl Shared {
    fn sample_rate(&self) -> f64 {
        f64::from_bits(self.sample_rate_bits.load(Ordering::Relaxed))
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// The raw asset as loaded (edit toggles of the time applied). See
    /// `DeriveShared` for this `Arc`'s ownership chain.
    asset: Arc<SampleAsset>,
    voice_pool: VoicePool,
    /// The `PARAM_POLYPHONY` limit the pool is set to, checked once per
    /// block.
    voice_pool_capacity: usize,
    /// Changes whenever `asset` is replaced; a derived build is only
    /// installed for the generation it was built from.
    asset_generation: u64,
    /// The latest build installed for this generation: the edit-applied
    /// asset and, for the cubic path, the band-limited copies. Until the
    /// first one arrives `process` renders `asset` directly (and the
    /// cubic path unfiltered); after that, a newer build replaces it
    /// only when it arrives, so a toggle or a higher note keeps the old
    /// state for the few milliseconds a build takes.
    derived: Option<Box<Derived>>,
    /// The request last left for the worker and not yet satisfied; a build
    /// is installed only if it matches.
    requested: Option<DeriveRequest>,
    /// The last positive song tempo the host's transport gave; `None`
    /// before any, when nothing stretches.
    song_tempo: Option<f64>,
    /// Builds this instance installed, so a test can count them.
    #[cfg(test)]
    installed_builds: u64,
    /// Per-block scratch for `plugin_process` -- persisted and fully
    /// drained (never reallocated) each call. `segments` holds
    /// `(time, arrival order, event)`, so an unstable in-place sort keeps
    /// same-time events in order.
    segments: Vec<(u32, u32, Pending)>,
    finished_notes: Vec<(u32, u8, i64)>,
    /// Voices that finished in one segment, before they get a time.
    finished_voices: Vec<(u8, i64)>,
}

/// Starting capacities for `AudioState`'s scratch `Vec`s, so they don't
/// grow on a first busy block.
const SEGMENTS_CAPACITY: usize = 512;
const FINISHED_CAPACITY: usize = MAX_POLYPHONY as usize * 2;

/// A voice pool that never reallocates: storage for `MAX_POLYPHONY`
/// voices, limited to `polyphony`. Built off the audio thread.
fn new_voice_pool(
    sample_rate: f64,
    polyphony: usize,
    bank: &Arc<SincBank>,
    keep_tempo: bool,
) -> VoicePool {
    let mut pool = VoicePool::new(MAX_POLYPHONY as usize, sample_rate as f32);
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
    /// What `process` renders with now: the edit toggles, the band-limit
    /// cutoff, the stretch ratio and whether it keeps onsets.
    fn current_key(&self) -> (EditToggles, Option<f32>, u32, bool) {
        match &self.derived {
            Some(d) => (
                d.request.toggles,
                d.band.as_ref().map(|b| b.cutoff_hz),
                d.request.ratio_q,
                d.request.keep_onsets,
            ),
            None => (EditToggles::of(&self.asset.edits), None, RATIO_ONE, false),
        }
    }

    /// The stretch ratio the params and the song tempo call for, in
    /// 1/1024ths: the sample's tempo over the song's, so a sample made at
    /// a slower tempo than the song plays shorter.
    fn wanted_ratio_q(&self, params: &Params) -> u32 {
        match self.song_tempo {
            Some(song) if params.stretch.get() >= 0.5 => {
                let ratio = params.sample_tempo.get() as f64 / song;
                ((ratio * RATIO_ONE as f64).round() as u32).clamp(RATIO_MIN, RATIO_MAX)
            }
            _ => RATIO_ONE,
        }
    }

    /// A fraction of the unstretched sample as a fraction of the playing
    /// asset.
    fn played_fraction(&self, p: f32) -> f32 {
        match self.derived.as_ref().and_then(|d| d.map.as_ref()) {
            Some(map) => map.map_fraction(p as f64) as f32,
            None => p,
        }
    }

    /// Applies one note event now. Finished voices (a choke's) land in
    /// `finished_voices` for the caller to time.
    fn apply(&mut self, params: &Params, pending: Pending) {
        match pending {
            Pending::NoteOn {
                key,
                note_id,
                velocity,
            } => {
                let ratio = self.playback_ratio_for_note(params, key as i32);
                let envelope = params.envelope_params();
                // Read once at note-on; a later change doesn't move a playing
                // voice.
                let start_frame = self
                    .markers(params)
                    .regions(self.render_asset().frame_count())
                    .0
                    .start as f64;
                if params.keep_tempo_active() {
                    // The playhead moves by the sample-rate ratio alone, whatever the key.
                    let tempo_speed = self.asset.sample_rate as f32 / self.sample_rate as f32;
                    self.voice_pool.note_on_keep_tempo(
                        key,
                        note_id,
                        ratio,
                        envelope,
                        start_frame,
                        velocity,
                        tempo_speed,
                    );
                } else {
                    self.voice_pool.note_on_at(
                        key,
                        note_id,
                        ratio,
                        envelope,
                        start_frame,
                        velocity,
                    );
                }
                let delay = params.start_delay_frames(self.sample_rate);
                if delay > 0 {
                    self.voice_pool.delay_newest(key, delay);
                }
            }
            // Ungated whenever Envelope is off, so a note-off never chokes the
            // sample early; the release point is still recorded for
            // `LoopMode::UntilRelease`.
            Pending::NoteOff(note) => self
                .voice_pool
                .note_off_where(params.envelope_active.get() >= 0.5, addressed(note)),
            Pending::Choke(note) => self
                .voice_pool
                .choke_where(addressed(note), &mut self.finished_voices),
        }
    }

    /// The tuning ratio combined with the ratio between the asset's native
    /// rate and the session rate, so a 44.1kHz sample in a 48kHz session
    /// isn't ~9% sharp. `resampling` is deliberately rate-agnostic.
    fn playback_ratio_for_note(&self, params: &Params, key: i32) -> f32 {
        let tuning_ratio = resampling::playback_ratio(
            key,
            params.root_key.get().round() as i32,
            params.keyboard_tracking.get() >= 0.5,
            params.coarse_tune.get().round(),
            params.fine_tune.get(),
        );
        let sample_rate_ratio = self.asset.sample_rate as f32 / self.sample_rate as f32;
        tuning_ratio * sample_rate_ratio
    }

    /// The asset that actually plays: the derived copy once installed.
    fn render_asset(&self) -> &SampleAsset {
        self.derived.as_ref().map_or(&*self.asset, |d| &d.asset)
    }

    /// The marker params as fractions, clamped against the playing asset
    /// (a fixed CLAP range can't depend on which sample is loaded).
    fn markers(&self, params: &Params) -> MarkerSet {
        MarkerSet {
            play_start: self.played_fraction(params.play_start.get()),
            play_end: self.played_fraction(params.play_end.get()),
            loop_start: self.played_fraction(params.loop_start.get()),
            loop_end: self.played_fraction(params.loop_end.get()),
        }
        .clamped(self.render_asset().frame_count())
    }

    /// Loop settings and play region in real frames of the playing asset.
    fn loop_settings(&self, params: &Params) -> LoopSettings {
        let frame_count = self.render_asset().frame_count();
        if frame_count == 0 {
            return LoopSettings::default();
        }
        let mode = loop_mode_from_param(params.loop_mode.get());
        let (play, (start, end)) = self.markers(params).regions(frame_count);
        let loop_len = end - start;
        let crossfade = ((params.loop_crossfade.get().clamp(0.0, 1.0) as f64 * loop_len as f64)
            as usize)
            .min(max_crossfade_len(loop_len));
        LoopSettings {
            mode,
            start,
            end,
            crossfade_len: crossfade,
            play_end: play.end,
        }
    }

    /// Installs `swap`'s asset and pool, leaving the replaced ones in
    /// `swap` for the caller to retire. Swaps and field writes only: no
    /// allocation, no free.
    fn install(&mut self, swap: &mut SamplerSwap, params: &Params) {
        std::mem::swap(&mut self.asset, &mut swap.asset);
        std::mem::swap(&mut self.voice_pool, &mut swap.voice_pool);
        std::mem::swap(&mut self.asset_generation, &mut swap.generation);
        // Built for the old asset: goes back with it.
        std::mem::swap(&mut self.derived, &mut swap.derived);
        self.requested = None;
        self.voice_pool.set_sample_rate(self.sample_rate as f32);
        self.voice_pool_capacity = params.polyphony_limit();
        self.voice_pool.set_active_limit(self.voice_pool_capacity);
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = DEFAULT_TONE_SAMPLE_RATE as f64;
    let asset = Arc::new(build_default_tone_asset());
    let sinc_bank = Arc::new(SincBank::new(8));
    Instance::new(
        host,
        Shared {
            params: Params::new(),
            sample_rate_bits: AtomicU64::new(sample_rate.to_bits()),
            sample_path: Mutex::new(None),
            swap: Mailbox::new(),
            next_generation: AtomicU64::new(0),
            host: AtomicPtr::new(host as *mut ClapHost),
            latency: LatencyCell::new(0),
            keep_tempo_latency: AtomicU32::new(0),
            activated: AtomicBool::new(false),
            host_voice_info: AtomicPtr::new(std::ptr::null_mut()),
            reported_voice_count: AtomicU32::new(DEFAULT_POLYPHONY as u32),
            voice_info_callback_pending: AtomicBool::new(false),
            sinc_bank: sinc_bank.clone(),
            derive: Arc::new(DeriveShared {
                request: Mutex::new(None),
                source: Mutex::new(Some((0, asset.clone()))),
                results: Mailbox::new(),
                shutdown: AtomicBool::new(false),
            }),
            worker_thread: OnceLock::new(),
            worker: Mutex::new(None),
        },
        AudioState {
            sample_rate,
            asset,
            voice_pool: new_voice_pool(sample_rate, DEFAULT_POLYPHONY as usize, &sinc_bank, false),
            voice_pool_capacity: DEFAULT_POLYPHONY as usize,
            asset_generation: 0,
            derived: None,
            requested: None,
            song_tempo: None,
            #[cfg(test)]
            installed_builds: 0,
            segments: Vec::with_capacity(SEGMENTS_CAPACITY),
            finished_notes: Vec::with_capacity(FINISHED_CAPACITY),
            finished_voices: Vec::with_capacity(FINISHED_CAPACITY),
        },
    )
}

impl Shared {
    /// The latency the params ask for: every voice sounds that far behind its key while Keys
    /// keep tempo is on with Stretch, so the host can compensate; none otherwise.
    fn wanted_latency(&self) -> u32 {
        if self.params.keep_tempo_active() {
            self.keep_tempo_latency.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    /// Any thread: publishes a changed latency and asks the host to restart so it reads it
    /// (and `activate` builds the stretchers).
    fn sync_latency(&self) {
        let wanted = self.wanted_latency();
        if self.activated.load(Ordering::Relaxed) {
            // SAFETY: the host outlives the plugin.
            unsafe {
                self.latency
                    .publish(self.host.load(Ordering::Relaxed), wanted)
            };
        } else {
            self.latency.set(wanted);
        }
    }

    /// Looks up the host's `clap.voice-info`. Main thread, from `init`.
    fn query_host_voice_info(&self) {
        // SAFETY: the host outlives the plugin; `get_extension` may be
        // called from `init` on.
        let ext = unsafe {
            host_extension::<ClapHostVoiceInfo>(
                self.host.load(Ordering::Relaxed),
                CLAP_EXT_VOICE_INFO,
            )
        };
        self.host_voice_info.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostVoiceInfo as *mut ClapHostVoiceInfo
            }),
            Ordering::Relaxed,
        );
    }

    /// What `clap.voice-info.get` answers: the Polyphony setting out of a
    /// pool built for `MAX_POLYPHONY`. Voices are matched by key, not
    /// note id, so overlapping notes on one key aren't supported.
    fn voice_info(&self) -> ClapVoiceInfo {
        ClapVoiceInfo {
            voice_count: self.params.polyphony_limit() as u32,
            voice_capacity: MAX_POLYPHONY as u32,
            flags: 0,
        }
    }

    /// Any thread: if Polyphony no longer matches what the host was told,
    /// asks for `on_main_thread` (once) to tell it. `changed` itself is
    /// `[main-thread]`.
    fn request_voice_info_report(&self) {
        let count = self.params.polyphony_limit() as u32;
        if count != self.reported_voice_count.load(Ordering::Relaxed)
            && !self
                .voice_info_callback_pending
                .swap(true, Ordering::AcqRel)
        {
            // SAFETY: the host outlives the plugin; `[thread-safe]`.
            unsafe { request_callback(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Main thread: calls the host's `changed` if Polyphony moved since
    /// the host last heard.
    fn report_voice_info(&self) {
        self.voice_info_callback_pending
            .store(false, Ordering::Release);
        let count = self.params.polyphony_limit() as u32;
        if self.reported_voice_count.swap(count, Ordering::Relaxed) == count {
            return;
        }
        let ext = self.host_voice_info.load(Ordering::Relaxed);
        if !ext.is_null() {
            // SAFETY: from the host's `get_extension`, alive as long as
            // the host; this is the main thread.
            unsafe { ((*ext).changed)(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Starts the `sampler-derive` worker. Main thread, from `init`.
    fn start_worker(&self) -> bool {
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
    fn stop_worker(&self) {
        self.derive.shutdown.store(true, Ordering::Release);
        if let Some(handle) = lock(&self.worker).take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }

    /// Audio thread, at block start: installs a finished build if it is
    /// the one last asked for, for the installed asset; otherwise hands it
    /// straight back, unused. No allocation, no free.
    fn install_derived(&self, audio: &mut AudioState) {
        let results = &self.derive.results;
        let Some(new) = results.take() else {
            return;
        };
        if new.request.generation == audio.asset_generation && Some(new.request) == audio.requested
        {
            audio.requested = None;
            #[cfg(test)]
            {
                INSTALLED_BUILDS.fetch_add(1, Ordering::Relaxed);
                audio.installed_builds += 1;
            }
            // A voice already sounding keeps its musical place in the new
            // length: old frame to unstretched frame to new frame.
            let old_map = audio.derived.as_ref().and_then(|d| d.map.as_ref());
            let old_len = audio.render_asset().frame_count();
            if old_len != new.asset.frame_count() || old_map != new.map.as_ref() {
                let new_map = new.map.as_ref();
                let loop_settings = audio.loop_settings(&self.params);
                let looped = LoopedSampleSource {
                    asset: audio.derived.as_ref().map_or(&*audio.asset, |d| &d.asset),
                    channel: 0,
                    loop_settings,
                };
                audio.voice_pool.retime(
                    |raw, anchor| looped.wrapped_index(raw.round() as i64, anchor) as f64,
                    |frame| {
                        let unstretched = old_map.map_or(frame, |m| m.unmap_frame(frame));
                        new_map.map_or(unstretched, |m| m.map_frame(unstretched))
                    },
                );
            }
            if let Some(old) = audio.derived.replace(new) {
                results.retire(old);
            }
        } else {
            results.retire(new);
        }
    }

    /// Audio thread, at block end: asks the worker for the edit toggles
    /// the params now set and, on the cubic path above the root pitch, the
    /// band-limit cutoff the fastest voice needs, unless that is already
    /// installed or asked for. A cutoff no longer needed is kept, so notes
    /// stopping don't trigger a rebuild. A busy request slot retries next
    /// block.
    fn request_derive(&self, audio: &mut AudioState, quality: InterpolationQuality) {
        let (have_toggles, have_cutoff, have_ratio, have_onsets) = audio.current_key();
        let needed_cutoff = if quality == InterpolationQuality::Cubic {
            audio
                .voice_pool
                .max_active_playback_ratio()
                .filter(|&ratio| ratio > 1.0)
                .map(|ratio| {
                    quantize_cutoff_down(anti_alias_cutoff_hz(ratio, audio.sample_rate as f32))
                })
        } else {
            None
        };
        let ratio_q = audio.wanted_ratio_q(&self.params);
        let want = DeriveRequest {
            generation: audio.asset_generation,
            toggles: self.params.edit_toggles(),
            cutoff_hz: needed_cutoff.or(have_cutoff),
            ratio_q,
            keep_onsets: ratio_q != RATIO_ONE && self.params.keep_onsets.get() >= 0.5,
        };
        let have = (have_toggles, have_cutoff, have_ratio, have_onsets);
        if (want.toggles, want.cutoff_hz, want.ratio_q, want.keep_onsets) == have {
            // Already rendering it; a build still in flight is now stale.
            audio.requested = None;
            return;
        }
        if audio.requested == Some(want) {
            return;
        }
        let mut slot = match self.derive.request.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        *slot = Some(want);
        drop(slot);
        audio.requested = Some(want);
        if let Some(worker) = self.worker_thread.get() {
            worker.unpark();
        }
    }

    /// Installs a pending new sample, if `process`/`activate` may take one.
    /// Audio-thread state; the caller holds `audio`.
    fn install_pending_swap(&self, audio: &mut AudioState) -> bool {
        let Some(mut swap) = self.swap.take() else {
            return false;
        };
        audio.install(&mut swap, &self.params);
        self.swap.retire(swap);
        true
    }

    /// Hands a newly decoded sample to `process`. Main thread.
    fn offer_asset(&self, mut asset: SampleAsset) {
        self.params.edit_toggles().apply(&mut asset);
        let asset = Arc::new(asset);
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        // The worker's clone first, so a request for this generation always
        // finds its asset.
        *lock(&self.derive.source) = Some((generation, asset.clone()));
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
            derived: None,
        }));
    }
}

// clap_plugin vtable

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        shared.query_host_voice_info();
        shared.start_worker()
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = Plugin::shared_of(plugin);
        let audio = Plugin::audio_of(plugin);
        audio.sample_rate = sample_rate.max(1.0);
        inst.sample_rate_bits
            .store(audio.sample_rate.to_bits(), Ordering::Relaxed);
        // A sample loaded before activation; main thread, so collected at once. Its pool was
        // built for the params of the time, so this one replaces it.
        inst.install_pending_swap(audio);
        inst.swap.collect_retired();
        audio.voice_pool_capacity = inst.params.polyphony_limit();
        audio.voice_pool = new_voice_pool(
            audio.sample_rate,
            audio.voice_pool_capacity,
            &inst.sinc_bank,
            inst.params.keep_tempo_active(),
        );
        inst.keep_tempo_latency
            .store(audio.voice_pool.keep_tempo_lead() as u32, Ordering::Relaxed);
        inst.latency.set(inst.wanted_latency());
        inst.activated.store(true, Ordering::Relaxed);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).voice_pool.reset();
    })
}

/// Moves `voices` to `notes` stamped `time`, while `notes` has room: a note-end
/// lost past it is better than an allocation in `process`.
fn collect_finished(voices: &mut Vec<(u8, i64)>, notes: &mut Vec<(u32, u8, i64)>, time: u32) {
    let room = notes.capacity() - notes.len();
    notes.extend(voices.drain(..).take(room).map(|(n, id)| (time, n, id)));
}

/// Sends a `CLAP_EVENT_NOTE_END` for `(note, note_id)` at `time`. A host
/// that tracks note ids matches on it; one that doesn't (this host sends
/// `-1`) falls back to `key`/`channel`.
unsafe fn send_note_end(out_events: *const ClapOutputEvents, time: u32, note: u8, note_id: i64) {
    if out_events.is_null() {
        return;
    }
    let ev = ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_NOTE_END,
            flags: 0,
        },
        note_id: note_id.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        port_index: 0,
        channel: 0,
        key: note as i16,
        velocity: 0.0,
    };
    let out = &*out_events;
    (out.try_push)(out_events, &ev.header as *const ClapEventHeader);
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_SLEEP: i32 = 4;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let params = &shared.params;
        let proc = &*process;
        let frame_count = proc.frames_count as usize;
        // A missing or non-positive tempo keeps the last good one.
        if let Some(tempo) = transport_tempo(process) {
            inst.song_tempo = Some(tempo);
        }

        // A sample `state_load` decoded on the main thread: installed by
        // swapping, and the replaced one handed back to be freed there.
        if shared.install_pending_swap(inst) {
            // `on_main_thread` frees the retired swap.
            Plugin::request_callback(plugin);
        }
        shared.install_derived(inst);

        // Polyphony: a limit on a pool built for `MAX_POLYPHONY`, so a change
        // never reallocates.
        let capacity = params.polyphony_limit();
        if capacity != inst.voice_pool_capacity {
            inst.voice_pool.set_active_limit(capacity);
            inst.voice_pool_capacity = capacity;
        }
        shared.request_voice_info_report();

        if proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        if output.channel_count < 2 || output.data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);
        out_l.fill(0.0);
        out_r.fill(0.0);

        // Bucket every event by sample offset so the block renders in
        // offset-aligned segments: a note starts or stops at its exact
        // sample. `inst.segments` is always fully drained below, so it's
        // already empty here on every call -- no separate clear needed.
        // Every param event is applied now, so every segment sees the
        // block's final param state.
        for (_, id, value) in param_values(proc.in_events) {
            params.set_value(id, value);
        }
        let mut order = 0u32;
        for (time, event) in note_events(proc.in_events) {
            let pending = match event {
                NoteEvent::On {
                    key,
                    note_id,
                    velocity,
                    ..
                } => Pending::NoteOn {
                    key,
                    note_id: note_id.map_or(-1, i64::from),
                    velocity: velocity as f32,
                },
                NoteEvent::Off(note) => Pending::NoteOff(note),
                NoteEvent::Choke(note) => Pending::Choke(note),
                NoteEvent::Expression { .. } | NoteEvent::Midi(_) => continue,
            };
            if inst.segments.len() < SEGMENTS_CAPACITY {
                order += 1;
                inst.segments.push((time, order, pending));
            } else {
                // Past the room for this block's events (no allocation in
                // `process`): applied at the block's start instead.
                inst.apply(params, pending);
                collect_finished(&mut inst.finished_voices, &mut inst.finished_notes, 0);
            }
        }
        // In place, no allocation (a stable sort may allocate a buffer).
        inst.segments
            .sort_unstable_by_key(|(time, order, _)| (*time, *order));

        shared.sync_latency();

        let interp_quality = interp_quality_from_param(params.interp_quality.get());
        let loop_settings = inst.loop_settings(params);

        let mut cursor = 0u32;
        // `(finish offset, note, note_id)` so `NOTE_END` carries the real
        // finish time.
        //
        // Both `segments` and `finished_notes` are moved out of `inst` here
        // (`mem::take`, leaving a fresh empty placeholder behind) rather
        // than borrowed in place: `render_segment` below takes `&mut inst`
        // as a whole, which the borrow checker can't reconcile with also
        // holding a live borrow into one of its own fields (e.g. a `Vec::
        // drain` iterator over `inst.segments`) across that same call. Fully
        // owning them locally for the rest of this function sidesteps that;
        // they're moved back into `inst` at the end, by then drained empty
        // again but with whatever capacity they grew to still intact -- the
        // property that actually matters for not reallocating next block.
        let mut segments = std::mem::take(&mut inst.segments);
        let mut finished_notes = std::mem::take(&mut inst.finished_notes);
        for (time, _, pending) in segments.drain(..) {
            let time = time.min(frame_count as u32);
            if time > cursor {
                render_segment(
                    inst,
                    interp_quality,
                    loop_settings,
                    out_l,
                    out_r,
                    cursor as usize,
                    time as usize,
                );
                collect_finished(&mut inst.finished_voices, &mut finished_notes, time);
            }
            inst.apply(params, pending);
            collect_finished(&mut inst.finished_voices, &mut finished_notes, time);
            cursor = time;
        }
        if (cursor as usize) < frame_count {
            render_segment(
                inst,
                interp_quality,
                loop_settings,
                out_l,
                out_r,
                cursor as usize,
                frame_count,
            );
            collect_finished(
                &mut inst.finished_voices,
                &mut finished_notes,
                frame_count as u32,
            );
        }

        for (time, note, note_id) in finished_notes.drain(..) {
            send_note_end(
                proc.out_events,
                time.min(frame_count.saturating_sub(1) as u32),
                note,
                note_id,
            );
        }

        let gain = db_to_linear(params.output_gain_db.get());
        if gain != 1.0 {
            for i in 0..frame_count {
                out_l[i] *= gain;
                out_r[i] *= gain;
            }
        }

        // Both fully drained by now; moved back so next block's growth (if
        // any) builds on today's capacity instead of starting from zero.
        inst.segments = segments;
        inst.finished_notes = finished_notes;
        shared.request_derive(inst, interp_quality);

        // No voice left: exact silence until the next note, so the host may
        // stop calling until then.
        if inst.voice_pool.active_voice_count() == 0 {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

/// Renders `[start, end)` for both channels from one shared playhead per
/// voice, appending finished voices to `finished_voices`. The cubic path
/// above the root pitch reads the installed band-limited copies (filtered
/// from the raw finite signal, never a looping source); until the worker
/// has built them it renders unfiltered. The fastest active voice's ratio
/// picks the shared cutoff; a slower voice gets a stricter cutoff than it
/// needs.
fn render_segment(
    inst: &mut AudioState,
    quality: InterpolationQuality,
    loop_settings: LoopSettings,
    out_l: &mut [f32],
    out_r: &mut [f32],
    start: usize,
    end: usize,
) {
    if start >= end {
        return;
    }
    let AudioState {
        asset,
        derived,
        voice_pool,
        finished_voices,
        ..
    } = inst;
    let render_asset = derived.as_ref().map_or(&**asset, |d| &d.asset);
    let right_channel = if render_asset.channels >= 2 { 1 } else { 0 };
    let max_ratio = voice_pool.max_active_playback_ratio().unwrap_or(1.0);
    let band = derived.as_ref().and_then(|d| d.band.as_ref());
    let out_l = &mut out_l[start..end];
    let out_r = &mut out_r[start..end];

    match band {
        Some(band) if quality == InterpolationQuality::Cubic && max_ratio > 1.0 => {
            let left = LoopedSampleSource {
                asset: &band.left,
                channel: 0,
                loop_settings,
            };
            let right = LoopedSampleSource {
                asset: &band.right,
                channel: 0,
                loop_settings,
            };
            voice_pool.render_stereo_and_collect_finished(
                &left,
                &right,
                InterpolationQuality::Cubic,
                out_l,
                out_r,
                finished_voices,
            );
        }
        _ => {
            let left = LoopedSampleSource {
                asset: render_asset,
                channel: 0,
                loop_settings,
            };
            let right = LoopedSampleSource {
                asset: render_asset,
                channel: right_channel,
                loop_settings,
            };
            voice_pool.render_stereo_and_collect_finished(
                &left,
                &right,
                quality,
                out_l,
                out_r,
                finished_voices,
            );
        }
    }
}

// clap.audio-ports: one stereo output, no input

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 0 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, "Output");
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port, CLAP dialect preferred, MIDI fallback

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 1 } else { 0 })
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if !is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Notes In");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.voice-info

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        let answer = shared.voice_info();
        // The host now knows this count; a `changed` for it would be noise.
        shared
            .reported_voice_count
            .store(answer.voice_count, Ordering::Relaxed);
        *info = answer;
        true
    })
}

static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};

// com.slimphonic.sampler.playhead

unsafe extern "C" fn sampler_playhead_get(
    plugin: *const ClapPlugin,
    out_position: *mut f32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let params = &Plugin::shared_of(plugin).params;
        let inst = Plugin::audio_of(plugin);
        let Some((raw_playhead, release_anchor)) = inst.voice_pool.newest_voice_playhead() else {
            return false;
        };
        let frame_count = inst.render_asset().frame_count();
        if frame_count == 0 {
            return false;
        }
        let loop_settings = inst.loop_settings(params);
        let source = LoopedSampleSource {
            asset: inst.render_asset(),
            channel: 0,
            loop_settings,
        };
        let wrapped = source.wrapped_index(raw_playhead.round() as i64, release_anchor);
        if wrapped < 0 || wrapped as usize >= frame_count {
            // Past the sample's real end (an UntilRelease tail that's fully
            // played out) — no meaningful position to show.
            return false;
        }
        if out_position.is_null() {
            return false;
        }
        // The panel draws fractions of the unstretched sample.
        let fraction = wrapped as f32 / frame_count as f32;
        *out_position = match inst.derived.as_ref().and_then(|d| d.map.as_ref()) {
            Some(map) => map.unmap_fraction(fraction as f64) as f32,
            None => fraction,
        };
        true
    })
}

static SAMPLER_PLAYHEAD_EXT: ClapPluginSamplerPlayhead = ClapPluginSamplerPlayhead {
    get: sampler_playhead_get,
};

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.state: magic+version, every param's f64 in id order,
// then the sample path (`u32` length + UTF-8; 0 = default tone).

const STATE_MAGIC: u32 = 0x534d_504c; // "SMPL"
const STATE_VERSION: u32 = 5;
/// Version 4 had the params before Envelope Curve and Start Delay, which
/// a load of one leaves at their defaults.
const STATE_VERSION_BEFORE_DELAY: u32 = 4;
const PARAM_COUNT_BEFORE_DELAY: u32 = PARAM_ENVELOPE_CURVE;

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let value = shared.params.value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        let path = shared.sample_path.lock().unwrap_or_else(|e| e.into_inner());
        let path_bytes = path.as_deref().unwrap_or("").as_bytes();
        if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes())
            || !stream_write_all(stream, path_bytes)
        {
            return false;
        }
        true
    })
}

/// The live in-session sample format `ClapInstrument::load_sample`
/// sends: `[frame_count: u32 LE][frame_count*2 interleaved f32]`, no
/// magic or params. Used whenever a `.wav` is dropped on a track, so
/// `state_load` must keep recognizing it. The host pre-resamples to the
/// session rate, so the asset's rate is the current session rate.
unsafe fn state_load_raw_pcm(inst: &Shared, stream: *const ClapIStream, frame_count: u32) -> bool {
    let frame_count = frame_count as usize;
    let mut byte_buf = vec![0u8; frame_count * 2 * 4];
    if !stream_read_exact(stream, &mut byte_buf) {
        return false;
    }
    let data: Vec<f32> = byte_buf
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect();
    let rate = inst.sample_rate().max(1.0) as u32;
    inst.offer_asset(SampleAsset::new(2, rate, data));
    *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = None;
    true
}

/// The longest sample path a state load accepts: far above any real one,
/// far below a corrupt length's gigabytes.
const MAX_STATE_PATH_BYTES: usize = 1 << 20;

/// `clap.state.load`, then a `request_process`: a sleeping sampler takes
/// the new sample from its mailbox at once, not at the next note.
unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let loaded = state_load_inner(plugin, stream);
        Plugin::request_process(plugin);
        loaded
    })
}

unsafe fn state_load_inner(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly while `process` runs: decodes here and hands
        // the result over through the mailbox, never touching `audio`.
        let inst = Plugin::shared_of(plugin);
        inst.swap.collect_retired();
        let mut first4 = [0u8; 4];
        if !stream_read_exact(stream, &mut first4) {
            return false;
        }
        let first_u32 = u32::from_le_bytes(first4);
        if first_u32 != STATE_MAGIC {
            return state_load_raw_pcm(inst, stream, first_u32);
        }
        let mut version_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut version_buf) {
            return false;
        }
        let version = u32::from_le_bytes(version_buf);
        // Everything is read before anything is applied, so a blob cut
        // short leaves the instance as it was.
        let values = match version {
            STATE_VERSION => read_f64_values::<Shared>(stream),
            STATE_VERSION_BEFORE_DELAY => (0..PARAM_COUNT_BEFORE_DELAY)
                .map(|_| {
                    let mut buf = [0u8; 8];
                    stream_read_exact(stream, &mut buf).then(|| f64::from_le_bytes(buf))
                })
                .collect(),
            _ => return false,
        };
        let Some(mut values) = values else {
            return false;
        };
        values.resize(PARAM_COUNT as usize, f64::NAN);
        let mut len_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut len_buf) {
            return false;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_STATE_PATH_BYTES {
            return false;
        }
        let path = if len > 0 {
            let mut path_buf = vec![0u8; len];
            if !stream_read_exact(stream, &mut path_buf) {
                return false;
            }
            let Ok(path) = String::from_utf8(path_buf) else {
                return false;
            };
            Some(path)
        } else {
            None
        };
        apply_f64_values(inst, &values);
        if let Some(path) = path {
            // A missing file must not fail the whole load: keep what's loaded
            // and remember the path for a later re-point.
            if let Ok(asset) = load_audio_file(&path) {
                inst.offer_asset(asset);
            }
            *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
        }
        // Main thread, so a loaded Polyphony is reported at once.
        inst.report_voice_info();
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_VOICE_INFO, ext(&VOICE_INFO_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_SAMPLER_PLAYHEAD, ext(&SAMPLER_PLAYHEAD_EXT)),
        ],
    )
}

/// Frees what `process` retired (see `Shared::install_pending_swap`) and
/// reports a voice-count change (see `Shared::request_voice_info_report`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        shared.swap.collect_retired();
        shared.report_voice_info();
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.sampler";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Sampler",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Sample playback instrument with loop points and non-destructive edits",
    features: &[c"instrument", c"sampler"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_crossfade_len_allows_almost_the_whole_loop_not_just_half() {
        // The old `loop_len / 2` cap silently discarded everything above
        // 50%; now up to (not including) the whole loop.
        assert_eq!(max_crossfade_len(8), 7);
        assert_eq!(max_crossfade_len(100), 99);
    }

    #[test]
    fn max_crossfade_len_never_reaches_the_full_loop_length() {
        // Exactly `loop_len` is the one genuinely degenerate case (see
        // this function's own doc comment) — must never be reachable.
        for loop_len in [0usize, 1, 2, 8, 1000] {
            assert!(
                max_crossfade_len(loop_len) < loop_len.max(1),
                "loop_len={loop_len}"
            );
        }
    }
}

#[cfg(test)]
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with notes
    /// and every param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates_with_tempo(
            &super::clap_entry,
            super::PLUGIN_ID,
            true,
            Some(120.0),
        );
    }

    /// A block of 5000 param events allocates nothing: the event list was
    /// built with its capacity and the rest is dropped.
    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &super::clap_entry,
            super::PLUGIN_ID,
            true,
            5000,
        );
    }
}

#[cfg(test)]
mod dense_note_tests {
    use super::*;
    use clap_test_host::{EventList, TestPlugin, TimedEvent};

    /// More note events than a block has room for (`SEGMENTS_CAPACITY`) are
    /// applied at the block's start, never pushed past the scratch list:
    /// `process` allocates and frees nothing, and the output stays finite.
    #[test]
    fn a_block_with_more_events_than_capacity_allocates_nothing() {
        const BLOCK: usize = 256;
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let events: Vec<TimedEvent> = (0..SEGMENTS_CAPACITY * 4)
            .map(|i| {
                let time = (i * BLOCK / (SEGMENTS_CAPACITY * 4)) as u32;
                let key = 36 + (i % 40) as i16;
                match i % 3 {
                    0 => TimedEvent::On(time, key, 0.8),
                    1 => TimedEvent::Choke(time, key - 1),
                    _ => TimedEvent::Off(time, key - 2),
                }
            })
            .collect();
        let list = EventList::new(&events);
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        for _ in 0..4 {
            plugin.process_events(None, &mut l, &mut r, &list);
        }
        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        for _ in 0..8 {
            plugin.process_events(None, &mut l, &mut r, &list);
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    }
}

#[cfg(test)]
mod thread_safety_tests {
    /// The shared baseline: params, state and latency from the main thread
    /// while `process` runs. The plugin's own handoff test below also
    /// loads samples.
    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            true,
            std::time::Duration::from_secs(1),
        );
    }
}

/// The sample handoff (`SamplerSwap` through `Shared::swap`) driven
/// through the real C ABI, with a stub host.
#[cfg(test)]
mod handoff_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;

    /// Tests that count `LIVE_SWAPS` run one at a time.
    pub(crate) static SERIAL: Mutex<()> = Mutex::new(());

    static CALLBACK_REQUESTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn host_get_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }
    unsafe extern "C" fn host_noop(_: *const ClapHost) {}
    unsafe extern "C" fn host_request_callback(_: *const ClapHost) {
        CALLBACK_REQUESTS.fetch_add(1, Ordering::Relaxed);
    }

    fn stub_host() -> Box<ClapHost> {
        Box::new(ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: host_get_extension,
            request_restart: host_noop,
            request_process: host_noop,
            request_callback: host_request_callback,
        })
    }

    /// A created, activated, processing plugin; `destroy` on drop.
    struct Plugin {
        ptr: *const ClapPlugin,
        _host: Box<ClapHost>,
    }
    unsafe impl Send for Plugin {}
    unsafe impl Sync for Plugin {}

    impl Plugin {
        fn new() -> Self {
            let host = stub_host();
            unsafe {
                let factory = (clap_entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
                    as *const ClapPluginFactory;
                let ptr = ((*factory).create_plugin)(factory, &*host, PLUGIN_ID.as_ptr());
                assert!(!ptr.is_null());
                assert!(((*ptr).init)(ptr));
                assert!(((*ptr).activate)(ptr, 48_000.0, 1, 512));
                assert!(((*ptr).start_processing)(ptr));
                Self { ptr, _host: host }
            }
        }

        /// One block of `frames` with note-ons for `keys` at offset 0;
        /// returns both output channels.
        fn process(&self, frames: usize, keys: &[i16]) -> (Vec<f32>, Vec<f32>) {
            let mut l = vec![0.0f32; frames];
            let mut r = vec![0.0f32; frames];
            self.process_into(&mut l, &mut r, keys);
            (l, r)
        }

        /// `process` into caller-owned buffers (no allocation here).
        fn process_into(&self, l: &mut [f32], r: &mut [f32], keys: &[i16]) {
            let mut notes: [ClapEventNote; 4] =
                std::array::from_fn(|_| note_event(CLAP_EVENT_NOTE_ON, 0));
            let count = keys.len().min(notes.len());
            for (note, &key) in notes.iter_mut().zip(keys) {
                note.key = key;
            }
            self.process_events(l, r, &notes[..count]);
        }

        /// `process` with the given note events (on, off, choke), all at
        /// offset 0. No allocation here.
        fn process_events(&self, l: &mut [f32], r: &mut [f32], notes: &[ClapEventNote]) {
            self.process_events_out(l, r, notes, std::ptr::null());
        }

        /// The note-ends the plugin sent in one block of `notes`, as `(key, note id)`.
        fn note_ends(&self, notes: &[ClapEventNote]) -> Vec<(i16, i32)> {
            unsafe extern "C" fn try_push(
                list: *const ClapOutputEvents,
                header: *const ClapEventHeader,
            ) -> bool {
                let ends = &mut *((*list).ctx as *mut Vec<(i16, i32)>);
                if (*header).event_type == CLAP_EVENT_NOTE_END {
                    let ev = &*(header as *const ClapEventNote);
                    ends.push((ev.key, ev.note_id));
                }
                true
            }
            let mut ends = Vec::new();
            let out = ClapOutputEvents {
                ctx: &mut ends as *mut Vec<(i16, i32)> as *mut c_void,
                try_push,
            };
            let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
            self.process_events_out(&mut l, &mut r, notes, &out);
            ends
        }

        fn process_events_out(
            &self,
            l: &mut [f32],
            r: &mut [f32],
            notes: &[ClapEventNote],
            out_events: *const ClapOutputEvents,
        ) {
            struct Events<'a>(&'a [ClapEventNote]);
            unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
                let events = &*((*list).ctx as *const Events);
                events.0.len() as u32
            }
            unsafe extern "C" fn get(
                list: *const ClapInputEvents,
                i: u32,
            ) -> *const ClapEventHeader {
                let events = &*((*list).ctx as *const Events);
                &events.0[i as usize].header
            }
            let events = Events(notes);
            let in_events = ClapInputEvents {
                ctx: &events as *const Events as *mut c_void,
                size,
                get,
            };
            let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
            let mut output = ClapAudioBuffer {
                data32: channels.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: 2,
                latency: 0,
                constant_mask: 0,
            };
            let process = ClapProcess {
                steady_time: -1,
                frames_count: l.len() as u32,
                transport: std::ptr::null(),
                audio_inputs: std::ptr::null(),
                audio_outputs: &mut output,
                audio_inputs_count: 0,
                audio_outputs_count: 1,
                in_events: &in_events,
                out_events,
            };
            unsafe { ((*self.ptr).process)(self.ptr, &process) };
        }

        /// `state_load` from `bytes`.
        fn load(&self, bytes: &[u8]) -> bool {
            struct Reader<'a>(&'a [u8], usize);
            unsafe extern "C" fn read(s: *const ClapIStream, buf: *mut c_void, n: u64) -> i64 {
                let r = &mut *((*s).ctx as *mut Reader);
                let n = (n as usize).min(r.0.len() - r.1);
                std::ptr::copy_nonoverlapping(r.0[r.1..].as_ptr(), buf as *mut u8, n);
                r.1 += n;
                n as i64
            }
            let mut reader = Reader(bytes, 0);
            let stream = ClapIStream {
                ctx: &mut reader as *mut Reader as *mut c_void,
                read,
            };
            unsafe { state_load(self.ptr, &stream) }
        }

        fn on_main_thread(&self) {
            unsafe { ((*self.ptr).on_main_thread)(self.ptr) };
        }

        /// Sets a param as a param event would: an atomic store.
        fn set_param(&self, id: u32, value: f64) {
            unsafe { super::Plugin::shared_of(self.ptr) }
                .params
                .set_value(id, value);
        }

        fn audio(&self) -> &AudioState {
            unsafe { super::Plugin::audio_of(self.ptr) }
        }
    }

    impl Drop for Plugin {
        fn drop(&mut self) {
            unsafe {
                ((*self.ptr).stop_processing)(self.ptr);
                ((*self.ptr).deactivate)(self.ptr);
                ((*self.ptr).destroy)(self.ptr);
            }
        }
    }

    /// A note event of `event_type` for `key`, at offset 0.
    fn note_event(event_type: u16, key: i16) -> ClapEventNote {
        ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type,
                flags: 0,
            },
            note_id: -1,
            port_index: 0,
            channel: 0,
            key,
            velocity: 1.0,
        }
    }

    /// A note event addressed by key, channel and note id.
    fn addressed_note(event_type: u16, key: i16, channel: i16, id: i32) -> ClapEventNote {
        ClapEventNote {
            channel,
            note_id: id,
            ..note_event(event_type, key)
        }
    }

    /// A plugin holding a long sample with notes 60 and 62 sounding, two
    /// voices on key 60 (ids 1 and 2) and one on 62 (id 3).
    fn three_voices() -> Plugin {
        let plugin = Plugin::new();
        assert!(plugin.load(&raw_pcm(48_000, 0.5)));
        let on = |key, id| addressed_note(CLAP_EVENT_NOTE_ON, key, 0, id);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process_events(&mut l, &mut r, &[on(60, 1), on(60, 2), on(62, 3)]);
        assert_eq!(plugin.audio().voice_pool.active_voice_count(), 3);
        plugin
    }

    /// Voices released after one more block of `off`.
    fn released(plugin: &Plugin, off: &[ClapEventNote]) -> usize {
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process_events(&mut l, &mut r, off);
        plugin.audio().voice_pool.released_voice_count()
    }

    /// A NaN or infinite value must not reach a parameter (a NaN polyphony
    /// once meant no voices at all).
    #[test]
    fn a_nan_param_value_is_ignored() {
        use clap_test_host::{param_event, TestPlugin};
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let before = plugin.get_value(PARAM_POLYPHONY).unwrap();
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let events = [
            param_event(0, PARAM_POLYPHONY, f64::NAN),
            param_event(1, PARAM_POLYPHONY, f64::INFINITY),
        ];
        plugin.process_params(None, &mut l, &mut r, &events);
        assert_eq!(plugin.get_value(PARAM_POLYPHONY), Some(before));
    }

    #[test]
    fn a_wildcard_note_off_releases_every_voice_of_that_key() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = three_voices();
        // Channel and note id are wildcards: both voices of key 60 release.
        let off = addressed_note(CLAP_EVENT_NOTE_OFF, 60, -1, -1);
        assert_eq!(released(&plugin, &[off]), 2, "both voices of key 60");
    }

    #[test]
    fn a_note_off_with_a_note_id_releases_only_that_voice() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = three_voices();
        let off = addressed_note(CLAP_EVENT_NOTE_OFF, 60, -1, 2);
        assert_eq!(released(&plugin, &[off]), 1);
    }

    #[test]
    fn a_wildcard_key_note_off_releases_every_voice() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = three_voices();
        let off = addressed_note(CLAP_EVENT_NOTE_OFF, -1, -1, -1);
        assert_eq!(released(&plugin, &[off]), 3);
    }

    #[test]
    fn a_midi_note_on_and_off_play_and_release_a_voice() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use clap_test_host::{EventList, TestPlugin, TimedEvent};
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let voices = || {
            unsafe { super::Plugin::audio_of(plugin.ptr()) }
                .voice_pool
                .active_voice_count()
        };
        let released = || {
            unsafe { super::Plugin::audio_of(plugin.ptr()) }
                .voice_pool
                .released_voice_count()
        };
        plugin.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::Midi(0, 0x90, 64, 100)]),
        );
        assert_eq!((voices(), released()), (1, 0));
        plugin.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::Midi(0, 0x80, 64, 0)]),
        );
        assert_eq!(released(), 1);
    }

    /// A choke removes its voices at once and tells the host each note ended.
    #[test]
    fn a_choke_ends_its_voices_and_reports_note_end() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = three_voices();
        let choke = addressed_note(CLAP_EVENT_NOTE_CHOKE, 60, -1, -1);
        let mut ends = plugin.note_ends(&[choke]);
        ends.sort();
        assert_eq!(ends, vec![(60, 1), (60, 2)]);
        assert_eq!(
            plugin.audio().voice_pool.active_voice_count(),
            1,
            "key 62 plays on"
        );
        let all = addressed_note(CLAP_EVENT_NOTE_CHOKE, -1, -1, -1);
        assert_eq!(plugin.note_ends(&[all]), vec![(62, 3)]);
        assert_eq!(plugin.audio().voice_pool.active_voice_count(), 0);
    }

    /// Stereo white-ish noise as raw PCM, `frames` long.
    fn noise_pcm(frames: u32) -> Vec<u8> {
        let mut bytes = frames.to_le_bytes().to_vec();
        let mut seed = 0x1234_5678u32;
        for _ in 0..frames * 2 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.5;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes
    }

    /// Processes silent blocks (sleeping between them, so the worker
    /// runs) until `done` holds or 2 s pass.
    fn process_until(plugin: &Plugin, keys: &[i16], done: impl Fn(&AudioState) -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, keys);
        while std::time::Instant::now() < deadline {
            if done(plugin.audio()) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            plugin.process_into(&mut l, &mut r, &[]);
        }
        done(plugin.audio())
    }

    /// The raw-PCM `state_load` format: frame count, then stereo `value`s.
    fn raw_pcm(frames: u32, value: f32) -> Vec<u8> {
        let mut bytes = frames.to_le_bytes().to_vec();
        for _ in 0..frames * 2 {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    /// A full `clap.state` blob that names `path`, with default params.
    fn state_with_path(path: &str) -> Vec<u8> {
        let params = Params::new();
        let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
        for id in 0..PARAM_COUNT {
            bytes.extend_from_slice(&params.value(id).unwrap().to_le_bytes());
        }
        bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
        bytes.extend_from_slice(path.as_bytes());
        bytes
    }

    /// A mono 16-bit WAV of `frames` samples at `value`.
    fn write_wav(path: &std::path::Path, frames: u32, value: i16) {
        let data_len = frames * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..frames {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// One thread renders (with notes) for ~2 s while another keeps loading
    /// samples (raw PCM and by path), reading every param and servicing
    /// `on_main_thread`, as CLAP allows. Output stays finite, the last load
    /// wins, and no `SamplerSwap` leaks.
    #[test]
    fn loading_while_processing_is_safe_and_the_last_load_wins() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let live_before = LIVE_SWAPS.load(Ordering::Relaxed);
        let dir = test_tmp::TestDir::new("slim_sampler_handoff");
        let wav_a = dir.join("a.wav");
        let wav_b = dir.join("b.wav");
        write_wav(&wav_a, 3_000, 8_000);
        write_wav(&wav_b, 5_000, -8_000);

        let plugin = Arc::new(Plugin::new());
        let stop = Arc::new(AtomicBool::new(false));
        let audio = {
            let (plugin, stop) = (plugin.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut blocks = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let key = 48 + (blocks % 36) as i16;
                    let keys: &[i16] = if blocks.is_multiple_of(8) {
                        &[key]
                    } else {
                        &[]
                    };
                    let (l, r) = plugin.process(256, keys);
                    assert!(l.iter().chain(&r).all(|s| s.is_finite()));
                    if blocks.is_multiple_of(97) {
                        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
                    }
                    blocks += 1;
                }
                blocks
            })
        };

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut loads = 0u32;
        let mut value = 0.0f32;
        while std::time::Instant::now() < deadline {
            loads += 1;
            match loads % 3 {
                0 => assert!(plugin.load(&state_with_path(wav_a.to_str().unwrap()))),
                1 => assert!(plugin.load(&state_with_path(wav_b.to_str().unwrap()))),
                _ => {
                    value = loads as f32 / 1_000_000.0;
                    assert!(plugin.load(&raw_pcm(1_000 + loads % 500, value)));
                }
            }
            for id in 0..PARAM_COUNT {
                let mut out = 0.0;
                unsafe {
                    assert!((PARAMS_EXT.get_value)(plugin.ptr, id, &mut out));
                }
            }
            plugin.on_main_thread();
        }
        // End on a known raw-PCM load, then let the audio side install it.
        let final_frames = 777;
        let final_value = 0.25f32;
        assert!(plugin.load(&raw_pcm(final_frames, final_value)));
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::Relaxed);
        let blocks = audio.join().unwrap();
        plugin.on_main_thread();
        plugin.process(256, &[]);
        plugin.on_main_thread();

        assert!(
            blocks > 100,
            "the audio thread really ran ({blocks} blocks)"
        );
        assert!(
            loads > 10,
            "the main thread really loaded ({loads} loads, last {value})"
        );
        let asset = &plugin.audio().asset;
        assert_eq!(
            asset.frame_count(),
            final_frames as usize,
            "the last load won"
        );
        assert_eq!(&asset.raw_data()[..2], &[final_value, final_value]);

        drop(plugin);
        assert_eq!(
            LIVE_SWAPS.load(Ordering::Relaxed),
            live_before,
            "no SamplerSwap leaked"
        );
    }

    /// Installing a new sample in `process`, and `reset`, neither allocate
    /// nor free on the processing thread.
    #[test]
    fn a_swap_install_and_a_reset_neither_allocate_nor_free() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = Plugin::new();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[60]);
        assert!(plugin.load(&raw_pcm(2_000, 0.5)));
        let requests_before = CALLBACK_REQUESTS.load(Ordering::Relaxed);

        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        plugin.process_into(&mut l, &mut r, &[]); // installs the swap
        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");

        assert_eq!(
            plugin.audio().asset.frame_count(),
            2_000,
            "the new sample is installed"
        );
        assert!(
            CALLBACK_REQUESTS.load(Ordering::Relaxed) > requests_before,
            "asked to collect"
        );
        plugin.on_main_thread();
    }

    /// Phase 3's main proof. 200 blocks with a new, rising note each block
    /// (C4..C7, above the root key, so the cubic path keeps needing new
    /// band-limited copies), Normalize toggled on and off, a Choke and a
    /// polyphony change, while the worker builds in the background:
    /// `process` neither allocates nor frees, and the worker's builds
    /// really are installed along the way.
    #[test]
    fn rising_notes_toggles_choke_and_polyphony_neither_allocate_nor_free() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = Plugin::new();
        // The band-limited copies belong to the Cubic path.
        plugin.set_param(PARAM_INTERP_QUALITY, 1.0);
        assert!(plugin.load(&noise_pcm(48_000 * 4)));
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[60]); // installs the sample
        plugin.on_main_thread();
        let installed_before = INSTALLED_BUILDS.load(Ordering::Relaxed);

        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        for block in 0..200u32 {
            match block {
                50 => plugin.set_param(PARAM_NORMALIZE_MODE, 1.0),
                100 => plugin.set_param(PARAM_NORMALIZE_MODE, 0.0),
                150 => plugin.set_param(PARAM_POLYPHONY, 8.0),
                _ => {}
            }
            let key = 60 + (block % 37) as i16;
            if block == 120 {
                let choke = note_event(CLAP_EVENT_NOTE_CHOKE, -1);
                plugin.process_events(
                    &mut l,
                    &mut r,
                    &[note_event(CLAP_EVENT_NOTE_ON, key), choke],
                );
            } else {
                plugin.process_into(&mut l, &mut r, &[key]);
            }
            assert!(l.iter().chain(r.iter()).all(|s| s.is_finite()));
            // Real time between blocks, so the worker's builds arrive.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let allocs = alloc_counter::thread_alloc_count() - allocs;
        let frees = alloc_counter::thread_free_count() - frees;
        assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
        let installed = INSTALLED_BUILDS.load(Ordering::Relaxed) - installed_before;
        assert!(
            installed >= 3,
            "the worker's builds were installed ({installed})"
        );
        assert_eq!(plugin.audio().voice_pool.active_limit(), 8);
        plugin.on_main_thread();
    }

    /// The worker's band-limited copies are exactly what the old
    /// synchronous path built (`band_limited_copy` over the edit-applied
    /// asset), at the cutoff the fastest voice needs, rounded down to the
    /// 1/6-octave grid.
    #[test]
    fn the_worker_builds_the_same_band_limited_copy_the_synchronous_path_did() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = Plugin::new();
        // The band-limited copies belong to the Cubic path.
        plugin.set_param(PARAM_INTERP_QUALITY, 1.0);
        assert!(plugin.load(&noise_pcm(24_000)));
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[]);
        // An octave above the root key: ratio 2.
        let key = DEFAULT_ROOT_KEY as i16 + 12;
        assert!(
            process_until(&plugin, &[key], |a| a
                .derived
                .as_ref()
                .is_some_and(|d| d.band.is_some())),
            "the worker delivered band-limited copies"
        );
        let audio = plugin.audio();
        let derived = audio.derived.as_ref().unwrap();
        let band = derived.band.as_ref().unwrap();
        let exact = anti_alias_cutoff_hz(2.0, 48_000.0);
        assert_eq!(band.cutoff_hz, quantize_cutoff_down(exact));
        assert!(band.cutoff_hz <= exact);
        let rate = derived.asset.sample_rate as f32;
        for (channel, copy) in [(0, &band.left), (1, &band.right)] {
            let reference = band_limited_copy(
                &SampleAssetChannel {
                    asset: &derived.asset,
                    channel,
                },
                band.cutoff_hz,
                rate,
            );
            let worker = copy.raw_data();
            assert_eq!(worker.len(), reference.len());
            let max_diff = worker
                .iter()
                .zip(&reference)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(max_diff <= 1e-6, "channel {channel}: max diff {max_diff}");
        }
        plugin.on_main_thread();
    }

    /// `destroy` stops and joins the instance's worker thread.
    #[test]
    fn destroying_the_plugin_joins_its_worker() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = LIVE_WORKERS.load(Ordering::Relaxed);
        let plugin = Plugin::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while LIVE_WORKERS.load(Ordering::Relaxed) == before && std::time::Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(
            LIVE_WORKERS.load(Ordering::Relaxed),
            before + 1,
            "the worker started"
        );
        drop(plugin);
        assert_eq!(
            LIVE_WORKERS.load(Ordering::Relaxed),
            before,
            "destroy joined it"
        );
    }

    /// A Sampler holding a second of stereo noise, installed by one
    /// `process`.
    fn sampler_with_noise() -> clap_test_host::TestPlugin {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(plugin.load(&noise_pcm(48_000)));
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        // SAFETY: nothing else processes this instance while it's read here.
        let audio = unsafe { super::Plugin::audio_of(plugin.ptr()) };
        assert_eq!(audio.asset.frame_count(), 48_000, "installed");
        plugin
    }

    /// A note-on at frame 100 is silent before it and sounds from it.
    #[test]
    fn a_note_starts_on_its_own_frame() {
        use clap_test_host::TimedEvent::On;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = sampler_with_noise();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_timed(None, &mut l, &mut r, &[On(100, 60, 1.0)]);
        assert!(
            l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
            "silent before frame 100"
        );
        assert!(
            l[100..].iter().any(|s| s.abs() > 0.001),
            "sounds from frame 100"
        );
    }

    /// Stereo PCM of `frames` frames, `value_at(i)` on both channels.
    fn shaped_pcm(frames: u32, value_at: impl Fn(u32) -> f32) -> Vec<u8> {
        let mut bytes = frames.to_le_bytes().to_vec();
        for i in 0..frames {
            for _ in 0..2 {
                bytes.extend_from_slice(&value_at(i).to_le_bytes());
            }
        }
        bytes
    }

    /// A Sampler holding `pcm`, installed, with `params` applied by a
    /// silent block.
    fn sampler_with_pcm(pcm: &[u8], params: &[(u32, f64)]) -> clap_test_host::TestPlugin {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(plugin.load(pcm));
        plugin.flush_values(params);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        plugin.process(None, &mut l, &mut r, &[]);
        plugin
    }

    /// Start Delay holds the whole note back, its attack included: the
    /// delayed render is the plain one a delay later, frame for frame.
    #[test]
    fn start_delay_plays_the_same_note_later() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pcm = shaped_pcm(2000, |i| ((i as f32) * 0.05).sin() * 0.5);
        let render = |delay_ms: f64| {
            let plugin = sampler_with_pcm(&pcm, &[(PARAM_START_DELAY, delay_ms)]);
            let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
            plugin.process(None, &mut l, &mut r, &[60]);
            l
        };
        let plain = render(0.0);
        // 2 ms at the test host's 48 kHz.
        let delayed = render(2.0);
        assert!(delayed[..96].iter().all(|s| *s == 0.0));
        assert_eq!(&delayed[96..], &plain[..512 - 96]);
    }

    #[test]
    fn the_envelope_falls_exponentially_by_default() {
        let params = Params::new();
        assert_eq!(params.envelope_params().fall, resampling::Fall::Exponential);
        params.set_value(PARAM_ENVELOPE_CURVE, 0.0);
        assert_eq!(params.envelope_params().fall, resampling::Fall::Linear);
    }

    /// A version 4 state (no Envelope Curve or Start Delay) still loads,
    /// the two at their defaults.
    #[test]
    fn a_version_4_state_loads_with_the_new_params_at_their_defaults() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        plugin.flush_values(&[(PARAM_START_DELAY, 300.0), (PARAM_ENVELOPE_CURVE, 0.0)]);
        let params = Params::new();
        let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&STATE_VERSION_BEFORE_DELAY.to_le_bytes());
        for id in 0..PARAM_COUNT_BEFORE_DELAY {
            let v = if id == PARAM_ATTACK {
                9.0
            } else {
                params.value(id).unwrap()
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(plugin.load(&bytes));
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(9.0));
        assert_eq!(plugin.get_value(PARAM_START_DELAY), Some(0.0));
        assert_eq!(plugin.get_value(PARAM_ENVELOPE_CURVE), Some(1.0));
    }

    /// Silence for the first half of a 2000-frame sample, sound after: a
    /// note from Play Start 0.5 sounds in the first block, one from 0 does not.
    #[test]
    fn a_note_starts_at_play_start() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pcm = shaped_pcm(2000, |i| if i < 1000 { 0.0 } else { 0.5 });
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let plain = sampler_with_pcm(&pcm, &[]);
        plain.process(None, &mut l, &mut r, &[60]);
        assert!(l.iter().all(|s| s.abs() < 1e-6), "silent from the start");
        let moved = sampler_with_pcm(&pcm, &[(PARAM_PLAY_START, 0.5)]);
        moved.process(None, &mut l, &mut r, &[60]);
        assert!(l.iter().any(|s| s.abs() > 0.01), "sounds from Play Start");
    }

    /// A 2000-frame constant sample with Play End 0.5 sounds for about 1000
    /// frames and then goes silent.
    #[test]
    fn a_one_shot_ends_at_play_end() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pcm = shaped_pcm(2000, |_| 0.5);
        let plugin = sampler_with_pcm(&pcm, &[(PARAM_PLAY_END, 0.5)]);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let mut rendered = Vec::new();
        plugin.process(None, &mut l, &mut r, &[60]);
        rendered.extend_from_slice(&l);
        for _ in 0..7 {
            plugin.process(None, &mut l, &mut r, &[]);
            rendered.extend_from_slice(&l);
        }
        assert!(rendered[200..900].iter().all(|s| s.abs() > 0.01), "sounds");
        assert!(
            rendered[1100..].iter().all(|s| s.abs() < 1e-6),
            "silent after Play End"
        );
    }

    #[test]
    fn the_loop_is_clamped_into_the_play_region() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = sampler_with_pcm(
            &raw_pcm(1000, 0.1),
            &[
                (PARAM_PLAY_START, 0.2),
                (PARAM_PLAY_END, 0.6),
                (PARAM_LOOP_MODE, 1.0),
                (PARAM_LOOP_START, 0.0),
                (PARAM_LOOP_END, 1.0),
            ],
        );
        // SAFETY: nothing else processes this instance while it's read here.
        let (audio, params) = unsafe {
            (
                super::Plugin::audio_of(plugin.ptr()),
                &super::Plugin::shared_of(plugin.ptr()).params,
            )
        };
        let ls = audio.loop_settings(params);
        assert_eq!((ls.start, ls.end, ls.play_end), (200, 600, 600));
    }

    #[test]
    fn a_v1_blob_is_refused_and_leaves_the_instance_untouched() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
        let params = Params::new();
        let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for id in 0..PARAM_COUNT - 1 {
            let v = if id == PARAM_ATTACK {
                9.0
            } else {
                params.value(id).unwrap()
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(!plugin.load(&bytes));
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
    }

    #[test]
    fn a_v2_blob_is_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
        let params = Params::new();
        let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        for id in 0..PARAM_STRETCH {
            let v = if id == PARAM_ATTACK {
                9.0
            } else {
                params.value(id).unwrap()
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(!plugin.load(&bytes));
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
    }

    #[test]
    fn a_v3_blob_is_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
        let params = Params::new();
        let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        for id in 0..PARAM_KEYS_KEEP_TEMPO {
            let v = if id == PARAM_ATTACK {
                9.0
            } else {
                params.value(id).unwrap()
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(!plugin.load(&bytes));
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
    }

    #[test]
    fn state_round_trips_every_param_and_the_path() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = test_tmp::TestDir::new("slimphonic_sampler_rt");
        let wav = dir.join("a.wav");
        write_wav(&wav, 480, 1000);
        let path = wav.to_str().unwrap();
        let first = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let values: Vec<(u32, f64)> = PARAM_SPECS
            .iter()
            .enumerate()
            .map(|(id, spec)| {
                let (min, max) = (spec.min, spec.max);
                let mut v = min + (max - min) * 0.37;
                if spec.flags & CLAP_PARAM_IS_STEPPED != 0 {
                    v = v.round();
                }
                (id as u32, v)
            })
            .collect();
        assert_eq!(values.len(), 32, "every param is round-tripped");
        first.flush_values(&values);
        let blob = state_with_path_and_values(path, &first);
        let second = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(second.load(&blob));
        for &(id, _) in &values {
            assert_eq!(second.get_value(id), first.get_value(id), "param {id}");
        }
        let saved = second.save().expect("state saves");
        assert!(saved.ends_with(path.as_bytes()), "the path survives");
    }

    /// `plugin`'s own saved header and params, with `path` as the sample.
    fn state_with_path_and_values(path: &str, plugin: &clap_test_host::TestPlugin) -> Vec<u8> {
        let mut bytes = plugin.save().expect("state saves");
        bytes.truncate(bytes.len() - 4);
        bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
        bytes.extend_from_slice(path.as_bytes());
        bytes
    }

    /// A release mid-block renders exactly as if the block had been split
    /// at its frame: the same audio, bit for bit.
    #[test]
    fn a_mid_block_release_matches_a_block_split_at_its_frame() {
        use clap_test_host::TimedEvent::{Off, On};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (whole, split) =
            clap_test_host::whole_and_split(sampler_with_noise, &[On(0, 57, 0.8)], &[Off(70, 57)]);
        assert_eq!(whole, split);
    }

    /// The same with a param change: it should land on its own frame too.
    #[test]
    #[ignore = "the Sampler applies every param event at the block's start, not on its frame"]
    fn mid_block_events_match_a_block_split_at_their_frames() {
        use clap_test_host::TimedEvent::{Off, On, Param};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (whole, split) = clap_test_host::whole_and_split(
            sampler_with_noise,
            &[On(0, 57, 0.8)],
            &[Off(70, 57), Param(190, PARAM_OUTPUT_GAIN, -6.0)],
        );
        assert_eq!(whole, split);
    }
}

/// Stretch to the song tempo, through the real C ABI against
/// `clap_test_host`'s host (which can send a transport tempo).
#[cfg(test)]
mod stretch_tests {
    use super::*;
    use clap_test_host::TestPlugin;

    const BLOCK: usize = 256;

    /// Stereo raw PCM of `frames` frames, `value_at(i)` on both channels.
    fn pcm_of(frames: u32, mut value_at: impl FnMut(u32) -> f32) -> Vec<u8> {
        let mut bytes = frames.to_le_bytes().to_vec();
        for i in 0..frames {
            for _ in 0..2 {
                bytes.extend_from_slice(&value_at(i).to_le_bytes());
            }
        }
        bytes
    }

    fn sine_pcm(frames: u32, hz: f32) -> Vec<u8> {
        pcm_of(frames, |i| {
            0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()
        })
    }

    fn audio(plugin: &TestPlugin) -> &AudioState {
        // SAFETY: the test thread is the only one processing this instance.
        unsafe { Plugin::audio_of(plugin.ptr()) }
    }

    fn shared(plugin: &TestPlugin) -> &Shared {
        // SAFETY: as above; `Shared` is made for concurrent reads.
        unsafe { Plugin::shared_of(plugin.ptr()) }
    }

    /// One block of `BLOCK` frames (note-ons for `keys` on its first
    /// frame); the left channel.
    fn block(plugin: &TestPlugin, keys: &[i16]) -> Vec<f32> {
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        plugin.process(None, &mut l, &mut r, keys);
        l
    }

    /// Blocks (a millisecond apart, so the worker runs) until `done` holds,
    /// at most 5 s.
    fn run_until(plugin: &TestPlugin, done: impl Fn(&AudioState) -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            block(plugin, &[]);
            if done(audio(plugin)) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        false
    }

    fn installed_ratio(a: &AudioState) -> u32 {
        a.current_key().2
    }

    /// A Sampler holding `pcm` with `params` set and a transport at `tempo`
    /// BPM, rested until its first block has run.
    fn sampler(pcm: &[u8], params: &[(u32, f64)], tempo: Option<f64>) -> TestPlugin {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(plugin.load(pcm));
        plugin.flush_values(params);
        plugin.set_transport_tempo(tempo);
        block(&plugin, &[]);
        block(&plugin, &[]);
        plugin
    }

    const STRETCH_100: [(u32, f64); 3] = [
        (PARAM_STRETCH, 1.0),
        (PARAM_SAMPLE_TEMPO, 100.0),
        (PARAM_ENVELOPE_ACTIVE, 0.0),
    ];

    /// Blocks of the note on `key` until no voice is left (at most 5 s of
    /// audio); the left channel.
    fn play_out(plugin: &TestPlugin, key: i16) -> Vec<f32> {
        let mut out = block(plugin, &[key]);
        while audio(plugin).voice_pool.active_voice_count() > 0 && out.len() < 240_000 {
            out.extend(block(plugin, &[]));
        }
        out
    }

    #[test]
    fn stretch_off_renders_as_before() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pcm = {
            // Noise, the harshest signal for a changed render path.
            let mut seed = 0x2468_ace1u32;
            pcm_of(20_000, |_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
            })
        };
        let untouched = sampler(&pcm, &[], Some(120.0));
        let stretch_off = sampler(
            &pcm,
            &[
                (PARAM_STRETCH, 0.0),
                (PARAM_SAMPLE_TEMPO, 100.0),
                (PARAM_KEEP_ONSETS, 0.0),
            ],
            Some(90.0),
        );
        assert_eq!(play_out(&untouched, 60), play_out(&stretch_off, 60));
        assert_eq!(audio(&stretch_off).installed_builds, 0, "nothing built");
    }

    #[test]
    fn a_100_bpm_loop_at_120_plays_shorter_by_100_over_120() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let frames = play_out(&plugin, 60).len();
        // 853/1024, the quantised 100/120, of one second; the playing
        // length is only seen to a block.
        let expected = (48_000.0 * 853.0 / 1024.0) as usize;
        assert!(
            frames.abs_diff(expected) <= BLOCK,
            "{frames} frames, expected about {expected} (100/120 of 48000 is 40000)"
        );
        assert!(frames < 41_000);
    }

    #[test]
    fn the_pitch_is_unchanged_by_stretch() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let out = play_out(&plugin, 60);
        // Rising zero crossings between 0.1 s and 0.7 s, interpolated.
        let mut crossings = Vec::new();
        for i in 4_800..33_600 {
            if out[i] <= 0.0 && out[i + 1] > 0.0 {
                crossings.push(i as f64 + (-out[i] / (out[i + 1] - out[i])) as f64);
            }
        }
        assert!(
            crossings.len() > 100,
            "a tone: {} crossings",
            crossings.len()
        );
        let span = crossings.last().unwrap() - crossings[0];
        let hz = (crossings.len() - 1) as f64 * 48_000.0 / span;
        assert!((hz - 440.0).abs() < 2.0, "{hz} Hz");
    }

    #[test]
    fn a_tempo_change_under_one_1024th_does_not_rebuild() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let builds = audio(&plugin).installed_builds;
        // 100/120.05 is still 853/1024.
        plugin.set_transport_tempo(Some(120.05));
        for _ in 0..100 {
            block(&plugin, &[]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(audio(&plugin).installed_builds, builds);
        assert!(audio(&plugin).requested.is_none());
        assert!(lock(&shared(&plugin).derive.request).is_none());
    }

    #[test]
    fn a_tempo_change_over_it_rebuilds_once() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let builds = audio(&plugin).installed_builds;
        // 100/125 is 819/1024.
        plugin.set_transport_tempo(Some(125.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 819));
        for _ in 0..100 {
            block(&plugin, &[]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(audio(&plugin).installed_builds, builds + 1);
    }

    #[test]
    fn a_non_positive_transport_tempo_keeps_the_last_ratio() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let builds = audio(&plugin).installed_builds;
        for bad in [0.0, -90.0, f64::NAN, f64::INFINITY] {
            plugin.set_transport_tempo(Some(bad));
            for _ in 0..50 {
                block(&plugin, &[]);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(audio(&plugin).song_tempo, Some(120.0), "tempo {bad}");
        }
        assert_eq!(audio(&plugin).installed_builds, builds);
        assert_eq!(installed_ratio(audio(&plugin)), 853);
    }

    #[test]
    fn no_tempo_from_the_host_means_no_stretch() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, None);
        for _ in 0..100 {
            block(&plugin, &[]);
        }
        assert_eq!(audio(&plugin).song_tempo, None);
        assert_eq!(audio(&plugin).installed_builds, 0);
    }

    #[test]
    fn the_loop_follows_the_stretch() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut params = STRETCH_100.to_vec();
        params.extend([
            (PARAM_LOOP_MODE, 1.0),
            (PARAM_LOOP_START, 0.25),
            (PARAM_LOOP_END, 0.5),
        ]);
        let plugin = sampler(&sine_pcm(48_000, 440.0), &params, Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let (loop_settings, len, map) = {
            let a = audio(&plugin);
            let params = &shared(&plugin).params;
            let map = a.derived.as_ref().unwrap().map.clone().expect("stretched");
            (a.loop_settings(params), a.render_asset().frame_count(), map)
        };
        let mapped = |p: f64| (map.map_fraction(p) * len as f64).round() as usize;
        assert_eq!(
            (loop_settings.start, loop_settings.end),
            (mapped(0.25), mapped(0.5))
        );
        // Two seconds of a note is longer than the stretched sample: it
        // has wrapped, and the panel's playhead sits inside the loop.
        let mut out = block(&plugin, &[60]);
        while out.len() < 96_000 {
            out.extend(block(&plugin, &[]));
        }
        assert_eq!(audio(&plugin).voice_pool.active_voice_count(), 1);
        let mut at = 0.0f32;
        let ext =
            unsafe { plugin.extension::<ClapPluginSamplerPlayhead>(CLAP_EXT_SAMPLER_PLAYHEAD) }
                .expect("playhead extension");
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut at) });
        assert!((0.24..=0.51).contains(&at), "playhead at {at}");
    }

    #[test]
    fn a_voice_playing_when_the_stretched_asset_lands_continues_at_the_same_place() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut params = STRETCH_100.to_vec();
        params.extend([(PARAM_KEEP_ONSETS, 0.0), (PARAM_LOOP_MODE, 1.0)]);
        // No tempo yet: the note starts on the unstretched sample. It loops
        // so it outlasts the build, however slow.
        let plugin = sampler(&sine_pcm(384_000, 440.0), &params, None);
        let mut out = block(&plugin, &[60]);
        for _ in 0..10 {
            out.extend(block(&plugin, &[]));
        }
        plugin.set_transport_tempo(Some(120.0));
        let mut before = (0.0, 384_000usize);
        let mut after = None;
        let mut install_at = 0;
        for _ in 0..2_000 {
            before = (
                audio(&plugin).voice_pool.newest_voice_playhead().unwrap().0,
                audio(&plugin).render_asset().frame_count(),
            );
            let builds = audio(&plugin).installed_builds;
            install_at = out.len();
            out.extend(block(&plugin, &[]));
            if audio(&plugin).installed_builds > builds {
                after = Some((
                    audio(&plugin).voice_pool.newest_voice_playhead().unwrap().0,
                    audio(&plugin).render_asset().frame_count(),
                ));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        let after = after.expect("the stretched asset landed under a playing note");
        assert!(after.1 < before.1, "the new asset is shorter");
        // One block later, in the same place of the sample.
        let moved = (after.0 - BLOCK as f64) / after.1 as f64;
        assert!(
            (moved - before.0 / before.1 as f64).abs() < 0.002,
            "before {before:?} after {after:?}"
        );
        for _ in 0..40 {
            out.extend(block(&plugin, &[]));
        }
        // The one step into the install block is the old signal's level
        // down to the fade-in's silence (the accepted residual: at most the
        // tone's peak); every other step is the tone's own, bounded by
        // 2*pi*440/48000*0.5 = 0.029.
        let steps: Vec<f32> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        let boundary = install_at - 1;
        assert!(
            steps[boundary] <= 0.5 + 1e-3,
            "boundary step {}",
            steps[boundary]
        );
        let worst = (0..steps.len())
            .filter(|&i| i != boundary)
            .map(|i| steps[i])
            .fold(0.0, f32::max);
        assert!(worst < 0.1, "largest step {worst}");
    }

    #[test]
    fn a_looping_voice_far_past_the_sample_end_survives_the_install() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut params = STRETCH_100.to_vec();
        params.push((PARAM_LOOP_MODE, 1.0));
        let plugin = sampler(&sine_pcm(48_000, 440.0), &params, None);
        // Two and a half loops: the raw playhead is far past the end.
        let mut blocks = 0;
        while blocks < 470 {
            block(&plugin, if blocks == 0 { &[60] } else { &[] });
            blocks += 1;
        }
        plugin.set_transport_tempo(Some(120.0));
        assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
        let a = audio(&plugin);
        let (head, _) = a
            .voice_pool
            .newest_voice_playhead()
            .expect("still sounding");
        assert!(
            head < a.render_asset().frame_count() as f64,
            "playhead {head}"
        );
    }

    #[test]
    fn the_derived_asset_reads_raw() {
        let data: Vec<f32> = (0..2000)
            .map(|i| ((i * 37 % 101) as f32 - 50.0) / 60.0)
            .collect();
        let source = SampleAsset::new(2, 48_000, data);
        let toggles = EditToggles {
            reverse: true,
            swap_stereo: false,
            remove_dc_offset: false,
            normalize: Some(NormalizeMode::Peak { target_dbfs: -1.0 }),
        };
        let request = DeriveRequest {
            generation: 0,
            toggles,
            cutoff_hz: None,
            ratio_q: RATIO_ONE,
            keep_onsets: false,
        };
        let derived = build_derived(request, &source, &|| false).unwrap();
        assert!(derived.asset.edits_are_identity());
        let mut edited = source.clone();
        toggles.apply(&mut edited);
        assert!(!edited.edits_are_identity());
        for frame in 0..1000 {
            for channel in 0..2 {
                assert_eq!(
                    derived.asset.read_edited(channel, frame),
                    edited.read_edited(channel, frame)
                );
            }
        }
    }

    #[test]
    fn a_stale_build_is_aborted() {
        let _serial = crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let source = SampleAsset::new(1, 48_000, vec![0.25; 48_000]);
        let request = DeriveRequest {
            generation: 0,
            toggles: EditToggles::of(&source.edits),
            cutoff_hz: None,
            ratio_q: 853,
            keep_onsets: false,
        };
        assert!(build_derived(request, &source, &|| true).is_none());
        assert!(build_derived(request, &source, &|| false).is_some());

        // Two requests in quick succession: only the newer one installs.
        let noise = {
            let mut seed = 7u32;
            pcm_of(480_000, |_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
            })
        };
        let plugin = sampler(&noise, &STRETCH_100, Some(120.0));
        plugin.set_transport_tempo(Some(150.0));
        assert!(run_until(&plugin, |a| a.installed_builds > 0));
        let installed = installed_ratio(audio(&plugin));
        assert!(installed == 683 || installed == 853, "{installed}");
        assert!(run_until(&plugin, |a| installed_ratio(a) == 683));
        assert!(audio(&plugin).installed_builds <= 2);
    }
}

/// `process`'s install rule for a finished build, without a worker.
#[cfg(test)]
mod keep_tempo_tests {
    use super::*;
    use clap_test_host::TestPlugin;

    const BLOCK: usize = 256;
    const RATE: f32 = 48_000.0;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        crate::handoff_tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn pcm_of(frames: u32, mut value_at: impl FnMut(u32) -> f32) -> Vec<u8> {
        let mut bytes = frames.to_le_bytes().to_vec();
        for i in 0..frames {
            for _ in 0..2 {
                bytes.extend_from_slice(&value_at(i).to_le_bytes());
            }
        }
        bytes
    }

    fn sine_pcm(frames: u32, hz: f32) -> Vec<u8> {
        pcm_of(frames, |i| {
            0.5 * (std::f32::consts::TAU * hz * i as f32 / RATE).sin()
        })
    }

    /// Silence, then a 440 Hz tone from `onset` on.
    fn tone_after_silence_pcm(frames: u32, onset: u32) -> Vec<u8> {
        pcm_of(frames, |i| {
            if i < onset {
                0.0
            } else {
                0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / RATE).sin()
            }
        })
    }

    fn noise_pcm(frames: u32) -> Vec<u8> {
        let mut seed = 0x2468_ace1u32;
        pcm_of(frames, |_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
        })
    }

    fn audio(plugin: &TestPlugin) -> &AudioState {
        // SAFETY: the test thread is the only one processing this instance.
        unsafe { Plugin::audio_of(plugin.ptr()) }
    }

    /// Stretch on at the song's own tempo (so the asset is played as is), the envelope off,
    /// Keys keep tempo as given.
    fn sampler(pcm: &[u8], keys_keep_tempo: bool, extra: &[(u32, f64)]) -> TestPlugin {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(plugin.load(pcm));
        let mut params = vec![
            (PARAM_STRETCH, 1.0),
            (PARAM_SAMPLE_TEMPO, 120.0),
            (PARAM_ENVELOPE_ACTIVE, 0.0),
            (PARAM_KEYS_KEEP_TEMPO, keys_keep_tempo as u8 as f64),
        ];
        params.extend_from_slice(extra);
        plugin.flush_values(&params);
        restart(&plugin);
        plugin.set_transport_tempo(Some(120.0));
        block(&plugin, &[]);
        block(&plugin, &[]);
        plugin
    }

    /// What a host does on `request_restart`: stop, deactivate, activate, start.
    fn restart(plugin: &TestPlugin) {
        let ptr = plugin.ptr();
        // SAFETY: the test thread owns the instance and nothing is processing.
        unsafe {
            ((*ptr).stop_processing)(ptr);
            ((*ptr).deactivate)(ptr);
            assert!(((*ptr).activate)(ptr, RATE as f64, 1, 8192));
            assert!(((*ptr).start_processing)(ptr));
        }
    }

    fn block(plugin: &TestPlugin, keys: &[i16]) -> Vec<f32> {
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        plugin.process(None, &mut l, &mut r, keys);
        l
    }

    /// The note on `key` until its voice has ended (at most `max` frames), whole blocks.
    fn play_out(plugin: &TestPlugin, key: i16, max: usize) -> Vec<f32> {
        let mut out = block(plugin, &[key]);
        while audio(plugin).voice_pool.active_voice_count() > 0 && out.len() < max {
            out.extend(block(plugin, &[]));
        }
        out
    }

    /// One stretcher interval at 48 kHz.
    const INTERVAL: usize = 512;

    /// Where the signal's level (a 128-frame RMS) first rises above, and last falls below,
    /// half of the steady level of the middle.
    fn half_level_edges(x: &[f32]) -> (usize, usize) {
        let win = 128;
        let rms =
            |at: usize| (x[at..at + win].iter().map(|v| v * v).sum::<f32>() / win as f32).sqrt();
        let steady = (0..8)
            .map(|k| rms(x.len() / 2 - 4 * win + k * win))
            .fold(0.0f32, f32::max);
        let mut loud = (0..x.len() - win).filter(|&i| rms(i) > 0.5 * steady);
        let first = loud.next().expect("sound");
        (first, loud.next_back().unwrap_or(first))
    }

    /// The frequency of a tone in `x[from..to]`, from its rising zero crossings.
    fn frequency(x: &[f32], from: usize, to: usize) -> f32 {
        let rising: Vec<usize> = (from + 1..to)
            .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
            .collect();
        let (first, last) = (rising[0], *rising.last().unwrap());
        (rising.len() - 1) as f32 * RATE / (last - first) as f32
    }

    #[test]
    fn with_keys_keep_tempo_a_fifth_up_lasts_as_long_as_the_root() {
        let _s = serial();
        let pcm = tone_after_silence_pcm(48_000, 12_000);
        let on = sampler(&pcm, true, &[]);
        let root = half_level_edges(&play_out(&on, 60, 200_000));
        let fifth = half_level_edges(&play_out(&sampler(&pcm, true, &[]), 67, 200_000));
        assert!(
            root.1.abs_diff(fifth.1) <= INTERVAL && root.0.abs_diff(fifth.0) <= INTERVAL,
            "root {root:?}, fifth {fifth:?}"
        );
        // Without it the fifth is tape-style: a third shorter.
        let off = sampler(&pcm, false, &[]);
        let tape = play_out(&off, 67, 200_000).len();
        assert!(tape + 10_000 < root.1, "{tape} frames against {}", root.1);
    }

    #[test]
    fn the_pitch_of_a_shifted_key_is_its_key() {
        let _s = serial();
        let plugin = sampler(&sine_pcm(48_000, 440.0), true, &[(PARAM_ROOT_KEY, 69.0)]);
        let out = play_out(&plugin, 81, 200_000);
        let hz = frequency(&out, 12_000, 36_000);
        assert!((hz - 880.0).abs() < 3.0, "{hz} Hz");
        let down = play_out(
            &sampler(&sine_pcm(48_000, 440.0), true, &[(PARAM_ROOT_KEY, 69.0)]),
            57,
            200_000,
        );
        let hz = frequency(&down, 12_000, 36_000);
        assert!((hz - 220.0).abs() < 3.0, "{hz} Hz an octave down");
    }

    #[test]
    fn all_keys_line_up_after_the_reported_latency() {
        let _s = serial();
        let pcm = tone_after_silence_pcm(48_000, 12_000);
        let mut onsets = Vec::new();
        for key in [60, 65, 55] {
            let plugin = sampler(&pcm, true, &[]);
            let latency = plugin.latency().expect("latency") as usize;
            let (onset, _) = half_level_edges(&play_out(&plugin, key, 200_000));
            assert!(
                onset.abs_diff(12_000 + latency) <= INTERVAL,
                "key {key}: onset {onset}, expected {}",
                12_000 + latency
            );
            onsets.push(onset);
        }
        assert!(onsets[0].abs_diff(onsets[1]) <= INTERVAL, "{onsets:?}");
    }

    #[test]
    fn switching_it_requests_a_restart_and_reports_the_latency() {
        let _s = serial();
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(plugin.latency(), Some(0));
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let mut set = |values: &[(u32, f64)]| {
            let events: Vec<_> = values
                .iter()
                .map(|&(id, v)| clap_test_host::param_event(0, id, v))
                .collect();
            plugin.process_params(None, &mut l, &mut r, &events);
        };
        // Keys keep tempo needs Stretch: alone it costs nothing.
        set(&[(PARAM_KEYS_KEEP_TEMPO, 1.0)]);
        assert_eq!(plugin.latency(), Some(0));
        assert_eq!(plugin.restart_requests(), 0);
        set(&[(PARAM_STRETCH, 1.0)]);
        let wanted = resampling::keep_tempo_latency(48_000) as u32;
        assert!(wanted > 0);
        assert_eq!(plugin.latency(), Some(wanted));
        assert_eq!(plugin.restart_requests(), 1);
        set(&[]);
        assert_eq!(plugin.restart_requests(), 1, "asked once");
        set(&[(PARAM_KEYS_KEEP_TEMPO, 0.0)]);
        assert_eq!(plugin.latency(), Some(0));
        assert_eq!(plugin.restart_requests(), 2);
        // Through a flush too (the host's parameter write while idle).
        plugin.flush_values(&[(PARAM_KEYS_KEEP_TEMPO, 1.0)]);
        assert_eq!(plugin.latency(), Some(wanted));
        assert_eq!(plugin.restart_requests(), 3);
    }

    #[test]
    fn off_by_default_and_bit_for_bit_as_before() {
        let _s = serial();
        assert_eq!(PARAM_SPECS[PARAM_KEYS_KEEP_TEMPO as usize].default, 0.0);
        let pcm = noise_pcm(20_000);
        let untouched = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(untouched.load(&pcm));
        untouched.set_transport_tempo(Some(120.0));
        block(&untouched, &[]);
        let stretch_on = sampler(&pcm, false, &[(PARAM_ENVELOPE_ACTIVE, 1.0)]);
        // Keys keep tempo on without Stretch does nothing either.
        let switch_only = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(switch_only.load(&pcm));
        switch_only.flush_values(&[(PARAM_KEYS_KEEP_TEMPO, 1.0)]);
        restart(&switch_only);
        switch_only.set_transport_tempo(Some(120.0));
        block(&switch_only, &[]);
        let reference = play_out(&untouched, 67, 100_000);
        assert_eq!(reference, play_out(&stretch_on, 67, 100_000));
        assert_eq!(reference, play_out(&switch_only, 67, 100_000));
        assert_eq!(switch_only.latency(), Some(0));
    }

    #[test]
    fn a_crossfaded_loop_stays_finite_and_bounded_with_keys_keep_tempo_on() {
        let _s = serial();
        let plugin = sampler(
            &sine_pcm(24_000, 440.0),
            true,
            &[(PARAM_LOOP_MODE, 1.0), (PARAM_LOOP_CROSSFADE, 0.3)],
        );
        let mut out = block(&plugin, &[67]);
        for _ in 0..600 {
            out.extend(block(&plugin, &[]));
        }
        assert!(out.iter().all(|v| v.is_finite() && v.abs() < 1.0));
        let tail = &out[out.len() - 48_000..];
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms > 0.15, "still sounding after three loops: rms {rms}");
    }

    #[test]
    fn process_allocates_nothing_with_keys_keep_tempo_on() {
        let _s = serial();
        // Four voices of four keys at different pitches, retriggered so the oldest is stolen
        // and a stretcher goes back and forth between voices.
        let plugin = sampler(
            &noise_pcm(480_000),
            true,
            &[(PARAM_POLYPHONY, 4.0), (PARAM_LOOP_MODE, 1.0)],
        );
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let mut run = |n: usize| {
            let keys: &[i16] = match n % 8 {
                0 => &[48, 55, 60, 64],
                4 => &[67, 72],
                _ => &[],
            };
            plugin.process(None, &mut l, &mut r, keys);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        };
        for n in 0..40 {
            run(n);
        }
        let (allocs, frees) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for n in 40..200 {
            run(n);
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
        assert!(audio(&plugin).voice_pool.active_voice_count() > 0);
    }
}

#[cfg(test)]
mod derive_install_tests {
    use super::*;

    fn derived(request: DeriveRequest) -> Box<Derived> {
        Box::new(Derived {
            request,
            asset: build_default_tone_asset(),
            band: None,
            map: None,
        })
    }

    fn request(generation: u64, normalize: bool) -> DeriveRequest {
        DeriveRequest {
            generation,
            toggles: EditToggles {
                reverse: false,
                swap_stereo: false,
                remove_dc_offset: false,
                normalize: normalize.then_some(NormalizeMode::Peak { target_dbfs: -0.1 }),
            },
            cutoff_hz: None,
            ratio_q: RATIO_ONE,
            keep_onsets: false,
        }
    }

    #[test]
    fn only_the_build_last_asked_for_the_installed_asset_is_installed() {
        let mut instance = new_instance(std::ptr::null());
        let (inst, audio) = instance.parts_mut();
        audio.asset_generation = 3;

        // Built for an older asset: handed back, not installed.
        audio.requested = Some(request(3, true));
        inst.derive.results.offer(derived(request(2, true)));
        inst.install_derived(audio);
        assert!(
            audio.derived.is_none(),
            "a stale generation is not installed"
        );
        inst.derive.results.collect_retired();

        // For this asset, but no longer what was asked for: handed back.
        inst.derive.results.offer(derived(request(3, false)));
        inst.install_derived(audio);
        assert!(
            audio.derived.is_none(),
            "a superseded request is not installed"
        );
        inst.derive.results.collect_retired();

        // The one asked for: installed, and the request is satisfied.
        inst.derive.results.offer(derived(request(3, true)));
        inst.install_derived(audio);
        assert_eq!(
            audio.derived.as_ref().map(|d| d.request),
            Some(request(3, true))
        );
        assert_eq!(audio.requested, None);
    }

    #[test]
    fn cutoffs_round_down_to_sixth_octave_steps() {
        for exact in [20.0f32, 150.0, 1_000.0, 12_000.0, 23_999.0] {
            let q = quantize_cutoff_down(exact);
            assert!(q <= exact, "{exact} rounded up to {q}");
            assert!(
                q > exact / 2f32.powf(1.0 / 6.0) * 0.9999,
                "{exact} fell a whole step: {q}"
            );
        }
        // Two cutoffs within one step share the quantized value; a step
        // apart they don't.
        let step = 2f32.powf(1.0 / 6.0);
        let base = quantize_cutoff_down(1_000.0);
        assert_eq!(quantize_cutoff_down(base * 1.001), base);
        assert!(quantize_cutoff_down(base * step * 1.001) > base);
    }
}

/// `clap.voice-info` through the real C ABI, against `clap_test_host`'s
/// host, which offers `clap.voice-info` and logs its `changed` calls.
#[cfg(test)]
mod voice_info_tests {
    use super::*;
    use clap_test_host::TestPlugin;

    fn sampler() -> TestPlugin {
        TestPlugin::new(&clap_entry, PLUGIN_ID)
    }

    /// Sets Polyphony as a param event in `process` would: an atomic store.
    fn set_polyphony(plugin: &TestPlugin, value: f64) {
        unsafe { super::Plugin::shared_of(plugin.ptr()) }
            .params
            .set_value(PARAM_POLYPHONY, value);
    }

    fn process_block(plugin: &TestPlugin, keys: &[i16]) {
        let mut l = [0.0f32; 64];
        let mut r = [0.0f32; 64];
        plugin.process(None, &mut l, &mut r, keys);
    }

    #[test]
    fn get_reports_polyphony_out_of_the_allocated_capacity() {
        let plugin = sampler();
        assert_eq!(
            plugin.voice_info(),
            Some(ClapVoiceInfo {
                voice_count: DEFAULT_POLYPHONY as u32,
                voice_capacity: MAX_POLYPHONY as u32,
                flags: 0,
            })
        );
        set_polyphony(&plugin, 1.0);
        let mono = plugin.voice_info().unwrap();
        assert_eq!((mono.voice_count, mono.voice_capacity), (1, 128));
        // Not a count of sounding voices: playing notes doesn't move it.
        set_polyphony(&plugin, 8.0);
        process_block(&plugin, &[60, 64, 67]);
        assert_eq!(plugin.voice_info().unwrap().voice_count, 8);
    }

    /// A Polyphony change on the audio thread asks for `on_main_thread`,
    /// which calls the host's `changed`, once, on the main thread.
    #[test]
    fn a_polyphony_change_in_process_reaches_changed_on_the_main_thread() {
        let plugin = sampler();
        process_block(&plugin, &[]);
        plugin.on_main_thread();
        assert_eq!(plugin.voice_info_changed(), (0, 0), "nothing changed yet");

        set_polyphony(&plugin, 8.0);
        let requests = plugin.callback_requests();
        std::thread::scope(|s| {
            s.spawn(|| {
                process_block(&plugin, &[]);
                process_block(&plugin, &[]);
            });
        });
        assert_eq!(plugin.callback_requests(), requests + 1, "one request");
        assert_eq!(plugin.voice_info_changed(), (0, 0), "not from process");

        plugin.on_main_thread();
        assert_eq!(plugin.voice_info_changed(), (1, 0));
        assert_eq!(plugin.voice_info().unwrap().voice_count, 8);
        plugin.on_main_thread();
        process_block(&plugin, &[]);
        plugin.on_main_thread();
        assert_eq!(plugin.voice_info_changed(), (1, 0), "reported once");
    }

    /// A corrupt sample-path length can't ask for gigabytes (an abort,
    /// with overcommit off) before the short read: over 1 MiB is refused,
    /// even when the stream really holds that many bytes.
    #[test]
    fn an_oversized_sample_path_is_refused() {
        let plugin = sampler();
        let mut bytes = plugin.save().expect("state saves");
        let len_at = bytes.len() - 4; // no sample: the length is last
        let mut with_path = |len: usize| {
            bytes.truncate(len_at);
            bytes.extend_from_slice(&(len as u32).to_le_bytes());
            bytes.resize(len_at + 4 + len, b'a');
            plugin.load(&bytes)
        };
        assert!(with_path(5), "a short (missing) path still loads");
        assert!(!with_path((1 << 20) + 1));
    }

    /// A NaN from another host's flush, or a corrupt saved state, never
    /// reaches a param.
    #[test]
    fn a_corrupt_state_or_flush_never_stores_a_non_finite_param() {
        let plugin = sampler();
        plugin.flush_values(&[(PARAM_ATTACK, 0.5), (PARAM_ATTACK, f64::NAN)]);
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
        let mut bytes = plugin.save().expect("state saves");
        let at = 8 + 8 * PARAM_ATTACK as usize;
        bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
        assert!(plugin.load(&bytes));
        let default = PARAM_SPECS[PARAM_ATTACK as usize].default as f32 as f64;
        assert_eq!(plugin.get_value(PARAM_ATTACK), Some(default));
    }

    /// `params.flush` may run on the audio thread, so it defers too;
    /// `state_load` is main-thread only and reports at once.
    #[test]
    fn flush_defers_and_state_load_reports_directly() {
        let plugin = sampler();
        plugin.flush_values(&[(PARAM_POLYPHONY, 4.0)]);
        assert_eq!(plugin.voice_info_changed(), (0, 0));
        plugin.on_main_thread();
        assert_eq!(plugin.voice_info_changed(), (1, 0));

        let four = plugin.save().expect("state saves");
        plugin.flush_values(&[(PARAM_POLYPHONY, 16.0)]);
        plugin.on_main_thread();
        assert_eq!(plugin.voice_info_changed(), (2, 0));
        assert!(plugin.load(&four));
        assert_eq!(plugin.voice_info_changed(), (3, 0));
        assert_eq!(plugin.voice_info().unwrap().voice_count, 4);
        // Loading the same Polyphony again is no change.
        assert!(plugin.load(&four));
        assert_eq!(plugin.voice_info_changed(), (3, 0));
    }
}
