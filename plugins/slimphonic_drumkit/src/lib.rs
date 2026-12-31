//! The bundled Drum Kit, a CLAP instrument in Rust: 16 sample
//! pads (MIDI notes 36..=51, pad 1 = note 36, until a kit puts them on its
//! own keys; up to `MAX_PADS` in all, the rest at default parameters), each
//! with volume/pan/tune/choke group, a Mode and an AHDSR envelope
//! (`crates/envelope`), summed through Glue (`compressor`), then
//! Transients (`transient_core::DrumPunch`, 50 % neutral: an all-pass and
//! its 1.5 ms lookahead, reported through `clap.latency`; the knob's whole
//! travel is a fifth of the punch's, `punch_amount`), then Warmth
//! (`warmth::Warmth`, level-matched). No native GUI;
//! `ui/drumkit_ui.rs` draws the panel.
//!
//! A kit is at most one `.sfz` plus single sound files (`kit.rs`): a pad plays
//! the `.sfz`'s regions of its key, one file, or nothing. One
//! `crates/region_engine` plays them all, each pad one of its parts
//! (`process.rs`), and `crates/region_loader` reads them in the background.
//! What a note-off does is each pad's Mode (`PadMode`): Run (the default)
//! plays the sound to its end whatever the key does, with the file's own
//! envelope; Gate stops it when the key is released, through a fixed envelope
//! (full level, Release 3 ms, so it never clicks); Envelope plays the pad's
//! own AHDSR and releases over its Release. A choke group or
//! `CLAP_EVENT_NOTE_CHOKE` fades a pad over 6 ms.
//!
//! Rebuild after editing: `scripts/ritual.sh rebuild-clap drumkit`.

use clap_abi::*;
use clap_plugin_support::{
    absolute_state_path, abstract_state_path, apply_f64_values, does_nothing, event_walk, ext,
    ext_lookup, port_channels, read_str, read_u32, returns_true, stereo_slices_mut,
    stream_read_exact, stream_write_all, write_c_string, write_str, write_u32, AudioPort, Instance,
    LatencyCell, NoteEvent, NoteMatch, NoteNameHost, NotePort, ParamSpec, PluginAudioPorts,
    PluginInfo, PluginLatency, PluginNotePorts, PluginParams, PluginRender, RenderMode, SleepGap,
    Step,
};
use kit::{changed, default_key, Kit, Pad, Source};
use process::AudioState;
use region_engine::{AdsrParams, Engine, Fall};
use region_loader::{AudioSide, Loader};
use smoothing::OnePoleSmoother;
use state::STATE_EXT;
use std::borrow::Cow;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

mod kit;
mod process;
mod state;

#[cfg(test)]
mod tests;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// Pads with their own parameters and a place in the panel.
const PAD_COUNT: usize = 16;
/// Every pad, the rest playing at the default parameters
/// (`Shared::extra_pad_params`), so a kit can use every key.
const MAX_PADS: usize = CLAP_DRUMKIT_MAX_PADS as usize;
/// `Shared::key_pads`' "none".
const NO_PAD: u8 = u8::MAX;
/// Pad 1 = MIDI note 36 (the MPC/Maschine low-note layout), ascending
/// through pad 16 = note 51.
const FIRST_PAD_NOTE: u8 = 36;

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
/// Envelope starts from what Gate plays.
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

/// The envelope a Gate hit plays: full level while the key is held, a
/// 3 ms fade once it is released.
const GATE_ADSR: AdsrParams = AdsrParams {
    delay_secs: 0.0,
    fall: Fall::Linear,
    attack_secs: 0.0,
    attack_tension: 0.0,
    hold_secs: 0.0,
    decay_secs: 0.0,
    decay_tension: 0.0,
    sustain_level: 1.0,
    release_secs: GATE_RELEASE_MS as f32 / 1000.0,
    release_tension: 0.0,
    end_at_zero_sustain: true,
    ..AdsrParams::DEFAULT
};

/// What a pad does with a note-off, its Mode param's value (`0..=2`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PadMode {
    /// Plays the sound to its end; a note-off changes nothing.
    Run,
    /// Stops it on note-off, through `GATE_ADSR`.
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

/// The loaded file's stem without a project sample's `-<hash>`, a pad's name until the user
/// renames it.
fn sample_display_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| sample_asset::sample_stem_without_hash(&s.to_string_lossy()).to_string())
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

/// The pad `id` is a parameter of; `None` for the bus's.
fn pad_of_param(id: u32) -> Option<usize> {
    mode_param(id)
        .or_else(|| envelope_param(id).map(|(pad, _)| pad))
        .or((id < GLUE_PARAM_ID).then_some((id / SLOTS_PER_PAD) as usize))
}

/// Every parameter's description, by id: four per pad, Glue and Warmth,
/// each pad's Mode, then each pad's envelope, then Transients.
fn param_spec(id: u32) -> Option<ParamSpec> {
    Some(param_parts(id)?.0)
}

