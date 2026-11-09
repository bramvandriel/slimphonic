//! The bundled Drum Kit, a CLAP instrument in Rust: 16 sample
//! pads (MIDI notes 36..=51, pad 1 = note 36, until a kit puts them on its
//! own keys; up to `MAX_PADS` in all, the rest at default parameters), each
//! with volume/pan/tune/choke group and an AHDSR envelope (`crates/envelope`, through
//! `resampling`'s voices), summed through Glue (`compressor`), then
//! Transients (`transient_core::DrumPunch`, 50 % neutral: an all-pass and
//! its 1.5 ms lookahead, reported through `clap.latency`; the knob's whole
//! travel is a fifth of the punch's, `punch_amount`), then Warmth
//! (`warmth::Warmth`, level-matched). No native GUI;
//! `ui/drumkit_ui.rs` draws the panel. A pad holds one sample or an SFZ
//! key's layers (`pad.rs`: velocity and controller ranges, round robin,
//! random choice, release triggers, exclusive groups). What a note-off does is each pad's Mode
//! (`PadMode`): Run (the default) plays the sample to its end whatever the
//! key does, with the fixed envelope every pad had before it had a choice
//! (full level until the sample ends); Gate stops it when the key is
//! released, through a fixed envelope (Attack 0, Decay 0, Sustain 100 %,
//! Release 3 ms, so it never clicks); Envelope plays the pad's own AHDSR
//! and releases over its Release (0 is the envelope's shortest stage,
//! 1 ms). A choke group or `CLAP_EVENT_NOTE_CHOKE` always cuts a pad at
//! once. Note and param events are bucketed by sample offset and the
//! block rendered in segments between them, so each lands on its own frame.
//!
//! Real-time safety: every parameter is an atomic. A pad's sample is
//! decoded on the main thread (`load_pad`) and handed to `process`
//! through that pad's `rt_handoff::Mailbox`; the replaced one comes back
//! to `on_main_thread` to be freed, so `process` never allocates or frees
//! for it (see `Shared`).
//!
//! Rebuild after editing: `scripts/ritual.sh rebuild-clap drumkit`.

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    absolute_state_path, abstract_state_path, does_nothing, host_extension, parse_leading_number,
    returns_true, stream_read_exact, stream_write_all, write_c_string, Instance, ParamSpec,
    PluginInfo, PluginParams, PluginRender, RenderMode, SleepGap,
};
use pad::{LayerRules, LayerSpec, PadVoice};
use resampling::AdsrParams;
use rt_handoff::Mailbox;
use sample_asset::SampleAsset;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use xorshift::XorShift64Star;

mod pad;

#[cfg(test)]
mod layer_tests;
use std::sync::Mutex;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// Pads with their own parameters and a place in the panel.
const PAD_COUNT: usize = 16;
/// Every pad, the rest playing at the default parameters
/// (`Shared::extra_pad_params`), so a kit can use every key.
const MAX_PADS: usize = CLAP_DRUMKIT_MAX_PADS as usize;
/// `Shared::pad_keys`' and `key_pads`' "none".
const NO_KEY: u8 = u8::MAX;
/// Pad 1 = MIDI note 36 (the MPC/Maschine low-note layout), ascending
/// through pad 16 = note 51.
const FIRST_PAD_NOTE: u8 = 36;
/// Upper bound on frames per block; scratch is sized once.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Overlapping hits one pad sustains before the oldest is stolen.
const PAD_VOICE_CAPACITY: usize = 4;
/// Each pad's `VoicePool` has one fixed note; choking it is "stop
/// everything on this pad".
const PAD_VOICE_NOTE: u8 = 0;

// Params: pad params are interleaved (`pad_index * 4 + slot`); Glue and
// Warmth follow, then each pad's Mode, then each pad's envelope
// (`ENVELOPE_BASE_ID + pad_index * 8 + slot`), then the bus's Transients.

const SLOT_VOLUME_DB: u32 = 0;
const SLOT_PAN: u32 = 1;
const SLOT_TUNE_SEMITONES: u32 = 2;
const SLOT_CHOKE_GROUP: u32 = 3;
const SLOTS_PER_PAD: u32 = 4;
const GLUE_PARAM_ID: u32 = (PAD_COUNT as u32) * SLOTS_PER_PAD;
const WARMTH_PARAM_ID: u32 = GLUE_PARAM_ID + 1;
/// One stepped param per pad, a `PadMode`: what its note-off does.
const MODE_BASE_ID: u32 = WARMTH_PARAM_ID + 1;
/// Each pad's eight envelope params, in `ENVELOPE_SLOTS` order (the
/// host's `ADSR_PARAM_NAMES` order, so its shared knob cluster finds
/// them by name). Played only in `PadMode::Envelope`.
const ENVELOPE_BASE_ID: u32 = MODE_BASE_ID + PAD_COUNT as u32;
const ENVELOPE_SLOTS_PER_PAD: u32 = 8;
/// The bus's Transients knob, 0..100 % with 50 neutral (`DrumPunch`).
const TRANSIENTS_PARAM_ID: u32 = ENVELOPE_BASE_ID + PAD_COUNT as u32 * ENVELOPE_SLOTS_PER_PAD;
const TOTAL_PARAM_COUNT: u32 = TRANSIENTS_PARAM_ID + 1;

const ENV_ATTACK: u32 = 0;
const ENV_ATTACK_TENSION: u32 = 1;
const ENV_HOLD: u32 = 2;
const ENV_DECAY: u32 = 3;
const ENV_DECAY_TENSION: u32 = 4;
const ENV_SUSTAIN: u32 = 5;
const ENV_RELEASE: u32 = 6;
const ENV_RELEASE_TENSION: u32 = 7;

/// `(name, min, max, default)` per envelope slot. Times in milliseconds
/// on the Sampler's ranges (what the shared knob cluster assumes). The
/// defaults are Gate's envelope (`GATE_ADSR`), so switching a pad to
/// Envelope starts from what Gate plays: Attack 0 (`crates/envelope`'s
/// shortest stage, 1 ms), no Decay, Sustain 100 %, a 3 ms Release.
const ENVELOPE_SLOTS: [(&str, f64, f64, f64); ENVELOPE_SLOTS_PER_PAD as usize] = [
    ("Attack", 0.0, 32_000.0, 0.0),
    ("Attack Tension", -1.0, 1.0, 0.0),
    ("Hold", 0.0, 4_000.0, 0.0),
    ("Decay", 0.0, 32_000.0, 0.0),
    ("Decay Tension", -1.0, 1.0, 0.0),
    ("Sustain", 0.0, 1.0, 1.0),
    ("Release", 0.0, 32_000.0, GATE_RELEASE_MS),
    ("Release Tension", -1.0, 1.0, 0.0),
];

/// Gate's release: long enough that stopping a loud sample mid-cycle
/// doesn't click (a 3 ms linear fade), short enough to read as a stop.
const GATE_RELEASE_MS: f64 = 3.0;

/// The envelope a Run hit plays: exactly what every pad played before it
/// had an envelope, kept fixed so Run stays bit for bit as it was (a
/// 1 ms attack, then full level until the sample ends).
const RUN_ADSR: AdsrParams = AdsrParams {
    delay_secs: 0.0,
    fall: resampling::Fall::Linear,
    attack_secs: 0.0,
    attack_tension: 0.0,
    hold_secs: 0.0,
    decay_secs: 0.05,
    decay_tension: 0.0,
    sustain_level: 1.0,
    release_secs: 0.0,
    release_tension: 0.0,
};

/// The envelope a Gate hit plays: full level while the key is held, a
/// 3 ms fade once it is released.
const GATE_ADSR: AdsrParams = AdsrParams {
    delay_secs: 0.0,
    fall: resampling::Fall::Linear,
    attack_secs: 0.0,
    attack_tension: 0.0,
    hold_secs: 0.0,
    decay_secs: 0.0,
    decay_tension: 0.0,
    sustain_level: 1.0,
    release_secs: GATE_RELEASE_MS as f32 / 1000.0,
    release_tension: 0.0,
};

/// What a pad does with a note-off, its Mode param's value (`0..=2`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PadMode {
    /// Plays the sample to its end; a note-off changes nothing.
    Run,
    /// Stops the sample on note-off, through `GATE_ADSR`.
    Gate,
    /// Plays the pad's own envelope and releases it on note-off.
    Envelope,
}

/// The Mode param's value names, in value order.
const PAD_MODE_NAMES: [&str; 3] = ["Run", "Gate", "Envelope"];

impl PadMode {
    /// The mode a param value stands for: rounded, anything out of range
    /// (or NaN) the nearest end, NaN Run.
    fn from_value(value: f32) -> Self {
        match value.round() {
            v if v >= 2.0 => Self::Envelope,
            v if v >= 1.0 => Self::Gate,
            _ => Self::Run,
        }
    }

    fn value(self) -> f32 {
        self as u8 as f32
    }
}

const VOLUME_MIN_DB: f64 = -30.0;
const VOLUME_MAX_DB: f64 = 6.0;
const TUNE_MIN_SEMITONES: f64 = -24.0;
const TUNE_MAX_SEMITONES: f64 = 24.0;
/// Matches `name_color::MAX_CHOKE_GROUPS` on the host side.
const MAX_CHOKE_GROUP: f64 = 16.0;

/// The Transients knob's neutral setting: `DrumPunch` at 0.5.
const NEUTRAL_TRANSIENTS: f64 = 50.0;
/// How much of `DrumPunch`'s range the Transients knob's whole travel
/// covers: a fifth, so -100 %..+100 % on the knob is what -20 %..+20 % was
/// (Bram: the full range was far too much for a drum bus).
const TRANSIENTS_SPAN: f32 = 0.2;
/// Glue's mix glides so a move or automation step doesn't click.
const GLUE_SMOOTH_MS: f32 = 10.0;
/// A glue mix gliding down to 0 is cut to 0 below this (-80 dB), so the
/// compressor stops running instead of chasing an exponential's tail.
const GLUE_SILENT: f32 = 1e-4;

/// The `DrumPunch` amount (0..1, 0.5 neutral) for a stored Transients
/// value (0..100, 50 neutral): `TRANSIENTS_SPAN` of the punch's range
/// around its neutral, so 50 is 0.5 exactly.
fn punch_amount(stored: f32) -> f32 {
    0.5 + (stored / 100.0 - 0.5) * TRANSIENTS_SPAN
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A plain linear pan split (not equal-power): a per-pad placement knob,
/// not a mix-bus panner.
fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan.max(0.0)).min(1.0), (1.0 + pan.min(0.0)).min(1.0))
}

/// Loads any supported file, keeping mono mono (3+ channels keep the
/// first two): `audio_decode::decode_mono_or_stereo`, shared with the app.
/// Frames after `end` (an SFZ region's last) are dropped; `u32::MAX`
/// keeps them all.
fn load_audio_file(path: &str, end: u32) -> Result<SampleAsset, String> {
    let mut decoded = audio_decode::decode_mono_or_stereo(std::path::Path::new(path))?;
    if end != u32::MAX {
        let keep = (end as usize + 1).saturating_mul(decoded.channels.max(1) as usize);
        decoded.samples.truncate(keep);
    }
    Ok(SampleAsset::new(
        decoded.channels,
        decoded.sample_rate,
        decoded.samples,
    ))
}

/// The loaded file's stem, a pad's name until the user renames it.
fn sample_display_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// `id`'s `(pad index, envelope slot)` when it is an envelope param.
fn envelope_param(id: u32) -> Option<(usize, u32)> {
    (ENVELOPE_BASE_ID..TRANSIENTS_PARAM_ID)
        .contains(&id)
        .then(|| {
            let offset = id - ENVELOPE_BASE_ID;
            (
                (offset / ENVELOPE_SLOTS_PER_PAD) as usize,
                offset % ENVELOPE_SLOTS_PER_PAD,
            )
        })
}

/// `id`'s pad index when it is a pad's Mode param.
fn mode_param(id: u32) -> Option<usize> {
    (MODE_BASE_ID..ENVELOPE_BASE_ID)
        .contains(&id)
        .then(|| (id - MODE_BASE_ID) as usize)
}

/// Every parameter's description, by id: four per pad, Glue and Warmth,
/// each pad's Mode, then each pad's envelope, then Transients.
fn param_spec(id: u32) -> Option<ParamSpec> {
    if let Some(pad) = mode_param(id) {
        let pad = pad + 1;
        // Automatable: letting a pad ring out or stop with the key is a
        // performance move.
        return Some(
            ParamSpec::new("", 0.0, 2.0, PadMode::Run.value() as f64)
                .stepped()
                .with_name(format!("Pad {pad} Mode"))
                .with_module(format!("Pad {pad}")),
        );
    }
    if let Some((pad, slot)) = envelope_param(id) {
        let (name, min, max, default) = ENVELOPE_SLOTS[slot as usize];
        let pad = pad + 1;
        return Some(
            ParamSpec::new("", min, max, default)
                .with_name(format!("Pad {pad} {name}"))
                .with_module(format!("Pad {pad}")),
        );
    }
    if id == GLUE_PARAM_ID {
        return Some(ParamSpec::new("Glue", 0.0, 100.0, 0.0));
    }
    if id == WARMTH_PARAM_ID {
        return Some(ParamSpec::new("Warmth", 0.0, 100.0, 0.0));
    }
    if id == TRANSIENTS_PARAM_ID {
        return Some(ParamSpec::new("Transients", 0.0, 100.0, NEUTRAL_TRANSIENTS));
    }
    if id >= TOTAL_PARAM_COUNT {
        return None;
    }
    let pad = id / SLOTS_PER_PAD + 1;
    let (slot_name, spec) = match id % SLOTS_PER_PAD {
        SLOT_VOLUME_DB => (
            "Volume",
            ParamSpec::new("", VOLUME_MIN_DB, VOLUME_MAX_DB, 0.0),
        ),
        SLOT_PAN => ("Pan", ParamSpec::new("", -1.0, 1.0, 0.0)),
        SLOT_TUNE_SEMITONES => (
            "Tune",
            ParamSpec::new("", TUNE_MIN_SEMITONES, TUNE_MAX_SEMITONES, 0.0).stepped(),
        ),
        // Not automatable: a structural routing choice.
        SLOT_CHOKE_GROUP => (
            "Choke Group",
            ParamSpec::new("", 0.0, MAX_CHOKE_GROUP, 0.0).with_flags(CLAP_PARAM_IS_STEPPED),
        ),
        _ => return None,
    };
    Some(
        spec.with_name(format!("Pad {pad} {slot_name}"))
            .with_module(format!("Pad {pad}")),
    )
}

// Pad state

/// One pad's parameters, as atomics: written by param events,
/// `params_flush` and `state_load`, read by `process` and the main-thread
/// getters.
struct PadParams {
    volume_db: AtomicF32,
    pan: AtomicF32,
    tune_semitones: AtomicF32,
    choke_group: AtomicF32,
    /// A `PadMode`'s value (`PadMode::value`), always a whole `0..=2`.
    mode: AtomicF32,
    /// The envelope, in `ENVELOPE_SLOTS` order and units.
    envelope: [AtomicF32; ENVELOPE_SLOTS_PER_PAD as usize],
}

impl PadParams {
    fn new() -> Self {
        Self {
            volume_db: AtomicF32::new(0.0),
            pan: AtomicF32::new(0.0),
            tune_semitones: AtomicF32::new(0.0),
            choke_group: AtomicF32::new(0.0),
            mode: AtomicF32::new(PadMode::Run.value()),
            envelope: std::array::from_fn(|slot| AtomicF32::new(ENVELOPE_SLOTS[slot].3 as f32)),
        }
    }

    fn envelope_value(&self, slot: u32) -> f32 {
        self.envelope[slot as usize].get()
    }

    fn mode(&self) -> PadMode {
        PadMode::from_value(self.mode.get())
    }

    /// The envelope a hit starts with: the mode's fixed one, or the pad's
    /// own in Envelope.
    fn envelope_params(&self) -> AdsrParams {
        match self.mode() {
            PadMode::Run => RUN_ADSR,
            PadMode::Gate => GATE_ADSR,
            PadMode::Envelope => adsr_params(|slot| self.envelope_value(slot)),
        }
    }
}

/// An `AdsrParams` from envelope slot values in `ENVELOPE_SLOTS` units,
/// times converted from milliseconds to seconds.
fn adsr_params(value: impl Fn(u32) -> f32) -> AdsrParams {
    let secs = |slot| value(slot).max(0.0) / 1000.0;
    AdsrParams {
        delay_secs: 0.0,
        // Drums die away exponentially; Run and Gate keep their linear ramps.
        fall: resampling::Fall::Exponential,
        attack_secs: secs(ENV_ATTACK),
        attack_tension: value(ENV_ATTACK_TENSION),
        hold_secs: secs(ENV_HOLD),
        decay_secs: secs(ENV_DECAY),
        decay_tension: value(ENV_DECAY_TENSION),
        sustain_level: value(ENV_SUSTAIN).clamp(0.0, 1.0),
        release_secs: secs(ENV_RELEASE),
        release_tension: value(ENV_RELEASE_TENSION),
    }
}

