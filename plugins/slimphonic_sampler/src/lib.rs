//! The bundled Sampler, a CLAP instrument in Rust built on
//! `crates/resampling`/`sample_asset`. No native GUI: every parameter is
//! reachable through `clap.params`, a sample is loaded through
//! `clap.state`, and a short default sine tone plays until one is. Raw
//! ABI structs come from `crates/clap_abi`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_sampler.so sampler.clap.tmp && mv sampler.clap.tmp sampler.clap
//!
//! Real-time safety: every parameter is a plain atomic read fresh each
//! block. A new sample is decoded on the main thread (`state_load`) and
//! handed to `process` through an `rt_handoff::Mailbox`; the replaced one
//! comes back to `on_main_thread` to be freed, so `process` never
//! allocates or frees for it (see `PluginInstance`). Whole-sample work
//! (the edit toggles' rescan, the cubic path's band-limited copies) runs
//! on a per-instance `sampler-derive` worker thread and reaches `process`
//! through a second `Mailbox` (see `DeriveShared`).
//! `clap.note-ports`/`clap.voice-info` are implemented honestly even
//! though Slimphonic's host only partly exercises them.

use resampling::{
    anti_alias_cutoff_hz, band_limited_copy, AdsrParams, InterpolationQuality, VoicePool,
};
use rt_handoff::Mailbox;
use sample_asset::{
    LoopMode, LoopSettings, LoopedSampleSource, NormalizeMode, SampleAsset, SampleAssetChannel,
    SampleEdits,
};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;

#[cfg(test)]
mod alloc_tracking;

/// `#[cfg(test)]`-only counting allocator -- see `alloc_tracking`'s own
/// doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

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
/// Fraction (0..1) of the sample's length the next note-on starts from;
/// set by the host right before a note-on for a trimmed or caught-up
/// Sample clip. Read once at note-on into that voice's playhead.
const PARAM_START_OFFSET: u32 = 23;
/// Shows/hides the AHDSR cluster and actually enables envelope shaping;
/// off gives every voice a fixed minimal-click gate envelope. See
/// `PluginInstance::envelope_params`.
const PARAM_ENVELOPE_ACTIVE: u32 = 24;
const PARAM_IDS: [u32; 25] = [
    PARAM_ROOT_KEY,
    PARAM_KEYBOARD_TRACKING,
    PARAM_COARSE_TUNE,
    PARAM_FINE_TUNE,
    PARAM_INTERP_QUALITY,
    PARAM_POLYPHONY,
    PARAM_ATTACK,
    PARAM_ATTACK_TENSION,
    PARAM_HOLD,
    PARAM_DECAY,
    PARAM_DECAY_TENSION,
    PARAM_SUSTAIN,
    PARAM_RELEASE,
    PARAM_RELEASE_TENSION,
    PARAM_LOOP_MODE,
    PARAM_LOOP_START,
    PARAM_LOOP_END,
    PARAM_LOOP_CROSSFADE,
    PARAM_REVERSE,
    PARAM_SWAP_STEREO,
    PARAM_REMOVE_DC,
    PARAM_NORMALIZE_MODE,
    PARAM_OUTPUT_GAIN,
    PARAM_START_OFFSET,
    PARAM_ENVELOPE_ACTIVE,
];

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

/// Loads any `symphonia`-supported file, preserving mono/stereo (3+
/// channels downmix to the first two). The same loop as `src/audio.rs`,
/// duplicated since this plugin depends on nothing from the binary.
fn load_audio_file(path: &str) -> Result<SampleAsset, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
    {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("unrecognized audio format: {e}"))?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("no supported audio track found in this file")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let mut interleaved: Vec<f32> = Vec::new();
    let mut src_rate: Option<u32> = None;
    let mut channels: usize = 1;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let spec = *decoded.spec();
        src_rate.get_or_insert(spec.rate);
        channels = spec.channels.count().clamp(1, 2);
        let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sample_buf.copy_interleaved_ref(decoded);
        let samples = sample_buf.samples();
        let src_channels = spec.channels.count().max(1);
        for frame in samples.chunks(src_channels) {
            if channels == 1 {
                interleaved.push(frame[0]);
            } else {
                interleaved.push(frame[0]);
                interleaved.push(frame[1]);
            }
        }
    }

    let src_rate = src_rate.ok_or("file contained no decodable audio")?;
    // `src_rate` alone doesn't guarantee `interleaved` is non-empty: a
    // decoded packet with a real spec but zero samples would set
    // `src_rate` and leave `interleaved` empty, silently producing a
    // zero-length `SampleAsset` with no indication anything was wrong
    // (found while auditing this decode path for
    // plans/20260924.UntrustedInputHardening.md -- channels itself is
    // already safely clamped to 1..=2 a few lines up, so that part of
    // the original concern didn't hold up, but this one does).
    if interleaved.is_empty() {
        return Err("file contained no audio data".to_string());
    }
    Ok(SampleAsset::new(channels as u16, src_rate, interleaved))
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
}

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

