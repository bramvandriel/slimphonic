//! The bundled Triadic Synth, a CLAP instrument: three oscillators (Saw,
//! Sine, Pyramid, Block, Saw-Block, Noise, PolyBLEP/BLAMP band-limited; or
//! on Osc 1 and 2, one of seven chaos generators from `crates/chaos_osc`),
//! each with coarse/fine tune, pan and a Freedom control, Osc 3 with up to
//! 7 unison voices; a serial cross-mod chain (Osc 1 -> Osc 2 -> Osc 3,
//! FM/AM/RM); one 2-pole SVF
//! per voice (LP/HP/BP) with keytracking and a per-voice cutoff fade
//! in/out; one free-running LFO (vibrato, filter, tremolo); an AHDSR
//! with tension. Raw MIDI
//! pitch bend (±2 semitones) and mod wheel (CC 1, optionally scaling each
//! cross-mod Amount) arrive as `CLAP_EVENT_MIDI`. No `clap.state`: the
//! host saves the params. No native GUI; `ui/triadic_synth_ui.rs` draws
//! the panel.
//!
//! Voices: the Voices param (1..16) caps how many sound at once. A note
//! past the cap steals one: the quietest released voice, else the oldest
//! held one. The stolen voice fades out over `STEAL_FADE_SECS` in its own
//! slot while the new note starts on its frame in another (there are
//! twice as many slots as voices, so a fade always has room), so a steal
//! never clicks. Lowering Voices fades out the excess the same way. A
//! key struck again while its previous note is still held fades that
//! note out (one held voice per key: CLAP's note-off here is by key, so
//! two held voices on a key could only ever be released together); a
//! released note on that key rings on like any other release.
//! `clap.voice-info` reports Voices out of a capacity of 16 and tells the
//! host when it changes.
//!
//! Events land on their own frame: `process` renders up to each one.
//!
//! Waveforms run tamest first (`BASIC_WAVES`, then the chaos generators,
//! then Noise; Osc 3 the first five only). Chaos (Osc 1 and 2): one generator per voice and oscillator, stereo, its X on the
//! left and Y on the right, Pan as a balance (equal-power, as for a basic
//! waveform). Freedom: 0 tuned to the note, 1 free running. A chaos source
//! feeds cross-mod with its mid, (L + R)/2, and a stacked Osc 3 then reads
//! it as one signal for all its voices; FM into a chaos target (Osc 2)
//! bends its pitch, +/-2 octaves at full Amount; the bend is exponential,
//! so on average it is sharp (a sine at the note's pitch: +8 cents at
//! Amount 0.1, +33 at 0.2; `a_chaos_target_under_fm_follows_the_bent_
//! pitch`). Each generator is created
//! on the voice's first render after its note (or a waveform change),
//! starting from a seed-chosen point on its attractor that `activate`'s
//! `chaos_osc::prepare` stored (so every note starts differently, tuned
//! from its first cycle, for about 0.1 µs), seeded from its own generator
//! (`CHAOS_SEED`), so a render is deterministic and `reset` restores it. For the basic waveforms Freedom
//! is a skew (`chaos_osc::basic`); at 0 they are unskewed, bit for bit.
//! For Noise it is the spectral slope, 1/f^(2·Freedom) in power (white,
//! pink at 0.5, brown at 1, at one RMS; `chaos_osc::basic::NoiseSlope`),
//! one filter state per voice-oscillator; white at 0, bit for bit.
//!
//! Unison (Szabo, "How to Emulate the Super Saw", KTH 2010; Vital's
//! `synth_oscillator.cpp`): every voice of a stack starts at a random
//! phase on each note, so a stack neither starts as one loud in-phase saw
//! nor sweeps the same way on every note; the detune bunches toward the
//! centre (`dsp::unison_voice`); the detuned voices sit at +/- Width,
//! alternating sides, each side holding sharp and flat voices; 1/sqrt(n)
//! keeps the level steady, since random phases add in power. A modulated
//! stack carries its modulators along: unison voice k of the target is
//! modulated by its source(s) detuned by the same ratio, so each voice is
//! a detuned copy of the one-voice timbre, not a detuned carrier against
//! an undetuned modulator (which smears FM/AM into inharmonic beating).
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_triadic_synth.so triadic_synth.clap.tmp && mv triadic_synth.clap.tmp triadic_synth.clap
//!
//! Real-time safety: every parameter is an atomic, copied into the audio
//! state at the start of each block; `process` touches nothing else
//! shared and never allocates (`alloc_tests`).

mod dsp;

use chaos_osc::{AnyChaos, Calibrations, ChaosOsc, Kind};
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, host_extension, request_callback, returns_true, write_c_string, Instance,
    ParamSpec, PluginInfo, PluginParams,
};
use dsp::{pan_gains, pow2, CutoffFade, FadeSettings, NoiseSlope, NoiseState, Shape, Skew};
use envelope::{AdsrParams, Envelope, Stage};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use xorshift::XorShift64Star;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// The Voices param's maximum: what `clap.voice-info` calls the capacity.
const MAX_VOICES: usize = 16;
/// Voice slots: every voice that may sound plus room for as many fading
/// out after a steal, so a steal never has to wait for a slot.
const VOICE_SLOTS: usize = 2 * MAX_VOICES;
/// A stolen voice's fade-out: long enough not to click at any pitch, short
/// enough that the cap holds almost at once.
const STEAL_FADE_SECS: f64 = 0.003;
const NUM_OSC: usize = 3;
/// Oscillators that can play a chaos generator: Osc 1 and 2.
const NUM_CHAOS_OSC: usize = 2;
/// Matches Unison Voices' max, so no param value can index past it.
const MAX_UNISON: usize = 7;
/// The host's `effects::MAX_BLOCK_FRAMES`: the LFO buffer's size. Frames
/// past it (never requested) render with the LFO at 0.
const MAX_BLOCK_FRAMES: usize = 8192;
/// The MIDI default absent an RPN range message, which every keyboard
/// assumes.
const PITCH_BEND_RANGE_SEMITONES: f64 = 2.0;
/// Cycles of extra phase an FM Amount of 100 % adds: picked to span
/// barely-there to clangorous.
const FM_MOD_INDEX: f64 = 4.0;
/// -6 dB on the finished mix: several unison voices or oscillators at
/// once otherwise clip the master bus far too easily.
#[allow(clippy::excessive_precision)]
const OUTPUT_TRIM: f32 = 0.501_187_233_627_272_2; // 10^(-6/20)