/// A pad's display name and file, the main thread's own copy: what
/// `note_name_get`, `set_pad_name` and `state_save` use.
#[derive(Default)]
struct PadInfo {
    /// Every layer asked for, its file whether or not it decoded, so a
    /// save keeps what a missing file stood for; empty for an empty pad.
    layers: Vec<LayerSpec>,
    /// Whether any of `layers` decoded.
    loaded: bool,
    /// The name the user (or a kit's `.idf`) gave the pad; `None` shows
    /// the sample's file stem. Loading a sample resets it.
    custom_name: Option<String>,
    /// The path the last state load couldn't load onto this pad (see
    /// `get_unloaded_path`); cleared by any later load or clear. Saved
    /// back in its place, so the reference survives; the pad stays silent.
    unloaded_path: Option<String>,
}

impl PadInfo {
    /// The pad's first sample's path, `None` for a pad with nothing loaded.
    fn sample_path(&self) -> Option<&str> {
        if !self.loaded {
            return None;
        }
        self.layers
            .iter()
            .map(|l| l.path.as_str())
            .find(|p| !p.is_empty())
    }

    /// The pad's name exactly as set, else its sample's (or its missing
    /// sample's) file stem; `None` for an empty, unrenamed pad, which
    /// `clap.note-name` leaves out so the piano roll only names real pads.
    fn display_name(&self) -> Option<String> {
        self.custom_name.clone().or_else(|| {
            self.sample_path()
                .or(self.unloaded_path.as_deref())
                .map(sample_display_name)
        })
    }
}

/// The pads `clap.note-name` reports, in pad order: `(key, name)` for
/// every pad with a key and a name.
fn named_pads<'a>(
    info: &'a [PadInfo],
    keys: &'a [AtomicU8],
) -> impl Iterator<Item = (u8, String)> + 'a {
    info.iter().zip(keys).filter_map(|(info, key)| {
        let key = key.load(Ordering::Relaxed);
        if key == NO_KEY {
            return None;
        }
        info.display_name().map(|name| (key, name))
    })
}

/// A newly decoded pad on its way from `load_pad_layers` (main thread) to
/// `process` through that pad's `Shared::swaps` mailbox, its voice pools
/// built off the audio thread; after the swap the same box carries the
/// replaced pad back to be freed on the main thread.
struct PadSwap {
    pad: PadVoice,
}