/// A parameter's spec, nameless when it is a pad's: that one also returns its
/// `(pad number, name)`, which `Shared::names` formats.
fn param_parts(id: u32) -> Option<(ParamSpec, Option<(usize, &'static str)>)> {
    if let Some(pad) = mode_param(id) {
        // Automatable: letting a pad ring out or stop with the key is a
        // performance move.
        let spec = ParamSpec::choice("", &PAD_MODE_NAMES, PadMode::Run.value() as usize);
        return Some((spec, Some((pad + 1, "Mode"))));
    }
    if let Some((pad, slot)) = envelope_param(id) {
        let (name, min, max, default) = ENVELOPE_SLOTS[slot as usize];
        return Some((ParamSpec::new("", min, max, default), Some((pad + 1, name))));
    }
    let named = |spec| Some((spec, None));
    if id == GLUE_PARAM_ID {
        return named(ParamSpec::new("Glue", 0.0, 100.0, 0.0));
    }
    if id == WARMTH_PARAM_ID {
        return named(ParamSpec::new("Warmth", 0.0, 100.0, 0.0));
    }
    if id == TRANSIENTS_PARAM_ID {
        return named(ParamSpec::new("Transients", 0.0, 100.0, NEUTRAL_TRANSIENTS));
    }
    if id >= TOTAL_PARAM_COUNT {
        return None;
    }
    let pad = (id / SLOTS_PER_PAD) as usize + 1;
    let (what, spec) = match id % SLOTS_PER_PAD {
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
    Some((spec, Some((pad, what))))
}

// Pad parameters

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

    /// The envelope in place of the sound's own: none in Run.
    fn envelope_params(&self) -> Option<AdsrParams> {
        match self.mode() {
            PadMode::Run => None,
            PadMode::Gate => Some(GATE_ADSR),
            PadMode::Envelope => Some(adsr_params(|slot| self.envelope_value(slot))),
        }
    }
}

/// An `AdsrParams` from envelope slot values in `ENVELOPE_SLOTS` units,
/// times converted from milliseconds to seconds.
fn adsr_params(value: impl Fn(u32) -> f32) -> AdsrParams {
    let secs = |slot| value(slot).max(0.0) / 1000.0;
    AdsrParams {
        delay_secs: 0.0,
        // Drums die away exponentially; Gate keeps its linear ramp.
        fall: Fall::Exponential,
        attack_secs: secs(ENV_ATTACK),
        attack_tension: value(ENV_ATTACK_TENSION),
        hold_secs: secs(ENV_HOLD),
        decay_secs: secs(ENV_DECAY),
        decay_tension: value(ENV_DECAY_TENSION),
        sustain_level: value(ENV_SUSTAIN).clamp(0.0, 1.0),
        release_secs: secs(ENV_RELEASE),
        release_tension: value(ENV_RELEASE_TENSION),
        end_at_zero_sustain: true,
        ..Default::default()
    }
}

/// What both threads touch: atomics, the loader, and a `Mutex` only the main thread locks.
struct Shared {
    pads: Vec<PadParams>, // len == PAD_COUNT
    /// What every pad from `PAD_COUNT` on plays at: the defaults.
    extra_pad_params: PadParams,
    /// Each key's pad (`NO_PAD`: none), for a host's choke.
    key_pads: [AtomicU8; 128],
    glue_amount: AtomicF32,
    warmth_amount: AtomicF32,
    transients_amount: AtomicF32,
    /// `DrumPunch`'s lookahead at the rate `activate` last got, plus
    /// Warmth's oversampler while Export renders, for `latency.get` (main
    /// thread).
    latency: LatencyCell,
    /// Export runs Warmth 2x oversampled (`clap.render`).
    render: RenderMode,
    loader: Arc<Loader>,
    /// Main thread only.
    kit: Mutex<Kit>,
    /// The host's `clap.note-name`, looked up once in `init`.
    note_names: NoteNameHost,
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let audio = AudioState::new(sample_rate);
    let shared = Shared {
        pads: (0..PAD_COUNT).map(|_| PadParams::new()).collect(),
        extra_pad_params: PadParams::new(),
        key_pads: std::array::from_fn(|key| {
            let pad = (0..PAD_COUNT).find(|&p| default_key(p) == Some(key as u8));
            AtomicU8::new(pad.map_or(NO_PAD, |p| p as u8))
        }),
        glue_amount: AtomicF32::new(0.0),
        warmth_amount: AtomicF32::new(0.0),
        transients_amount: AtomicF32::new(NEUTRAL_TRANSIENTS as f32),
        latency: LatencyCell::new(transient_core::DrumPunch::new(sample_rate).latency_samples()),
        render: RenderMode::default(),
        loader: Arc::default(),
        kit: Mutex::default(),
        note_names: NoteNameHost::new(0),
    };
    Instance::new(host, shared, audio)
}

impl Shared {
    /// The parameters pad `pad` plays with.
    fn params_of(&self, pad: usize) -> &PadParams {
        self.pads.get(pad).unwrap_or(&self.extra_pad_params)
    }

    /// The pad on MIDI key `key`, if any.
    fn pad_for_key(&self, key: u8) -> Option<u8> {
        let pad = self.key_pads.get(usize::from(key))?.load(Ordering::Relaxed);
        (pad != NO_PAD).then_some(pad)
    }
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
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

    fn names(id: u32) -> Option<(Cow<'static, str>, Cow<'static, str>)> {
        Some(match param_parts(id)? {
            (spec, None) => (spec.name.into(), spec.module.into()),
            (_, Some((pad, what))) => (
                format!("Pad {pad} {what}").into(),
                format!("Pad {pad}").into(),
            ),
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
            SLOT_PAN => pad.pan.set(v.clamp(-1.0, 1.0)),
            SLOT_TUNE_SEMITONES => pad
                .tune_semitones
                .set(v.clamp(TUNE_MIN_SEMITONES as f32, TUNE_MAX_SEMITONES as f32)),
            SLOT_CHOKE_GROUP => pad.choke_group.set(v),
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
        if id == GLUE_PARAM_ID || id == WARMTH_PARAM_ID || id == TRANSIENTS_PARAM_ID {
            return Some(format!("{value:.0}%"));
        }
        if id >= GLUE_PARAM_ID {
            return Some(Self::spec(id)?.text(value));
        }
        Some(match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => format!("{value:+.1} dB"),
            SLOT_PAN => format!("{value:+.2}"),
            SLOT_TUNE_SEMITONES => format!("{value:+.0} st"),
            SLOT_CHOKE_GROUP if value <= 0.0 => "None".to_string(),
            SLOT_CHOKE_GROUP => format!("Group {}", value.round() as i32),
            _ => return None,
        })
    }

    /// Sustain is shown as a percent of its `0..1` range and reads one back the same way; a
    /// Choke Group reads "None" or "Group N".
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let text = text.trim();
        if id < GLUE_PARAM_ID && id % SLOTS_PER_PAD == SLOT_CHOKE_GROUP {
            if text.eq_ignore_ascii_case("none") {
                return Some(0.0);
            }
            let words = text
                .split_once(' ')
                .filter(|(w, _)| w.eq_ignore_ascii_case("group"));
            return Self::spec(id)?.value_of(words.map_or(text, |(_, n)| n));
        }
        let value = Self::spec(id)?.value_of(text)?;
        Some(match envelope_param(id) {
            Some((_, ENV_SUSTAIN)) => value / 100.0,
            _ => value,
        })
    }
}

// The callbacks

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        // Returns at once: a load goes on, `process` takes its sounds when they are there.
        let latency = Plugin::audio_of(plugin).activate(shared, sample_rate.max(1.0) as f32);
        shared.latency.set(latency);
        kit::settle(plugin);
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let status = Plugin::audio_of(plugin).process(shared, &*process);
        if shared.loader.wake.load(Ordering::Acquire) {
            Plugin::request_callback(plugin);
        }
        status
    })
}

