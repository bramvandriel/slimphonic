//! The bundled Sampler, a CLAP instrument in Rust built on
//! `crates/resampling`/`sample_asset`. No native GUI: every parameter is
//! reachable through `clap.params`, a sample is loaded through
//! `clap.state`, and a short default sine tone plays until one is. Raw
//! ABI structs come from `crates/clap_abi`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_sampler.so sampler.clap
//!
//! Real-time safety: every parameter is a plain atomic read fresh each
//! block; file loading (`state_load`) runs on the main thread only.
//! `clap.note-ports`/`clap.voice-info` are implemented honestly even
//! though Slimphonic's host only partly exercises them.

use resampling::{
    anti_alias_cutoff_hz, band_limited_copy, AdsrParams, InterpolationQuality, VoicePool,
};
use sample_asset::{
    LoopMode, LoopSettings, LoopedSampleSource, NormalizeMode, SampleAsset, SampleAssetChannel,
    SampleEdits,
};
use std::ffi::{c_char, c_void, CStr};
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

// Cubic anti-aliasing pre-pass cache

/// Cutoff quantization before comparing against the cache, so a
/// microscopic pitch wobble doesn't rebuild it.
const CUTOFF_QUANTIZE_HZ: f32 = 10.0;

/// See `PluginInstance::band_limit_cache`. A filtered finite copy of
/// each channel's edit-applied signal, built via `SampleAssetChannel`
/// (never a looping source) and wrapped in an edit-free `SampleAsset`
/// so `LoopedSampleSource` loops over the filtered data with the same
/// frame indices.
struct BandLimitCache {
    asset_generation: u64,
    edits: SampleEdits,
    cutoff_hz: f32,
    filtered_l: SampleAsset,
    filtered_r: SampleAsset,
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

/// Rebuilds `*cache` if stale, then returns `(filtered_l, filtered_r)`.
/// A free function over separate `cache`/`asset` parameters so a caller
/// can hold a disjoint `&mut inst.voice_pool` borrow afterwards.
fn ensure_band_limit_cache<'a>(
    cache: &'a mut Option<BandLimitCache>,
    asset: &SampleAsset,
    asset_generation: u64,
    cutoff_hz: f32,
    right_channel: usize,
) -> (&'a SampleAsset, &'a SampleAsset) {
    let quantized_cutoff = (cutoff_hz / CUTOFF_QUANTIZE_HZ).round() * CUTOFF_QUANTIZE_HZ;
    let stale = match cache.as_ref() {
        Some(c) => {
            c.asset_generation != asset_generation
                || c.edits != asset.edits
                || (c.cutoff_hz - quantized_cutoff).abs() > f32::EPSILON
        }
        None => true,
    };
    if stale {
        let sample_rate = asset.sample_rate as f32;
        let filtered_l = build_band_limited_asset(asset, 0, quantized_cutoff, sample_rate);
        let filtered_r =
            build_band_limited_asset(asset, right_channel, quantized_cutoff, sample_rate);
        *cache = Some(BandLimitCache {
            asset_generation,
            edits: asset.edits,
            cutoff_hz: quantized_cutoff,
            filtered_l,
            filtered_r,
        });
    }
    let c = cache.as_ref().unwrap();
    (&c.filtered_l, &c.filtered_r)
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

struct PluginInstance {
    sample_rate: f64,
    asset: SampleAsset,
    /// The path last loaded, persisted by `clap.state`; `None` while
    /// playing the default tone.
    sample_path: Option<String>,
    voice_pool: VoicePool,
    /// The `PARAM_POLYPHONY` value `voice_pool` was built for; a change
    /// needs a fresh pool, detected once per block.
    voice_pool_capacity: usize,
    /// Bumped whenever `asset` is replaced; part of the cache's key.
    asset_generation: u64,
    /// Cache for the cubic anti-aliasing pre-pass: rebuilding a filtered
    /// copy of the whole sample every block is nowhere near real-time
    /// safe. Rebuilt only when the asset, edits or rounded cutoff change.
    band_limit_cache: Option<BandLimitCache>,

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
    /// Per-block scratch for `plugin_process` -- persisted and fully
    /// drained (never reallocated) each call, rather than a local `Vec::
    /// new()` rebuilt every block. See `Pending`'s own doc comment.
    segments: Vec<(u32, Pending)>,
    finished_notes: Vec<(u32, u8, i64)>,
}

/// C5, matching `SAMPLE_CLIP_TRIGGER_NOTE`/`TEST_NOTE` on the host side;
/// Sample-track playback triggers note 72 expecting rate 1.0 there.
const DEFAULT_ROOT_KEY: f32 = 72.0;

impl PluginInstance {
    fn new(_host: *const ClapHost) -> Self {
        Self {
            sample_rate: DEFAULT_TONE_SAMPLE_RATE as f64,
            asset: build_default_tone_asset(),
            sample_path: None,
            voice_pool: VoicePool::new(DEFAULT_POLYPHONY as usize, DEFAULT_TONE_SAMPLE_RATE as f32),
            voice_pool_capacity: DEFAULT_POLYPHONY as usize,
            asset_generation: 0,
            band_limit_cache: None,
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
            segments: Vec::new(),
            finished_notes: Vec::new(),
        }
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

    /// The tuning ratio combined with the ratio between the asset's native
    /// rate and the session rate, so a 44.1kHz sample in a 48kHz session
    /// isn't ~9% sharp. `resampling` is deliberately rate-agnostic.
    fn playback_ratio_for_note(&self, key: i32) -> f32 {
        let tuning_ratio = resampling::playback_ratio(
            key,
            self.root_key.get().round() as i32,
            self.keyboard_tracking.get() >= 0.5,
            self.coarse_tune.get().round(),
            self.fine_tune.get(),
        );
        let sample_rate_ratio = self.asset.sample_rate as f32 / self.sample_rate as f32;
        tuning_ratio * sample_rate_ratio
    }

    /// Loop settings in real frames from the normalized `PARAM_LOOP_START`/
    /// `_END` (fractions of the current asset, since a fixed CLAP range
    /// can't depend on which sample is loaded).
    fn loop_settings(&self) -> LoopSettings {
        let frame_count = self.asset.frame_count();
        if frame_count == 0 {
            return LoopSettings::default();
        }
        let mode = loop_mode_from_param(self.loop_mode.get());
        let start = (self.loop_start.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize;
        let end = ((self.loop_end.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize)
            .max(start + 1)
            .min(frame_count);
        let loop_len = end - start;
        let crossfade = ((self.loop_crossfade.get().clamp(0.0, 1.0) as f64 * loop_len as f64)
            as usize)
            .min(max_crossfade_len(loop_len));
        LoopSettings {
            mode,
            start,
            end,
            crossfade_len: crossfade,
        }
    }

    /// Applies the edit-toggle params to `asset.edits` and recomputes
    /// caches, once per block; the rescan only runs when something changed.
    fn sync_edits_from_params(&mut self) {
        let reverse = self.reverse.get() >= 0.5;
        let swap_stereo = self.swap_stereo.get() >= 0.5;
        let remove_dc_offset = self.remove_dc.get() >= 0.5;
        let normalize = normalize_mode_from_param(self.normalize_mode.get());
        let unchanged = self.asset.edits.reverse == reverse
            && self.asset.edits.swap_stereo == swap_stereo
            && self.asset.edits.remove_dc_offset == remove_dc_offset
            && self.asset.edits.normalize == normalize;
        if unchanged {
            return;
        }
        self.asset.edits.reverse = reverse;
        self.asset.edits.swap_stereo = swap_stereo;
        self.asset.edits.remove_dc_offset = remove_dc_offset;
        self.asset.edits.normalize = normalize;
        self.asset.recompute_caches();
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

// clap_plugin vtable

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0);
    let capacity = inst
        .polyphony
        .get()
        .round()
        .clamp(1.0, MAX_POLYPHONY as f32) as usize;
    inst.voice_pool = VoicePool::new(capacity, inst.sample_rate as f32);
    inst.voice_pool_capacity = capacity;
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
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
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
    let proc = &*process;
    let frame_count = proc.frames_count as usize;

    // A `PARAM_POLYPHONY` change needs a fresh `VoicePool` (its capacity
    // is fixed at construction) — checked once per block, not per event.
    let capacity = inst
        .polyphony
        .get()
        .round()
        .clamp(1.0, MAX_POLYPHONY as f32) as usize;
    if capacity != inst.voice_pool_capacity {
        inst.voice_pool = VoicePool::new(capacity, inst.sample_rate as f32);
        inst.voice_pool_capacity = capacity;
    }
    inst.sync_edits_from_params();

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
                    inst.apply_param_value(ev.param_id, ev.value);
                }
                CLAP_EVENT_NOTE_ON => {
                    let ev = &*(header as *const ClapEventNote);
                    if ev.key >= 0 {
                        // Clamped defensively: FFI-sourced.
                        let velocity = (ev.velocity as f32).clamp(0.0, 1.0);
                        inst.segments.push((
                            (*header).time,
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
                        inst.segments
                            .push(((*header).time, Pending::NoteOff { key: ev.key as u8 }));
                    }
                }
                CLAP_EVENT_NOTE_CHOKE => {
                    inst.segments.push(((*header).time, Pending::Choke));
                }
                _ => {}
            }
        }
    }
    inst.segments.sort_by_key(|(time, _)| *time);

    // Every `PARAM_VALUE` event was applied in the scan above, so every
    // segment sees the block's final param state.
    let interp_quality = interp_quality_from_param(inst.interp_quality.get());
    let loop_settings = inst.loop_settings();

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
    for (time, pending) in segments.drain(..) {
        let time = time.min(frame_count as u32);
        if time > cursor {
            // Deliberately left as a plain local, not a third `inst`-
            // owned scratch field like `segments`/`finished_notes`
            // above: `render_stereo_and_collect_finished` (`crates/
            // resampling`) always returns a freshly allocated `Vec`
            // regardless of what this caller does with it, so reusing
            // this one wouldn't actually remove the real allocation,
            // only add `mem::take`/put-back ceremony around it for no
            // benefit. Usually empty (a voice finishing exactly this
            // block is the exception, not the rule), so `Vec::new()`'s
            // own zero-capacity start costs nothing on most calls.
            let mut finished = Vec::new();
            render_segment(
                inst,
                interp_quality,
                loop_settings,
                out_l,
                out_r,
                cursor as usize,
                time as usize,
                &mut finished,
            );
            finished_notes.extend(
                finished
                    .into_iter()
                    .map(|(note, note_id)| (time, note, note_id)),
            );
        }
        match pending {
            Pending::NoteOn {
                key,
                note_id,
                velocity,
            } => {
                let ratio = inst.playback_ratio_for_note(key as i32);
                let envelope = inst.envelope_params();
                // Read once at note-on; a later change doesn't move a playing
                // voice.
                let start_frame = inst.start_offset.get().clamp(0.0, 1.0) as f64
                    * inst.asset.frame_count() as f64;
                inst.voice_pool
                    .note_on_at(key, note_id, ratio, envelope, start_frame, velocity);
            }
            // Ungated whenever Envelope is off, so a note-off never chokes the
            // sample early; the release point is still recorded for
            // `LoopMode::UntilRelease`.
            Pending::NoteOff { key } => inst
                .voice_pool
                .note_off(key, inst.envelope_active.get() >= 0.5),
            Pending::Choke => {
                inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
            }
        }
        cursor = time;
    }
    if (cursor as usize) < frame_count {
        let mut finished = Vec::new();
        render_segment(
            inst,
            interp_quality,
            loop_settings,
            out_l,
            out_r,
            cursor as usize,
            frame_count,
            &mut finished,
        );
        finished_notes.extend(
            finished
                .into_iter()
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

    let gain = db_to_linear(inst.output_gain_db.get());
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

    CLAP_PROCESS_CONTINUE
}

/// Renders `[start, end)` for both channels from one shared playhead per
/// voice (`render_stereo_and_collect_finished`), appending finished
/// voices to `finished_notes`. The cubic path's anti-aliasing filters
/// the raw finite signal via `band_limited_channels` (never a looping
/// source) and caches it. The fastest active voice's ratio picks the
/// shared cutoff; a slower voice gets a stricter cutoff than it needs.
#[allow(clippy::too_many_arguments)]
fn render_segment(
    inst: &mut PluginInstance,
    quality: InterpolationQuality,
    loop_settings: LoopSettings,
    out_l: &mut [f32],
    out_r: &mut [f32],
    start: usize,
    end: usize,
    finished_notes: &mut Vec<(u8, i64)>,
) {
    if start >= end {
        return;
    }
    let right_channel = if inst.asset.channels >= 2 { 1 } else { 0 };
    let max_ratio = inst.voice_pool.max_active_playback_ratio().unwrap_or(1.0);

    if quality == InterpolationQuality::Cubic && max_ratio > 1.0 {
        let cutoff = anti_alias_cutoff_hz(max_ratio, inst.sample_rate as f32);
        let (filtered_l_asset, filtered_r_asset) = ensure_band_limit_cache(
            &mut inst.band_limit_cache,
            &inst.asset,
            inst.asset_generation,
            cutoff,
            right_channel,
        );
        let left = LoopedSampleSource {
            asset: filtered_l_asset,
            channel: 0,
            loop_settings,
        };
        let right = LoopedSampleSource {
            asset: filtered_r_asset,
            channel: 0,
            loop_settings,
        };
        let finished = inst.voice_pool.render_stereo_and_collect_finished(
            &left,
            &right,
            InterpolationQuality::Cubic,
            &mut out_l[start..end],
            &mut out_r[start..end],
        );
        finished_notes.extend(finished);
    } else {
        let left = LoopedSampleSource {
            asset: &inst.asset,
            channel: 0,
            loop_settings,
        };
        let right = LoopedSampleSource {
            asset: &inst.asset,
            channel: right_channel,
            loop_settings,
        };
        let finished = inst.voice_pool.render_stereo_and_collect_finished(
            &left,
            &right,
            quality,
            &mut out_l[start..end],
            &mut out_r[start..end],
        );
        finished_notes.extend(finished);
    }
}

// clap.audio-ports: one stereo output, no input

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        0
    } else {
        1
    }
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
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
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port, CLAP dialect preferred, MIDI fallback

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        1
    } else {
        0
    }
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    if !is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_c_string(&mut info.name, "Notes In");
    true
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.voice-info

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    if info.is_null() {
        return false;
    }
    let inst = instance_of(plugin);
    let info = &mut *info;
    info.voice_count = inst.voice_pool.active_voice_count() as u32;
    info.voice_capacity = inst.voice_pool_capacity as u32;
    info.flags = 0;
    true
}

static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};