/// Live `PadSwap`s, so a test can prove none leak.
#[cfg(test)]
static LIVE_PAD_SWAPS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
impl Drop for PadSwap {
    fn drop(&mut self) {
        LIVE_PAD_SWAPS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// `AudioState::segments`' capacity: room for every param twice plus a
/// busy block's notes, so a first busy block doesn't grow it on the audio
/// thread. A param event past it lands at the block's start instead
/// (`plugin_process`), so params never grow it.
const SEGMENTS_CAPACITY: usize = 2 * TOTAL_PARAM_COUNT as usize + 512;

/// One bucketed note event within a block, kept alongside its own
/// sample offset (`AudioState::segments`) so the block renders in
/// offset-aligned segments. Module scope so `segments` can persist and be
/// drained rather than reallocated every block.
enum PadEvent {
    // The note's normalized velocity, carried to the voice's gain.
    NoteOn {
        pad_index: usize,
        velocity: f32,
    },
    NoteOff {
        pad_index: usize,
    },
    /// A MIDI controller change, which the layers' controller ranges read.
    Controller {
        cc: u8,
        value: u8,
    },
    /// A note expression on a pad's key: CLAP's tuning (semitones) or pan (0..1, 0.5
    /// centre), applied to that pad's newest hit, the one its note-on just started.
    Expression {
        pad_index: usize,
        expression_id: i32,
        value: f64,
    },
    ChokeAll,
    Param {
        id: u32,
        value: f64,
    },
}

/// What both threads touch: atomics, per-pad mailboxes, and a `Mutex`
/// only the main thread locks.
struct Shared {
    pads: Vec<PadParams>, // len == PAD_COUNT
    /// What every pad from `PAD_COUNT` on plays at: the defaults.
    extra_pad_params: PadParams,
    /// Each pad's key (`NO_KEY`: none), and each key's pad, written by
    /// `set_pad_key` (main thread), read per note event.
    pad_keys: [AtomicU8; MAX_PADS],
    key_pads: [AtomicU8; 128],
    /// Raised by `offer_pad`, so a block with no new pad skips the
    /// mailboxes.
    swaps_pending: std::sync::atomic::AtomicBool,
    glue_amount: AtomicF32,
    warmth_amount: AtomicF32,
    transients_amount: AtomicF32,
    /// `DrumPunch`'s lookahead at the rate `activate` last got, plus
    /// Warmth's oversampler while Export renders, for `latency.get` (main
    /// thread).
    latency: AtomicU32,
    /// Export runs Warmth 2x oversampled (`clap.render`).
    render: RenderMode,
    /// The rate `activate` last got (`f64` bits), for main-thread callers.
    sample_rate_bits: AtomicU64,
    /// One per pad (`MAX_PADS`).
    swaps: Vec<Mailbox<PadSwap>>,
    /// Each controller's starting value (`set_cc_default`), and a count
    /// of changes so `process` copies them only after one.
    cc_defaults: [AtomicU8; 128],
    cc_defaults_epoch: AtomicU32,
    /// Main thread only.
    pad_info: Mutex<Vec<PadInfo>>,
}

/// What only the audio-thread callbacks touch: the samples and voices,
/// the choke actions and the bus stages' state.
struct AudioState {
    sample_rate: f64,
    pads: Vec<PadVoice>, // len == MAX_PADS
    /// The controllers' values as the layers see them: the defaults, then
    /// every MIDI controller change since.
    cc: [u8; 128],
    /// The `cc_defaults_epoch` `cc` was last reset to.
    cc_epoch_seen: u32,
    /// Each hit's random number (`lorand`/`hirand`, `offset_random`);
    /// seeded, so a reset plays the same kit again.
    rng: XorShift64Star,
    compressor: compressor::Compressor,
    /// The compressor's mix, from the Glue knob.
    glue: OnePoleSmoother,
    transients: transient_core::DrumPunch,
    /// This block's Transients changes, `(frame, value)` in time order,
    /// so the bus applies each on its own frame; fixed capacity, cleared
    /// every block (one past it overwrites the last, so the block still
    /// ends on the final value).
    transients_changes: Vec<(u32, f32)>,
    warmth: warmth::Warmth,
    /// The frames the host let the kit sleep: after it, Glue's envelope
    /// stands where the silence would have taken it, not mid-release.
    sleep_gap: SleepGap,
    /// See `voices_only`.
    #[cfg(test)]
    voices_only: bool,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// A pool with a stereo width of its own renders through these.
    width_l: Vec<f32>,
    width_r: Vec<f32>,
    /// Per-block scratch for `plugin_process` -- persisted and fully
    /// drained (never reallocated) each call via `mem::take` and back.
    /// `(time, arrival order, event)`, so an unstable in-place sort keeps
    /// same-time events in order.
    segments: Vec<(u32, u32, PadEvent)>,
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`). The host is
/// used for `request_callback` (`[thread-safe]`) and, on the main thread,
/// `clap.note-name`.
type Plugin = Instance<Shared, AudioState>;

/// `AudioState::transients_changes`' capacity: far above what a host
/// sends for one knob in one block.
const TRANSIENTS_CHANGES_CAPACITY: usize = 64;

/// Pad `pad`'s key on a fresh kit: 36 + pad for the panel's pads, none
/// for the rest.
fn default_key(pad: usize) -> u8 {
    if pad < PAD_COUNT {
        FIRST_PAD_NOTE + pad as u8
    } else {
        NO_KEY
    }
}

/// Key `key`'s pad on a fresh kit (`default_key`'s inverse).
fn default_pad(key: usize) -> u8 {
    match key.checked_sub(FIRST_PAD_NOTE as usize) {
        Some(pad) if pad < PAD_COUNT => pad as u8,
        _ => NO_KEY,
    }
}

/// `AudioState::rng`'s seed, again at every reset.
const RNG_SEED: u64 = 0x5EED_D2B4;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let transients = transient_core::DrumPunch::new(sample_rate as f32);
    Instance::new(
        host,
        Shared {
            pads: (0..PAD_COUNT).map(|_| PadParams::new()).collect(),
            extra_pad_params: PadParams::new(),
            pad_keys: std::array::from_fn(|pad| AtomicU8::new(default_key(pad))),
            key_pads: std::array::from_fn(|key| AtomicU8::new(default_pad(key))),
            swaps_pending: std::sync::atomic::AtomicBool::new(false),
            glue_amount: AtomicF32::new(0.0),
            warmth_amount: AtomicF32::new(0.0),
            transients_amount: AtomicF32::new(NEUTRAL_TRANSIENTS as f32),
            latency: AtomicU32::new(transients.latency_samples()),
            render: RenderMode::default(),
            sample_rate_bits: AtomicU64::new(f64::to_bits(sample_rate)),
            swaps: (0..MAX_PADS).map(|_| Mailbox::new()).collect(),
            cc_defaults: std::array::from_fn(|_| AtomicU8::new(0)),
            cc_defaults_epoch: AtomicU32::new(0),
            pad_info: Mutex::new((0..MAX_PADS).map(|_| PadInfo::default()).collect()),
        },
        AudioState {
            sample_rate,
            pads: (0..MAX_PADS).map(|_| PadVoice::empty()).collect(),
            cc: [0; 128],
            cc_epoch_seen: 0,
            rng: XorShift64Star::new(RNG_SEED),
            compressor: compressor::Compressor::new(sample_rate as f32),
            glue: OnePoleSmoother::new(0.0, GLUE_SMOOTH_MS, sample_rate as f32),
            transients,
            transients_changes: Vec::with_capacity(TRANSIENTS_CHANGES_CAPACITY),
            warmth: warmth::Warmth::new(sample_rate as f32),
            sleep_gap: SleepGap::default(),
            #[cfg(test)]
            voices_only: false,
            scratch_l: vec![0.0; MAX_BLOCK_FRAMES],
            scratch_r: vec![0.0; MAX_BLOCK_FRAMES],
            width_l: vec![0.0; MAX_BLOCK_FRAMES],
            width_r: vec![0.0; MAX_BLOCK_FRAMES],
            segments: Vec::with_capacity(SEGMENTS_CAPACITY),
        },
    )
}

impl Shared {
    fn pad_info(&self) -> std::sync::MutexGuard<'_, Vec<PadInfo>> {
        self.pad_info.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Loads `path` onto `pad_index` as one whole-sample layer (main
    /// thread only); `false` for a bad index or an undecodable file,
    /// leaving the pad untouched.
    fn load_pad(&self, pad_index: usize, path: &str) -> bool {
        let layer = LayerSpec {
            path: path.to_string(),
            rules: LayerRules::whole_sample(),
        };
        self.load_layers(pad_index, vec![layer])
            .is_some_and(|r| r.first_missing.is_none())
    }

    /// Loads `layers` onto `pad_index` (main thread only): decodes here and
    /// hands the pad to `process` through its mailbox. `None` (the pad
    /// untouched) for a bad index or when no layer decodes; else what
    /// failed. A silent layer counts as decoded.
    fn load_layers(&self, pad_index: usize, layers: Vec<LayerSpec>) -> Option<pad::BuildReport> {
        if pad_index >= MAX_PADS || layers.is_empty() {
            return None;
        }
        let sample_rate = f64::from_bits(self.sample_rate_bits.load(Ordering::Relaxed));
        let (pad, report) = PadVoice::build(&layers, sample_rate as f32, load_audio_file);
        if pad.layer_count() == 0 {
            return None;
        }
        self.offer_pad(pad_index, pad);
        let mut info = self.pad_info();
        info[pad_index].custom_name = None;
        info[pad_index].layers = layers;
        info[pad_index].loaded = true;
        info[pad_index].unloaded_path = report.first_missing.clone();
        drop(info);
        Some(report)
    }

    /// Returns `pad_index` to its fresh state (main thread only): no
    /// sample, no name, so a loaded state with neither really has neither.
    fn clear_pad(&self, pad_index: usize) {
        if !self.pad_info()[pad_index].layers.is_empty() {
            self.offer_pad(pad_index, PadVoice::empty());
        }
        self.pad_info()[pad_index] = PadInfo::default();
    }

    /// Hands `pad_index` its new layers through its mailbox. `pad_index`
    /// must be in range.
    fn offer_pad(&self, pad_index: usize, pad: PadVoice) {
        let swap = &self.swaps[pad_index];
        swap.collect_retired();
        #[cfg(test)]
        LIVE_PAD_SWAPS.fetch_add(1, Ordering::Relaxed);
        swap.offer(Box::new(PadSwap { pad }));
        self.swaps_pending.store(true, Ordering::Release);
    }

    /// The parameters pad `pad` plays with.
    fn params_of(&self, pad: usize) -> &PadParams {
        self.pads.get(pad).unwrap_or(&self.extra_pad_params)
    }

    /// The pad on MIDI key `key`, if any.
    fn pad_for_key(&self, key: i16) -> Option<usize> {
        let pad = self
            .key_pads
            .get(usize::try_from(key).ok()?)?
            .load(Ordering::Relaxed);
        (pad != NO_KEY).then_some(pad as usize)
    }

    /// Pad `pad`'s key, `None` for none.
    fn key_of(&self, pad: usize) -> Option<u8> {
        let key = self.pad_keys.get(pad)?.load(Ordering::Relaxed);
        (key != NO_KEY).then_some(key)
    }

    /// Puts pad `pad` on `key` (`None`: on none), taking the key from any
    /// pad that had it (main thread only); `false` for a bad pad or key.
    fn set_pad_key(&self, pad: usize, key: Option<u8>) -> bool {
        if pad >= MAX_PADS || key.is_some_and(|k| k > 127) {
            return false;
        }
        if let Some(old) = self.key_of(pad) {
            self.key_pads[old as usize].store(NO_KEY, Ordering::Relaxed);
        }
        if let Some(key) = key {
            let previous = self.key_pads[key as usize].swap(pad as u8, Ordering::Relaxed);
            if previous != NO_KEY && previous as usize != pad {
                self.pad_keys[previous as usize].store(NO_KEY, Ordering::Relaxed);
            }
        }
        self.pad_keys[pad].store(key.unwrap_or(NO_KEY), Ordering::Relaxed);
        true
    }

    /// Sets controller `cc`'s starting value (main thread only).
    fn set_cc_default(&self, cc: usize, value: u8) -> bool {
        let Some(slot) = self.cc_defaults.get(cc) else {
            return false;
        };
        slot.store(value.min(127), Ordering::Relaxed);
        self.cc_defaults_epoch.fetch_add(1, Ordering::Release);
        true
    }

    /// Overrides `pad_index`'s display name (see `set_pad_name` in
    /// `crates/clap_abi`), kept exactly as given; an empty name goes back
    /// to the sample's. `note_name_get` reads it fresh. Main thread.
    fn set_pad_name(&self, pad_index: usize, name: &str) -> bool {
        let mut info = self.pad_info();
        let Some(pad) = info.get_mut(pad_index) else {
            return false;
        };
        pad.custom_name = (!name.is_empty()).then(|| name.to_string());
        true
    }

    /// Installs every pending pad sample by swapping, retiring the replaced
    /// ones; returns whether any was installed. Audio-thread state.
    fn install_pending_swaps(&self, audio: &mut AudioState) -> bool {
        if !self.swaps_pending.swap(false, Ordering::Acquire) {
            return false;
        }
        let mut installed = false;
        for (mailbox, pad) in self.swaps.iter().zip(audio.pads.iter_mut()) {
            let Some(mut swap) = mailbox.take() else {
                continue;
            };
            std::mem::swap(pad, &mut swap.pad);
            pad.set_sample_rate(audio.sample_rate as f32);
            mailbox.retire(swap);
            installed = true;
        }
        installed
    }

    /// Copies the controllers' starting values into `audio.cc` (a reset,
    /// or the first block after `set_cc_default`). Audio-thread state.
    fn reset_controllers(&self, audio: &mut AudioState) {
        audio.cc_epoch_seen = self.cc_defaults_epoch.load(Ordering::Acquire);
        for (value, default) in audio.cc.iter_mut().zip(&self.cc_defaults) {
            *value = default.load(Ordering::Relaxed);
        }
    }

    /// Frees whatever `process` retired. Main thread.
    fn collect_retired(&self) {
        for mailbox in &self.swaps {
            mailbox.collect_retired();
        }
    }
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    fn value(&self, id: u32) -> Option<f64> {
        let shared = self;
        if let Some((pad, slot)) = envelope_param(id) {
            return Some(shared.pads[pad].envelope_value(slot) as f64);
        }
        if let Some(pad) = mode_param(id) {
            return Some(shared.pads[pad].mode.get() as f64);
        }
        if id == GLUE_PARAM_ID {
            return Some(shared.glue_amount.get() as f64);
        }
        if id == WARMTH_PARAM_ID {
            return Some(shared.warmth_amount.get() as f64);
        }
        if id == TRANSIENTS_PARAM_ID {
            return Some(shared.transients_amount.get() as f64);
        }
        let pad = shared.pads.get((id / SLOTS_PER_PAD) as usize)?;
        Some(match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => pad.volume_db.get() as f64,
            SLOT_PAN => pad.pan.get() as f64,
            SLOT_TUNE_SEMITONES => pad.tune_semitones.get() as f64,
            SLOT_CHOKE_GROUP => pad.choke_group.get() as f64,
            _ => return None,
        })
    }

    fn set_value(&self, id: u32, value: f64) {
        let shared = self;
        let v = value as f32;
        if let Some((pad, slot)) = envelope_param(id) {
            let (_, min, max, _) = ENVELOPE_SLOTS[slot as usize];
            shared.pads[pad].envelope[slot as usize].set(v.clamp(min as f32, max as f32));
            return;
        }
        if let Some(pad) = mode_param(id) {
            shared.pads[pad].mode.set(PadMode::from_value(v).value());
            return;
        }
        if id == GLUE_PARAM_ID {
            shared.glue_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if id == WARMTH_PARAM_ID {
            shared.warmth_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if id == TRANSIENTS_PARAM_ID {
            // A NaN would read as neutral in `DrumPunch` but not here.
            let v = if v.is_nan() {
                NEUTRAL_TRANSIENTS as f32
            } else {
                v
            };
            shared.transients_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        let Some(pad) = shared.pads.get((id / SLOTS_PER_PAD) as usize) else {
            return;
        };
        match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => pad
                .volume_db
                .set(v.clamp(VOLUME_MIN_DB as f32, VOLUME_MAX_DB as f32)),
            SLOT_PAN => pad.pan.set(v),
            SLOT_TUNE_SEMITONES => pad.tune_semitones.set(v),
            SLOT_CHOKE_GROUP => pad
                .choke_group
                .set(v.round().clamp(0.0, MAX_CHOKE_GROUP as f32)),
            _ => {}
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        if let Some((_, slot)) = envelope_param(id) {
            return Some(match slot {
                ENV_ATTACK | ENV_HOLD | ENV_DECAY | ENV_RELEASE => format!("{value:.1} ms"),
                ENV_SUSTAIN => format!("{:.0}%", value * 100.0),
                _ => format!("{value:+.2}"),
            });
        }
        Some(
            if id == GLUE_PARAM_ID || id == WARMTH_PARAM_ID || id == TRANSIENTS_PARAM_ID {
                format!("{value:.0}%")
            } else if mode_param(id).is_some() {
                PAD_MODE_NAMES[PadMode::from_value(value as f32) as usize].to_string()
            } else {
                match id % SLOTS_PER_PAD {
                    SLOT_VOLUME_DB => format!("{value:+.1} dB"),
                    SLOT_PAN => format!("{value:+.2}"),
                    SLOT_TUNE_SEMITONES => format!("{value:+.0} st"),
                    SLOT_CHOKE_GROUP => {
                        if value <= 0.0 {
                            "None".to_string()
                        } else {
                            format!("Group {}", value.round() as i32)
                        }
                    }
                    _ => return None,
                }
            },
        )
    }

    /// The leading number, except Sustain, shown as a percent of its
    /// `0..1` range, reads one back the same way, and a Mode reads its
    /// name (any case) or its number.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        if mode_param(id).is_some() {
            if let Some(index) = PAD_MODE_NAMES
                .iter()
                .position(|name| name.eq_ignore_ascii_case(text.trim()))
            {
                return Some(index as f64);
            }
        }
        let value = parse_leading_number(text)?;
        Some(match envelope_param(id) {
            Some((_, ENV_SUSTAIN)) => value / 100.0,
            _ => value,
        })
    }
}

// process()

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
        for pad in &mut audio.pads {
            pad.rebuild_pools(audio.sample_rate as f32);
        }
        audio.compressor = compressor::Compressor::new(audio.sample_rate as f32);
        audio.glue = OnePoleSmoother::new(0.0, GLUE_SMOOTH_MS, audio.sample_rate as f32);
        audio.glue.rearm();
        audio.sleep_gap.forget();
        // Allocates the lookahead ring: activate, never the callback.
        audio.transients.set_sample_rate(audio.sample_rate as f32);
        audio.warmth.set_sample_rate(audio.sample_rate as f32);
        // Fixed until the next activation; a render-mode change asks the host for one.
        audio.warmth.set_oversampled(inst.render.is_offline());
        inst.latency.store(
            audio.transients.latency_samples() + audio.warmth.latency_samples(),
            Ordering::Relaxed,
        );
        // Pads loaded before activation; main thread, so collected at once.
        inst.install_pending_swaps(audio);
        inst.collect_retired();
        inst.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        let audio = Plugin::audio_of(plugin);
        for pad in &mut audio.pads {
            pad.reset();
        }
        shared.reset_controllers(audio);
        audio.rng = XorShift64Star::new(RNG_SEED);
        audio.compressor.reset();
        audio.glue.rearm();
        audio.transients.reset();
        audio.warmth.reset();
        audio.sleep_gap.forget();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        // Slept: Glue's envelope stands at the silence floor a sleep-free
        // kit would have released to (its `reset` state).
        if inst.sleep_gap.skipped(proc.steady_time, frame_count as u32) > 0 {
            inst.compressor.reset();
        }

        // Pad samples `load_pad` decoded on the main thread: installed by
        // swapping, the replaced ones handed back to be freed there.
        if shared.install_pending_swaps(inst) {
            // `on_main_thread` frees the retired pads.
            Plugin::request_callback(plugin);
        }
        if shared.cc_defaults_epoch.load(Ordering::Acquire) != inst.cc_epoch_seen {
            shared.reset_controllers(inst);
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

        // Note and param events bucketed by sample offset, applied between
        // render segments. `inst.segments` is always fully drained below,
        // so it's already empty here on every call -- no separate clear
        // needed.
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
                        if inst.segments.len() < inst.segments.capacity() {
                            inst.segments.push((
                                (*header).time,
                                i,
                                PadEvent::Param {
                                    id: ev.param_id,
                                    value: ev.value,
                                },
                            ));
                        } else {
                            // Never grown for a param: one past the
                            // capacity lands at the block's start.
                            shared.set_value(ev.param_id, ev.value);
                        }
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        if let Some(pad_index) = shared.pad_for_key(ev.key) {
                            // Clamped defensively: FFI-sourced.
                            let velocity = (ev.velocity as f32).clamp(0.0, 1.0);
                            inst.segments.push((
                                (*header).time,
                                i,
                                PadEvent::NoteOn {
                                    pad_index,
                                    velocity,
                                },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        if let Some(pad_index) = shared.pad_for_key(ev.key) {
                            inst.segments.push((
                                (*header).time,
                                i,
                                PadEvent::NoteOff { pad_index },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_EXPRESSION => {
                        let ev = &*(header as *const ClapEventNoteExpression);
                        if let Some(pad_index) = shared.pad_for_key(ev.key) {
                            inst.segments.push((
                                (*header).time,
                                i,
                                PadEvent::Expression {
                                    pad_index,
                                    expression_id: ev.expression_id,
                                    value: ev.value,
                                },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_CHOKE => {
                        inst.segments.push(((*header).time, i, PadEvent::ChokeAll));
                    }
                    CLAP_EVENT_MIDI => {
                        let ev = &*(header as *const ClapEventMidi);
                        if ev.data[0] & 0xF0 == 0xB0 {
                            inst.segments.push((
                                (*header).time,
                                i,
                                PadEvent::Controller {
                                    cc: ev.data[1] & 127,
                                    value: ev.data[2] & 127,
                                },
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        // In place, no allocation (a stable sort may allocate a buffer).
        inst.segments
            .sort_unstable_by_key(|(time, order, _)| (*time, *order));
        // After any param that landed at the block's start above; the
        // block's own Transients events follow in `transients_changes`.
        let transients_at_start = shared.transients_amount.get();
        inst.transients_changes.clear();

        let mut cursor = 0u32;
        // Moved out of `inst` for the rest of this function -- see the
        // Sampler's own identical `mem::take` reasoning (`render_pads_
        // segment` below takes `&mut AudioState` as a whole, which the
        // borrow checker can't reconcile with also holding a live borrow
        // into `inst.segments` across that call).
        let mut segments = std::mem::take(&mut inst.segments);
        for (time, _, event) in segments.drain(..) {
            let time = time.min(frame_count as u32);
            if time > cursor {
                render_pads_segment(inst, shared, cursor as usize, time as usize, out_l, out_r);
            }
            match event {
                PadEvent::NoteOn {
                    pad_index,
                    velocity,
                } => {
                    let group = shared.params_of(pad_index).choke_group.get();
                    if group > 0.0 {
                        for j in 0..PAD_COUNT {
                            if j != pad_index && shared.pads[j].choke_group.get() == group {
                                inst.pads[j].choke();
                            }
                        }
                    }
                    hit(inst, shared, pad_index, velocity, false);
                }
                // A release layer plays in any Mode; the hits release
                // only in Gate and Envelope (`PadMode`).
                PadEvent::NoteOff { pad_index } => {
                    if shared.params_of(pad_index).mode() != PadMode::Run {
                        inst.pads[pad_index].release_all();
                    }
                    hit(inst, shared, pad_index, 0.0, true);
                }
                PadEvent::Controller { cc, value } => inst.cc[cc as usize] = value,
                PadEvent::Expression {
                    pad_index,
                    expression_id,
                    value,
                } => express(&mut inst.pads[pad_index], expression_id, value),
                PadEvent::Param { id, value } => {
                    shared.set_value(id, value);
                    if id == TRANSIENTS_PARAM_ID {
                        let value = shared.transients_amount.get();
                        let changes = &mut inst.transients_changes;
                        if changes.len() < changes.capacity() {
                            changes.push((time, value));
                        } else if let Some(last) = changes.last_mut() {
                            last.1 = value;
                        }
                    }
                }
                PadEvent::ChokeAll => {
                    for pad in &mut inst.pads {
                        pad.choke();
                    }
                }
            }
            cursor = time;
        }
        if (cursor as usize) < frame_count {
            render_pads_segment(inst, shared, cursor as usize, frame_count, out_l, out_r);
        }
        // Fully drained by now; moved back so next block's growth (if any)
        // builds on today's capacity instead of starting from zero.
        inst.segments = segments;

        if !voices_only(inst) {
            process_bus(inst, shared, transients_at_start, out_l, out_r);
        }

        // No pad sounding: the bus (Glue, the Transients lookahead, Warmth)
        // rings out to quiet, after which the host may stop calling until
        // the next hit.
        if inst.pads.iter().all(|pad| !pad.sounding()) {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

/// A note-on (`release`: a note-off) on `pad_index`: the layers it picks
/// first silence what their exclusive groups turn off, on every pad, then
/// start.
fn hit(inst: &mut AudioState, shared: &Shared, pad_index: usize, velocity: f32, release: bool) {
    let sample_rate = inst.sample_rate;
    let AudioState { pads, cc, rng, .. } = inst;
    if !pads[pad_index].pick(velocity, release, cc, rng) {
        return;
    }
    for layer in 0..pads[pad_index].layer_count() {
        let group = pads[pad_index].picked_group(layer);
        if group != 0 {
            for pad in pads.iter_mut() {
                pad.silence_group(group, sample_rate);
            }
        }
    }
    let params = shared.params_of(pad_index);
    inst.pads[pad_index].start_picked(params, sample_rate, &mut inst.rng, release);
}

/// A note's own tuning or pan, on the pad's newest hit: tuning on top of
/// the pad's Tune (clamped to ±48 semitones), pan through the pad's pan
/// law on top of its Pan knob. Volume, pressure and the rest are ignored.
fn express(pad: &mut PadVoice, expression_id: i32, value: f64) {
    match expression_id {
        CLAP_NOTE_EXPRESSION_TUNING if value.is_finite() => {
            let semitones = value.clamp(-48.0, 48.0) as f32;
            pad.express(Some(2f32.powf(semitones / 12.0)), None);
        }
        CLAP_NOTE_EXPRESSION_PAN if value.is_finite() => {
            let pan = (value.clamp(0.0, 1.0) * 2.0 - 1.0) as f32;
            pad.express(None, Some(pan_gains(pan)));
        }
        _ => {}
    }
}

/// The output bus over the whole block: Glue, then Transients (each
/// change in `transients_changes` on its own frame, from
/// `transients_at_start`), then Warmth.
fn process_bus(
    inst: &mut AudioState,
    shared: &Shared,
    transients_at_start: f32,
    out_l: &mut [f32],
    out_r: &mut [f32],
) {
    let glue = (shared.glue_amount.get() / 100.0).clamp(0.0, 1.0);
    inst.glue.follow(glue);
    // Runs while Glue is up or still gliding down, so a Glue at rest at 0 costs nothing.
    if inst.glue.target() > 0.0 || inst.glue.value() > 0.0 {
        // A fixed glue recipe (4:1, 25ms attack, 120ms release, -18dB
        // threshold); the knob only scales `mix`.
        for (l, r) in out_l.iter_mut().zip(out_r.iter_mut()) {
            let mix = inst.glue.tick();
            inst.compressor
                .process_stereo(l, r, -18.0, 4.0, 25.0, 120.0, 3.0, mix);
        }
        inst.glue.cut_below(GLUE_SILENT);
    }

    // Always runs, 50 % included: its delay is the latency the host
    // compensates, so it can't come and go with the knob.
    inst.transients
        .set_amount(punch_amount(transients_at_start));
    let mut start = 0usize;
    for &(time, value) in &inst.transients_changes {
        let time = time as usize;
        if time > start {
            inst.transients
                .process_stereo(&mut out_l[start..time], &mut out_r[start..time]);
            start = time;
        }
        inst.transients.set_amount(punch_amount(value));
    }
    inst.transients
        .process_stereo(&mut out_l[start..], &mut out_r[start..]);

    // Smoothed inside, so a block-granular param step doesn't click;
    // 0 is an exact bypass.
    let warmth = shared.warmth_amount.get() / 100.0;
    inst.warmth.process_stereo(out_l, out_r, warmth);
}

/// Whether `process` leaves the bus out: only the tests of the pads'
/// voices do (`AudioState::voices_only`), so an envelope's exact
/// silence isn't smeared by the Transients stage's all-pass.
#[cfg(test)]
fn voices_only(inst: &AudioState) -> bool {
    inst.voices_only
}

#[cfg(not(test))]
fn voices_only(_: &AudioState) -> bool {
    false
}

/// Renders every pad with an active voice into `[start, end)` of the
/// shared bus (added in); the per-segment unit between events. An empty
/// segment costs nothing.
fn render_pads_segment(
    inst: &mut AudioState,
    shared: &Shared,
    start: usize,
    end: usize,
    out_l: &mut [f32],
    out_r: &mut [f32],
) {
    if start >= end {
        return;
    }
    for (index, pad) in inst.pads.iter_mut().enumerate() {
        if !pad.sounding() {
            continue;
        }
        let params = shared.params_of(index);
        let len = end - start;
        let scratch_l = &mut inst.scratch_l[..len];
        let scratch_r = &mut inst.scratch_r[..len];
        scratch_l.fill(0.0);
        scratch_r.fill(0.0);
        pad.render(
            scratch_l,
            scratch_r,
            &mut inst.width_l[..len],
            &mut inst.width_r[..len],
        );

        let (gain_l, gain_r) = pan_gains(params.pan.get());
        let vol = db_to_linear(params.volume_db.get());
        for i in 0..len {
            out_l[start + i] += scratch_l[i] * vol * gain_l;
            out_r[start + i] += scratch_r[i] * vol * gain_r;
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

// clap.note-ports: one input port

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
        write_c_string(&mut info.name, "Pads");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.note-name: every pad with a sample or a name of its own reports
// that name at its trigger key; an empty, unrenamed pad is left out.

unsafe extern "C" fn note_name_count(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        let shared = Plugin::shared_of(plugin);
        named_pads(&shared.pad_info(), &shared.pad_keys).count() as u32
    })
}

unsafe extern "C" fn note_name_get(
    plugin: *const ClapPlugin,
    index: u32,
    out: *mut ClapNoteName,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let info = shared.pad_info();
        let Some((key, name)) = named_pads(&info, &shared.pad_keys).nth(index as usize) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let out = &mut *out;
        write_c_string(
            std::slice::from_raw_parts_mut(out.name.as_mut_ptr(), out.name.len()),
            &name,
        );
        out.port = -1;
        out.key = key as i16;
        out.channel = -1;
        true
    })
}

static NOTE_NAME_EXT: ClapPluginNoteName = ClapPluginNoteName {
    count: note_name_count,
    get: note_name_get,
};

/// Tells the host (`clap.note-name`'s `changed`, main thread) to re-read
/// the names after a load, clear or rename.
fn note_names_changed(plugin: *const ClapPlugin) {
    // SAFETY: `plugin` is live; the host outlives it, and every caller
    // runs on the main thread, as `changed` requires.
    unsafe {
        let host = Plugin::host_of(plugin);
        if let Some(ext) = host_extension::<ClapHostNoteName>(host, CLAP_EXT_NOTE_NAME) {
            (ext.changed)(host);
        }
    }
}

// com.slimphonic.drumkit.pad: load a file onto one pad

unsafe extern "C" fn drumkit_pad_load(
    plugin: *const ClapPlugin,
    pad_index: u32,
    path: *const u8,
    path_len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if path.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(path, path_len as usize);
        let Ok(path) = std::str::from_utf8(bytes) else {
            return false;
        };
        let loaded = Plugin::shared_of(plugin).load_pad(pad_index as usize, path);
        if loaded {
            note_names_changed(plugin);
            // A sleeping kit takes the pad from its mailbox at once.
            Plugin::request_process(plugin);
        }
        loaded
    })
}

unsafe extern "C" fn drumkit_pad_set_name(
    plugin: *const ClapPlugin,
    pad_index: u32,
    name: *const u8,
    name_len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if name.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(name, name_len as usize);
        let Ok(name) = std::str::from_utf8(bytes) else {
            return false;
        };
        let renamed = Plugin::shared_of(plugin).set_pad_name(pad_index as usize, name);
        if renamed {
            note_names_changed(plugin);
        }
        renamed
    })
}

