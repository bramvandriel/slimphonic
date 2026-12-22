//! The Sampler's parameters: ids, the one `PARAM_SPECS` table, the atomics (`Params`), the
//! value-to-enum conversions and the text a host shows. Owns nothing about playback; the
//! voices, loop and derive modules read a `Params` and decide for themselves.

use crate::derive::EditToggles;
use clap_abi::{AtomicF32, CLAP_PARAM_IS_STEPPED};
use clap_plugin_support::ParamSpec;
use resampling::{AdsrParams, InterpolationQuality};
use sample_asset::{LoopMode, NormalizeMode};

// Parameter identity: a flat list.

pub(crate) const PARAM_ROOT_KEY: u32 = 0;
pub(crate) const PARAM_KEYBOARD_TRACKING: u32 = 1;
pub(crate) const PARAM_COARSE_TUNE: u32 = 2;
pub(crate) const PARAM_FINE_TUNE: u32 = 3;
pub(crate) const PARAM_INTERP_QUALITY: u32 = 4;
pub(crate) const PARAM_POLYPHONY: u32 = 5;
// Names match `ADSR_PARAM_NAMES` in `src/ui/widgets.rs` exactly, so the
// generic instrument editor shows the ADSR knob cluster.
pub(crate) const PARAM_ATTACK: u32 = 6;
pub(crate) const PARAM_ATTACK_TENSION: u32 = 7;
pub(crate) const PARAM_HOLD: u32 = 8;
pub(crate) const PARAM_DECAY: u32 = 9;
pub(crate) const PARAM_DECAY_TENSION: u32 = 10;
pub(crate) const PARAM_SUSTAIN: u32 = 11;
pub(crate) const PARAM_RELEASE: u32 = 12;
pub(crate) const PARAM_RELEASE_TENSION: u32 = 13;
pub(crate) const PARAM_LOOP_MODE: u32 = 14;
pub(crate) const PARAM_LOOP_START: u32 = 15;
pub(crate) const PARAM_LOOP_END: u32 = 16;
pub(crate) const PARAM_LOOP_CROSSFADE: u32 = 17;
pub(crate) const PARAM_REVERSE: u32 = 18;
pub(crate) const PARAM_SWAP_STEREO: u32 = 19;
pub(crate) const PARAM_REMOVE_DC: u32 = 20;
pub(crate) const PARAM_NORMALIZE_MODE: u32 = 21;
pub(crate) const PARAM_OUTPUT_GAIN: u32 = 22;
/// Fraction (0..1) of the edit-applied sample a note starts from. Read once
/// at note-on into that voice's playhead.
pub(crate) const PARAM_PLAY_START: u32 = 23;
/// Shows/hides the AHDSR cluster and actually enables envelope shaping;
/// off gives every voice a fixed minimal-click gate envelope. See
/// `Params::envelope_params`.
pub(crate) const PARAM_ENVELOPE_ACTIVE: u32 = 24;
/// Fraction (0..1) of the edit-applied sample where a note stops sounding.
pub(crate) const PARAM_PLAY_END: u32 = 25;
pub(crate) const PARAM_STRETCH: u32 = 26;
pub(crate) const PARAM_SAMPLE_TEMPO: u32 = 27;
pub(crate) const PARAM_KEEP_ONSETS: u32 = 28;
pub(crate) const PARAM_KEYS_KEEP_TEMPO: u32 = 29;
/// How the envelope's Decay and Release fall: 0 linear, 1 exponential
/// (`resampling::Fall`).
pub(crate) const PARAM_ENVELOPE_CURVE: u32 = 30;
/// Milliseconds a note waits before it starts at all, sample and envelope
/// together (SFZ's `delay`, `VoicePool::delay_newest`).
pub(crate) const PARAM_START_DELAY: u32 = 31;
/// How a slice answers its key's note-off: 0 One-shot (plays on), 1 Gate (releases).
pub(crate) const PARAM_SLICE_TRIGGER: u32 = 32;
/// 0 Poly (slices overlap), 1 Mono (a new slice cuts the sounding ones).
pub(crate) const PARAM_SLICE_VOICES: u32 = 33;
/// A slice runs on to Play End instead of stopping at the next slice.
pub(crate) const PARAM_PLAY_THROUGH: u32 = 34;
/// 0 Playback (the whole sample on every key), 1 Slicer (a slice per key). Not automatable:
/// a change rebuilds the sample.
pub(crate) const PARAM_MODE: u32 = 35;
pub(crate) const PARAM_COUNT: u32 = 36;