// com.slimphonic.sampler.playhead

unsafe extern "C" fn sampler_playhead_get(
    plugin: *const ClapPlugin,
    out_position: *mut f32,
) -> bool {
    let inst = instance_of(plugin);
    let Some((raw_playhead, release_anchor)) = inst.voice_pool.newest_voice_playhead() else {
        return false;
    };
    let frame_count = inst.asset.frame_count();
    if frame_count == 0 {
        return false;
    }
    let loop_settings = inst.loop_settings();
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
}

static SAMPLER_PLAYHEAD_EXT: ClapPluginSamplerPlayhead = ClapPluginSamplerPlayhead {
    get: sampler_playhead_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    PARAM_IDS.len() as u32
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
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
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    let inst = instance_of(plugin);
    match inst.param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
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
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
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
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    let inst = instance_of(plugin);
    let events = &*in_events;
    let n = (events.size)(in_events);
    for i in 0..n {
        let header = (events.get)(in_events, i);
        if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
            continue;
        }
        let ev = &*(header as *const ClapEventParamValue);
        inst.apply_param_value(ev.param_id, ev.value);
    }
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
    let inst = instance_of(plugin);
    if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
        || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
    {
        return false;
    }
    for &id in &PARAM_IDS {
        let value = inst.param_value(id).unwrap_or(0.0);
        if !stream_write_all(stream, &value.to_le_bytes()) {
            return false;
        }
    }
    let path_bytes = inst.sample_path.as_deref().unwrap_or("").as_bytes();
    if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes())
        || !stream_write_all(stream, path_bytes)
    {
        return false;
    }
    true
}