/// The Waveform param, tamest sound first: the five basic waveforms in
/// this order on every oscillator, then on Osc 1 and 2 the chaos
/// generators (`chaos_osc::Kind::ALL`, measured tamest first) and Noise
/// last. Osc 3 (the unison oscillator) has the five only: unison on noise
/// is no use.
const BASIC_WAVES: [i32; 5] = [
    dsp::WAVE_SINE,
    dsp::WAVE_PYRAMID,
    dsp::WAVE_BLOCK,
    dsp::WAVE_SAW,
    dsp::WAVE_SAW_BLOCK,
];
const FIRST_CHAOS_WAVE: usize = BASIC_WAVES.len();
const NOISE_WAVE: usize = FIRST_CHAOS_WAVE + Kind::ALL.len();
/// The Waveform values of Sine and Saw, for the tests.
#[cfg(test)]
const SINE_WAVE: f64 = 0.0;
#[cfg(test)]
const SAW_WAVE: f64 = DEFAULT_WAVE;
/// The default, Saw: what a fresh instance always played.
const DEFAULT_WAVE: f64 = 3.0;
/// The one oscillator with unison (Osc 3); the others are single voices.
const UNISON_OSC: usize = 2;
/// A chaos generator leaves at about `chaos_osc::TARGET_RMS` per channel;
/// this lifts it to a full-scale sine's RMS, so it sounds as loud.
const CHAOS_GAIN: f64 = std::f64::consts::FRAC_1_SQRT_2 / chaos_osc::TARGET_RMS;
/// FM into a chaos target: octaves of pitch bend per cycle of the phase
/// offset a basic target would get (4 cycles at full Amount: +/-2 octaves).
const CHAOS_FM_OCTAVES_PER_CYCLE: f64 = 0.5;
/// The chaos generators' seed source, restored by `reset`.
const CHAOS_SEED: u64 = 0xC4A0_5EED_0000_0001;

/// What oscillator `o`'s Waveform `value` plays.
#[derive(Clone, Copy, Debug, PartialEq)]
enum OscWave {
    /// A `dsp` waveform id.
    Basic(i32),
    Chaos(Kind),
}

fn osc_waveform(o: usize, value: f64) -> OscWave {
    let v = value.round().max(0.0) as usize;
    if let Some(&w) = BASIC_WAVES.get(v) {
        return OscWave::Basic(w);
    }
    if o == UNISON_OSC {
        return OscWave::Basic(BASIC_WAVES[BASIC_WAVES.len() - 1]);
    }
    match Kind::ALL.get(v - FIRST_CHAOS_WAVE) {
        Some(&kind) => OscWave::Chaos(kind),
        None => OscWave::Basic(dsp::WAVE_NOISE),
    }
}

const MOD_FM: i32 = 1;
const MOD_AM: i32 = 2;
const MOD_RM: i32 = 3;

// Parameters. Ids are dense, in this order; a saved project stores them
// by id. Osc 1 and 2's unison params went in 2026-10 (pre-1.0: an older
// project's values from Osc 1 Unison Voices on land a few ids off).

const PARAM_OSC1_WAVE: usize = 0;
const PARAM_OSC1_LEVEL: usize = 1;
const PARAM_ATTACK: usize = 6;
const PARAM_ATTACK_TENSION: usize = 7;
const PARAM_HOLD: usize = 8;
const PARAM_DECAY: usize = 9;
const PARAM_DECAY_TENSION: usize = 10;
const PARAM_SUSTAIN: usize = 11;
const PARAM_RELEASE: usize = 12;
const PARAM_RELEASE_TENSION: usize = 13;
/// Coarse, Fine, Pan per oscillator.
const PARAM_OSC1_COARSE: usize = 14;
/// Osc 3's Unison Voices, Detune, Width.
const PARAM_UNISON_VOICES: usize = 23;
const PARAM_UNISON_DETUNE: usize = 24;
const PARAM_UNISON_WIDTH: usize = 25;
/// Type, Amount, Mod Wheel per slot (1 -> 2, then 2 -> 3).
const PARAM_MOD1_TYPE: usize = 26;
const PARAM_FILTER_TYPE: usize = 32;
const PARAM_FILTER_CUTOFF: usize = 33;
const PARAM_FILTER_RESONANCE: usize = 34;
const PARAM_FILTER_KEYTRACK: usize = 35;
const PARAM_FILTER_FADE_IN_TIME: usize = 36;
const PARAM_FILTER_FADE_IN_SEMITONES: usize = 37;
const PARAM_FILTER_FADE_OUT_TIME: usize = 38;
const PARAM_FILTER_FADE_OUT_SEMITONES: usize = 39;
const PARAM_LFO_RATE: usize = 40;
const PARAM_LFO_PITCH_DEPTH: usize = 41;
const PARAM_LFO_FILTER_DEPTH: usize = 42;
const PARAM_LFO_AMP_DEPTH: usize = 43;
/// Freedom per oscillator: the chaos generators' tuning, the basic five's
/// skew, Noise's spectral slope (white, pink at 0.5, brown at 1).
const PARAM_OSC1_FREEDOM: usize = 44;
/// How many voices may sound at once (see the top of this file).
const PARAM_VOICES: usize = 47;
const PARAM_COUNT: usize = 48;

const fn osc_wave(o: usize) -> usize {
    PARAM_OSC1_WAVE + 2 * o
}
const fn osc_level(o: usize) -> usize {
    PARAM_OSC1_LEVEL + 2 * o
}
const fn osc_coarse(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o
}
const fn osc_fine(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o + 1
}
const fn osc_pan(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o + 2
}
const fn osc_freedom(o: usize) -> usize {
    PARAM_OSC1_FREEDOM + o
}
const fn mod_type(slot: usize) -> usize {
    PARAM_MOD1_TYPE + 3 * slot
}
const fn mod_amount(slot: usize) -> usize {
    PARAM_MOD1_TYPE + 3 * slot + 1
}
const fn mod_wheel_enabled(slot: usize) -> usize {
    PARAM_MOD1_TYPE + 3 * slot + 2
}

/// Attack/Decay/Release (and the fades) top out at 32 s and Hold at 4 s:
/// the host's AHDSR knob drag curve is tuned against these maxima.
const MAX_STAGE_MS: f64 = 32_000.0;
/// Unison Detune is the outer voices' offset in cents. The default is
/// Vital's (2 semitones x 20 % = 40 cents), its Width (100) Vital's Stereo
/// Spread, so the two compare like for like at their defaults. A semitone
/// at most: the JP-8000 reaches about +/-190 cents at full Detune, but the
/// knob's useful range is well under 50.
const MAX_DETUNE_CENTS: f64 = 100.0;
const DEFAULT_DETUNE_CENTS: f64 = 40.0;
/// The unison start-phase generator's seed, restored by `reset`, so each
/// Play from Stop sounds the same.
const UNISON_PHASE_SEED: u64 = 0x7121_AD1C_5EED_0001;