/// A hard ceiling against runaway CPU from pathological input, not a
/// default anyone reaches; not exposed in the Sampler's panel.
pub(crate) const MAX_POLYPHONY: f64 = 128.0;
/// High enough that ordinary playing never notices, well below
/// `MAX_POLYPHONY`.
pub(crate) const DEFAULT_POLYPHONY: f64 = 64.0;

pub(crate) fn interp_quality_from_param(v: f32) -> InterpolationQuality {
    match v.round() as i64 {
        0 => InterpolationQuality::None,
        2 => InterpolationQuality::Sinc,
        _ => InterpolationQuality::Cubic,
    }
}

pub(crate) fn loop_mode_from_param(v: f32) -> LoopMode {
    match v.round() as i64 {
        1 => LoopMode::Forward,
        2 => LoopMode::PingPong,
        3 => LoopMode::UntilRelease,
        _ => LoopMode::Off,
    }
}

pub(crate) fn normalize_mode_from_param(v: f32) -> Option<NormalizeMode> {
    match v.round() as i64 {
        1 => Some(NormalizeMode::Peak { target_dbfs: -0.1 }),
        2 => Some(NormalizeMode::Rms { target_dbfs: -18.0 }),
        _ => None,
    }
}

/// Every parameter as an atomic: written by param events and
/// `params_flush` (either thread) and by `state_load` (main thread), read
/// fresh each block by `process` and by the main-thread getters.
pub(crate) struct Params {
    pub(crate) root_key: AtomicF32,
    pub(crate) keyboard_tracking: AtomicF32,
    pub(crate) coarse_tune: AtomicF32,
    pub(crate) fine_tune: AtomicF32,
    pub(crate) interp_quality: AtomicF32,
    pub(crate) polyphony: AtomicF32,
    pub(crate) attack: AtomicF32,
    pub(crate) attack_tension: AtomicF32,
    pub(crate) hold: AtomicF32,
    pub(crate) decay: AtomicF32,
    pub(crate) decay_tension: AtomicF32,
    pub(crate) sustain: AtomicF32,
    pub(crate) release: AtomicF32,
    pub(crate) release_tension: AtomicF32,
    pub(crate) loop_mode: AtomicF32,
    pub(crate) loop_start: AtomicF32,
    pub(crate) loop_end: AtomicF32,
    pub(crate) loop_crossfade: AtomicF32,
    pub(crate) reverse: AtomicF32,
    pub(crate) swap_stereo: AtomicF32,
    pub(crate) remove_dc: AtomicF32,
    pub(crate) normalize_mode: AtomicF32,
    pub(crate) output_gain_db: AtomicF32,
    pub(crate) play_start: AtomicF32,
    pub(crate) play_end: AtomicF32,
    pub(crate) envelope_active: AtomicF32,
    pub(crate) stretch: AtomicF32,
    pub(crate) sample_tempo: AtomicF32,
    pub(crate) keep_onsets: AtomicF32,
    pub(crate) keys_keep_tempo: AtomicF32,
    pub(crate) envelope_curve: AtomicF32,
    pub(crate) start_delay: AtomicF32,
    pub(crate) slice_trigger: AtomicF32,
    pub(crate) slice_voices: AtomicF32,
    pub(crate) play_through: AtomicF32,
    pub(crate) mode: AtomicF32,
}

/// C4 (MIDI 60), matching `TEST_NOTE` on the host side.
pub(crate) const DEFAULT_ROOT_KEY: f32 = 60.0;