/// The worker's whole job for one request: O(sample length), off the
/// audio thread.
fn build_derived(request: DeriveRequest, source: &SampleAsset) -> Derived {
    let mut asset = source.clone();
    request.toggles.apply(&mut asset);
    let band = request.cutoff_hz.map(|cutoff_hz| {
        let right = if asset.channels >= 2 { 1 } else { 0 };
        let rate = asset.sample_rate as f32;
        BandLimited {
            cutoff_hz,
            left: build_band_limited_asset(&asset, 0, cutoff_hz, rate),
            right: build_band_limited_asset(&asset, right, cutoff_hz, rate),
        }
    });
    Derived {
        request,
        asset,
        band,
    }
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
                let derived = build_derived(request, &asset);
                shared.results.offer(Box::new(derived));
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
/// own sample offset (`PluginInstance::segments`) so the block renders
/// in offset-aligned segments: a note starts or stops at its exact
/// sample. Was a `plugin_process`-local enum; moved to module scope so
/// `segments` -- previously a local `Vec` rebuilt every block -- can
/// live on `PluginInstance` instead and be `clear()`-ed rather than
/// reallocated (an adversarial performance review flagged this file's
/// own per-block `Vec::new()`s).
enum Pending {
    // The note's normalized velocity, carried to the voice's gain (this
    // used to be discarded).
    NoteOn {
        key: u8,
        note_id: i64,
        velocity: f32,
    },
    NoteOff {
        key: u8,
    },
    Choke,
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
    start_offset: AtomicF32,
    envelope_active: AtomicF32,
}

/// C5, matching `SAMPLE_CLIP_TRIGGER_NOTE`/`TEST_NOTE` on the host side;
/// Sample-track playback triggers note 72 expecting rate 1.0 there.
const DEFAULT_ROOT_KEY: f32 = 72.0;

impl Params {
    fn new() -> Self {
        Self {
            root_key: AtomicF32::new(DEFAULT_ROOT_KEY),
            keyboard_tracking: AtomicF32::new(1.0),
            coarse_tune: AtomicF32::new(0.0),
            fine_tune: AtomicF32::new(0.0),
            interp_quality: AtomicF32::new(1.0), // Cubic
            polyphony: AtomicF32::new(DEFAULT_POLYPHONY as f32),
            attack: AtomicF32::new(5.0),
            attack_tension: AtomicF32::new(0.0),
            hold: AtomicF32::new(0.0),
            decay: AtomicF32::new(50.0),
            decay_tension: AtomicF32::new(0.0),
            sustain: AtomicF32::new(1.0),
            release: AtomicF32::new(50.0),
            release_tension: AtomicF32::new(0.0),
            loop_mode: AtomicF32::new(0.0), // Off
            loop_start: AtomicF32::new(0.0),
            loop_end: AtomicF32::new(1.0),
            loop_crossfade: AtomicF32::new(0.0),
            reverse: AtomicF32::new(0.0),
            swap_stereo: AtomicF32::new(0.0),
            remove_dc: AtomicF32::new(0.0),
            normalize_mode: AtomicF32::new(0.0), // Off
            output_gain_db: AtomicF32::new(0.0),
            start_offset: AtomicF32::new(0.0),
            envelope_active: AtomicF32::new(0.0),
        }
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
    fn param_value(&self, id: u32) -> Option<f64> {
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
            PARAM_START_OFFSET => self.start_offset.get() as f64,
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.get() as f64,
            _ => return None,
        })
    }

    fn apply_param_value(&self, id: u32, value: f64) {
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
            PARAM_START_OFFSET => self.start_offset.set(v),
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.set(v),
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
    /// `process` publishes the live voice count for `clap.voice-info`.
    active_voices: AtomicU32,
    derive: Arc<DeriveShared>,
    /// The worker, for `process` to unpark; set once in `init`.
    worker_thread: OnceLock<std::thread::Thread>,
    /// Main thread only: joined in `destroy`.
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Shared {
    fn sample_rate(&self) -> f64 {
        f64::from_bits(self.sample_rate_bits.load(Ordering::Relaxed))
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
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
fn new_voice_pool(sample_rate: f64, polyphony: usize) -> VoicePool {
    let mut pool = VoicePool::new(MAX_POLYPHONY as usize, sample_rate as f32);
    pool.set_active_limit(polyphony);
    pool
}

impl AudioState {
    /// The edit toggles and band-limit cutoff `process` renders with now.
    fn current_key(&self) -> (EditToggles, Option<f32>) {
        match &self.derived {
            Some(d) => (d.request.toggles, d.band.as_ref().map(|b| b.cutoff_hz)),
            None => (EditToggles::of(&self.asset.edits), None),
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

    /// Loop settings in real frames from the normalized `PARAM_LOOP_START`/
    /// `_END` (fractions of the current asset, since a fixed CLAP range
    /// can't depend on which sample is loaded).
    fn loop_settings(&self, params: &Params) -> LoopSettings {
        let frame_count = self.asset.frame_count();
        if frame_count == 0 {
            return LoopSettings::default();
        }
        let mode = loop_mode_from_param(params.loop_mode.get());
        let start = (params.loop_start.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize;
        let end = ((params.loop_end.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize)
            .max(start + 1)
            .min(frame_count);
        let loop_len = end - start;
        let crossfade = ((params.loop_crossfade.get().clamp(0.0, 1.0) as f64 * loop_len as f64)
            as usize)
            .min(max_crossfade_len(loop_len));
        LoopSettings {
            mode,
            start,
            end,
            crossfade_len: crossfade,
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

/// The instance behind `plugin_data`, split by who may touch what:
/// `shared` is `Sync` on its own; `audio` is reached only through
/// `audio_of`. No `&mut PluginInstance` is ever formed, so a main-thread
/// callback running during `process` (which CLAP allows) never aliases
/// the audio thread's `&mut AudioState`.
struct PluginInstance {
    /// The host, for `request_callback`; null in unit tests.
    host: *const ClapHost,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `host` is an immutable pointer the host keeps valid for the
// plugin's lifetime, and `clap_host::request_callback` is `[thread-safe]`.
// `shared` is atomics, a `Mutex` and a `Mailbox`, all `Sync`. `audio` is
// only ever dereferenced through `audio_of`, and only from the callbacks
// CLAP runs on the audio thread (`process`, `reset`, and this plugin's own
// `sampler_playhead.get`, which the host calls right after `process`) or
// on the main thread while no processing can happen (`activate`,
// `deactivate`, `destroy`). CLAP never runs two of those at once, so at
// most one `&mut AudioState` exists at any time, and no main-thread
// callback that may run alongside `process` (`params.*`, `state.*`,
// `voice-info.get`, `on_main_thread`) touches `audio`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = DEFAULT_TONE_SAMPLE_RATE as f64;
        let asset = Arc::new(build_default_tone_asset());
        Self {
            host,
            shared: Shared {
                params: Params::new(),
                sample_rate_bits: AtomicU64::new(sample_rate.to_bits()),
                sample_path: Mutex::new(None),
                swap: Mailbox::new(),
                next_generation: AtomicU64::new(0),
                active_voices: AtomicU32::new(0),
                derive: Arc::new(DeriveShared {
                    request: Mutex::new(None),
                    source: Mutex::new(Some((0, asset.clone()))),
                    results: Mailbox::new(),
                    shutdown: AtomicBool::new(false),
                }),
                worker_thread: OnceLock::new(),
                worker: Mutex::new(None),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate,
                asset,
                voice_pool: new_voice_pool(sample_rate, DEFAULT_POLYPHONY as usize),
                voice_pool_capacity: DEFAULT_POLYPHONY as usize,
                asset_generation: 0,
                derived: None,
                requested: None,
                segments: Vec::with_capacity(SEGMENTS_CAPACITY),
                finished_notes: Vec::with_capacity(FINISHED_CAPACITY),
                finished_voices: Vec::with_capacity(FINISHED_CAPACITY),
            }),
        }
    }

    /// Starts the `sampler-derive` worker. Main thread, from `init`.
    fn start_worker(&self) -> bool {
        let derive = self.shared.derive.clone();
        let Ok(handle) = std::thread::Builder::new()
            .name("sampler-derive".to_string())
            .spawn(move || derive_worker(derive))
        else {
            return false;
        };
        let _ = self.shared.worker_thread.set(handle.thread().clone());
        *lock(&self.shared.worker) = Some(handle);
        true
    }

    /// Stops and joins the worker. Main thread, from `destroy`.
    fn stop_worker(&self) {
        self.shared.derive.shutdown.store(true, Ordering::Release);
        if let Some(handle) = lock(&self.shared.worker).take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }

    /// Audio thread, at block start: installs a finished build if it is
    /// the one last asked for, for the installed asset; otherwise hands it
    /// straight back, unused. No allocation, no free.
    fn install_derived(&self, audio: &mut AudioState) {
        let results = &self.shared.derive.results;
        let Some(new) = results.take() else {
            return;
        };
        if new.request.generation == audio.asset_generation && Some(new.request) == audio.requested
        {
            audio.requested = None;
            #[cfg(test)]
            INSTALLED_BUILDS.fetch_add(1, Ordering::Relaxed);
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
        let (have_toggles, have_cutoff) = audio.current_key();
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
        let want = DeriveRequest {
            generation: audio.asset_generation,
            toggles: self.shared.params.edit_toggles(),
            cutoff_hz: needed_cutoff.or(have_cutoff),
        };
        if (want.toggles, want.cutoff_hz) == (have_toggles, have_cutoff) {
            // Already rendering it; a build still in flight is now stale.
            audio.requested = None;
            return;
        }
        if audio.requested == Some(want) {
            return;
        }
        let mut slot = match self.shared.derive.request.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        *slot = Some(want);
        drop(slot);
        audio.requested = Some(want);
        if let Some(worker) = self.shared.worker_thread.get() {
            worker.unpark();
        }
    }

    /// Asks the host for `on_main_thread`, where the retired swap is freed.
    fn request_main_thread_callback(&self) {
        if !self.host.is_null() {
            // SAFETY: the host outlives the plugin; `request_callback` is
            // `[thread-safe]`.
            unsafe { ((*self.host).request_callback)(self.host) };
        }
    }

    /// Installs a pending new sample, if `process`/`activate` may take one.
    /// Audio-thread state; the caller holds `audio`.
    fn install_pending_swap(&self, audio: &mut AudioState) -> bool {
        let Some(mut swap) = self.shared.swap.take() else {
            return false;
        };
        audio.install(&mut swap, &self.shared.params);
        self.shared.swap.retire(swap);
        true
    }

    /// Hands a newly decoded sample to `process`. Main thread.
    fn offer_asset(&self, mut asset: SampleAsset) {
        self.shared.params.edit_toggles().apply(&mut asset);
        let asset = Arc::new(asset);
        let generation = self.shared.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        // The worker's clone first, so a request for this generation always
        // finds its asset.
        *lock(&self.shared.derive.source) = Some((generation, asset.clone()));
        #[cfg(test)]
        LIVE_SWAPS.fetch_add(1, Ordering::Relaxed);
        self.shared.swap.offer(Box::new(SamplerSwap {
            asset,
            voice_pool: new_voice_pool(
                self.shared.sample_rate(),
                self.shared.params.polyphony_limit(),
            ),
            generation,
            derived: None,
        }));
    }
}

// clap_plugin vtable

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`,
/// `process` and `sampler_playhead.get` (see `PluginInstance`'s `Sync`
/// argument), and only once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || shared_of(plugin).start_worker())
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
        inst.stop_worker();
        drop(inst);
        clap_abi::drop_guarded_plugin(plugin);
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = shared_of(plugin);
        let audio = audio_of(plugin);
        audio.sample_rate = sample_rate.max(1.0);
        inst.shared
            .sample_rate_bits
            .store(audio.sample_rate.to_bits(), Ordering::Relaxed);
        audio.voice_pool_capacity = inst.shared.params.polyphony_limit();
        audio.voice_pool = new_voice_pool(audio.sample_rate, audio.voice_pool_capacity);
        // A sample loaded before activation; main thread, so collected at once.
        inst.install_pending_swap(audio);
        inst.shared.swap.collect_retired();
        true
    })
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).voice_pool.reset();
    })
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
        let shared = shared_of(plugin);
        let inst = audio_of(plugin);
        let params = &shared.shared.params;
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        // A sample `state_load` decoded on the main thread: installed by
        // swapping, and the replaced one handed back to be freed there.
        if shared.install_pending_swap(inst) {
            shared.request_main_thread_callback();
        }
        shared.install_derived(inst);

        // Polyphony: a limit on a pool built for `MAX_POLYPHONY`, so a change
        // never reallocates.
        let capacity = params.polyphony_limit();
        if capacity != inst.voice_pool_capacity {
            inst.voice_pool.set_active_limit(capacity);
            inst.voice_pool_capacity = capacity;
        }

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
        let mut order = 0u32;
        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            let n = (events.size)(proc.in_events);
            for i in 0..n {
                let header = (events.get)(proc.in_events, i);
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                match (*header).event_type {
                    CLAP_EVENT_PARAM_VALUE => {
                        let ev = &*(header as *const ClapEventParamValue);
                        params.apply_param_value(ev.param_id, ev.value);
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        if ev.key >= 0 {
                            // Clamped defensively: FFI-sourced.
                            let velocity = (ev.velocity as f32).clamp(0.0, 1.0);
                            order += 1;
                            inst.segments.push((
                                (*header).time,
                                order,
                                Pending::NoteOn {
                                    key: ev.key as u8,
                                    note_id: ev.note_id as i64,
                                    velocity,
                                },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        if ev.key >= 0 {
                            order += 1;
                            inst.segments.push((
                                (*header).time,
                                order,
                                Pending::NoteOff { key: ev.key as u8 },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_CHOKE => {
                        order += 1;
                        inst.segments.push(((*header).time, order, Pending::Choke));
                    }
                    _ => {}
                }
            }
        }
        // In place, no allocation (a stable sort may allocate a buffer).
        inst.segments
            .sort_unstable_by_key(|(time, order, _)| (*time, *order));

        // Every `PARAM_VALUE` event was applied in the scan above, so every
        // segment sees the block's final param state.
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
                finished_notes.extend(
                    inst.finished_voices
                        .drain(..)
                        .map(|(note, note_id)| (time, note, note_id)),
                );
            }
            match pending {
                Pending::NoteOn {
                    key,
                    note_id,
                    velocity,
                } => {
                    let ratio = inst.playback_ratio_for_note(params, key as i32);
                    let envelope = params.envelope_params();
                    // Read once at note-on; a later change doesn't move a playing
                    // voice.
                    let start_frame = params.start_offset.get().clamp(0.0, 1.0) as f64
                        * inst.asset.frame_count() as f64;
                    inst.voice_pool.note_on_at(
                        key,
                        note_id,
                        ratio,
                        envelope,
                        start_frame,
                        velocity,
                    );
                }
                // Ungated whenever Envelope is off, so a note-off never chokes the
                // sample early; the release point is still recorded for
                // `LoopMode::UntilRelease`.
                Pending::NoteOff { key } => inst
                    .voice_pool
                    .note_off(key, params.envelope_active.get() >= 0.5),
                Pending::Choke => inst.voice_pool.reset(),
            }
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
            finished_notes.extend(
                inst.finished_voices
                    .drain(..)
                    .map(|(note, note_id)| (frame_count as u32, note, note_id)),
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
        shared.shared.active_voices.store(
            inst.voice_pool.active_voice_count() as u32,
            Ordering::Relaxed,
        );
        shared.request_derive(inst, interp_quality);

        CLAP_PROCESS_CONTINUE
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
        let shared = &shared_of(plugin).shared;
        let info = &mut *info;
        info.voice_count = shared.active_voices.load(Ordering::Relaxed);
        info.voice_capacity = shared.params.polyphony_limit() as u32;
        info.flags = 0;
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
        let params = &shared_of(plugin).shared.params;
        let inst = audio_of(plugin);
        let Some((raw_playhead, release_anchor)) = inst.voice_pool.newest_voice_playhead() else {
            return false;
        };
        let frame_count = inst.asset.frame_count();
        if frame_count == 0 {
            return false;
        }
        let loop_settings = inst.loop_settings(params);
        let source = LoopedSampleSource {
            asset: &inst.asset,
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
        *out_position = wrapped as f32 / frame_count as f32;
        true
    })
}

static SAMPLER_PLAYHEAD_EXT: ClapPluginSamplerPlayhead = ClapPluginSamplerPlayhead {
    get: sampler_playhead_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || PARAM_IDS.len() as u32)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(&id) = PARAM_IDS.get(index as usize) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = id;
        info.cookie = std::ptr::null_mut();
        write_c_string(&mut info.module, "");

        let (name, flags, min, max, default): (&str, u32, f64, f64, f64) = match id {
            PARAM_ROOT_KEY => (
                "Root Key",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                127.0,
                DEFAULT_ROOT_KEY as f64,
            ),
            PARAM_KEYBOARD_TRACKING => (
                "Keyboard Tracking",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                1.0,
                1.0,
            ),
            PARAM_COARSE_TUNE => (
                "Coarse Tune",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                -48.0,
                48.0,
                0.0,
            ),
            PARAM_FINE_TUNE => ("Fine Tune", CLAP_PARAM_IS_AUTOMATABLE, -100.0, 100.0, 0.0),
            // 0=None (nearest-neighbor), 1=Cubic, 2=Sinc.
            PARAM_INTERP_QUALITY => (
                "Interpolation",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                2.0,
                1.0,
            ),
            PARAM_POLYPHONY => (
                "Polyphony",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                1.0,
                MAX_POLYPHONY,
                DEFAULT_POLYPHONY,
            ),
            // Attack/Hold/Decay/Release in milliseconds (what the shared knob
            // cluster assumes), converted at the DSP boundary. The maxima
            // (32s, Hold 4s) are the knob curve's reference ceilings.
            PARAM_ATTACK => ("Attack", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 32_000.0, 5.0),
            PARAM_ATTACK_TENSION => ("Attack Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
            PARAM_HOLD => ("Hold", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 4_000.0, 0.0),
            PARAM_DECAY => ("Decay", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 32_000.0, 50.0),
            PARAM_DECAY_TENSION => ("Decay Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
            PARAM_SUSTAIN => ("Sustain", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 1.0),
            PARAM_RELEASE => ("Release", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 32_000.0, 50.0),
            PARAM_RELEASE_TENSION => ("Release Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
            // 0=Off, 1=Forward, 2=PingPong, 3=UntilRelease.
            PARAM_LOOP_MODE => (
                "Loop Mode",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                3.0,
                0.0,
            ),
            // A normalized fraction of the loaded sample's length, since a
            // fixed CLAP range can't depend on which sample is loaded.
            PARAM_LOOP_START => ("Loop Start", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
            PARAM_LOOP_END => ("Loop End", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 1.0),
            PARAM_LOOP_CROSSFADE => ("Loop Crossfade", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
            PARAM_REVERSE => (
                "Reverse",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                1.0,
                0.0,
            ),
            PARAM_SWAP_STEREO => (
                "Swap Stereo",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                1.0,
                0.0,
            ),
            PARAM_REMOVE_DC => (
                "Remove DC Offset",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                1.0,
                0.0,
            ),
            // 0=Off, 1=Peak (-0.1dBFS), 2=RMS (-18dBFS), fixed targets.
            PARAM_NORMALIZE_MODE => (
                "Normalize",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                2.0,
                0.0,
            ),
            PARAM_OUTPUT_GAIN => ("Output Gain", CLAP_PARAM_IS_AUTOMATABLE, -12.0, 6.0, 0.0),
            // Normally driven by `set_param_by_name` right before a note-on;
            // still an ordinary automatable param.
            PARAM_START_OFFSET => ("Start Offset", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
            PARAM_ENVELOPE_ACTIVE => (
                "Envelope",
                CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
                0.0,
                1.0,
                0.0,
            ),
            _ => return false,
        };
        write_c_string(&mut info.name, name);
        info.flags = flags;
        info.min_value = min;
        info.max_value = max;
        info.default_value = default;
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        match shared_of(plugin).shared.params.param_value(param_id) {
            Some(v) => {
                *out_value = v;
                true
            }
            None => false,
        }
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let text = match param_id {
            PARAM_ROOT_KEY => format!("{}", value.round() as i32),
            PARAM_KEYBOARD_TRACKING
            | PARAM_REVERSE
            | PARAM_SWAP_STEREO
            | PARAM_REMOVE_DC
            | PARAM_ENVELOPE_ACTIVE => if value >= 0.5 { "On" } else { "Off" }.to_string(),
            PARAM_COARSE_TUNE => format!("{:+} st", value.round() as i32),
            PARAM_FINE_TUNE => format!("{value:+.0} ct"),
            PARAM_INTERP_QUALITY => ["None", "Cubic", "Sinc"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_POLYPHONY => format!("{}", value.round() as i32),
            PARAM_ATTACK | PARAM_HOLD | PARAM_DECAY | PARAM_RELEASE => format!("{value:.1} ms"),
            PARAM_ATTACK_TENSION | PARAM_DECAY_TENSION | PARAM_RELEASE_TENSION => {
                format!("{value:+.2}")
            }
            PARAM_SUSTAIN => format!("{:.0}%", value * 100.0),
            PARAM_LOOP_MODE => ["Off", "Forward", "Ping-Pong", "Until Release"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_LOOP_START | PARAM_LOOP_END | PARAM_LOOP_CROSSFADE | PARAM_START_OFFSET => {
                format!("{:.1}%", value * 100.0)
            }
            PARAM_NORMALIZE_MODE => ["Off", "Peak", "RMS"]
                .get(value.round() as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            PARAM_OUTPUT_GAIN => format!("{value:+.1} dB"),
            _ => return false,
        };
        let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
        let bytes = text.as_bytes();
        let n = bytes.len().min(out.len().saturating_sub(1));
        out[..n].copy_from_slice(&bytes[..n]);
        if n < out.len() {
            out[n] = 0;
        }
        true
    })
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Ok(text) = CStr::from_ptr(text).to_str() else {
            return false;
        };
        let numeric: String = text
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
            .collect();
        match numeric.parse::<f64>() {
            Ok(v) => {
                *out_value = v;
                true
            }
            Err(_) => false,
        }
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        if in_events.is_null() {
            return;
        }
        // Either thread; touches only the param atomics.
        let params = &shared_of(plugin).shared.params;
        let events = &*in_events;
        let n = (events.size)(in_events);
        for i in 0..n {
            let header = (events.get)(in_events, i);
            if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            params.apply_param_value(ev.param_id, ev.value);
        }
    })
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// clap.state: magic+version, every param's f64 in `PARAM_IDS` order,
// then the sample path (`u32` length + UTF-8; 0 = default tone).

const STATE_MAGIC: u32 = 0x534d_504c; // "SMPL"
const STATE_VERSION: u32 = 1;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = &shared_of(plugin).shared;
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for &id in &PARAM_IDS {
            let value = shared.params.param_value(id).unwrap_or(0.0);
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
unsafe fn state_load_raw_pcm(
    inst: &PluginInstance,
    stream: *const ClapIStream,
    frame_count: u32,
) -> bool {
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
    let rate = inst.shared.sample_rate().max(1.0) as u32;
    inst.offer_asset(SampleAsset::new(2, rate, data));
    *inst
        .shared
        .sample_path
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly while `process` runs: decodes here and hands
        // the result over through the mailbox, never touching `audio`.
        let inst = shared_of(plugin);
        inst.shared.swap.collect_retired();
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
        if version != STATE_VERSION {
            return false;
        }
        for &id in &PARAM_IDS {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            inst.shared
                .params
                .apply_param_value(id, f64::from_le_bytes(buf));
        }
        let mut len_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut len_buf) {
            return false;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > 0 {
            let mut path_buf = vec![0u8; len];
            if !stream_read_exact(stream, &mut path_buf) {
                return false;
            }
            let Ok(path) = String::from_utf8(path_buf) else {
                return false;
            };
            // A missing file must not fail the whole load: keep what's loaded
            // and remember the path for a later re-point.
            if let Ok(asset) = load_audio_file(&path) {
                inst.offer_asset(asset);
            }
            *inst
                .shared
                .sample_path
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(path);
        }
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
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_NOTE_PORTS {
            &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
        } else if id == CLAP_EXT_VOICE_INFO {
            &VOICE_INFO_EXT as *const ClapPluginVoiceInfo as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_SAMPLER_PLAYHEAD {
            &SAMPLER_PLAYHEAD_EXT as *const ClapPluginSamplerPlayhead as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

/// Frees what `process` retired (see `PluginInstance::install_pending_swap`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        shared_of(plugin).shared.swap.collect_retired();
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.sampler";
const PLUGIN_NAME: &CStr = c"Slim Sampler";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr =
    c"Sample playback instrument with loop points and non-destructive edits";
const FEATURE_INSTRUMENT: &CStr = c"instrument";
const FEATURE_SAMPLER: &CStr = c"sampler";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_INSTRUMENT.as_ptr(),
            FEATURE_SAMPLER.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
        DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
    })
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
            return std::ptr::null();
        };
        if id != PLUGIN_ID.to_str().unwrap() {
            return std::ptr::null();
        }
        let instance = Box::new(PluginInstance::new(host));
        let plugin = ClapPlugin {
            desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
            plugin_data: Box::into_raw(instance) as *mut c_void,
            init: plugin_init,
            destroy: plugin_destroy,
            activate: plugin_activate,
            deactivate: plugin_deactivate,
            start_processing: plugin_start_processing,
            stop_processing: plugin_stop_processing,
            reset: plugin_reset,
            process: plugin_process,
            get_extension: plugin_get_extension,
            on_main_thread: plugin_on_main_thread,
        };
        clap_abi::into_guarded_plugin(plugin)
    })
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn entry_deinit() {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
        if id == CLAP_PLUGIN_FACTORY_ID {
            &FACTORY as *const ClapPluginFactory as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

/// The one symbol a CLAP host looks for (`clap_entry`), a `static` per
/// the spec.
#[no_mangle]
#[allow(non_upper_case_globals)] // the CLAP spec's own required symbol name
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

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
mod scratch_alloc_tests {
    use super::*;

    /// The bug this guards: `segments`/`finished_notes` used to be
    /// local `Vec::new()`s rebuilt every `plugin_process` call (found
    /// by an adversarial performance review). Now they're persisted
    /// `PluginInstance` fields, moved out via `mem::take` and back
    /// rather than reallocated. Exercises the same push/drain/mem::take
    /// cycle directly on the fields, rather than through the full
    /// C-ABI `plugin_process` entry point (no existing harness for
    /// that in this crate) -- the property under test is these two
    /// fields' own allocation behavior.
    #[test]
    fn segments_and_finished_notes_do_not_reallocate_once_warmed_up() {
        let mut instance = PluginInstance::new(std::ptr::null());
        let inst = instance.audio.get_mut();

        // Warm-up: each Vec grows once, deliberately excluded from the
        // count.
        inst.segments.push((0, 0, Pending::Choke));
        inst.finished_notes.push((0, 60, 0));
        let mut segments = std::mem::take(&mut inst.segments);
        let mut finished_notes = std::mem::take(&mut inst.finished_notes);
        segments.clear();
        finished_notes.clear();
        inst.segments = segments;
        inst.finished_notes = finished_notes;

        let before = crate::alloc_tracking::thread_alloc_count();
        for _ in 0..50 {
            let mut segments = std::mem::take(&mut inst.segments);
            let mut finished_notes = std::mem::take(&mut inst.finished_notes);
            segments.push((0, 0, Pending::Choke));
            finished_notes.push((0, 60, 0));
            for _ in segments.drain(..) {}
            for _ in finished_notes.drain(..) {}
            inst.segments = segments;
            inst.finished_notes = finished_notes;
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated take/push/drain/put-back cycles once both Vecs have grown past zero capacity once");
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
    static SERIAL: Mutex<()> = Mutex::new(());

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
                let ptr = factory_create_plugin(std::ptr::null(), &*host, PLUGIN_ID.as_ptr());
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
                out_events: std::ptr::null(),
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
            unsafe { shared_of(self.ptr) }
                .shared
                .params
                .apply_param_value(id, value);
        }

        fn audio(&self) -> &AudioState {
            unsafe { &*shared_of(self.ptr).audio.get() }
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
        for &id in &PARAM_IDS {
            bytes.extend_from_slice(&params.param_value(id).unwrap().to_le_bytes());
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
        let dir = std::env::temp_dir().join(format!("slim_sampler_handoff_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
            for &id in &PARAM_IDS {
                let mut out = 0.0;
                unsafe {
                    assert!(params_get_value(plugin.ptr, id, &mut out));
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
        let _ = std::fs::remove_dir_all(&dir);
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

        let allocs = crate::alloc_tracking::thread_alloc_count();
        let frees = crate::alloc_tracking::thread_free_count();
        plugin.process_into(&mut l, &mut r, &[]); // installs the swap
        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(
            crate::alloc_tracking::thread_alloc_count(),
            allocs,
            "allocations"
        );
        assert_eq!(crate::alloc_tracking::thread_free_count(), frees, "frees");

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
        assert!(plugin.load(&noise_pcm(48_000 * 4)));
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[60]); // installs the sample
        plugin.on_main_thread();
        let installed_before = INSTALLED_BUILDS.load(Ordering::Relaxed);

        let allocs = crate::alloc_tracking::thread_alloc_count();
        let frees = crate::alloc_tracking::thread_free_count();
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
        let allocs = crate::alloc_tracking::thread_alloc_count() - allocs;
        let frees = crate::alloc_tracking::thread_free_count() - frees;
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
}

/// `process`'s install rule for a finished build, without a worker.
#[cfg(test)]
mod derive_install_tests {
    use super::*;

    fn derived(request: DeriveRequest) -> Box<Derived> {
        Box::new(Derived {
            request,
            asset: build_default_tone_asset(),
            band: None,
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
        }
    }

    #[test]
    fn only_the_build_last_asked_for_the_installed_asset_is_installed() {
        let mut instance = PluginInstance::new(std::ptr::null());
        let inst = &instance;
        let audio = unsafe { &mut *inst.audio.get() };
        audio.asset_generation = 3;

        // Built for an older asset: handed back, not installed.
        audio.requested = Some(request(3, true));
        inst.shared.derive.results.offer(derived(request(2, true)));
        inst.install_derived(audio);
        assert!(
            audio.derived.is_none(),
            "a stale generation is not installed"
        );
        inst.shared.derive.results.collect_retired();

        // For this asset, but no longer what was asked for: handed back.
        inst.shared.derive.results.offer(derived(request(3, false)));
        inst.install_derived(audio);
        assert!(
            audio.derived.is_none(),
            "a superseded request is not installed"
        );
        inst.shared.derive.results.collect_retired();

        // The one asked for: installed, and the request is satisfied.
        inst.shared.derive.results.offer(derived(request(3, true)));
        inst.install_derived(audio);
        assert_eq!(
            audio.derived.as_ref().map(|d| d.request),
            Some(request(3, true))
        );
        assert_eq!(audio.requested, None);
        let _ = instance.audio.get_mut();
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