unsafe extern "C" fn drumkit_pad_get_unloaded_path(
    plugin: *const ClapPlugin,
    pad_index: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let info = Plugin::shared_of(plugin).pad_info();
        let Some(path) = info
            .get(pad_index as usize)
            .and_then(|pad| pad.unloaded_path.as_deref())
        else {
            return 0;
        };
        if !out.is_null() {
            let n = path.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(path.as_ptr(), out, n);
        }
        path.len() as u32
    })
}

unsafe extern "C" fn drumkit_pad_get_path(
    plugin: *const ClapPlugin,
    pad_index: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let info = Plugin::shared_of(plugin).pad_info();
        let Some(path) = info
            .get(pad_index as usize)
            .and_then(|pad| pad.sample_path())
        else {
            return 0;
        };
        if !out.is_null() {
            let n = path.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(path.as_ptr(), out, n);
        }
        path.len() as u32
    })
}

unsafe extern "C" fn drumkit_pad_clear(plugin: *const ClapPlugin, pad_index: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        if pad_index as usize >= MAX_PADS {
            return false;
        }
        Plugin::shared_of(plugin).clear_pad(pad_index as usize);
        note_names_changed(plugin);
        // A sleeping kit takes the emptied pad from its mailbox at once.
        Plugin::request_process(plugin);
        true
    })
}

unsafe extern "C" fn drumkit_pad_load_layers(
    plugin: *const ClapPlugin,
    pad_index: u32,
    layers: *const ClapDrumkitLayer,
    count: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if layers.is_null() || count == 0 {
            return false;
        }
        let given = std::slice::from_raw_parts(layers, count.min(CLAP_DRUMKIT_MAX_LAYERS) as usize);
        let mut specs = Vec::with_capacity(given.len());
        for layer in given {
            let path = if layer.path_len == 0 || layer.path.is_null() {
                String::new()
            } else {
                let bytes = std::slice::from_raw_parts(layer.path, layer.path_len as usize);
                let Ok(path) = std::str::from_utf8(bytes) else {
                    return false;
                };
                path.to_string()
            };
            specs.push(LayerSpec {
                path,
                rules: LayerRules::new(*layer),
            });
        }
        let loaded = Plugin::shared_of(plugin)
            .load_layers(pad_index as usize, specs)
            .is_some();
        if loaded {
            note_names_changed(plugin);
            // A sleeping kit takes the pad from its mailbox at once.
            Plugin::request_process(plugin);
        }
        loaded
    })
}

unsafe extern "C" fn drumkit_set_cc_default(
    plugin: *const ClapPlugin,
    cc: u32,
    value: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let set = Plugin::shared_of(plugin).set_cc_default(cc as usize, value.min(127) as u8);
        if set {
            Plugin::request_process(plugin);
        }
        set
    })
}

unsafe extern "C" fn drumkit_set_pad_key(
    plugin: *const ClapPlugin,
    pad_index: u32,
    key: i32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let key = match key {
            -1 => None,
            0..=127 => Some(key as u8),
            _ => return false,
        };
        let set = Plugin::shared_of(plugin).set_pad_key(pad_index as usize, key);
        if set {
            note_names_changed(plugin);
        }
        set
    })
}

unsafe extern "C" fn drumkit_get_pad_key(plugin: *const ClapPlugin, pad_index: u32) -> i32 {
    clap_abi::ffi_guard(-1, || {
        Plugin::shared_of(plugin)
            .key_of(pad_index as usize)
            .map_or(-1, i32::from)
    })
}