/// Every parameter in id order: name, range, flags and default, the one
/// table `clap.params` and `Params::new` read.
pub(crate) static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Root Key", 0.0, 127.0, DEFAULT_ROOT_KEY as f64).stepped(),
    ParamSpec::switch("Keyboard Tracking", true),
    ParamSpec::new("Coarse Tune", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::new("Fine Tune", -100.0, 100.0, 0.0),
    // None is nearest-neighbor.
    ParamSpec::choice("Interpolation", &["None", "Cubic", "Sinc"], 2),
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
    ParamSpec::choice(
        "Loop Mode",
        &["Off", "Forward", "Ping-Pong", "Until Release"],
        0,
    ),
    // A normalized fraction of the loaded sample's length, since a fixed
    // CLAP range can't depend on which sample is loaded.
    ParamSpec::new("Loop Start", 0.0, 1.0, 0.0),
    ParamSpec::new("Loop End", 0.0, 1.0, 1.0),
    ParamSpec::new("Loop Crossfade", 0.0, 1.0, 0.0),
    ParamSpec::switch("Reverse", false),
    ParamSpec::switch("Swap Stereo", false),
    ParamSpec::switch("Remove DC Offset", false),
    // Peak is -0.1 dBFS, RMS -18 dBFS: fixed targets.
    ParamSpec::choice("Normalize", &["Off", "Peak", "RMS"], 0),
    ParamSpec::new("Output Gain", -12.0, 6.0, 0.0),
    ParamSpec::new("Play Start", 0.0, 1.0, 0.0),
    ParamSpec::switch("Envelope", true),
    ParamSpec::new("Play End", 0.0, 1.0, 1.0),
    // Play the sample at the song's tempo, given the tempo it was made at.
    ParamSpec::switch("Stretch", false),
    ParamSpec::new("Sample Tempo", 40.0, 300.0, 120.0),
    ParamSpec::switch("Keep Onsets", true),
    // Every key plays as long as the (stretched) sample at its own pitch (adds latency).
    ParamSpec::switch("Keys Keep Tempo", false),
    // How Decay and Release fall; Lin by default, set on the Generic tab.
    ParamSpec::choice("Envelope Curve", &["Lin", "Exp"], 0),
    // Hold's knob curve over a 1 s ceiling.
    ParamSpec::new("Start Delay", 0.0, 1_000.0, 0.0),
    ParamSpec::choice("Slice Trigger", &["One-shot", "Gate"], 0),
    ParamSpec::choice("Slice Voices", &["Poly", "Mono"], 0),
    ParamSpec::switch("Play Through", false),
    ParamSpec::choice("Mode", &["Playback", "Slicer"], 0).with_flags(CLAP_PARAM_IS_STEPPED),
];