// clap.audio-ports: one stereo output, no input

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// clap.note-ports: one input port

impl PluginNotePorts for Shared {
    const INPUTS: &'static [NotePort] = &[NotePort::clap_and_midi(0, "Pads")];
    const OUTPUTS: &'static [NotePort] = &[];
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = Plugin::note_ports_ext();

// clap.note-name: every pad with a sound or a name of its own reports
// that name at its trigger key; an empty, unrenamed pad is left out.

unsafe extern "C" fn note_name_count(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || Plugin::shared_of(plugin).kit().named.len() as u32)
}

unsafe extern "C" fn note_name_get(
    plugin: *const ClapPlugin,
    index: u32,
    out: *mut ClapNoteName,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let kit = Plugin::shared_of(plugin).kit();
        let (Some((key, name)), Some(out)) = (kit.named.get(index as usize), out.as_mut()) else {
            return false;
        };
        write_c_string(&mut out.name, name);
        out.port = -1;
        out.key = i16::from(*key);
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
        Plugin::shared_of(plugin)
            .note_names
            .changed(Plugin::host_of(plugin))
    }
}

/// Looks up the host's `clap.note-name` once.
unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::shared_of(plugin)
            .note_names
            .init(Plugin::host_of(plugin));
        true
    })
}

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.latency: the Transients stage's lookahead plus Warmth's oversampler
// while Export renders, fixed for a rate and mode (set at activate)

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.render: Warmth 2x oversampled for Export

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_NOTE_NAME, ext(&NOTE_NAME_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_DRUMKIT, ext(&kit::DRUMKIT_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

/// Takes in a finished load and frees the engine `process` handed back.
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        kit::settle(plugin);
        let loader = &Plugin::shared_of(plugin).loader;
        if loader.wake.swap(false, Ordering::AcqRel) {
            loader.free();
        }
    })
}

/// Cancels the load and waits for its thread, so none outlives the plugin.
unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let loader = &Plugin::shared_of(plugin).loader;
        loader.cancel();
        loader.join();
    });
    Plugin::destroy(plugin);
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.drumkit";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Drum Kit",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A drum sampler of 128 pads in banks of 16, with Glue compression, a Transients control and Warmth saturation",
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
    description: c"The Drum Kit's pads with a step sequencer: one row of steps per pad",
    features: &[c"instrument", c"drum-machine"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: plugin_destroy,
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