/// One entry per parameter in id order, the single table every
/// `params_*` function and the initial values read.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT] = [
    ParamSpec::new("Osc 1 Waveform", 0.0, NOISE_WAVE as f64, DEFAULT_WAVE).stepped(),
    ParamSpec::new("Osc 1 Level", 0.0, 1.0, 1.0),
    ParamSpec::new("Osc 2 Waveform", 0.0, NOISE_WAVE as f64, DEFAULT_WAVE).stepped(),
    ParamSpec::new("Osc 2 Level", 0.0, 1.0, 0.0),
    ParamSpec::new(
        "Osc 3 Waveform",
        0.0,
        (BASIC_WAVES.len() - 1) as f64,
        DEFAULT_WAVE,
    )
    .stepped(),
    ParamSpec::new("Osc 3 Level", 0.0, 1.0, 0.0),
    ParamSpec::new("Attack", 0.0, MAX_STAGE_MS, 5.0),
    ParamSpec::new("Attack Tension", -1.0, 1.0, 0.0),
    ParamSpec::new("Hold", 0.0, 4000.0, 0.0),
    ParamSpec::new("Decay", 0.0, MAX_STAGE_MS, 150.0),
    ParamSpec::new("Decay Tension", -1.0, 1.0, 0.0),
    ParamSpec::new("Sustain", 0.0, 1.0, 0.7),
    ParamSpec::new("Release", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::new("Release Tension", -1.0, 1.0, 0.0),
    ParamSpec::new("Osc 1 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::new("Osc 1 Fine", -100.0, 100.0, 0.0),
    ParamSpec::new("Osc 1 Pan", -1.0, 1.0, 0.0),
    ParamSpec::new("Osc 2 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::new("Osc 2 Fine", -100.0, 100.0, 0.0),
    ParamSpec::new("Osc 2 Pan", -1.0, 1.0, 0.0),
    ParamSpec::new("Osc 3 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::new("Osc 3 Fine", -100.0, 100.0, 0.0),
    ParamSpec::new("Osc 3 Pan", -1.0, 1.0, 0.0),
    // Unison defaults to one voice (off), with a detune and width ready
    // so turning voices up sounds right at once.
    ParamSpec::new("Osc 3 Unison Voices", 1.0, MAX_UNISON as f64, 1.0).stepped(),
    ParamSpec::new(
        "Osc 3 Unison Detune",
        0.0,
        MAX_DETUNE_CENTS,
        DEFAULT_DETUNE_CENTS,
    ),
    ParamSpec::new("Osc 3 Unison Width", 0.0, 100.0, 100.0),
    ParamSpec::new("Mod Osc 1 -> Osc 2 Type", 0.0, 3.0, 0.0).stepped(),
    ParamSpec::new("Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0),
    ParamSpec::new("Mod Osc 1 -> Osc 2 Mod Wheel", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Mod Osc 2 -> Osc 3 Type", 0.0, 3.0, 0.0).stepped(),
    ParamSpec::new("Mod Osc 2 -> Osc 3 Amount", 0.0, 1.0, 0.0),
    ParamSpec::new("Mod Osc 2 -> Osc 3 Mod Wheel", 0.0, 1.0, 0.0).stepped(),
    // Off and fully open by default.
    ParamSpec::new("Filter Type", 0.0, 3.0, 0.0).stepped(),
    ParamSpec::new("Filter Cutoff", 20.0, 20_000.0, 20_000.0),
    ParamSpec::new("Filter Resonance", 0.0, 100.0, 0.0),
    ParamSpec::new("Filter Keytrack", 0.0, 100.0, 0.0),
    // Fade semitones of 0 are no sweep; the times are nonzero so turning a
    // distance is audible without also dialing a time.
    ParamSpec::new("Filter Fade In Time", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::new("Filter Fade In Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::new("Filter Fade Out Time", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::new("Filter Fade Out Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::new("LFO Rate", 0.05, 20.0, 2.0),
    ParamSpec::new("LFO Pitch Depth", 0.0, 100.0, 0.0),
    ParamSpec::new("LFO Filter Depth", 0.0, 100.0, 0.0),
    ParamSpec::new("LFO Amp Depth", 0.0, 100.0, 0.0),
    ParamSpec::new("Osc 1 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::new("Osc 2 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::new("Osc 3 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::new("Voices", 1.0, MAX_VOICES as f64, MAX_VOICES as f64).stepped(),
];

/// What every thread touches: each param's `f64` bits, and what
/// `clap.voice-info` needs to tell the host about a Voices change.
struct Shared {
    params: [AtomicU64; PARAM_COUNT],
    /// The host, for `request_callback` and its `clap.voice-info`.
    host: AtomicPtr<ClapHost>,
    /// The host's `clap.voice-info`, looked up in `init`; null if it has
    /// none.
    host_voice_info: AtomicPtr<ClapHostVoiceInfo>,
    /// The voice count the host last got, from `get` or `changed`.
    reported_voice_count: AtomicU32,
    /// A callback is requested to report a Voices change, so `process`
    /// doesn't ask again every block until it runs.
    voice_info_callback_pending: AtomicBool,
}

impl Shared {
    /// The Voices param as a voice count, 1..=16 (a NaN gives 1).
    fn voice_limit(&self) -> usize {
        voice_limit(f64::from_bits(
            self.params[PARAM_VOICES].load(Ordering::Relaxed),
        ))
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

    /// What `clap.voice-info.get` answers: Voices out of `MAX_VOICES`.
    /// Notes are matched by key, not note id, so no overlapping notes.
    fn voice_info(&self) -> ClapVoiceInfo {
        ClapVoiceInfo {
            voice_count: self.voice_limit() as u32,
            voice_capacity: MAX_VOICES as u32,
            flags: 0,
        }
    }

    /// Any thread: if Voices no longer matches what the host was told,
    /// asks for `on_main_thread` (once) to tell it. `changed` itself is
    /// `[main-thread]`.
    fn request_voice_info_report(&self) {
        let count = self.voice_limit() as u32;
        if count != self.reported_voice_count.load(Ordering::Relaxed)
            && !self
                .voice_info_callback_pending
                .swap(true, Ordering::AcqRel)
        {
            // SAFETY: the host outlives the plugin; `[thread-safe]`.
            unsafe { request_callback(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Main thread: calls the host's `changed` if Voices moved since the
    /// host last heard.
    fn report_voice_info(&self) {
        self.voice_info_callback_pending
            .store(false, Ordering::Release);
        let count = self.voice_limit() as u32;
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
}

/// The Voices param's value as a voice count, 1..=`MAX_VOICES`.
fn voice_limit(value: f64) -> usize {
    (value.round() as i64).clamp(1, MAX_VOICES as i64) as usize
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT as u32;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params
            .get(id as usize)
            .map(|p| f64::from_bits(p.load(Ordering::Relaxed)))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    /// `flush` may run on the audio thread, so a Voices change is reported
    /// from `on_main_thread`.
    fn after_flush_or_load(&self) {
        self.request_voice_info_report();
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    note: u8,
    velocity: f32,
    /// Its note-on's place in `AudioState::notes_started`: the lower, the
    /// older.
    age: u64,
    /// Frames of its steal fade-out left (`steal_frames` long); 0 while
    /// it isn't being stolen.
    steal_left: u32,
    /// Per oscillator, per unison voice, in cycles (not wrapped).
    phases: [[f64; MAX_UNISON]; NUM_OSC],
    /// Per target oscillator and unison voice, the phases of its own
    /// detuned copies of Osc 1 and Osc 2 (index 0, 1), for cross-mod into
    /// a stack (see the top of this file).
    mod_phases: [[[f64; 2]; MAX_UNISON]; NUM_OSC],
    /// Per oscillator playing a chaos waveform (Osc 1 and 2 only), its
    /// generator (see the top of this file).
    chaos: [Option<AnyChaos>; NUM_CHAOS_OSC],
    /// Per oscillator, Noise's slope-filter state.
    noise: [NoiseState; NUM_OSC],
    /// Per unison voice of the one oscillator that stacks (Osc 3), the
    /// slope states of its own copies of Osc 1 and Osc 2 (`mod_phases`).
    mod_noise: [[NoiseState; 2]; MAX_UNISON],
    env: Envelope,
    fade: CutoffFade,
    /// Left, right.
    filter: [dsp::Svf; 2],
}

impl Voice {
    /// Counts against the Voices cap: sounding and not being stolen.
    fn is_sounding(&self) -> bool {
        !self.env.is_idle() && self.steal_left == 0
    }

    /// How loud it is now, for picking the quietest released voice.
    fn loudness(&self) -> f32 {
        self.env.level() * self.velocity
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// This block's param values, copied from `Shared` at its start and
    /// updated by its own param events in order.
    p: [f64; PARAM_COUNT],
    /// The voice slots (see `VOICE_SLOTS`).
    voices: [Voice; VOICE_SLOTS],
    /// Note-ons so far, each voice's `age`; restarted by `reset`.
    notes_started: u64,
    /// The one LFO's phase (0..1): free-running, shared by every voice.
    lfo_phase: f64,
    /// The LFO's value per frame of the current block.
    lfo_buf: Box<[f64]>,
    /// Per frame of the current block, the pitch ratio of the LFO's
    /// vibrato and the pitch bend, and the LFO's cutoff ratio (filled only
    /// while a voice sounds, the second only with the filter on).
    vibrato_buf: Box<[f64]>,
    filter_lfo_buf: Box<[f64]>,
    /// -1..+1, from MIDI pitch bend; channel-wide, not a param.
    pitch_bend: f64,
    /// 0..1, from MIDI CC 1; channel-wide, not a param.
    mod_wheel: f64,
    /// Draws each note's unison start phases.
    rng: XorShift64Star,
    /// Seeds each chaos generator (its own, so the unison draws above stay
    /// as they were).
    chaos_rng: XorShift64Star,
    /// The chaos generators' calibrations, from `activate` (until then no
    /// chaos generator is made, so none ever calibrates on this thread).
    calibrations: Option<&'static Calibrations>,
    /// Per oscillator, Noise's slope for its Freedom, remade only when
    /// that (or the rate) changes, and only while the oscillator is Noise.
    noise_slope: [NoiseSlope; NUM_OSC],
}

impl AudioState {
    fn new() -> Self {
        Self {
            sample_rate: 0.0,
            p: std::array::from_fn(|i| PARAM_SPECS[i].default),
            voices: [Voice::default(); VOICE_SLOTS],
            notes_started: 0,
            lfo_phase: 0.0,
            lfo_buf: vec![0.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            vibrato_buf: vec![1.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            filter_lfo_buf: vec![1.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            pitch_bend: 0.0,
            mod_wheel: 0.0,
            rng: XorShift64Star::new(UNISON_PHASE_SEED),
            chaos_rng: XorShift64Star::new(CHAOS_SEED),
            calibrations: None,
            noise_slope: [NoiseSlope::new(0.0, 44_100.0); NUM_OSC],
        }
    }

    /// Each oscillator's pitch ratio from Coarse and Fine.
    fn osc_ratio(&self, o: usize) -> f64 {
        pow2((self.p[osc_coarse(o)] + self.p[osc_fine(o)] / 100.0) / 12.0)
    }

    fn unison_count(&self, o: usize) -> usize {
        if o == UNISON_OSC {
            (self.p[PARAM_UNISON_VOICES] as i32).clamp(1, MAX_UNISON as i32) as usize
        } else {
            1
        }
    }

    fn fade_settings(&self) -> FadeSettings {
        FadeSettings {
            cutoff: self.p[PARAM_FILTER_CUTOFF],
            fade_in_ms: self.p[PARAM_FILTER_FADE_IN_TIME],
            fade_out_ms: self.p[PARAM_FILTER_FADE_OUT_TIME],
            fade_out_semitones: self.p[PARAM_FILTER_FADE_OUT_SEMITONES],
        }
    }

    fn sample_rate_or_default(&self) -> f64 {
        if self.sample_rate > 0.0 {
            self.sample_rate
        } else {
            44_100.0
        }
    }

    /// A steal's fade-out in frames, at least one.
    fn steal_frames(&self) -> u32 {
        (STEAL_FADE_SECS * self.sample_rate_or_default())
            .round()
            .max(1.0) as u32
    }

    /// Voices that count against the Voices cap: sounding and not being
    /// stolen.
    fn sounding(&self) -> usize {
        self.voices.iter().filter(|v| v.is_sounding()).count()
    }

    /// Which sounding voice a steal takes: the quietest released one (the
    /// older on a tie), else the oldest held one.
    fn steal_candidate(&self) -> Option<usize> {
        let sounding = || {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.is_sounding())
        };
        let released = sounding()
            .filter(|(_, v)| v.env.stage() == Stage::Release)
            .min_by(|(_, a), (_, b)| {
                a.loudness()
                    .total_cmp(&b.loudness())
                    .then(a.age.cmp(&b.age))
            });
        released
            .or_else(|| sounding().min_by_key(|(_, v)| v.age))
            .map(|(i, _)| i)
    }

    /// Starts voice `idx`'s steal fade-out.
    fn steal(&mut self, idx: usize) {
        let frames = self.steal_frames();
        self.voices[idx].steal_left = frames;
    }

    /// Steals until at most `limit` voices sound.
    fn steal_down_to(&mut self, limit: usize) {
        let mut sounding = self.sounding();
        while sounding > limit {
            match self.steal_candidate() {
                Some(idx) => self.steal(idx),
                None => break,
            }
            sounding -= 1;
        }
    }

    /// Holds the Voices cap after it was lowered.
    fn enforce_voice_limit(&mut self) {
        self.steal_down_to(voice_limit(self.p[PARAM_VOICES]));
    }

    fn note_on(&mut self, key: i16, velocity: f64) {
        let fade_from = dsp::fade_target_hz(
            self.p[PARAM_FILTER_CUTOFF],
            self.p[PARAM_FILTER_FADE_IN_SEMITONES],
        );
        // One held voice per key (see the top of this file).
        for idx in 0..VOICE_SLOTS {
            let v = &self.voices[idx];
            if v.is_sounding() && v.note == key as u8 && v.env.stage() != Stage::Release {
                self.steal(idx);
            }
        }
        // Room for this note under the cap.
        self.steal_down_to(voice_limit(self.p[PARAM_VOICES]) - 1);
        // The first free slot; with every slot busy (more steals than the
        // spare slots within one fade), the fade nearest its end is cut.
        let idx = self
            .voices
            .iter()
            .position(|v| v.env.is_idle())
            .or_else(|| {
                (0..VOICE_SLOTS)
                    .filter(|&i| self.voices[i].steal_left > 0)
                    .min_by_key(|&i| self.voices[i].steal_left)
            })
            .unwrap_or(0);
        self.notes_started += 1;
        let age = self.notes_started;
        let ratio: [f64; NUM_OSC] = std::array::from_fn(|o| self.osc_ratio(o));
        let stacked: [bool; NUM_OSC] = std::array::from_fn(|o| self.unison_count(o) > 1);
        let voice = &mut self.voices[idx];
        voice.note = key as u8;
        voice.velocity = velocity as f32;
        voice.age = age;
        voice.steal_left = 0;
        // A lone voice starts at phase 0 (silent, click-free); every voice
        // of a stack starts at random. Voices past the count get a random
        // phase too, in case Voices is raised during the note.
        for o in 0..NUM_OSC {
            let stacked = stacked[o];
            for k in 0..MAX_UNISON {
                let random = self.rng.next_f32() as f64;
                let start = if stacked || k > 0 { random } else { 0.0 };
                voice.phases[o][k] = start;
                // The modulators start where the one-voice patch has them
                // at the moment this voice's carrier reaches `start`.
                voice.mod_phases[o][k] = [start * ratio[0] / ratio[o], start * ratio[1] / ratio[o]];
            }
        }
        voice.filter = Default::default();
        voice.noise = Default::default();
        voice.mod_noise = Default::default();
        // A fresh generator per note, made at the voice's next render.
        voice.chaos = [None; NUM_CHAOS_OSC];
        voice.env.trigger();
        voice.fade.start(fade_from);
    }

    fn note_off(&mut self, key: i16) {
        let fade = self.fade_settings();
        for voice in &mut self.voices {
            if voice.note == key as u8 && voice.is_sounding() {
                voice.env.release();
                // From wherever the cutoff is now, mid-fade-in or not.
                voice.fade.release(&fade);
            }
        }
    }

    fn midi(&mut self, data: [u8; 3]) {
        match data[0] & 0xF0 {
            // 14-bit pitch bend, LSB then MSB, centred at 8192.
            0xE0 => {
                let raw14 = ((data[2] as i32) << 7) | data[1] as i32;
                self.pitch_bend = (raw14 as f64 - 8192.0) / 8192.0;
            }
            // CC 1, the mod wheel; other CCs are ignored.
            0xB0 if data[1] == 1 => self.mod_wheel = data[2] as f64 / 127.0,
            _ => {}
        }
    }

    /// Back to the start-up state (StyleGuide section 11): the host resets
    /// on Stop, and the next Play must sound the same every time, with no
    /// leftover pitch bend, mod wheel or LFO position.
    fn reset(&mut self) {
        self.voices = [Voice::default(); VOICE_SLOTS];
        self.notes_started = 0;
        self.lfo_phase = 0.0;
        self.pitch_bend = 0.0;
        self.mod_wheel = 0.0;
        self.rng = XorShift64Star::new(UNISON_PHASE_SEED);
        self.chaos_rng = XorShift64Star::new(CHAOS_SEED);
    }

    /// Renders every sounding voice into `out_l`/`out_r` (overwritten).
    fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let frame_count = out_l.len().min(out_r.len());
        let (out_l, out_r) = (&mut out_l[..frame_count], &mut out_r[..frame_count]);
        out_l.fill(0.0);
        out_r.fill(0.0);
        let p = &self.p;

        // Read live every block, so a knob moved during a held note is
        // heard at once.
        let secs = |ms: f64| (ms / 1000.0) as f32;
        let adsr = AdsrParams {
            attack_secs: secs(p[PARAM_ATTACK]),
            attack_tension: p[PARAM_ATTACK_TENSION] as f32,
            hold_secs: secs(p[PARAM_HOLD]),
            decay_secs: secs(p[PARAM_DECAY]),
            decay_tension: p[PARAM_DECAY_TENSION] as f32,
            sustain_level: p[PARAM_SUSTAIN] as f32,
            release_secs: secs(p[PARAM_RELEASE]),
            release_tension: p[PARAM_RELEASE_TENSION] as f32,
        };
        let fade = self.fade_settings();
        let sr = self.sample_rate_or_default();
        let dt = 1.0f32 / sr as f32;
        let steal_frames = self.steal_frames() as f32;

        // Advanced once per output frame here, not per voice, or it would
        // run faster with every voice sounding.
        let lfo_frames = frame_count.min(MAX_BLOCK_FRAMES);
        let lfo_rate = p[PARAM_LFO_RATE];
        for value in &mut self.lfo_buf[..lfo_frames] {
            *value = (self.lfo_phase * 2.0 * std::f64::consts::PI).sin();
            self.lfo_phase += lfo_rate / sr;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase -= 1.0;
            }
        }
        let lfo_buf = &self.lfo_buf[..lfo_frames];

        let filter_type = p[PARAM_FILTER_TYPE] as i32;
        let filter_q = 0.5 + (p[PARAM_FILTER_RESONANCE] / 100.0) * (8.0 - 0.5);
        let filter_keytrack_amt = p[PARAM_FILTER_KEYTRACK] / 100.0;
        // 100 % is ±2 octaves of cutoff, ±50 cents of pitch.
        let lfo_filter_octaves_at_full = (p[PARAM_LFO_FILTER_DEPTH] / 100.0) * 2.0;
        let lfo_pitch_semitones_at_full = (p[PARAM_LFO_PITCH_DEPTH] / 100.0) * (50.0 / 100.0);
        let lfo_amp_depth_frac = p[PARAM_LFO_AMP_DEPTH] / 100.0;
        let bend_semitones = self.pitch_bend * PITCH_BEND_RANGE_SEMITONES;

        // The pitch ratio of vibrato and pitch bend (one for every
        // oscillator and unison voice, summed in semitones before one pow)
        // and the LFO's cutoff ratio, once per frame rather than per
        // voice-frame: they depend on the frame alone. Frames past the
        // LFO buffer take the LFO at 0 (`_rest`).
        let vibrato_at = |lfo_value: f64| {
            pow2((lfo_value * lfo_pitch_semitones_at_full + bend_semitones) / 12.0)
        };
        let filter_lfo_at = |lfo_value: f64| pow2(lfo_value * lfo_filter_octaves_at_full);
        let (vibrato_rest, filter_lfo_rest) = (vibrato_at(0.0), filter_lfo_at(0.0));
        if self.voices.iter().any(|v| !v.env.is_idle()) {
            fill_lfo_ratios(
                &mut self.vibrato_buf[..lfo_frames],
                lfo_buf,
                lfo_pitch_semitones_at_full,
                vibrato_at,
            );
            if filter_type != dsp::FILTER_OFF {
                fill_lfo_ratios(
                    &mut self.filter_lfo_buf[..lfo_frames],
                    lfo_buf,
                    lfo_filter_octaves_at_full,
                    filter_lfo_at,
                );
            }
        }
        let vibrato_buf = &self.vibrato_buf[..lfo_frames];
        let filter_lfo_buf = &self.filter_lfo_buf[..lfo_frames];

        // Everything that only a param changes, once per block. Unison
        // voice k of n takes its detune and side from `dsp::unison_voice`.
        // One voice is exactly the oscillator's own tune and pan, with no
        // loudness penalty.
        let mut waveform = [0i32; NUM_OSC];
        let freedom: [f64; NUM_OSC] = std::array::from_fn(|o| p[osc_freedom(o)]);
        let wave: [OscWave; NUM_OSC] = std::array::from_fn(|o| osc_waveform(o, p[osc_wave(o)]));
        for (o, slope) in self.noise_slope.iter_mut().enumerate() {
            if wave[o] == OscWave::Basic(dsp::WAVE_NOISE) {
                slope.update(freedom[o], sr);
            }
        }
        let shape: [Shape; NUM_OSC] = std::array::from_fn(|o| Shape {
            skew: Skew::new(freedom[o]),
            slope: self.noise_slope[o],
        });
        let chaos: [Option<Kind>; NUM_OSC] = std::array::from_fn(|o| match wave[o] {
            OscWave::Chaos(kind) => Some(kind),
            OscWave::Basic(_) => None,
        });
        let chaos_pan: [(f64, f64); NUM_OSC] = std::array::from_fn(|o| pan_gains(p[osc_pan(o)]));
        let mut osc_ratio = [0.0f64; NUM_OSC];
        let mut unison_n = [0usize; NUM_OSC];
        let mut unison_gain_scale = [0.0f64; NUM_OSC];
        let mut unison_ratio = [[0.0f64; MAX_UNISON]; NUM_OSC];
        let mut unison_gain_l = [[0.0f64; MAX_UNISON]; NUM_OSC];
        let mut unison_gain_r = [[0.0f64; MAX_UNISON]; NUM_OSC];
        for o in 0..NUM_OSC {
            // A chaos oscillator's entry is never read.
            waveform[o] = match wave[o] {
                OscWave::Basic(w) => w,
                OscWave::Chaos(_) => dsp::WAVE_SAW,
            };
            osc_ratio[o] = pow2((p[osc_coarse(o)] + p[osc_fine(o)] / 100.0) / 12.0);
            let n = if o == UNISON_OSC {
                (p[PARAM_UNISON_VOICES] as i32).clamp(1, MAX_UNISON as i32) as usize
            } else {
                1
            };
            unison_n[o] = n;
            unison_gain_scale[o] = 1.0 / (n as f64).sqrt();
            let detune = p[PARAM_UNISON_DETUNE];
            let width = p[PARAM_UNISON_WIDTH];
            for k in 0..n {
                let (position, side) = dsp::unison_voice(n, k);
                let voice_pan = if n > 1 {
                    width / 100.0 * side
                } else {
                    p[osc_pan(o)]
                };
                unison_ratio[o][k] = pow2(detune * position / 1200.0);
                (unison_gain_l[o][k], unison_gain_r[o][k]) = pan_gains(voice_pan);
            }
        }

        // Cross-mod into each oscillator: Osc 1 is never a target, Osc 3
        // never a source. With its Mod Wheel switch on, a slot's Amount is
        // scaled by the wheel (down mutes it).
        let mod_type_into = [0, p[mod_type(0)] as i32, p[mod_type(1)] as i32];
        let amount = |slot: usize| {
            if p[mod_wheel_enabled(slot)] >= 0.5 {
                p[mod_amount(slot)] * self.mod_wheel
            } else {
                p[mod_amount(slot)]
            }
        };
        let mod_amount_into = [0.0, amount(0), amount(1)];
        let osc_levels = [p[osc_level(0)], p[osc_level(1)], p[osc_level(2)]];
        // A target reads its source's one-voice signal (`osc_raw`) while it
        // and everything feeding it are single voices; once any of them is
        // a stack, each target voice gets its own detuned modulators.
        // A chaos generator has no detuned copies to hand a stack, so a
        // target fed by one (directly or through Osc 2) reads the
        // one-voice signal too.
        let mut single_chain = [false; NUM_OSC];
        let mut stacked_mod = [false; NUM_OSC];
        let mut chaos_in_chain = [false; NUM_OSC];
        for o in 0..NUM_OSC {
            let fed_by_single = o > 0 && single_chain[o - 1];
            let fed_by_chaos = o > 0 && mod_type_into[o] != 0 && chaos_in_chain[o - 1];
            chaos_in_chain[o] = chaos[o].is_some() || fed_by_chaos;
            single_chain[o] = unison_n[o] == 1 && (mod_type_into[o] == 0 || fed_by_single);
            stacked_mod[o] = mod_type_into[o] != 0
                && !(unison_n[o] == 1 && fed_by_single)
                && !fed_by_chaos
                && chaos[o].is_none();
        }
        // A chaos oscillator is only run while it is heard or modulates.
        let chaos_needed: [bool; NUM_OSC] = std::array::from_fn(|o| {
            chaos[o].is_some()
                && (osc_levels[o] > 0.0 || (o + 1 < NUM_OSC && mod_type_into[o + 1] != 0))
        });
        for voice in &mut self.voices {
            if voice.env.is_idle() {
                continue;
            }
            let freq = 440.0 * pow2((voice.note as i32 - 69) as f64 / 12.0);
            let osc_dt: [f64; NUM_OSC] = std::array::from_fn(|o| freq * osc_ratio[o] / sr);
            // A generator this note or a waveform change needs is made here,
            // seeded in voice order: a copy of a stored start (a tenth of a
            // microsecond), at its Freedom, which picks Duffing's start.
            for (o, slot) in voice.chaos.iter_mut().enumerate() {
                match chaos[o] {
                    Some(kind) if chaos_needed[o] => match slot {
                        Some(generator) if generator.kind() == kind => {
                            generator.set_freedom(freedom[o]);
                        }
                        slot => {
                            if let Some(calibrations) = self.calibrations {
                                let seed = self.chaos_rng.next_u64();
                                *slot =
                                    Some(AnyChaos::new(kind, sr, freedom[o], seed, calibrations));
                            }
                        }
                    },
                    Some(_) => {}
                    None => *slot = None,
                }
            }
            let chain = ModChain {
                waveform,
                shape,
                osc_dt,
                kind: mod_type_into,
                amount: mod_amount_into,
            };
            let keytrack_ratio = pow2((voice.note as f64 - 60.0) / 12.0 * filter_keytrack_amt);
            // A landed fade gives the same cutoff every frame of this block.
            let landed_hz = if filter_type != dsp::FILTER_OFF {
                voice.fade.landed_hz(&fade)
            } else {
                None
            };

            for f in 0..frame_count {
                if voice.env.is_idle() {
                    break;
                }
                let level = voice.env.advance(dt, &adsr);
                let lfo_value = lfo_buf.get(f).copied().unwrap_or(0.0);
                let vibrato_ratio = vibrato_buf.get(f).copied().unwrap_or(vibrato_rest);

                let mut sample_l = 0.0f32;
                let mut sample_r = 0.0f32;
                // Each oscillator's mono, pre-Level, pre-pan signal: what
                // the next oscillator's cross-mod reads while the chain is
                // all single voices (`stacked_mod` otherwise).
                let mut osc_raw = [0.0f32; NUM_OSC];
                for o in 0..NUM_OSC {
                    let lvl = osc_levels[o];
                    if chaos[o].is_some() {
                        let generator = match voice.chaos.get_mut(o).and_then(Option::as_mut) {
                            Some(g) if chaos_needed[o] => g,
                            _ => continue,
                        };
                        let (mut bend, mut am_rm_scale) = (0.0, 1.0);
                        if mod_type_into[o] != 0 {
                            (bend, am_rm_scale) = chain.terms(o, osc_raw[o - 1]);
                        }
                        let mut f0 = freq * osc_ratio[o] * vibrato_ratio;
                        if bend != 0.0 {
                            f0 *= (bend * CHAOS_FM_OCTAVES_PER_CYCLE).exp2();
                        }
                        generator.set_note(f0);
                        let (x, y) = generator.next();
                        let g = CHAOS_GAIN * am_rm_scale;
                        let (x, y) = (x as f64 * g, y as f64 * g);
                        osc_raw[o] = (0.5 * (x + y)) as f32;
                        if lvl > 0.0 {
                            sample_l += (x * lvl * chaos_pan[o].0) as f32;
                            sample_r += (y * lvl * chaos_pan[o].1) as f32;
                        }
                        continue;
                    }
                    let (mut phase_mod, mut am_rm_scale) = (0.0, 1.0);
                    if mod_type_into[o] != 0 && !stacked_mod[o] {
                        (phase_mod, am_rm_scale) = chain.terms(o, osc_raw[o - 1]);
                    }

                    let gain_scale = unison_gain_scale[o] as f32;
                    let mut mono_sum = 0.0f32;
                    for k in 0..unison_n[o] {
                        if stacked_mod[o] {
                            let rate = unison_ratio[o][k] * vibrato_ratio;
                            let m = chain.stacked(
                                o,
                                &mut voice.mod_phases[o][k],
                                &mut voice.mod_noise[k],
                                rate,
                            );
                            (phase_mod, am_rm_scale) = chain.terms(o, m);
                        }
                        let voice_dt = osc_dt[o] * unison_ratio[o][k] * vibrato_ratio;
                        // Noise is never stacked (Osc 3 has no Noise), so
                        // one slope state per oscillator serves.
                        let raw = shape[o].sample(
                            waveform[o],
                            voice.phases[o][k] + phase_mod,
                            voice_dt,
                            &mut voice.noise[o],
                        ) * am_rm_scale as f32;
                        mono_sum += raw * gain_scale;
                        if lvl > 0.0 {
                            let g = lvl as f32 * gain_scale;
                            sample_l += raw * g * unison_gain_l[o][k] as f32;
                            sample_r += raw * g * unison_gain_r[o][k] as f32;
                        }
                        voice.phases[o][k] += voice_dt;
                    }
                    osc_raw[o] = mono_sum;
                }

                if filter_type != dsp::FILTER_OFF {
                    let fade_hz = match landed_hz {
                        Some(hz) => {
                            voice.fade.advance(dt);
                            hz
                        }
                        None => voice.fade.next_hz(&fade, dt),
                    };
                    let filter_lfo = filter_lfo_buf.get(f).copied().unwrap_or(filter_lfo_rest);
                    let mut cutoff_hz = fade_hz * keytrack_ratio * filter_lfo;
                    if cutoff_hz < 20.0 {
                        cutoff_hz = 20.0;
                    }
                    if cutoff_hz > sr * 0.49 {
                        cutoff_hz = sr * 0.49;
                    }
                    let coefs = dsp::SvfCoefs::new(cutoff_hz, filter_q, sr);
                    let [filter_l, filter_r] = &mut voice.filter;
                    sample_l = filter_l.process(filter_type, sample_l, &coefs);
                    sample_r = filter_r.process(filter_type, sample_r, &coefs);
                }

                // Tremolo: 1 at the LFO's peak, 1 - depth at its trough.
                let lfo_unipolar = lfo_value * 0.5 + 0.5;
                let amp_mod = (1.0 - lfo_amp_depth_frac * (1.0 - lfo_unipolar)) as f32;

                let mut voice_l = sample_l * level * voice.velocity * amp_mod;
                let mut voice_r = sample_r * level * voice.velocity * amp_mod;
                if voice.steal_left > 0 {
                    // Linear to silence; the last frame is 1/n, then idle.
                    let fade = (voice.steal_left as f32 / steal_frames).min(1.0);
                    voice_l *= fade;
                    voice_r *= fade;
                    voice.steal_left -= 1;
                    if voice.steal_left == 0 {
                        voice.env = Envelope::default();
                    }
                }
                out_l[f] += voice_l;
                out_r[f] += voice_r;
            }
            if voice.env.is_idle() {
                voice.steal_left = 0;
            }
        }

        for s in out_l.iter_mut().chain(out_r.iter_mut()) {
            *s *= OUTPUT_TRIM;
        }
    }
}

/// `at(lfo_value)` for every frame's LFO value into `ratios`. At `depth`
/// 0 the LFO term is ±0 whatever the LFO does, so every frame gets
/// `at(0.0)`'s bits and one call does.
fn fill_lfo_ratios(ratios: &mut [f64], lfo: &[f64], depth: f64, at: impl Fn(f64) -> f64) {
    if depth == 0.0 {
        ratios.fill(at(0.0));
    } else {
        for (ratio, &lfo_value) in ratios.iter_mut().zip(lfo) {
            *ratio = at(lfo_value);
        }
    }
}

/// One voice's cross-mod settings for a block, for `render`.
struct ModChain {
    waveform: [i32; NUM_OSC],
    shape: [Shape; NUM_OSC],
    osc_dt: [f64; NUM_OSC],
    /// Per target oscillator (Osc 1's is always 0).
    kind: [i32; NUM_OSC],
    amount: [f64; NUM_OSC],
}

impl ModChain {
    /// What modulator value `m` does to target `o`: (phase offset in
    /// cycles, amplitude scale).
    fn terms(&self, o: usize, m: f32) -> (f64, f64) {
        match self.kind[o] {
            MOD_FM => (FM_MOD_INDEX * self.amount[o] * m as f64, 1.0),
            MOD_AM => (0.0, 1.0 + m as f64 * self.amount[o]),
            MOD_RM => (0.0, m as f64 * self.amount[o]),
            _ => (0.0, 1.0),
        }
    }

    /// Target `o`'s modulator for one of its unison voices: its source
    /// oscillator, itself modulated by Osc 1 when Osc 2 is the source,
    /// both at the voice's `rate` (detune times vibrato), from that
    /// voice's own `phases` (Osc 1, Osc 2), which it advances, and Noise
    /// slope states.
    fn stacked(
        &self,
        o: usize,
        phases: &mut [f64; 2],
        noise: &mut [NoiseState; 2],
        rate: f64,
    ) -> f32 {
        let src = o - 1;
        let (phase_mod, am_rm_scale) = if src > 0 && self.kind[src] != 0 {
            let dt = self.osc_dt[0] * rate;
            let m = self.shape[0].sample(self.waveform[0], phases[0], dt, &mut noise[0]);
            phases[0] += dt;
            self.terms(src, m)
        } else {
            (0.0, 1.0)
        };
        let dt = self.osc_dt[src] * rate;
        let m = self.shape[src].sample(
            self.waveform[src],
            phases[src] + phase_mod,
            dt,
            &mut noise[src],
        );
        phases[src] += dt;
        m * am_rm_scale as f32
    }
}

/// The instance behind `plugin_data`. The main-thread callbacks that may
/// run alongside `process` (`params.*`) touch only `Shared`.
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let params = std::array::from_fn(|i| AtomicU64::new(PARAM_SPECS[i].default.to_bits()));
    let shared = Shared {
        params,
        host: AtomicPtr::new(host as *mut ClapHost),
        host_voice_info: AtomicPtr::new(std::ptr::null_mut()),
        reported_voice_count: AtomicU32::new(voice_limit(PARAM_SPECS[PARAM_VOICES].default) as u32),
        voice_info_callback_pending: AtomicBool::new(false),
    };
    Instance::new(host, shared, AudioState::new())
}

// clap_plugin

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

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::shared_of(plugin).query_host_voice_info();
        true
    })
}

/// Reports a Voices change (see `Shared::request_voice_info_report`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::shared_of(plugin).report_voice_info())
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        // The chaos generators' one-time calibration, here rather than on
        // the audio thread at the first chaos note.
        let calibrations = chaos_osc::prepare();
        let audio = Plugin::audio_of(plugin);
        audio.calibrations = Some(calibrations);
        audio.sample_rate = sample_rate;
        // Generators run at the rate they were made at: remake them.
        for voice in &mut audio.voices {
            voice.chaos = [None; NUM_CHAOS_OSC];
        }
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        #[cfg(test)]
        if panic_tests::PANIC_IN_PROCESS.with(|p| p.get()) {
            panic!("test-triggered panic in process");
        }
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;

        for (value, param) in inst.p.iter_mut().zip(&shared.params) {
            *value = f64::from_bits(param.load(Ordering::Relaxed));
        }
        // Voices may have been lowered between blocks (a flush, the GUI).
        inst.enforce_voice_limit();
        let mut output = if proc.audio_outputs_count == 0 || proc.audio_outputs.is_null() {
            None
        } else {
            let output = &*proc.audio_outputs;
            (output.channel_count >= 2 && !output.data32.is_null()).then(|| {
                let frames = proc.frames_count as usize;
                (
                    std::slice::from_raw_parts_mut(*output.data32, frames),
                    std::slice::from_raw_parts_mut(*output.data32.add(1), frames),
                )
            })
        };
        // Events land on their own frame: the block is rendered up to each
        // one's `time` before it applies (CLAP delivers them time-ordered).
        let mut rendered = 0usize;
        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            for i in 0..(events.size)(proc.in_events) {
                let header = (events.get)(proc.in_events, i);
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                if let Some((out_l, out_r)) = output.as_mut() {
                    let at = ((*header).time as usize).clamp(rendered, out_l.len());
                    if at > rendered {
                        inst.render(&mut out_l[rendered..at], &mut out_r[rendered..at]);
                        rendered = at;
                    }
                }
                match (*header).event_type {
                    CLAP_EVENT_PARAM_VALUE => {
                        let ev = &*(header as *const ClapEventParamValue);
                        // A non-finite value (only host arithmetic can
                        // make one) is dropped, as `flush` drops it.
                        let value = inst.p.get_mut(ev.param_id as usize);
                        if let Some(value) = value.filter(|_| ev.value.is_finite()) {
                            *value = ev.value;
                            shared.set_value(ev.param_id, ev.value);
                            if ev.param_id as usize == PARAM_VOICES {
                                inst.enforce_voice_limit();
                            }
                        }
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        inst.note_on(ev.key, ev.velocity);
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        inst.note_off(ev.key);
                    }
                    CLAP_EVENT_MIDI => {
                        let ev = &*(header as *const ClapEventMidi);
                        inst.midi(ev.data);
                    }
                    _ => {}
                }
            }
        }

        if let Some((out_l, out_r)) = output {
            let end = out_l.len();
            if end > rendered {
                inst.render(&mut out_l[rendered..end], &mut out_r[rendered..end]);
            }
        }
        shared.request_voice_info_report();
        CLAP_PROCESS_CONTINUE
    })
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_NOTE_PORTS {
            &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_VOICE_INFO {
            &VOICE_INFO_EXT as *const ClapPluginVoiceInfo as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

// clap.audio-ports: one stereo output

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
        write_c_string(&mut info.name, "Stereo Out");
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX; // CLAP_INVALID_ID: no in-place pair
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
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Notes In");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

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

// Descriptor, factory, entry point

/// Still the old "TriWave" id: a saved project finds its instrument by
/// this id, so a rename must never change it.
const PLUGIN_ID: &CStr = c"com.slimphonic.triwave_synth";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Triadic Synth",
    vendor: c"Slimphonic",
    version: c"1.0.0",
    description: c"Slimphonic's built-in 3-oscillator synth: subtractive, FM/AM/RM and chaos",
    features: &[c"instrument"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod plugin_tests;

#[cfg(test)]
mod voice_tests;

#[cfg(test)]
mod unison_diag;

/// A panic inside `process` is contained by `clap_abi::guarded_process`
/// instead of aborting the host.
#[cfg(test)]
mod panic_tests {
    use std::cell::Cell;

    thread_local! {
        /// Makes `process` panic, on this thread only.
        pub(super) static PANIC_IN_PROCESS: Cell<bool> = const { Cell::new(false) };
    }
}