impl Params {
    pub(crate) fn new() -> Self {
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
            slice_trigger: default(PARAM_SLICE_TRIGGER),
            slice_voices: default(PARAM_SLICE_VOICES),
            play_through: default(PARAM_PLAY_THROUGH),
            mode: default(PARAM_MODE),
        }
    }

    /// The frames a note waits before it starts, at `sample_rate`.
    pub(crate) fn start_delay_frames(&self, sample_rate: f64) -> usize {
        (self.start_delay.get().max(0.0) as f64 / 1000.0 * sample_rate).round() as usize
    }

    /// Whether a note-off enters the envelope's Release: with the Envelope on, or with it off
    /// on a Forward or Ping-Pong loop, which would otherwise never end. Off with Loop Off it
    /// is a one-shot, and Until Release ends at Play End after the release instead.
    pub(crate) fn note_off_releases(&self) -> bool {
        self.envelope_active.get() >= 0.5
            || matches!(
                loop_mode_from_param(self.loop_mode.get()),
                LoopMode::Forward | LoopMode::PingPong
            )
    }

    /// Step and Fine in whole cents: what a stretching derive bakes in.
    pub(crate) fn tune_cents(&self) -> i32 {
        self.coarse_tune.get().round() as i32 * 100 + self.fine_tune.get().round() as i32
    }

    /// Slicer mode: a slice per key.
    pub(crate) fn slicer_mode(&self) -> bool {
        self.mode.get() >= 0.5
    }

    /// Keys keep tempo holds every key at the stretched length (the sample's own without
    /// Stretch), and never in Slicer mode: a slice voice starts through the pool's own
    /// playhead, so the latency is 0 there. A Mode change moves the latency without a gate
    /// (C9): `sync_latency` publishes it and the host restarts in its per-frame pass, so the
    /// 5 ms Mode fade has normally finished by then.
    pub(crate) fn keep_tempo_active(&self) -> bool {
        self.keys_keep_tempo.get() >= 0.5 && !self.slicer_mode()
    }

    /// How many voices may sound at once, from `PARAM_POLYPHONY`.
    pub(crate) fn polyphony_limit(&self) -> usize {
        self.polyphony
            .get()
            .round()
            .clamp(1.0, MAX_POLYPHONY as f32) as usize
    }

    /// How long a One-shot slice fades out at its own end: the envelope's Release while the
    /// Envelope switch is on, else the fixed slice fade.
    pub(crate) fn slice_end_fade_secs(&self) -> f32 {
        if self.envelope_active.get() >= 0.5 {
            self.release.get().max(0.0) / 1000.0
        } else {
            sample_asset::SLICE_FADE_OUT_SECS
        }
    }

    /// `AdsrParams` is in seconds; the params are stored in milliseconds
    /// (what the shared knob cluster assumes), converted here.
    pub(crate) fn envelope_params(&self) -> AdsrParams {
        if self.envelope_active.get() < 0.5 {
            // Envelope off: near-instant attack, full sustain. A note-off enters the
            // 5 ms Release only on a Forward or Ping-Pong loop (`note_off_releases`); a
            // one-shot plays to its end.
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

    /// The edit toggles as the params currently set them. The whole-sample Reverse belongs to
    /// Playback mode (B4): every reader (the load, the build, what is installed) follows this.
    pub(crate) fn edit_toggles(&self) -> EditToggles {
        EditToggles {
            reverse: self.reverse.get() >= 0.5 && !self.slicer_mode(),
            swap_stereo: self.swap_stereo.get() >= 0.5,
            remove_dc_offset: self.remove_dc.get() >= 0.5,
            normalize: normalize_mode_from_param(self.normalize_mode.get()),
        }
    }

    /// The current value of param `id`.
    pub(crate) fn value(&self, id: u32) -> Option<f64> {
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
            PARAM_SLICE_TRIGGER => self.slice_trigger.get() as f64,
            PARAM_SLICE_VOICES => self.slice_voices.get() as f64,
            PARAM_PLAY_THROUGH => self.play_through.get() as f64,
            PARAM_MODE => self.mode.get() as f64,
            _ => return None,
        })
    }

    pub(crate) fn set_value(&self, id: u32, value: f64) {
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
            PARAM_ENVELOPE_CURVE => self.envelope_curve.set(v),
            PARAM_START_DELAY => self.start_delay.set(v.max(0.0)),
            PARAM_SLICE_TRIGGER => self.slice_trigger.set(v),
            PARAM_SLICE_VOICES => self.slice_voices.set(v),
            PARAM_PLAY_THROUGH => self.play_through.set(v),
            PARAM_MODE => self.mode.set(v),
            _ => {}
        }
    }
}

/// The fractions the host shows as percents (value times 100), so a typed percent is scaled back.
pub(crate) fn is_shown_as_percent(id: u32) -> bool {
    matches!(
        id,
        PARAM_SUSTAIN
            | PARAM_LOOP_START
            | PARAM_LOOP_END
            | PARAM_LOOP_CROSSFADE
            | PARAM_PLAY_START
            | PARAM_PLAY_END
    )
}

/// The text a host shows for the numeric param `id` at `value`; a choice shows its label
/// (`ParamSpec::text`).
pub(crate) fn value_to_text(id: u32, value: f64) -> Option<String> {
    Some(match id {
        PARAM_COARSE_TUNE => format!("{:+} st", value.round() as i32),
        PARAM_FINE_TUNE => format!("{value:+.0} ct"),
        PARAM_ATTACK | PARAM_HOLD | PARAM_DECAY | PARAM_RELEASE | PARAM_START_DELAY => {
            format!("{value:.1} ms")
        }
        PARAM_ATTACK_TENSION | PARAM_DECAY_TENSION | PARAM_RELEASE_TENSION => {
            format!("{value:+.2}")
        }
        PARAM_SUSTAIN => format!("{:.0}%", value * 100.0),
        PARAM_LOOP_START | PARAM_LOOP_END | PARAM_LOOP_CROSSFADE | PARAM_PLAY_START
        | PARAM_PLAY_END => {
            format!("{:.1}%", value * 100.0)
        }
        PARAM_OUTPUT_GAIN => format!("{value:+.1} dB"),
        PARAM_SAMPLE_TEMPO => format!("{value:.1} BPM"),
        _ => PARAM_SPECS.get(id as usize)?.text(value),
    })
}