/// The live in-session sample format `ClapInstrument::load_sample`
/// sends: `[frame_count: u32 LE][frame_count*2 interleaved f32]`, no
/// magic or params. Used whenever a `.wav` is dropped on a track, so
/// `state_load` must keep recognizing it. The host pre-resamples to the
/// session rate, so the asset's rate is the current session rate.
unsafe fn state_load_raw_pcm(
    inst: &mut PluginInstance,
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
    inst.asset = SampleAsset::new(2, inst.sample_rate.max(1.0) as u32, data);
    inst.asset_generation += 1;
    inst.sample_path = None;
    inst.sync_edits_from_params();
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
    let mut first4 = [0u8; 4];
    if !stream_read_exact(stream, &mut first4) {
        return false;
    }
    let first_u32 = u32::from_le_bytes(first4);
    if first_u32 != STATE_MAGIC {
        let ok = state_load_raw_pcm(inst, stream, first_u32);
        if ok {
            inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
        }
        return ok;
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
        inst.apply_param_value(id, f64::from_le_bytes(buf));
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
        match load_audio_file(&path) {
            Ok(asset) => {
                inst.asset = asset;
                inst.asset_generation += 1;
                inst.sample_path = Some(path);
                inst.sync_edits_from_params();
            }
            // A missing file must not fail the whole load: keep what's
            // loaded and remember the path for a later re-point.
            Err(_) => inst.sample_path = Some(path),
        }
    }
    inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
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
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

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
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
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
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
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
        let mut inst = PluginInstance::new(std::ptr::null());

        // Warm-up: each Vec grows once, deliberately excluded from the
        // count.
        inst.segments.push((0, Pending::Choke));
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
            segments.push((0, Pending::Choke));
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