static DRUMKIT_PAD_EXT: ClapPluginDrumkitPad = ClapPluginDrumkitPad {
    load_pad: drumkit_pad_load,
    set_pad_name: drumkit_pad_set_name,
    get_unloaded_path: drumkit_pad_get_unloaded_path,
    clear_pad: drumkit_pad_clear,
    get_pad_path: drumkit_pad_get_path,
    load_pad_layers: drumkit_pad_load_layers,
    set_cc_default: drumkit_set_cc_default,
    set_pad_key: drumkit_set_pad_key,
    get_pad_key: drumkit_get_pad_key,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.state: magic + version + every param's f64 in id order + per pad
// its own name, its layer count and each layer's path and rules
// (`LayerRules::to_bytes`) + the 128 controllers' starting values. Strings
// and byte runs are a u32 length + bytes, empty = none. Every path goes
// through the host's `com.slimphonic.state-paths` both ways (as is without
// it), so a project can hold the samples. Version 7 had one sample path
// then the name per pad and no controllers; versions 2-6 had two switches
// per pad where 7 has the Mode (`params_from_older_state` maps them);
// version 2 had no names either.

const STATE_MAGIC: u32 = 0x444B_5453; // "STKD" little-endian, a
                                      // recognizable, unlikely-to-collide tag
const STATE_VERSION: u32 = 8;
const STATE_VERSION_ONE_SAMPLE: u32 = 7;
const STATE_VERSION_WITHOUT_NAMES: u32 = 2;

/// Where versions 2-6 kept what version 7 moved: each pad's "Note-Off
/// Stops Sample" at the Mode's ids, the envelopes where they still are,
/// then (version 5 on) each pad's Envelope switch, then (version 6)
/// Transients.
const OLD_NOTE_OFF_STOPS_BASE_ID: u32 = MODE_BASE_ID;
const OLD_ENVELOPE_SWITCH_BASE_ID: u32 = TRANSIENTS_PARAM_ID;
const OLD_TRANSIENTS_PARAM_ID: u32 = OLD_ENVELOPE_SWITCH_BASE_ID + PAD_COUNT as u32;

/// How many params a version 2-6 state holds, `None` for any other.
fn older_state_param_count(version: u32) -> Option<u32> {
    match version {
        2 | 3 => Some(ENVELOPE_BASE_ID),
        4 => Some(OLD_ENVELOPE_SWITCH_BASE_ID),
        5 => Some(OLD_TRANSIENTS_PARAM_ID),
        6 => Some(OLD_TRANSIENTS_PARAM_ID + 1),
        _ => None,
    }
}

/// Every param's value, in id order, from a version 2-6 state's `old`
/// values: the shared ids as saved, the rest at their defaults, and each
/// pad's Mode from its two switches: Gate for "Note-off stops sample"
/// (which cut at once), Envelope for that with the Envelope switch on too,
/// else Run (an Envelope switch alone shaped a one-shot, which Run plays
/// without the shape).
fn params_from_older_state(old: &[f64]) -> Vec<f64> {
    let on = |id: u32| old.get(id as usize).is_some_and(|&v| v >= 0.5);
    (0..TOTAL_PARAM_COUNT)
        .map(|id| {
            if let Some(pad) = mode_param(id) {
                let pad = pad as u32;
                let mode = match (
                    on(OLD_NOTE_OFF_STOPS_BASE_ID + pad),
                    on(OLD_ENVELOPE_SWITCH_BASE_ID + pad),
                ) {
                    (false, _) => PadMode::Run,
                    (true, false) => PadMode::Gate,
                    (true, true) => PadMode::Envelope,
                };
                return mode.value() as f64;
            }
            let saved_at = if id == TRANSIENTS_PARAM_ID {
                OLD_TRANSIENTS_PARAM_ID
            } else {
                id
            };
            old.get(saved_at as usize)
                .copied()
                .unwrap_or_else(|| param_spec(id).map_or(0.0, |spec| spec.default))
        })
        .collect()
}

/// Writes `bytes` as a u32 length plus the bytes (a string as UTF-8).
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_write_all`.
unsafe fn write_state_bytes(stream: *const ClapOStream, bytes: &[u8]) -> bool {
    stream_write_all(stream, &(bytes.len() as u32).to_le_bytes()) && stream_write_all(stream, bytes)
}

/// The longest state string (a path or a pad name) a load accepts: far
/// above any real one, far below a corrupt length's gigabytes.
const MAX_STATE_STRING_BYTES: u32 = 1 << 20;

/// Reads what `write_state_string` wrote, as raw bytes; `None` for a
/// length over `MAX_STATE_STRING_BYTES`.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
unsafe fn read_state_bytes(stream: *const ClapIStream) -> Option<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut len_buf) {
        return None;
    }
    let len = u32::from_le_bytes(len_buf);
    if len > MAX_STATE_STRING_BYTES {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    stream_read_exact(stream, &mut buf).then_some(buf)
}

/// One pad's name and layers from a state of `version`: version 8's layer
/// list, or an older one's single path as one whole-sample layer. `None`
/// for a truncated or corrupt stream.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
unsafe fn read_pad_state(
    stream: *const ClapIStream,
    version: u32,
    host: *const ClapHost,
) -> Option<(String, Vec<LayerSpec>)> {
    let path_of = |bytes: Vec<u8>| -> Option<String> {
        let path = String::from_utf8(bytes).ok()?;
        // A name the host stored relative to its project.
        Some(if path.is_empty() {
            path
        } else {
            absolute_state_path(host, &path)
        })
    };
    if version < STATE_VERSION {
        let path_buf = read_state_bytes(stream)?;
        let name = if version != STATE_VERSION_WITHOUT_NAMES {
            String::from_utf8_lossy(&read_state_bytes(stream)?).into_owned()
        } else {
            String::new()
        };
        // A path that is not UTF-8 names no file this kit can open.
        let layers = match path_of(path_buf) {
            Some(path) if !path.is_empty() => vec![LayerSpec {
                path,
                rules: LayerRules::whole_sample(),
            }],
            _ => Vec::new(),
        };
        return Some((name, layers));
    }
    let name = String::from_utf8_lossy(&read_state_bytes(stream)?).into_owned();
    let mut count = [0u8; 4];
    if !stream_read_exact(stream, &mut count) {
        return None;
    }
    let count = u32::from_le_bytes(count);
    if count > CLAP_DRUMKIT_MAX_LAYERS {
        return None;
    }
    let mut layers = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let path = path_of(read_state_bytes(stream)?)?;
        let rules = LayerRules::from_bytes(&read_state_bytes(stream)?)?;
        layers.push(LayerSpec { path, rules });
    }
    Some((name, layers))
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = Plugin::shared_of(plugin);
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..TOTAL_PARAM_COUNT {
            let value = inst.value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        let host = Plugin::host_of(plugin);
        if !stream_write_all(stream, &(MAX_PADS as u32).to_le_bytes()) {
            return false;
        }
        for (pad, key) in inst.pad_info().iter().zip(&inst.pad_keys) {
            let name = pad.custom_name.as_deref().unwrap_or("");
            if !stream_write_all(stream, &[key.load(Ordering::Relaxed)])
                || !write_state_bytes(stream, name.as_bytes())
                || !stream_write_all(stream, &(pad.layers.len() as u32).to_le_bytes())
            {
                return false;
            }
            // A layer whose file was missing at load keeps its reference,
            // so saving before the file is back doesn't lose it. The host
            // may copy the file into its project and name the copy.
            for layer in &pad.layers {
                let stored = if layer.path.is_empty() {
                    String::new()
                } else {
                    abstract_state_path(host, &layer.path)
                };
                if !write_state_bytes(stream, stored.as_bytes())
                    || !write_state_bytes(stream, &layer.rules.to_bytes())
                {
                    return false;
                }
            }
        }
        let cc: Vec<u8> = inst
            .cc_defaults
            .iter()
            .map(|v| v.load(Ordering::Relaxed))
            .collect();
        stream_write_all(stream, &cc)
    })
}

/// `clap.state.load`, then a `request_process`: a sleeping kit takes its
/// new pads from their mailboxes at once, not at the next hit.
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
        // each pad over through its mailbox, never touching `audio`.
        let inst = Plugin::shared_of(plugin);
        inst.collect_retired();
        let mut header = [0u8; 8];
        if !stream_read_exact(stream, &mut header) {
            return false;
        }
        let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        let saved_params = match version {
            STATE_VERSION | STATE_VERSION_ONE_SAMPLE => TOTAL_PARAM_COUNT,
            // An unrecognized/future format — decline rather than misread it.
            _ => match older_state_param_count(version) {
                Some(count) => count,
                None => return false,
            },
        };
        if magic != STATE_MAGIC {
            return false;
        }
        let mut saved = Vec::with_capacity(saved_params as usize);
        for _ in 0..saved_params {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            saved.push(f64::from_le_bytes(buf));
        }
        if version < STATE_VERSION_ONE_SAMPLE {
            saved = params_from_older_state(&saved);
        }
        for (id, value) in (0..TOTAL_PARAM_COUNT).zip(saved) {
            inst.set_value(id, value);
        }
        let host = Plugin::host_of(plugin);
        let pad_count = if version >= STATE_VERSION {
            let mut count = [0u8; 4];
            if !stream_read_exact(stream, &mut count) {
                return false;
            }
            u32::from_le_bytes(count) as usize
        } else {
            PAD_COUNT
        };
        if pad_count > MAX_PADS {
            return false;
        }
        let mut pads = Vec::with_capacity(pad_count);
        for pad in 0..pad_count {
            let key = if version >= STATE_VERSION {
                let mut key = [0u8; 1];
                if !stream_read_exact(stream, &mut key) {
                    return false;
                }
                key[0]
            } else {
                default_key(pad)
            };
            let Some((name, layers)) = read_pad_state(stream, version, host) else {
                return false;
            };
            pads.push((key, name, layers));
        }
        // Every pad off its key first, so the state's keys land whole.
        for pad in 0..MAX_PADS {
            inst.set_pad_key(pad, None);
        }
        for (pad, (key, ..)) in pads.iter().enumerate() {
            inst.set_pad_key(pad, (*key <= 127).then_some(*key));
        }
        for pad in pads.len()..MAX_PADS {
            inst.clear_pad(pad);
        }
        let pads = pads.into_iter().map(|(_, name, layers)| (name, layers));
        let mut cc = [0u8; 128];
        if version >= STATE_VERSION && !stream_read_exact(stream, &mut cc) {
            return false;
        }
        for (index, value) in cc.iter().enumerate() {
            inst.set_cc_default(index, *value);
        }
        for (pad_index, (name, layers)) in pads.enumerate() {
            // A pad with no sample, or none that decodes, ends up empty, as
            // on a fresh instance, but keeps its layers for the next save.
            if layers.is_empty() || inst.load_layers(pad_index, layers.clone()).is_none() {
                inst.clear_pad(pad_index);
                let mut info = inst.pad_info();
                info[pad_index].unloaded_path = layers
                    .iter()
                    .map(|l| l.path.clone())
                    .find(|p| !p.is_empty());
                info[pad_index].layers = layers;
            }
            inst.set_pad_name(pad_index, &name);
        }
        note_names_changed(plugin);
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// clap.latency: the Transients stage's lookahead plus Warmth's oversampler
// while Export renders, fixed for a rate and mode (set at activate)

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        Plugin::shared_of(plugin).latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.render: Warmth 2x oversampled for Export

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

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
        } else if id == CLAP_EXT_NOTE_NAME {
            &NOTE_NAME_EXT as *const ClapPluginNoteName as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_DRUMKIT_PAD {
            &DRUMKIT_PAD_EXT as *const ClapPluginDrumkitPad as *const c_void
        } else if id == CLAP_EXT_LATENCY {
            &LATENCY_EXT as *const ClapPluginLatency as *const c_void
        } else if id == CLAP_EXT_RENDER {
            &RENDER_EXT as *const ClapPluginRender as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

/// Frees what `process` retired (see `Shared::install_pending_swaps`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).collect_retired();
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.drumkit";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Drum Kit",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A 16-pad one-shot drum sampler with Glue compression, a Transients control and Warmth saturation",
    features: &[c"instrument", c"drum-machine"],
};

/// The Slim Groovebox: this same instrument, every param and the state identical, offered
/// under its own id so the host can give it the step-sequencer panel. A kit saved in one
/// loads in the other.
const GROOVEBOX_ID: &CStr = c"com.slimphonic.groovebox";

static GROOVEBOX_INFO: PluginInfo = PluginInfo {
    id: GROOVEBOX_ID,
    name: c"Slim Groovebox",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"The Drum Kit's 16 pads with a step sequencer: one row of steps per pad",
    features: &[c"instrument", c"drum-machine"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

clap_plugin_support::plugin_entry!(plugins: [
    (PLUGIN_INFO, new_plugin),
    (GROOVEBOX_INFO, new_plugin),
]);

#[cfg(test)]
mod groovebox_entry_tests {
    use super::*;
    use clap_abi::ClapPluginFactory;

    /// The `.clap` lists both instruments, each created with its own descriptor.
    #[test]
    fn the_factory_offers_the_drum_kit_and_the_groovebox() {
        unsafe {
            let factory = (clap_entry.get_factory)(c"clap.plugin-factory".as_ptr())
                as *const ClapPluginFactory;
            let f = &*factory;
            assert_eq!((f.get_plugin_count)(factory), 2);
            let id = |i| CStr::from_ptr((*(f.get_plugin_descriptor)(factory, i)).id);
            assert_eq!(id(0), PLUGIN_ID);
            assert_eq!(id(1), GROOVEBOX_ID);
            assert!((f.get_plugin_descriptor)(factory, 2).is_null());
        }
    }

    /// Both ids are the same instrument: the same params, and a kit's state saved from one
    /// loads into the other and saves back byte for byte.
    #[test]
    fn the_groovebox_is_the_drum_kit_with_another_id() {
        let kit = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let groovebox = clap_test_host::TestPlugin::new(&clap_entry, GROOVEBOX_ID);
        assert_eq!(kit.params(), groovebox.params());
        kit.flush_values(&[(GLUE_PARAM_ID, 0.7), (SLOT_PAN, -0.5)]);
        let state = kit.save().expect("state");
        assert!(groovebox.load(&state));
        assert_eq!(
            groovebox.get_value(GLUE_PARAM_ID),
            kit.get_value(GLUE_PARAM_ID)
        );
        assert_eq!(groovebox.save().expect("state"), state);
    }
}

#[cfg(test)]
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with notes
    /// and every param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, true);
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

/// The audio thread's first events, and a corrupt state's string lengths.
#[cfg(test)]
mod untrusted_tests {
    use super::*;
    use clap_test_host::TestPlugin;

    /// The first block with events doesn't allocate: `segments` is
    /// pre-sized, not grown on the audio thread at a new high-water mark.
    #[test]
    fn the_first_block_with_events_does_not_allocate() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        let keys = [36, 37, 38, 39];
        let before = alloc_counter::thread_alloc_count();
        plugin.process(None, &mut l, &mut r, &keys);
        assert_eq!(alloc_counter::thread_alloc_count(), before);
    }

    struct Reader(Vec<u8>, usize);

    unsafe extern "C" fn read(s: *const ClapIStream, buf: *mut c_void, n: u64) -> i64 {
        let r = &mut *((*s).ctx as *mut Reader);
        let n = (n as usize).min(r.0.len() - r.1);
        std::ptr::copy_nonoverlapping(r.0[r.1..].as_ptr(), buf as *mut u8, n);
        r.1 += n;
        n as i64
    }

    fn read_string(len: u32) -> Option<Vec<u8>> {
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.resize(4 + len as usize, b'a');
        let mut reader = Reader(bytes, 0);
        let stream = ClapIStream {
            ctx: &mut reader as *mut Reader as *mut c_void,
            read,
        };
        unsafe { read_state_bytes(&stream) }
    }

    /// A state string's length is capped, so a corrupt length can't ask
    /// for gigabytes (an abort, with overcommit off) before the short read.
    #[test]
    fn an_oversized_state_string_is_rejected() {
        assert_eq!(read_string(5), Some(b"aaaaa".to_vec()));
        assert!(read_string(MAX_STATE_STRING_BYTES + 1).is_none());
    }
}

/// Pad loading (`PadSwap` through `Shared::swaps`) driven through the
/// real C ABI, with a stub host.
#[cfg(test)]
mod handoff_tests {
    use super::*;
    use resampling::{playback_ratio, InterpolationQuality, VoicePool};
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;

    /// Tests that count `LIVE_PAD_SWAPS` run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    static CALLBACK_REQUESTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn host_get_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }
    unsafe extern "C" fn host_noop(_: *const ClapHost) {}
    unsafe extern "C" fn host_request_callback(_: *const ClapHost) {
        CALLBACK_REQUESTS.fetch_add(1, Ordering::Relaxed);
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
            let host = Box::new(ClapHost {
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
            });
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

        /// One block into caller-owned buffers, with note-ons for `keys`.
        fn process_into(&self, l: &mut [f32], r: &mut [f32], keys: &[i16]) {
            let note = |key: i16| ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: CLAP_EVENT_NOTE_ON,
                    flags: 0,
                },
                note_id: -1,
                port_index: 0,
                channel: 0,
                key,
                velocity: 1.0,
            };
            let mut notes = [note(0), note(0), note(0), note(0)];
            let count = keys.len().min(notes.len());
            for (note, &key) in notes.iter_mut().zip(keys) {
                note.key = key;
            }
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
            let events = Events(&notes[..count]);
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

        fn load_pad(&self, pad: u32, path: &str) -> bool {
            unsafe { drumkit_pad_load(self.ptr, pad, path.as_ptr(), path.len() as u32) }
        }

        /// Every `clap.note-name` entry, as `(key, name)`.
        fn note_names(&self) -> Vec<(i16, String)> {
            let count = unsafe { note_name_count(self.ptr) };
            (0..count)
                .map(|index| {
                    let mut out = ClapNoteName {
                        name: [0; 256],
                        port: 0,
                        key: 0,
                        channel: 0,
                    };
                    unsafe {
                        assert!(note_name_get(self.ptr, index, &mut out));
                        let name = CStr::from_ptr(out.name.as_ptr())
                            .to_string_lossy()
                            .into_owned();
                        (out.key, name)
                    }
                })
                .collect()
        }

        /// Pad `pad`'s reported name; `None` when it isn't reported.
        fn note_name(&self, pad: u32) -> Option<String> {
            let key = FIRST_PAD_NOTE as i16 + pad as i16;
            self.note_names()
                .into_iter()
                .find(|(k, _)| *k == key)
                .map(|(_, name)| name)
        }

        fn clear_pad(&self, pad: u32) -> bool {
            unsafe { drumkit_pad_clear(self.ptr, pad) }
        }

        fn set_pad_name(&self, pad: u32, name: &str) -> bool {
            unsafe { drumkit_pad_set_name(self.ptr, pad, name.as_ptr(), name.len() as u32) }
        }

        /// A full version 7 `clap.state` blob (one path per pad, which
        /// version 8 still reads) with default params and `paths` per pad.
        fn state_blob(&self, paths: &[&str; PAD_COUNT]) -> Vec<u8> {
            let defaults = new_instance(std::ptr::null());
            let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
            bytes.extend_from_slice(&STATE_VERSION_ONE_SAMPLE.to_le_bytes());
            for id in 0..TOTAL_PARAM_COUNT {
                bytes.extend_from_slice(&defaults.shared().value(id).unwrap().to_le_bytes());
            }
            for path in paths {
                bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
                bytes.extend_from_slice(path.as_bytes());
                bytes.extend_from_slice(&0u32.to_le_bytes()); // no name
            }
            bytes
        }

        fn save_state(&self) -> Vec<u8> {
            unsafe extern "C" fn write(s: *const ClapOStream, buf: *const c_void, n: u64) -> i64 {
                let out = &mut *((*s).ctx as *mut Vec<u8>);
                out.extend_from_slice(std::slice::from_raw_parts(buf as *const u8, n as usize));
                n as i64
            }
            let mut out = Vec::new();
            let stream = ClapOStream {
                ctx: &mut out as *mut Vec<u8> as *mut c_void,
                write,
            };
            assert!(unsafe { state_save(self.ptr, &stream) });
            out
        }

        fn state_load(&self, bytes: &[u8]) -> bool {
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

        fn unloaded_path(&self, pad: u32) -> Option<String> {
            let mut buf = vec![0u8; 4096];
            let n = unsafe {
                drumkit_pad_get_unloaded_path(self.ptr, pad, buf.as_mut_ptr(), buf.len() as u32)
            };
            (n > 0).then(|| String::from_utf8(buf[..n as usize].to_vec()).unwrap())
        }

        fn pad_frames(&self, pad: usize) -> Option<usize> {
            let audio = unsafe { super::Plugin::audio_of(self.ptr) };
            audio.pads[pad].first_sample().map(|s| s.frame_count())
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

    /// A mono 16-bit WAV of `frames` samples at `value`.
    fn write_wav(path: &std::path::Path, frames: u32, value: i16) {
        write_wav_samples(path, &vec![value; frames as usize]);
    }

    /// A mono 16-bit 48 kHz WAV holding `samples`.
    fn write_wav_samples(path: &std::path::Path, samples: &[i16]) {
        let data_len = samples.len() as u32 * 2;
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
        for value in samples {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn temp_dir(tag: &str) -> test_tmp::TestDir {
        test_tmp::TestDir::new(&format!("slim_drumkit_{tag}"))
    }

    /// `clap.note-name` reports only pads with a sample or a name of their
    /// own, at their own key, with the name exactly as set.
    #[test]
    fn note_names_list_only_loaded_or_renamed_pads() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("names");
        let kick = dir.join("kick.wav");
        write_wav(&kick, 2_000, 12_000);
        let kick = kick.to_str().unwrap().to_string();
        let plugin = Plugin::new();

        assert!(plugin.note_names().is_empty(), "a fresh kit names no pad");

        assert!(plugin.load_pad(4, &kick));
        assert!(plugin.set_pad_name(1, "2"));
        assert_eq!(
            plugin.note_names(),
            vec![
                (FIRST_PAD_NOTE as i16 + 1, "2".to_string()),
                (FIRST_PAD_NOTE as i16 + 4, "kick".to_string()),
            ],
            "the renamed empty pad keeps its name as typed, no prefix"
        );

        assert!(plugin.set_pad_name(4, "Big Kick"));
        assert_eq!(plugin.note_name(4).as_deref(), Some("Big Kick"));
        assert!(plugin.set_pad_name(4, ""));
        assert_eq!(
            plugin.note_name(4).as_deref(),
            Some("kick"),
            "an empty name falls back to the sample's"
        );
        assert!(plugin.set_pad_name(1, ""));
        assert_eq!(plugin.note_name(1), None, "no sample, no name: hidden");
    }

    /// Clearing a pad drops its sample and its name from the kit and from
    /// `clap.note-name`, and refuses a bad index.
    #[test]
    fn clearing_a_pad_removes_its_sample_and_name() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("clear");
        let kick = dir.join("kick.wav");
        write_wav(&kick, 2_000, 12_000);
        let kick = kick.to_str().unwrap().to_string();
        let plugin = Plugin::new();
        assert!(plugin.load_pad(3, &kick));
        assert!(plugin.set_pad_name(3, "Boom"));
        assert!(plugin.clear_pad(3));
        assert_eq!(plugin.note_name(3), None);
        assert!(plugin.note_names().is_empty());
        assert!(!plugin.clear_pad(MAX_PADS as u32));
    }

    /// A pad's own name survives a state save and load, sample or not.
    #[test]
    fn pad_names_round_trip_through_state() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("name_state");
        let kick = dir.join("kick.wav");
        write_wav(&kick, 2_000, 12_000);
        let kick = kick.to_str().unwrap().to_string();
        let plugin = Plugin::new();
        assert!(plugin.load_pad(0, &kick));
        assert!(plugin.set_pad_name(0, "Boom"));
        assert!(plugin.set_pad_name(7, "Clap"));
        let saved = plugin.save_state();

        let reloaded = Plugin::new();
        assert!(reloaded.state_load(&saved));
        assert_eq!(
            reloaded.note_names(),
            vec![
                (FIRST_PAD_NOTE as i16, "Boom".to_string()),
                (FIRST_PAD_NOTE as i16 + 7, "Clap".to_string()),
            ]
        );
        // A state without names clears the old ones.
        assert!(reloaded.state_load(&reloaded.state_blob(&[""; PAD_COUNT])));
        assert!(reloaded.note_names().is_empty());
    }

    /// A loaded state with no sample on a pad, or a sample file that can't
    /// be decoded, empties that pad (as on a fresh instance), so the kit
    /// saved afterwards is the kit that was loaded.
    #[test]
    fn a_state_without_a_usable_pad_sample_clears_that_pad() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("clear");
        let kick = dir.join("kick.wav");
        write_wav(&kick, 2_000, 12_000);
        let kick = kick.to_str().unwrap().to_string();
        let missing = dir.join("missing.wav");
        let missing = missing.to_str().unwrap();
        let plugin = Plugin::new();
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);

        assert!(plugin.load_pad(3, &kick));
        assert!(plugin.load_pad(5, &kick));
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(plugin.pad_frames(3), Some(2_000));
        assert_eq!(plugin.pad_frames(5), Some(2_000));

        let mut paths = [""; PAD_COUNT];
        paths[5] = missing;
        assert!(plugin.state_load(&plugin.state_blob(&paths)));
        plugin.process_into(&mut l, &mut r, &[]);
        plugin.on_main_thread();
        assert_eq!(plugin.pad_frames(3), None, "no sample in the state");
        assert_eq!(plugin.pad_frames(5), None, "an undecodable sample file");
        assert_eq!(plugin.note_name(3), None, "empty again, so unnamed");
        assert_eq!(
            plugin.note_name(5).as_deref(),
            Some("missing"),
            "a missing sample keeps its file's name"
        );

        // The host reads back what couldn't be loaded, to report it.
        assert_eq!(plugin.unloaded_path(3), None, "empty in the state");
        assert_eq!(plugin.unloaded_path(5).as_deref(), Some(missing));
        // The reference survives a save and reload; the pad stays silent.
        let saved = plugin.save_state();
        assert!(plugin.state_load(&saved));
        assert_eq!(plugin.unloaded_path(5).as_deref(), Some(missing));
        assert_eq!(plugin.pad_frames(5), None);
        assert_eq!(plugin.save_state(), saved, "the round trip keeps the path");
        let mut short = [0u8; 4];
        let full = unsafe { drumkit_pad_get_unloaded_path(plugin.ptr, 5, short.as_mut_ptr(), 4) };
        assert_eq!(full as usize, missing.len(), "full length, truncated copy");
        assert_eq!(&short, &missing.as_bytes()[..4]);
        assert!(plugin.load_pad(5, &kick));
        assert_eq!(plugin.unloaded_path(5), None, "a later load clears it");
        let mut expected = [""; PAD_COUNT];
        expected[5] = &kick;
        let reference = Plugin::new();
        assert!(reference.state_load(&reference.state_blob(&expected)));
        assert!(
            plugin.save_state() == reference.save_state(),
            "the loaded sample replaces the missing path"
        );
        let mut paths = [""; PAD_COUNT];
        paths[5] = &kick;
        assert!(plugin.state_load(&plugin.state_blob(&paths)));
        assert_eq!(
            plugin.unloaded_path(5),
            None,
            "a later state load that works"
        );
    }

    /// The pad Volume knob runs -30..+6 dB; a saved state outside that clamps on load.
    #[test]
    fn a_saved_pad_volume_outside_the_range_loads_clamped() {
        let spec = param_spec(SLOT_VOLUME_DB).unwrap();
        assert_eq!((spec.min, spec.max, spec.default), (-30.0, 6.0, 0.0));
        let plugin = Plugin::new();
        let mut blob = plugin.state_blob(&[""; PAD_COUNT]);
        for (pad, db) in [(0u32, -50.0f64), (1, 10.0), (2, -12.0)] {
            let at = 8 + (pad * SLOTS_PER_PAD + SLOT_VOLUME_DB) as usize * 8;
            blob[at..at + 8].copy_from_slice(&db.to_le_bytes());
        }
        assert!(plugin.state_load(&blob));
        let shared = unsafe { super::Plugin::shared_of(plugin.ptr) };
        let volume = |pad: u32| shared.value(pad * SLOTS_PER_PAD + SLOT_VOLUME_DB).unwrap();
        assert_eq!(volume(0), -30.0);
        assert_eq!(volume(1), 6.0);
        assert_eq!(volume(2), -12.0);
    }

    /// One thread plays a pattern (with choke groups and Glue/Warmth on)
    /// for ~2 s while another keeps loading pads, loading whole kits via
    /// `state_load`, renaming pads and reading note names and params, as
    /// CLAP allows. Output stays finite, the last loads win, names follow,
    /// and no `PadSwap` leaks.
    #[test]
    fn loading_pads_while_processing_is_safe_and_the_last_load_wins() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let live_before = LIVE_PAD_SWAPS.load(Ordering::Relaxed);
        let dir = temp_dir("handoff");
        let kick = dir.join("kick.wav");
        let snare = dir.join("snare.wav");
        let hat = dir.join("hat.wav");
        write_wav(&kick, 4_000, 12_000);
        write_wav(&snare, 3_000, -9_000);
        write_wav(&hat, 1_500, 5_000);
        let (kick, snare, hat) = (
            kick.to_str().unwrap().to_string(),
            snare.to_str().unwrap().to_string(),
            hat.to_str().unwrap().to_string(),
        );

        let plugin = Arc::new(Plugin::new());
        unsafe {
            let inst = super::Plugin::shared_of(plugin.ptr);
            inst.set_value(GLUE_PARAM_ID, 60.0);
            inst.set_value(WARMTH_PARAM_ID, 40.0);
            inst.set_value(SLOT_CHOKE_GROUP, 1.0); // pad 1
            inst.set_value(SLOTS_PER_PAD + SLOT_CHOKE_GROUP, 1.0); // pad 2
        }
        let stop = Arc::new(AtomicBool::new(false));
        let audio = {
            let (plugin, stop) = (plugin.clone(), stop.clone());
            std::thread::spawn(move || {
                let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
                let mut blocks = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let pad = (blocks % 4) as i16;
                    let keys: &[i16] = if blocks.is_multiple_of(3) {
                        &[FIRST_PAD_NOTE as i16 + pad]
                    } else {
                        &[]
                    };
                    plugin.process_into(&mut l, &mut r, keys);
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
        let mut kit = [""; PAD_COUNT];
        kit[0] = &kick;
        kit[1] = &snare;
        kit[2] = &hat;
        let kit_blob = plugin.state_blob(&kit);
        while std::time::Instant::now() < deadline {
            loads += 1;
            if loads.is_multiple_of(5) {
                assert!(plugin.state_load(&kit_blob));
            } else {
                let path = [&kick, &snare, &hat][(loads % 3) as usize];
                assert!(plugin.load_pad(loads % 4, path));
            }
            let mut out = 0.0;
            for id in 0..TOTAL_PARAM_COUNT {
                unsafe { assert!((PARAMS_EXT.get_value)(plugin.ptr, id, &mut out)) };
            }
            let _ = plugin.note_name(loads % PAD_COUNT as u32);
            plugin.on_main_thread();
        }
        // End on known loads, then let the audio side install them.
        assert!(plugin.load_pad(3, &hat));
        assert!(plugin.load_pad(3, &kick));
        unsafe {
            let name = "Big Kick";
            assert!(drumkit_pad_set_name(
                plugin.ptr,
                3,
                name.as_ptr(),
                name.len() as u32
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::Relaxed);
        let blocks = audio.join().unwrap();
        plugin.on_main_thread();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[]);
        plugin.on_main_thread();

        assert!(
            blocks > 100,
            "the audio thread really ran ({blocks} blocks)"
        );
        assert!(loads > 10, "the main thread really loaded ({loads} loads)");
        assert_eq!(plugin.pad_frames(3), Some(4_000), "the last load won");
        assert_eq!(plugin.note_name(3).as_deref(), Some("Big Kick"));
        assert_eq!(plugin.note_name(15), None, "an empty, unrenamed pad");

        drop(plugin);
        assert_eq!(
            LIVE_PAD_SWAPS.load(Ordering::Relaxed),
            live_before,
            "no PadSwap leaked"
        );
    }

    /// A 70 Hz decaying kick on pad 0, a hit every 47 blocks of 256, the
    /// whole bus on (Glue, Transients off-centre, Warmth).
    fn kick_hits(plugin: &Plugin, kick: &str, warmth: f64, blocks: usize) -> Vec<(f32, f32)> {
        assert!(plugin.load_pad(0, kick));
        unsafe {
            let shared = super::Plugin::shared_of(plugin.ptr);
            shared.set_value(WARMTH_PARAM_ID, warmth);
            shared.set_value(GLUE_PARAM_ID, 50.0);
            shared.set_value(TRANSIENTS_PARAM_ID, 70.0);
        }
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let mut out = Vec::new();
        for block in 0..blocks {
            let keys: &[i16] = if block % 47 == 0 {
                &[FIRST_PAD_NOTE as i16]
            } else {
                &[]
            };
            plugin.process_into(&mut l, &mut r, keys);
            plugin.on_main_thread();
            out.extend(l.iter().zip(&r).map(|(a, b)| (*a, *b)));
        }
        out
    }

    fn write_kick(dir: &std::path::Path) -> String {
        let kick = dir.join("kick.wav");
        let samples: Vec<i16> = (0..14_400)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let s = (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.08).exp();
                (s * 0.9 * i16::MAX as f32) as i16
            })
            .collect();
        write_wav_samples(&kick, &samples);
        kick.to_str().unwrap().to_string()
    }

    #[test]
    fn the_playback_bus_is_bit_identical_to_the_one_before_oversampling_existed() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("identity");
        let kick = write_kick(&dir);
        let out = kick_hits(&Plugin::new(), &kick, 100.0, 300);
        let hash = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, (l, r)| {
            let h = (h ^ l.to_bits() as u64).wrapping_mul(0x100_0000_01b3);
            (h ^ r.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
        });
        assert_eq!(hash, 0x2223_82ec_155c_f1cb);
    }

    /// A quiet steady sample sits under the Glue threshold, so the bus output is the
    /// sample times (1 + 0.41 * Glue): its steps are the Glue trajectory.
    #[test]
    fn a_glue_move_glides_and_a_glue_at_zero_costs_nothing() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("glue_glide");
        let held = dir.join("held.wav");
        write_wav(&held, 192_000, 328);
        let plugin = Plugin::new();
        assert!(plugin.load_pad(0, held.to_str().unwrap()));
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let mut run = |blocks: usize, keys: &[i16]| -> Vec<f32> {
            let mut out = Vec::new();
            for block in 0..blocks {
                plugin.process_into(&mut l, &mut r, if block == 0 { keys } else { &[] });
                out.extend_from_slice(&l);
            }
            out
        };
        let set_glue = |percent: f64| unsafe {
            super::Plugin::shared_of(plugin.ptr).set_value(GLUE_PARAM_ID, percent)
        };
        let at_rest = run(100, &[FIRST_PAD_NOTE as i16]);
        let level = *at_rest.last().unwrap();
        assert!(level > 0.0);
        let glue_is_idle = || unsafe { super::Plugin::audio_of(plugin.ptr).glue.value() == 0.0 };
        assert!(
            glue_is_idle(),
            "Glue at rest at 0 leaves the compressor out"
        );

        set_glue(100.0);
        let up = run(200, &[]);
        let largest_step = up
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        // One-pole at 10 ms: the first step is 1/480 of the 0.41 jump; a jump is 0.41.
        assert!(largest_step < 0.005 * level, "largest step {largest_step}");
        assert!(*up.last().unwrap() > 1.4 * level, "Glue reached its gain");

        set_glue(0.0);
        let down = run(200, &[]);
        let largest_step = down
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(largest_step < 0.005 * level, "largest step {largest_step}");
        assert!(
            glue_is_idle(),
            "the compressor stops once Glue has faded out"
        );
        assert!((*down.last().unwrap() - level).abs() < 1e-4 * level);
    }

    /// What the host does for Export: the offline mode, then the restart
    /// cycle that applies it.
    fn go_offline(plugin: &Plugin) {
        unsafe {
            let p = plugin.ptr;
            super::Plugin::shared_of(p).render.set(true);
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 512));
            assert!(((*p).start_processing)(p));
        }
    }

    /// Offline, Warmth's oversampler delays the whole bus (bypass included)
    /// by exactly its latency, which `clap.latency` adds to the lookahead.
    #[test]
    fn offline_with_warmth_off_is_the_playback_bus_delayed_by_the_reported_difference() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("offline_delay");
        let kick = write_kick(&dir);
        let plain = Plugin::new();
        let playback = kick_hits(&plain, &kick, 0.0, 300);
        let offline = Plugin::new();
        go_offline(&offline);
        let rendered = kick_hits(&offline, &kick, 0.0, 300);
        let latency = |p: &Plugin| unsafe {
            super::Plugin::shared_of(p.ptr)
                .latency
                .load(Ordering::Relaxed) as usize
        };
        let extra = latency(&offline) - latency(&plain);
        assert_eq!(extra, warmth::OVERSAMPLED_LATENCY as usize);
        assert!(playback.iter().any(|s| s.0.abs() > 0.1), "a hit was heard");
        for i in 0..playback.len() - extra {
            assert_eq!(rendered[i + extra], playback[i], "frame {i}");
        }
    }

    /// With Warmth on, the offline render lines up with the playback one at
    /// the reported extra latency (the lag of best fit).
    #[test]
    fn offline_with_warmth_on_lines_up_at_the_reported_latency() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("offline_lag");
        let kick = write_kick(&dir);
        let playback = kick_hits(&Plugin::new(), &kick, 100.0, 300);
        let offline = Plugin::new();
        go_offline(&offline);
        let rendered = kick_hits(&offline, &kick, 100.0, 300);
        let error_at = |lag: usize| -> f64 {
            (0..playback.len() - 64)
                .map(|i| (rendered[i + lag].0 - playback[i].0) as f64)
                .map(|d| d * d)
                .sum()
        };
        let best = (0..64usize)
            .min_by(|&a, &b| error_at(a).total_cmp(&error_at(b)))
            .unwrap();
        assert_eq!(best, warmth::OVERSAMPLED_LATENCY as usize);
    }

    /// The oversampled Warmth neither allocates nor frees in `process`.
    #[test]
    fn offline_process_neither_allocates_nor_frees() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("offline_alloc");
        let kick = write_kick(&dir);
        let plugin = Plugin::new();
        go_offline(&plugin);
        kick_hits(&plugin, &kick, 100.0, 60);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        // Warmed up by 60 blocks with a hit and its release; one more hit is counted.
        let (allocs, frees) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for block in 0..100 {
            let keys: &[i16] = if block % 7 == 0 {
                &[FIRST_PAD_NOTE as i16]
            } else {
                &[]
            };
            plugin.process_into(&mut l, &mut r, keys);
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    }

    /// A render-mode change while active asks the host to restart, and the
    /// restart reports the longer latency.
    #[test]
    fn a_render_mode_change_while_active_asks_the_host_to_restart_and_reports_the_new_latency() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }
            .expect("the plugin supports clap.render");
        assert_eq!(plugin.latency(), Some(72));
        assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
        assert_eq!(plugin.restart_requests(), 1);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        assert_eq!(plugin.latency(), Some(72 + warmth::OVERSAMPLED_LATENCY));
    }

    /// A pad playing a steady tone at full Warmth: the offline render's
    /// aliasing sits at least 10 dB under the playback one's.
    #[test]
    fn offline_warmth_aliases_at_least_10_db_less_than_playback() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const N: usize = 2048;
        let dir = temp_dir("offline_alias");
        let tone_path = dir.join("tone.wav");
        for k0 in [227usize, 331, 479, 613] {
            // Bins of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz, four periods' worth long.
            let samples: Vec<i16> = (0..8 * N)
                .map(|i| {
                    let ph = std::f64::consts::TAU * ((k0 * i) % N) as f64 / N as f64;
                    (ph.sin() * 0.9 * i16::MAX as f64) as i16
                })
                .collect();
            write_wav_samples(&tone_path, &samples);
            let tone = tone_path.to_str().unwrap();
            let render = |offline: bool| -> Vec<f32> {
                let plugin = Plugin::new();
                if offline {
                    go_offline(&plugin);
                }
                kick_hits(&plugin, tone, 100.0, 40)
                    .iter()
                    .map(|s| s.0)
                    .collect()
            };
            let alias = |x: &[f32]| -> f64 {
                // Past the hit's start and the level follower's first moves, N whole periods.
                let seg = &x[3 * N..4 * N];
                let mut total = 0.0;
                for h in 1..=60usize {
                    if h * k0 <= N / 2 {
                        continue;
                    }
                    let m = (h * k0) % N;
                    let k = if m > N / 2 { N - m } else { m };
                    let (mut re, mut im) = (0.0f64, 0.0f64);
                    for (i, &v) in seg.iter().enumerate() {
                        let a = -std::f64::consts::TAU * ((k * i) % N) as f64 / N as f64;
                        re += v as f64 * a.cos();
                        im += v as f64 * a.sin();
                    }
                    total += re * re + im * im;
                }
                10.0 * (total + 1e-30).log10()
            };
            let (a, b) = (alias(&render(false)), alias(&render(true)));
            println!(
                "drum kit alias bin {k0}: playback {a:.1} dB, 2x {b:.1} dB, gain {:.1} dB",
                a - b
            );
            assert!(a - b >= 10.0, "bin {k0}: playback {a} dB vs 2x {b} dB");
        }
    }

    /// Warmth colours the kit without turning it up: a kick-like hit
    /// every quarter second, Warmth 0 against 100, matches in level
    /// within 1 dB once the stage's level follower has settled.
    #[test]
    fn warmth_changes_the_tone_but_not_the_level() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("warmth");
        let kick = dir.join("kick.wav");
        let samples: Vec<i16> = (0..14_400)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let s = (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.08).exp();
                (s * 0.9 * i16::MAX as f32) as i16
            })
            .collect();
        write_wav_samples(&kick, &samples);

        let render = |warmth: f64| {
            let plugin = Plugin::new();
            assert!(plugin.load_pad(0, kick.to_str().unwrap()));
            unsafe { super::Plugin::shared_of(plugin.ptr).set_value(WARMTH_PARAM_ID, warmth) };
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let mut out = Vec::new();
            for block in 0..750 {
                let keys: &[i16] = if block % 47 == 0 {
                    &[FIRST_PAD_NOTE as i16]
                } else {
                    &[]
                };
                plugin.process_into(&mut l, &mut r, keys);
                plugin.on_main_thread();
                out.extend(l.iter().zip(&r).map(|(a, b)| (*a, *b)));
            }
            out
        };
        let rms_db = |x: &[(f32, f32)]| {
            let e: f64 = x.iter().map(|(a, b)| (a * a + b * b) as f64).sum();
            10.0 * (e / x.len() as f64).log10()
        };
        let dry = render(0.0);
        let warm = render(100.0);
        let settled = dry.len() / 2;
        let delta = rms_db(&warm[settled..]) - rms_db(&dry[settled..]);
        assert!(
            delta.abs() < 1.0,
            "Warmth 100 moved the level {delta:+.2} dB"
        );
        assert!(dry != warm, "Warmth 100 changed nothing");
    }

    /// Installing a pad sample in `process`, and `reset`, neither allocate
    /// nor free on the processing thread (Warmth and Glue on).
    #[test]
    fn a_pad_swap_install_and_a_reset_neither_allocate_nor_free() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("alloc");
        let long = dir.join("long.wav");
        write_wav(&long, 48_000, 10_000);
        let plugin = Plugin::new();
        unsafe {
            let shared = super::Plugin::shared_of(plugin.ptr);
            shared.set_value(WARMTH_PARAM_ID, 80.0);
            shared.set_value(GLUE_PARAM_ID, 50.0);
        }
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        assert!(plugin.load_pad(0, long.to_str().unwrap()));
        plugin.process_into(&mut l, &mut r, &[FIRST_PAD_NOTE as i16]);
        plugin.on_main_thread();
        assert!(plugin.load_pad(0, long.to_str().unwrap()));
        let requests_before = CALLBACK_REQUESTS.load(Ordering::Relaxed);

        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        plugin.process_into(&mut l, &mut r, &[]); // installs the swap
        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");

        assert_eq!(plugin.pad_frames(0), Some(48_000));
        assert!(
            CALLBACK_REQUESTS.load(Ordering::Relaxed) > requests_before,
            "asked to collect"
        );
        plugin.on_main_thread();
    }

    /// A Drum Kit whose first pad holds a second of noise, installed by one
    /// `process`.
    fn kit_with_noise() -> clap_test_host::TestPlugin {
        let mut seed = 0x1234_5678u32;
        let samples: Vec<i16> = (0..48_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 17) as i16
            })
            .collect();
        kit_with_samples("noise", &samples)
    }

    /// A Drum Kit whose first pad holds a second at full scale, a constant:
    /// its output is the gain the voice applies.
    fn kit_with_dc() -> clap_test_host::TestPlugin {
        kit_with_samples("dc", &[i16::MAX; 48_000])
    }

    /// A Drum Kit whose first pad holds `samples` (48 kHz mono), installed
    /// by one `process`.
    fn kit_with_samples(tag: &str, samples: &[i16]) -> clap_test_host::TestPlugin {
        let dir = temp_dir(&format!("sample_accurate_{tag}"));
        let wav = dir.join(format!("{tag}.wav"));
        write_wav_samples(&wav, samples);
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let path = wav.to_str().unwrap();
        assert!(unsafe { drumkit_pad_load(plugin.ptr(), 0, path.as_ptr(), path.len() as u32) });
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        // SAFETY: nothing else processes this instance while it's read here.
        let audio = unsafe { super::Plugin::audio_of(plugin.ptr()) };
        assert_eq!(
            audio.pads[0].first_sample().map(|s| s.frame_count()),
            Some(48_000),
            "installed"
        );
        plugin.on_main_thread();
        plugin
    }

    /// Sign changes of `signal`: twice the cycles in it.
    fn crossings(signal: &[f32]) -> usize {
        signal
            .windows(2)
            .filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0))
            .count()
    }

    /// A note's pan expression places that hit: fully right leaves the left side silent,
    /// on top of the pad's own centred Pan.
    #[test]
    fn a_pan_expression_places_the_hit() {
        use clap_test_host::TimedEvent::{Expression, On};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = kit_with_dc();
        let pad = FIRST_PAD_NOTE as i16;
        let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
        plugin.process_timed(
            None,
            &mut l,
            &mut r,
            &[
                On(0, pad, 1.0),
                Expression(0, pad, CLAP_NOTE_EXPRESSION_PAN, 1.0),
            ],
        );
        assert!(l.iter().all(|s| s.abs() < 1e-6), "the left side is silent");
        assert!(r.iter().any(|s| s.abs() > 0.1), "the right side plays");
    }

    /// A note's tuning expression of +12 plays the pad an octave up: twice the cycles.
    #[test]
    fn a_tuning_expression_retunes_the_hit() {
        use clap_test_host::TimedEvent::{Expression, On};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // 480 Hz at 48 kHz: one cycle per 100 frames.
        let tone: Vec<i16> = (0..48_000)
            .map(|i| ((i as f32 * std::f32::consts::TAU / 100.0).sin() * 16_000.0) as i16)
            .collect();
        let pad = FIRST_PAD_NOTE as i16;
        let render = |events: &[clap_test_host::TimedEvent]| {
            let plugin = kit_with_samples("tone", &tone);
            let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
            plugin.process_timed(None, &mut l, &mut r, events);
            crossings(&l[1024..])
        };
        let plain = render(&[On(0, pad, 1.0)]);
        let up = render(&[
            On(0, pad, 1.0),
            Expression(0, pad, CLAP_NOTE_EXPRESSION_TUNING, 12.0),
        ]);
        assert!((plain as i64 - 61).abs() <= 2, "{plain} crossings untuned");
        assert!(
            (up as f32 / plain as f32 - 2.0).abs() < 0.05,
            "{up} against {plain}"
        );
    }

    /// A pad hit at frame 100 is silent before it and sounds from it.
    #[test]
    fn a_note_starts_on_its_own_frame() {
        use clap_test_host::TimedEvent::On;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = kit_with_noise();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let pad = FIRST_PAD_NOTE as i16;
        plugin.process_timed(None, &mut l, &mut r, &[On(100, pad, 1.0)]);
        assert!(
            l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
            "silent before frame 100"
        );
        assert!(
            l[100..].iter().any(|s| s.abs() > 0.001),
            "sounds from frame 100"
        );
    }

    /// A second hit mid-block renders exactly as if the block had been
    /// split at its frame: the same audio, bit for bit.
    #[test]
    fn a_mid_block_hit_matches_a_block_split_at_its_frame() {
        use clap_test_host::TimedEvent::On;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pad = FIRST_PAD_NOTE as i16;
        let (whole, split) = clap_test_host::whole_and_split(
            kit_with_noise,
            &[On(0, pad, 0.8)],
            &[On(70, pad, 0.5)],
        );
        assert_eq!(whole, split);
    }

    /// The same with a param change: it lands on its own frame too.
    #[test]
    fn mid_block_events_match_a_block_split_at_their_frames() {
        use clap_test_host::TimedEvent::{On, Param};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pad = FIRST_PAD_NOTE as i16;
        let (whole, split) = clap_test_host::whole_and_split(
            kit_with_noise,
            &[On(0, pad, 0.8)],
            &[On(70, pad, 0.5), Param(190, SLOT_VOLUME_DB, -6.0)],
        );
        assert_eq!(whole, split);
    }

    /// A Mode or envelope change lands on its own frame: a hit or a
    /// note-off after it in the same block plays with the new setting, one
    /// before it with the old.
    #[test]
    fn mode_and_envelope_changes_land_on_their_own_frame() {
        use clap_test_host::TimedEvent::{Off, On, Param};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pad = FIRST_PAD_NOTE as i16;
        let attack = envelope_id(0, ENV_ATTACK);
        let release = envelope_id(0, ENV_RELEASE);
        let mode = MODE_BASE_ID;
        let (whole, split) = clap_test_host::whole_and_split(
            kit_with_noise,
            &[Param(0, mode, 2.0)],
            &[
                On(30, pad, 0.8),
                Param(60, attack, 40.0),
                On(110, pad, 0.6),
                Param(120, release, 2.0),
                Off(130, pad),
                Param(150, mode, 0.0),
                On(170, pad, 0.7),
                Param(180, mode, 1.0),
                Off(190, pad),
                On(200, pad, 0.9),
                Param(220, mode, 2.0),
                Off(240, pad),
            ],
        );
        assert_eq!(whole, split);
    }

    fn envelope_id(pad: usize, slot: u32) -> u32 {
        ENVELOPE_BASE_ID + pad as u32 * ENVELOPE_SLOTS_PER_PAD + slot
    }

    fn set_param(plugin: &clap_test_host::TestPlugin, id: u32, value: f64) {
        // SAFETY: nothing processes this instance while it's written here.
        unsafe { super::Plugin::shared_of(plugin.ptr()).set_value(id, value) };
    }

    /// Leaves the bus out of `plugin`'s output, for a test of the voices
    /// alone (`super::voices_only`).
    fn voices_only(plugin: &clap_test_host::TestPlugin) {
        // SAFETY: nothing processes this instance while it's written here.
        unsafe { super::Plugin::audio_of(plugin.ptr()) }.voices_only = true;
    }

    /// What every hit played with before pads had an envelope.
    const PRE_ENVELOPE_ADSR: AdsrParams = AdsrParams {
        delay_secs: 0.0,
        fall: resampling::Fall::Linear,
        attack_secs: 0.001,
        attack_tension: 0.0,
        hold_secs: 0.0,
        decay_secs: 0.0,
        decay_tension: 0.0,
        sustain_level: 1.0,
        release_secs: 0.0,
        release_tension: 0.0,
    };

    /// The renders `kit_and_pre_envelope_render` compares, each its left
    /// channel.
    struct KitAndReference {
        /// The kit's output.
        kit: Vec<f32>,
        /// The same hit through a `VoicePool` with `PRE_ENVELOPE_ADSR`, as
        /// every pad played before it had an envelope.
        voice: Vec<f32>,
        /// `voice` through the bus as it is at its defaults (Glue and
        /// Warmth off, which are exact bypasses, and Transients neutral):
        /// what the kit should put out.
        bus: Vec<f32>,
    }

    /// Pad 1 of `kit_with_noise` hit at velocity 0.8 in block 0 and
    /// released at frame 77 of block 40, over `blocks` 256-frame blocks:
    /// the kit's render, and the same hit rendered straight through a
    /// `VoicePool` with `PRE_ENVELOPE_ADSR` (which ignores the note-off, as
    /// every pad did by default before it had a Mode), without and with
    /// the bus. With `with_bus` false the kit leaves its bus out
    /// (`voices_only`).
    fn kit_and_pre_envelope_render(
        blocks: usize,
        params: &[(u32, f64)],
        with_bus: bool,
    ) -> KitAndReference {
        use clap_test_host::TimedEvent::{Off, On};
        let plugin = kit_with_noise();
        if !with_bus {
            voices_only(&plugin);
        }
        for &(id, value) in params {
            set_param(&plugin, id, value);
        }
        // SAFETY: nothing processes this instance while it's read here.
        let sample = unsafe { super::Plugin::audio_of(plugin.ptr()) }.pads[0]
            .first_sample()
            .cloned()
            .unwrap();
        let left = sample_asset::SampleAssetChannel {
            asset: &sample,
            channel: 0,
        };
        let mut reference = VoicePool::new(PAD_VOICE_CAPACITY, 48_000.0);
        let ratio = playback_ratio(0, 0, false, 0.0, 0.0);
        reference.note_on(PAD_VOICE_NOTE, 0, ratio, PRE_ENVELOPE_ADSR, 0.8);
        let mut transients = transient_core::DrumPunch::new(48_000.0);

        let pad = FIRST_PAD_NOTE as i16;
        let (mut kit, mut voice, mut bus) = (Vec::new(), Vec::new(), Vec::new());
        for block in 0..blocks {
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let events: &[_] = match block {
                0 => &[On(0, pad, 0.8)],
                40 => &[Off(77, pad)],
                _ => &[],
            };
            plugin.process_timed(None, &mut l, &mut r, events);
            kit.extend_from_slice(&l);

            let (mut ref_l, mut ref_r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let quality = InterpolationQuality::Cubic;
            reference.render_stereo(&left, &left, quality, &mut ref_l, &mut ref_r);
            voice.extend_from_slice(&ref_l);
            transients.process_stereo(&mut ref_l, &mut ref_r);
            bus.extend_from_slice(&ref_l);
        }
        KitAndReference { kit, voice, bus }
    }

    /// Every envelope knob of pad 1 moved off its default.
    fn moved_envelope_knobs() -> Vec<(u32, f64)> {
        vec![
            (envelope_id(0, ENV_ATTACK), 30.0),
            (envelope_id(0, ENV_ATTACK_TENSION), 0.5),
            (envelope_id(0, ENV_HOLD), 5.0),
            (envelope_id(0, ENV_DECAY), 20.0),
            (envelope_id(0, ENV_DECAY_TENSION), -0.5),
            (envelope_id(0, ENV_SUSTAIN), 0.2),
            (envelope_id(0, ENV_RELEASE), 40.0),
            (envelope_id(0, ENV_RELEASE_TENSION), 0.3),
        ]
    }

    /// Run (the default) plays a hit exactly as the Drum Kit did before it
    /// had an envelope, bit for bit, whatever the envelope knobs say:
    /// through the whole one-second sample and past its end, ignoring an
    /// early note-off. The voice is checked alone, then the kit's whole
    /// output against that old voice through the bus at its defaults, also
    /// bit for bit: the bus's Transients stage, neutral, is the one change
    /// a default kit has (an all-pass and its delay,
    /// `transients_at_half_are_an_all_pass_and_the_lookahead`).
    #[test]
    fn run_plays_to_the_end_exactly_as_before() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let cases: [(&str, Vec<(u32, f64)>); 2] = [
            ("defaults", vec![]),
            ("knobs moved", moved_envelope_knobs()),
        ];
        for (case, params) in &cases {
            let r = kit_and_pre_envelope_render(200, params, false);
            assert!(
                r.kit.iter().any(|s| s.abs() > 0.01),
                "the hit sounds: {case}"
            );
            // The note-off at 10 317 changes nothing: still sounding near
            // the sample's end (48 000), silent past it.
            assert!(peak(&r.kit, 47_000..48_000) > 0.01, "rings on: {case}");
            assert!(
                r.kit[190 * 256..].iter().all(|&s| s == 0.0),
                "and ends: {case}"
            );
            assert_eq!(r.kit, r.voice, "run: {case}");
            let r = kit_and_pre_envelope_render(200, params, true);
            assert_eq!(r.kit, r.bus, "run through the bus: {case}");
        }
    }

    /// The same moved knobs do shape the hit once the pad is in Envelope.
    #[test]
    fn envelope_mode_turns_the_knobs_on() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut on = moved_envelope_knobs();
        on.push((MODE_BASE_ID, 2.0));
        let r = kit_and_pre_envelope_render(40, &on, false);
        let (kit, old) = (r.kit, r.voice);
        // 48 frames is 1 ms: the 30 ms attack has barely begun.
        assert!(peak(&kit, 0..48) < 0.1 * peak(&old, 0..48));
        // At Sustain 20 % well after attack, hold and decay (55 ms).
        let late = 4_800..9_600;
        let ratio = peak(&kit, late.clone()) / peak(&old, late);
        assert!((ratio - 0.2).abs() < 0.02, "at sustain: {ratio}");
    }

    /// Peak level of `out` over `frames`.
    fn peak(out: &[f32], frames: std::ops::Range<usize>) -> f32 {
        out[frames].iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    /// Where `render_pad_of` sends its note-off: frame 2 560 (block 10).
    const RENDER_PAD_OFF: usize = 2_560;

    /// Pad 1 of `kit`, in `mode` with `params` set, hit at full velocity
    /// in block 0 and, with `release`, released at `RENDER_PAD_OFF`: its
    /// voice's left channel over `blocks` blocks, the bus left out.
    fn render_pad_of(
        kit: clap_test_host::TestPlugin,
        mode: PadMode,
        params: &[(u32, f64)],
        release: bool,
        blocks: usize,
    ) -> Vec<f32> {
        use clap_test_host::TimedEvent::{Off, On};
        voices_only(&kit);
        set_param(&kit, MODE_BASE_ID, mode.value() as f64);
        for &(id, value) in params {
            set_param(&kit, id, value);
        }
        let pad = FIRST_PAD_NOTE as i16;
        let mut out = Vec::new();
        for block in 0..blocks {
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let events: &[_] = match block {
                0 => &[On(0, pad, 1.0)],
                10 if release => &[Off(0, pad)],
                _ => &[],
            };
            kit.process_timed(None, &mut l, &mut r, events);
            out.extend_from_slice(&l);
        }
        out
    }

    /// `render_pad_of` on `kit_with_noise` in Envelope, released, over 40
    /// blocks.
    fn render_pad(params: &[(u32, f64)]) -> Vec<f32> {
        render_pad_of(kit_with_noise(), PadMode::Envelope, params, true, 40)
    }

    /// Attack, Decay and Sustain shape a hit in Envelope: a 20 ms attack
    /// starts quiet, and a 10 ms decay to Sustain 0 leaves silence.
    #[test]
    fn attack_decay_and_sustain_shape_a_hit() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plain = render_pad(&[]);
        let attack = render_pad(&[(envelope_id(0, ENV_ATTACK), 20.0)]);
        // 48 frames is 1 ms: the 20 ms attack is at ~5 % of its level there.
        assert!(peak(&attack, 0..48) < 0.1 * peak(&plain, 0..48));
        assert_eq!(attack[2_000..2_400], plain[2_000..2_400], "attack done");

        let short = render_pad(&[
            (envelope_id(0, ENV_DECAY), 10.0),
            (envelope_id(0, ENV_SUSTAIN), 0.0),
        ]);
        assert!(peak(&short, 0..240) > 0.1, "the hit sounds");
        // 1 ms attack + 10 ms decay = 528 frames.
        assert!(short[560..].iter().all(|&s| s == 0.0), "then nothing");
    }

    /// The largest step between neighbouring samples of `out` over
    /// `frames`: on a constant sample, how hard the gain moves.
    fn largest_step(out: &[f32], frames: std::ops::Range<usize>) -> f32 {
        out[frames]
            .windows(2)
            .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    /// Run ignores an early note-off: the render with one is the render
    /// without, bit for bit, and the sample sounds to its end.
    #[test]
    fn run_ignores_an_early_note_off() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let released = render_pad_of(kit_with_noise(), PadMode::Run, &[], true, 200);
        let held = render_pad_of(kit_with_noise(), PadMode::Run, &[], false, 200);
        assert_eq!(released, held);
        assert!(
            peak(&released, 47_000..48_000) > 0.01,
            "to the sample's end"
        );
        assert!(
            released[48_001..].iter().all(|&s| s == 0.0),
            "and no further"
        );
    }

    /// Gate plays the sample as Run does while the key is held, and on
    /// note-off fades it out over 3 ms (144 frames at 48 kHz): silent after,
    /// and on a full-scale constant sample no step between two samples
    /// over 1/120 of full scale, where a cut would step by all of it.
    #[test]
    fn gate_stops_within_3_ms_of_note_off_without_a_click() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let off = RENDER_PAD_OFF;
        let gate = render_pad_of(kit_with_noise(), PadMode::Gate, &[], true, 40);
        let run = render_pad_of(kit_with_noise(), PadMode::Run, &[], true, 40);
        assert_eq!(gate[..off], run[..off], "as Run while held");
        assert!(
            peak(&gate, off - 256..off) > 0.1,
            "sounding at the note-off"
        );
        assert!(
            gate[off + 145..].iter().all(|&s| s == 0.0),
            "silent 3 ms on"
        );

        let dc = render_pad_of(kit_with_dc(), PadMode::Gate, &[], true, 40);
        assert!(
            (dc[off - 1] - 1.0).abs() < 1e-3,
            "full scale: {}",
            dc[off - 1]
        );
        let step = largest_step(&dc, off - 1..off + 146);
        assert!(step < 1.0 / 120.0, "largest step {step}");
    }

    /// Envelope follows its own Release, falling exponentially: 0 stops
    /// within the shortest exponential stage (`MIN_EXP_STAGE_SECS`, 10 ms)
    /// without a hard cut (no step over 1/40 of full scale), a long one
    /// falls by the same dB every moment and ends it on time.
    #[test]
    fn envelope_release_0_stops_cleanly_and_a_long_one_rings() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let off = RENDER_PAD_OFF;
        let instant = [(envelope_id(0, ENV_RELEASE), 0.0)];
        let stopped = render_pad_of(kit_with_noise(), PadMode::Envelope, &instant, true, 40);
        let run = render_pad_of(kit_with_noise(), PadMode::Run, &[], true, 40);
        assert_eq!(stopped[..off], run[..off], "untouched before the note-off");
        assert!(
            stopped[off + 481..].iter().all(|&s| s == 0.0),
            "silent 10 ms on"
        );
        let dc = render_pad_of(kit_with_dc(), PadMode::Envelope, &instant, true, 40);
        let step = largest_step(&dc, off - 1..off + 482);
        assert!(step < 1.0 / 40.0, "largest step {step}");

        // A 500 ms (24 000 frame) exponential release: half the 78 dB at
        // 250 ms, a tenth at 50 ms.
        let long = [(envelope_id(0, ENV_RELEASE), 500.0)];
        let dc = render_pad_of(kit_with_dc(), PadMode::Envelope, &long, true, 120);
        let db = |l: f32| 20.0 * l.log10();
        let (tenth, half) = (db(dc[off + 2_400]), db(dc[off + 12_000]));
        assert!((tenth + 7.82).abs() < 0.3, "a tenth of the way: {tenth}");
        assert!((half + 39.1).abs() < 0.5, "half way down: {half}");
        assert!(dc[off + 23_000] > 0.0, "still sounding near the end");
        assert!(dc[off + 24_001..].iter().all(|&s| s == 0.0), "silent after");
    }

    /// Envelope at its defaults holds as Gate does; only its release, an
    /// exponential one, differs.
    #[test]
    fn the_default_envelope_holds_as_gate_does() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let off = RENDER_PAD_OFF;
        let gate = render_pad_of(kit_with_noise(), PadMode::Gate, &[], true, 20);
        let envelope = render_pad_of(kit_with_noise(), PadMode::Envelope, &[], true, 20);
        assert_eq!(gate[..off], envelope[..off]);
    }

    /// A choke group still cuts a Gate or Envelope pad at once.
    #[test]
    fn a_choke_group_still_cuts_a_gated_pad() {
        use clap_test_host::TimedEvent::On;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for mode in [PadMode::Gate, PadMode::Envelope] {
            let kit = kit_with_noise();
            voices_only(&kit);
            set_param(&kit, MODE_BASE_ID, mode.value() as f64);
            set_param(&kit, envelope_id(0, ENV_RELEASE), 500.0);
            for pad in 0..2 {
                set_param(&kit, pad * SLOTS_PER_PAD + SLOT_CHOKE_GROUP, 1.0);
            }
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let first = FIRST_PAD_NOTE as i16;
            let events = [On(0, first, 1.0), On(100, first + 1, 1.0)];
            kit.process_timed(None, &mut l, &mut r, &events);
            assert!(peak(&l, 0..100) > 0.1, "{mode:?}: sounding");
            // Pad 2 is empty, so all that could sound is pad 1.
            assert!(l[100..].iter().all(|&s| s == 0.0), "{mode:?}: cut");
        }
    }

    /// `reset` returns the pads to their start-up state: with a hit
    /// releasing over a long Release when it comes, the kit renders after
    /// it exactly as a fresh one does.
    #[test]
    fn reset_returns_the_pads_to_their_start_up_state() {
        use clap_test_host::TimedEvent::{Off, On};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let setup = |kit: &clap_test_host::TestPlugin| {
            voices_only(kit);
            set_param(kit, MODE_BASE_ID, 2.0);
            set_param(kit, envelope_id(0, ENV_RELEASE), 800.0);
        };
        let pad = FIRST_PAD_NOTE as i16;
        let render = |kit: &clap_test_host::TestPlugin| {
            let mut out = Vec::new();
            for block in 0..20 {
                let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
                let events: &[_] = match block {
                    0 => &[On(10, pad, 0.9)],
                    4 => &[Off(50, pad)],
                    _ => &[],
                };
                kit.process_timed(None, &mut l, &mut r, events);
                out.extend_from_slice(&l);
            }
            out
        };
        let used = kit_with_noise();
        setup(&used);
        render(&used);
        used.reset();
        let fresh = kit_with_noise();
        setup(&fresh);
        assert_eq!(render(&used), render(&fresh));
    }

    /// The Mode and the envelope round-trip through a saved state.
    #[test]
    fn modes_and_envelopes_round_trip() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let plugin = Plugin::new();
        let shared = unsafe { super::Plugin::shared_of(plugin.ptr) };
        shared.set_value(MODE_BASE_ID + 3, 2.0);
        shared.set_value(MODE_BASE_ID + 15, 1.0);
        shared.set_value(envelope_id(3, ENV_DECAY), 250.0);
        shared.set_value(envelope_id(15, ENV_RELEASE_TENSION), -0.5);
        shared.set_value(SLOTS_PER_PAD + SLOT_VOLUME_DB, -9.0);
        shared.set_value(TRANSIENTS_PARAM_ID, 85.0);
        let saved = plugin.save_state();

        let reloaded = Plugin::new();
        assert!(reloaded.state_load(&saved));
        let loaded = unsafe { super::Plugin::shared_of(reloaded.ptr) };
        for id in 0..TOTAL_PARAM_COUNT {
            assert_eq!(loaded.value(id), shared.value(id), "param {id}");
        }
        assert_eq!(loaded.value(MODE_BASE_ID + 3), Some(2.0));
    }

    /// A version 6 state (two switches per pad, Transients after them)
    /// loads its shared params where they were, Transients from its old
    /// place, and each pad's Mode from its switches; a version 3 state
    /// (before envelopes) gets the envelopes' and Transients' defaults.
    #[test]
    fn an_older_state_maps_its_switches_to_modes() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Version 6's pads: no path and no name each.
        let tail = &[0u8; 8 * PAD_COUNT][..];
        let defaults = new_instance(std::ptr::null());
        let default_of = |id: u32| defaults.shared().value(id).unwrap();

        let mut old: Vec<f64> = (0..OLD_TRANSIENTS_PARAM_ID + 1)
            .map(|id| {
                if id < TOTAL_PARAM_COUNT {
                    default_of(id)
                } else {
                    0.0
                }
            })
            .collect();
        old[(SLOTS_PER_PAD + SLOT_VOLUME_DB) as usize] = -9.0;
        for pad in [3, 5] {
            old[(OLD_NOTE_OFF_STOPS_BASE_ID + pad) as usize] = 1.0;
        }
        for pad in [3, 7] {
            old[(OLD_ENVELOPE_SWITCH_BASE_ID + pad) as usize] = 1.0;
        }
        old[envelope_id(3, ENV_DECAY) as usize] = 250.0;
        old[OLD_TRANSIENTS_PARAM_ID as usize] = 85.0;
        let blob = |version: u32, count: u32| {
            let mut blob = STATE_MAGIC.to_le_bytes().to_vec();
            blob.extend_from_slice(&version.to_le_bytes());
            for value in &old[..count as usize] {
                blob.extend_from_slice(&value.to_le_bytes());
            }
            blob.extend_from_slice(tail);
            blob
        };

        let loaded_plugin = Plugin::new();
        let loaded = unsafe { super::Plugin::shared_of(loaded_plugin.ptr) };
        assert!(loaded_plugin.state_load(&blob(6, OLD_TRANSIENTS_PARAM_ID + 1)));
        let mode = |pad: u32| loaded.value(MODE_BASE_ID + pad).unwrap();
        assert_eq!(mode(3), 2.0, "both switches: Envelope");
        assert_eq!(mode(5), 1.0, "note-off stops alone: Gate");
        assert_eq!(mode(7), 0.0, "the envelope alone: Run");
        assert_eq!(mode(0), 0.0, "neither: Run");
        assert_eq!(loaded.value(SLOTS_PER_PAD + SLOT_VOLUME_DB), Some(-9.0));
        assert_eq!(loaded.value(envelope_id(3, ENV_DECAY)), Some(250.0));
        assert_eq!(loaded.value(TRANSIENTS_PARAM_ID), Some(85.0));

        assert!(loaded_plugin.state_load(&blob(3, ENVELOPE_BASE_ID)));
        assert_eq!(mode(5), 1.0, "Gate");
        assert_eq!(mode(3), 1.0, "no Envelope switch yet: Gate");
        assert_eq!(loaded.value(SLOTS_PER_PAD + SLOT_VOLUME_DB), Some(-9.0));
        for id in ENVELOPE_BASE_ID..TOTAL_PARAM_COUNT {
            assert_eq!(loaded.value(id), Some(default_of(id)), "param {id}");
        }
        assert!(!loaded_plugin.state_load(&blob(8, 0)), "a future version");
    }

    /// The Mode reads and writes its names, and any value lands on a mode.
    #[test]
    fn mode_values_and_names() {
        let id = MODE_BASE_ID + 4;
        assert_eq!(Shared::value_to_text(id, 0.0).as_deref(), Some("Run"));
        assert_eq!(Shared::value_to_text(id, 1.0).as_deref(), Some("Gate"));
        assert_eq!(Shared::value_to_text(id, 2.0).as_deref(), Some("Envelope"));
        assert_eq!(Shared::text_to_value(id, "gate"), Some(1.0));
        assert_eq!(Shared::text_to_value(id, "Envelope"), Some(2.0));
        assert_eq!(Shared::text_to_value(id, "2"), Some(2.0));
        let spec = param_spec(id).unwrap();
        assert_eq!((spec.min, spec.max, spec.default), (0.0, 2.0, 0.0));
        let kit = new_instance(std::ptr::null());
        let cases = [
            (-3.0, 0.0),
            (0.4, 0.0),
            (1.6, 2.0),
            (9.0, 2.0),
            (f64::NAN, 0.0),
        ];
        for (value, want) in cases {
            kit.shared().set_value(id, value);
            assert_eq!(kit.shared().value(id), Some(want), "{value}");
        }
    }
    /// A Drum Kit whose first pad holds a kick-like hit: a 60 Hz sine
    /// with a noise click, decaying over 300 ms, installed by one
    /// `process`.
    fn kit_with_kick() -> clap_test_host::TestPlugin {
        let dir = temp_dir("kick");
        let wav = dir.join("kick.wav");
        let mut seed = 0x9e37_79b9u32;
        let samples: Vec<i16> = (0..14_400)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
                let t = i as f32 / 48_000.0;
                let body = (std::f32::consts::TAU * 60.0 * t).sin() * (-t / 0.12).exp();
                let click = noise * (-t / 0.004).exp();
                ((0.6 * body + 0.3 * click) * i16::MAX as f32) as i16
            })
            .collect();
        write_wav_samples(&wav, &samples);
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let path = wav.to_str().unwrap();
        assert!(unsafe { drumkit_pad_load(plugin.ptr(), 0, path.as_ptr(), path.len() as u32) });
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        plugin.on_main_thread();
        plugin
    }

    /// `plugin` over `blocks` 256-frame blocks, pad 1 hit at velocity 0.9
    /// on frame 30 of every 47th block (about 250 ms apart) from block 0:
    /// both channels.
    fn render_hits(plugin: &clap_test_host::TestPlugin, blocks: usize) -> (Vec<f32>, Vec<f32>) {
        use clap_test_host::TimedEvent::On;
        let pad = FIRST_PAD_NOTE as i16;
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for block in 0..blocks {
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let events: &[_] = if block % 47 == 0 {
                &[On(30, pad, 0.9)]
            } else {
                &[]
            };
            plugin.process_timed(None, &mut l, &mut r, events);
            left.extend_from_slice(&l);
            right.extend_from_slice(&r);
        }
        (left, right)
    }

    fn rms_db(x: &[f32]) -> f64 {
        let e: f64 = x.iter().map(|s| (*s as f64).powi(2)).sum();
        10.0 * (e / x.len() as f64).log10()
    }

    /// The Transients stage's lookahead is the kit's latency: 72 frames
    /// at 48 kHz (1.5 ms).
    #[test]
    fn the_latency_is_the_transients_lookahead() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(plugin.latency(), Some(72));
    }

    /// At 50 % (the default) the bus changes no level: the kit's output is
    /// its voices through the LR4 split-and-sum at 150 Hz (an all-pass:
    /// flat magnitude, a phase turn around the split) delayed by the
    /// latency, to within float rounding, and its loudness is unchanged.
    #[test]
    fn transients_at_half_are_an_all_pass_and_the_lookahead() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let blocks = 400;
        let voices = kit_with_kick();
        voices_only(&voices);
        let (voice_l, voice_r) = render_hits(&voices, blocks);
        let kit = kit_with_kick();
        assert_eq!(
            kit.get_value(TRANSIENTS_PARAM_ID),
            Some(50.0),
            "the default"
        );
        let (out_l, out_r) = render_hits(&kit, blocks);
        let delay = kit.latency().unwrap() as usize;
        for (voice, out) in [(&voice_l, &out_l), (&voice_r, &out_r)] {
            let mut xo = crossover::Lr4Crossover::new(150.0, 48_000.0);
            let allpassed: Vec<f32> = voice
                .iter()
                .map(|v| {
                    let (lo, hi) = xo.split(*v);
                    lo + hi
                })
                .collect();
            assert!(out[..delay].iter().all(|&s| s == 0.0));
            let worst = (delay..out.len())
                .map(|i| (out[i] - allpassed[i - delay]).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-5, "{worst}");
            let drift = rms_db(&out[delay..]) - rms_db(&voice[..voice.len() - delay]);
            assert!(drift.abs() < 0.05, "{drift}");
        }
    }

    /// The knob's whole travel is a fifth of the punch's: 0 and 100 % are
    /// what 40 and 60 % were (the old -20 % and +20 % on the knob), 50 %
    /// is neutral exactly, and the rest lies on the line between.
    #[test]
    fn the_transients_knob_spans_a_fifth_of_the_punch() {
        assert_eq!(punch_amount(50.0), 0.5, "neutral, exactly");
        for (stored, amount) in [(0.0, 0.4), (25.0, 0.45), (75.0, 0.55), (100.0, 0.6)] {
            assert!(
                (punch_amount(stored) - amount).abs() < 1e-6,
                "{stored}: {}",
                punch_amount(stored)
            );
        }
    }

    /// The kit's bus at a Transients setting is its voices through a
    /// `DrumPunch` at `punch_amount` of it, bit for bit: at 100 % that is
    /// the punch at 0.6, what 60 % (the knob's old +20 %) gave.
    #[test]
    fn transients_hand_the_punch_a_fifth_of_the_travel() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let voices = kit_with_kick();
        voices_only(&voices);
        let (voice_l, voice_r) = render_hits(&voices, 100);
        for stored in [0.0, 100.0] {
            let kit = kit_with_kick();
            set_param(&kit, TRANSIENTS_PARAM_ID, stored);
            let (out_l, out_r) = render_hits(&kit, 100);
            let mut punch = transient_core::DrumPunch::new(48_000.0);
            punch.set_amount(punch_amount(stored as f32));
            let (mut want_l, mut want_r) = (voice_l.clone(), voice_r.clone());
            for (l, r) in want_l.chunks_mut(256).zip(want_r.chunks_mut(256)) {
                punch.process_stereo(l, r);
            }
            assert_eq!(out_l, want_l, "{stored}");
            assert_eq!(out_r, want_r, "{stored}");
        }
        // Still wired, if gently: 100 % lifts a hit's first 10 ms and 0 %
        // lowers it.
        let second_hit = |amount: f64| {
            let kit = kit_with_kick();
            set_param(&kit, TRANSIENTS_PARAM_ID, amount);
            let (l, _) = render_hits(&kit, 100);
            let at = 47 * 256 + 30 + 72;
            rms_db(&l[at..at + 480])
        };
        let neutral = second_hit(50.0);
        let up = second_hit(100.0) - neutral;
        let down = second_hit(0.0) - neutral;
        assert!(up > 0.1 && down < -0.05, "{up:+.2} dB, {down:+.2} dB");
    }

    /// A Transients change lands on its own frame, like every other event.
    #[test]
    fn a_transients_change_lands_on_its_own_frame() {
        use clap_test_host::TimedEvent::{On, Param};
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pad = FIRST_PAD_NOTE as i16;
        let (whole, split) = clap_test_host::whole_and_split(
            kit_with_kick,
            &[On(0, pad, 0.8), Param(0, TRANSIENTS_PARAM_ID, 100.0)],
            &[
                Param(40, TRANSIENTS_PARAM_ID, 0.0),
                On(70, pad, 0.5),
                Param(190, TRANSIENTS_PARAM_ID, 80.0),
            ],
        );
        assert_eq!(whole, split);
    }

    /// `reset` returns the Transients stage to its start-up state: after
    /// it, hits render exactly as on a fresh kit.
    #[test]
    fn reset_returns_the_bus_to_its_start_up_state() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let used = kit_with_kick();
        set_param(&used, TRANSIENTS_PARAM_ID, 90.0);
        render_hits(&used, 60);
        used.reset();
        let fresh = kit_with_kick();
        set_param(&fresh, TRANSIENTS_PARAM_ID, 90.0);
        assert_eq!(render_hits(&used, 60), render_hits(&fresh, 60));
    }

    /// A hand-run measurement: what the neutral stage does to a kick's
    /// peak and loudness.
    #[test]
    #[ignore = "a measurement, run by hand with --nocapture"]
    fn measure_neutral_transients_on_a_kick() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let voices = kit_with_kick();
        voices_only(&voices);
        let (voice, _) = render_hits(&voices, 200);
        let kit = kit_with_kick();
        let (out, _) = render_hits(&kit, 200);
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let d = 72;
        let hit = 47 * 256 + 30;
        for (name, range) in [("first 10 ms", 0..480), ("first 50 ms", 0..2400)] {
            let v = &voice[hit + range.start..hit + range.end];
            let o = &out[hit + d + range.start..hit + d + range.end];
            println!(
                "{name}: peak {:+.2} dB, rms {:+.3} dB",
                20.0 * (peak(o) / peak(v)).log10(),
                rms_db(o) - rms_db(v)
            );
        }
        println!(
            "whole: rms {:+.4} dB",
            rms_db(&out[d..]) - rms_db(&voice[..voice.len() - d])
        );
    }
}
