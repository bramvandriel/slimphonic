//! The playable instrument (plan 14, phase 1): voices on the waveguide
//! engine plucked by the physical plectrum (the spike's engine C pluck),
//! all on the Rounded template's two-way main node, a fixed one-way
//! modal body driven by the node's force, the pick's Mechanics layer and
//! one fixed close mic. What a plugin needs: `activate`, timed note and
//! parameter events, block `process` into two channels.
//!
//! Real-time rules: `activate` allocates everything; nothing after it
//! does (test 13). Deterministic from `activate` (test 8): voice RNGs are
//! seeded from (voice slot, note counter), and the counter restarts on
//! `activate`.
//!
//! Parameters are targets; physical values follow them per 32-sample
//! sub-block (plan 3), and the scheme coefficients are recomputed from
//! those, never interpolated. What a held note takes live: Damping and
//! Brightness (a loss-filter redesign, retuned so the pitch stays), the
//! Release damper and Output. Tuning, Stiffness, the pick knobs and
//! Dynamics apply from the next note: a waveguide's loop length and
//! dispersion chain are fixed per note.

use crate::bridge::Template;
use crate::cost;
use crate::defaults;
use crate::engine::{
    Engine, EngineConfig, EngineStats, ExciterSpec, NoteError, NoteSpec, StringModel, MAX_STRINGS,
    MAX_VOICES,
};
use crate::exciters::plectrum::PlectrumParams;
use crate::fdtd_string::StringParams;
use crate::mechanics::{self, Scrape};
use crate::mics::{self, CloseMic};
use crate::modal_bank::{self, ModalBank};
use crate::params::{self, ParamValues};
use crate::units;

/// Most notes sounding at once (plan 4.1); the engine's other slots hold
/// stolen voices while they fade.
pub const POLYPHONY: usize = 16;
/// Parameter smoothing grain (plan 3).
pub const SUB_BLOCK: usize = 32;
/// Timed events one `process` call can hold; more are dropped (counted).
pub const EVENT_CAPACITY: usize = 1024;
/// Physical parameters follow a knob over about this long.
const SMOOTHING_S: f64 = 0.02;
/// The pick's stroke into the second polarisation (plan 19.16: Rest).
const PICK_SHARE: f64 = 0.2;
/// Init pick position, pinned absolute (plan 18: 6 cm from the bridge).
const PICK_POSITION_M: f64 = 0.06;
/// "Unit excitation": MIDI velocity 100 (plan 4.2).
const REFERENCE_VELOCITY: f64 = 100.0 / 127.0;
/// Scrape sends (plan 4.5: mostly to the mic, a little into the body).
const SCRAPE_TO_MIC: f64 = 2.0;
const SCRAPE_TO_BODY: f64 = 0.25;
/// Scrape peak at Mechanics 1, relative to the pick's release force.
const SCRAPE_FORCE_RATIO: f64 = 0.5;
/// Body output per unit of the body bank's velocity sum; with it the
/// body reads at unit level. Calibrated on the Init patch at A3, v100
/// (tests/instrument.rs, `init_patch_sits_at_minus_12_dbfs`).
const BODY_TO_OUTPUT: f64 = 150.0;
/// Bridge force (N) to the same unit level as the body, before the mic's
/// -12 dB direct gain; calibrated the same way.
const FORCE_TO_OUTPUT: f64 = 1.75;
/// Overall gain that puts the Init patch's A3 at v100 at -12 dBFS peak.
const OUTPUT_CALIBRATION: f64 = 0.0400;

/// Which sounding notes a note-off or choke addresses (CLAP's rule: each
/// `None` is a wildcard, `-1` on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoteMatch {
    pub key: Option<u8>,
    pub channel: Option<i16>,
    pub note_id: Option<i32>,
}

impl NoteMatch {
    /// Every note on `key`, whatever its channel and id.
    pub fn key(key: u8) -> Self {
        Self {
            key: Some(key),
            ..Self::default()
        }
    }

    /// Every note.
    pub fn all() -> Self {
        Self::default()
    }

    fn matches(&self, v: &Voice) -> bool {
        v.key.is_some()
            && self.key.is_none_or(|k| v.key == Some(k))
            && self.channel.is_none_or(|c| v.channel == c)
            && self.note_id.is_none_or(|id| v.note_id == Some(id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    NoteOn {
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
    },
    NoteOff(NoteMatch),
    Choke(NoteMatch),
    Param {
        id: u32,
        value: f64,
    },
    Reseed,
}

#[derive(Clone, Copy, Debug)]
struct Timed {
    frame: u32,
    seq: u32,
    event: Event,
}

/// What the plugin shows (plan 12's readouts).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readouts {
    pub voices: usize,
    /// How many voices of the current patch fit the budget at this host
    /// rate (1..=POLYPHONY): what "n of" means in the panel.
    pub voice_cap: usize,
    pub budget_used_ns: f64,
    pub budget_ns: f64,
    pub engine: EngineStats,
    pub events_dropped: u32,
    /// Stolen voices cut short because every spare slot was still fading
    /// (a pile-up of more than POLYPHONY note-ons within 5 ms).
    pub hard_cuts: u32,
}

/// Per-voice state the instrument keeps beside the engine's.
#[derive(Clone, Copy, Debug)]
struct Voice {
    key: Option<u8>,
    channel: i16,
    note_id: Option<i32>,
    cost_ns: f64,
    string: StringParams,
    /// Brightness offset this note's velocity added.
    brightness_offset: f64,
    damper: f64,
    /// Force at which this note's pick slips off (N), for its scrape.
    release_force: f64,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            key: None,
            channel: 0,
            note_id: None,
            cost_ns: 0.0,
            string: defaults::init_string(220.0),
            brightness_offset: 0.0,
            damper: 1.0,
            release_force: 0.0,
        }
    }
}

pub struct Instrument {
    sample_rate: f64,
    engine: Engine,
    body: ModalBank,
    mic: CloseMic,
    scrapes: [Scrape; MAX_VOICES],
    voices: [Voice; MAX_VOICES],
    params: ParamValues,
    /// Smoothed physical values: log T60, Brightness, Release, output
    /// gain (linear).
    log_t60: f64,
    brightness: f64,
    release: f64,
    gain: f64,
    /// Output's linear gain, set once per sub-block; `gain` ramps to it.
    gain_target: f64,
    events: Vec<Timed>,
    seq: u32,
    scrape_counter: u64,
    sub_phase: usize,
    readouts: Readouts,
}

impl Instrument {
    /// An instrument at 48 kHz with the Init patch; call `activate` for
    /// the host's rate.
    pub fn new() -> Self {
        let mut inst = Self::build(48_000.0, ParamValues::default());
        inst.snap_smoothing();
        inst
    }

    fn build(sample_rate: f64, params: ParamValues) -> Self {
        Self {
            sample_rate,
            engine: Engine::new(Self::engine_config(sample_rate)),
            body: ModalBank::new(&modal_bank::rounded_body(), sample_rate),
            mic: CloseMic::new(sample_rate),
            scrapes: [Scrape::new(sample_rate); MAX_VOICES],
            voices: [Voice::default(); MAX_VOICES],
            params,
            log_t60: 0.0,
            brightness: 0.0,
            release: 0.0,
            gain: 0.0,
            gain_target: 0.0,
            events: Vec::with_capacity(EVENT_CAPACITY),
            seq: 0,
            scrape_counter: 0,
            sub_phase: 0,
            readouts: Readouts {
                budget_ns: cost::budget_ns(params.get(params::BUDGET), sample_rate),
                ..Readouts::default()
            },
        }
    }

    /// The network the instrument plays on (phase 1: the Rounded node).
    pub fn engine_config(sample_rate: f64) -> EngineConfig {
        EngineConfig::new(sample_rate, Template::Rounded)
    }

    /// (Re)builds everything for `sample_rate`: the only call that
    /// allocates. Parameters are kept; sound and the note counter restart
    /// (so a render from here is reproducible, test 8). `_max_block` is
    /// accepted for the plugin API: nothing here is sized by it.
    pub fn activate(&mut self, sample_rate: f64, _max_block: usize) {
        *self = Self::build(sample_rate.max(8_000.0), self.params);
        self.snap_smoothing();
        self.readouts.voice_cap = self.voice_cap();
    }

    /// Sets the CPU budget (the *Budget* parameter, clamped to its range)
    /// in ns per host sample at 48 kHz, scaled to the host rate. New notes
    /// steal the oldest voices to stay inside it; one voice always plays.
    pub fn set_budget_ns_at_48k(&mut self, ns: f64) {
        self.params.set(params::BUDGET, ns);
    }

    fn budget_ns(&self) -> f64 {
        cost::budget_ns(self.params.get(params::BUDGET), self.sample_rate)
    }

    /// What one note of the current patch costs (ns per host sample).
    fn patch_price(&self) -> f64 {
        cost::voice_ns(1, 0, false)
    }

    /// How many voices of the current patch the budget holds at this rate
    /// (at least the one that always plays, at most POLYPHONY).
    fn voice_cap(&self) -> usize {
        let room = (self.budget_ns() - cost::NETWORK_NS) / self.patch_price();
        (room.floor().max(1.0) as usize).min(POLYPHONY)
    }

    /// Silences everything and restarts the note counter (a host's
    /// `reset`, a transport start), keeping parameters. Never allocates.
    pub fn reset(&mut self) {
        self.engine.reset();
        self.body.reset();
        self.mic.reset();
        self.scrapes = [Scrape::new(self.sample_rate); MAX_VOICES];
        self.voices = [Voice::default(); MAX_VOICES];
        self.events.clear();
        self.scrape_counter = 0;
        self.sub_phase = 0;
        self.snap_smoothing();
    }

    fn snap_smoothing(&mut self) {
        self.log_t60 = self.params.get(params::DAMPING).ln();
        self.brightness = self.params.get(params::BRIGHTNESS);
        self.release = self.params.get(params::RELEASE);
        self.gain = db_to_gain(self.params.get(params::OUTPUT));
        self.gain_target = self.gain;
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn param(&self, id: u32) -> f64 {
        self.params.get(id)
    }

    pub fn params(&self) -> &ParamValues {
        &self.params
    }

    pub fn readouts(&self) -> Readouts {
        self.readouts
    }

    fn push(&mut self, frame: u32, event: Event) {
        if self.events.len() >= EVENT_CAPACITY {
            self.readouts.events_dropped += 1;
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.events.push(Timed {
            frame,
            seq: self.seq,
            event,
        });
    }

    /// Queues a note-on for the next `process`, `frame_offset` samples in.
    /// `velocity` is 0..1 (CLAP's scale); 0 is a note-off.
    pub fn note_on(&mut self, key: u8, velocity: f64, frame_offset: u32) {
        self.note_on_with(key, 0, None, velocity, frame_offset);
    }

    /// A note-on carrying CLAP's channel and note id, so a later note-off
    /// or choke can address this note alone (`note_id` `None` = the host
    /// gave none).
    pub fn note_on_with(
        &mut self,
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
        frame_offset: u32,
    ) {
        let velocity = if velocity.is_finite() { velocity } else { 0.0 };
        let key = key.min(127);
        if velocity <= 0.0 {
            let m = NoteMatch {
                key: Some(key),
                channel: Some(channel),
                note_id,
            };
            self.note_off_matching(m, frame_offset);
        } else {
            let event = Event::NoteOn {
                key,
                channel,
                note_id,
                velocity: velocity.min(1.0),
            };
            self.push(frame_offset, event);
        }
    }

    /// Releases every note on `key`.
    pub fn note_off(&mut self, key: u8, frame_offset: u32) {
        self.note_off_matching(NoteMatch::key(key.min(127)), frame_offset);
    }

    /// Releases the notes `m` addresses.
    pub fn note_off_matching(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::NoteOff(m));
    }

    /// Stops the notes `m` addresses at once (CLAP's note-choke): they
    /// fade out over the steal fade instead of ringing on.
    pub fn choke(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::Choke(m));
    }

    /// Releases every note (MIDI all-notes-off).
    pub fn all_notes_off(&mut self, frame_offset: u32) {
        self.note_off_matching(NoteMatch::all(), frame_offset);
    }

    /// The host's transport started: the note seeds restart, so a bounce
    /// from the same position renders the same noise twice (plan 3, test
    /// 8). Sounding notes are left alone.
    pub fn transport_started(&mut self, frame_offset: u32) {
        self.push(frame_offset, Event::Reseed);
    }

    /// Sets a parameter from the start of the next `process`.
    pub fn set_param(&mut self, id: u32, value: f64) {
        self.set_param_at(id, value, 0);
    }

    /// Sets a parameter `frame_offset` samples into the next `process`.
    pub fn set_param_at(&mut self, id: u32, value: f64, frame_offset: u32) {
        self.push(frame_offset, Event::Param { id, value });
    }

    /// Sets a parameter now, outside `process` (state load, tests).
    pub fn set_param_now(&mut self, id: u32, value: f64) {
        self.params.set(id, value);
    }

    /// What one key at one velocity plays with the current knobs (also
    /// the voicing test's probe).
    pub fn note_spec(&self, key: u8, velocity: f64) -> (NoteSpec, f64) {
        let p = &self.params;
        let f0 = units::midi_to_hz(key as f64 + p.get(params::TUNING)).max(units::MIN_F0_HZ);
        let dynamics = p.get(params::DYNAMICS);
        let strength = velocity.clamp(0.0, 1.0);
        let lean = strength - REFERENCE_VELOCITY;
        let brightness_offset = 0.15 * dynamics * lean;
        let string = StringParams {
            f0,
            tension: defaults::TENSION_N,
            length_a4: defaults::LENGTH_A4_M,
            stiffness: units::stiffness_at(
                f0,
                params::stiffness_from_knob(p.get(params::STIFFNESS)),
                defaults::STIFFNESS_SLOPE,
            ),
            t60: p.get(params::DAMPING),
            brightness: (p.get(params::BRIGHTNESS) + brightness_offset).clamp(0.0, 1.0),
            bend_range: defaults::BEND_RANGE_ST,
        };
        // Voicing law (plan 4.2) times Dynamics: how deep the pick digs
        // follows velocity over +-(dynamics x 20) dB around v100.
        let depth = 10f64.powf(dynamics * lean);
        let pick = PlectrumParams {
            protrusion: p.get(params::PROTRUSION)
                * 1e-3
                * (440.0 / f0).powf(defaults::PROTRUSION_SLOPE)
                * depth,
            stiffness: p.get(params::PICK_STIFFNESS),
            hand_velocity: 0.1 * 10f64.powf(strength),
        };
        let position = (PICK_POSITION_M / string.length()).clamp(0.02, 0.5);
        let spec = NoteSpec {
            model: StringModel::Waveguide,
            string,
            strings: 1,
            detune_cents: [0.0; MAX_STRINGS],
            strength: [1.0; MAX_STRINGS],
            exciter: ExciterSpec::Plectrum(pick),
            position,
            secondary_share: PICK_SHARE,
        };
        (spec, brightness_offset)
    }

    fn live_voices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_VOICES).filter(|&v| self.engine.voice_active(v) && !self.engine.voice_fading(v))
    }

    /// The oldest sounding voice, released ones first (plan 4.1).
    fn steal_candidate(&self) -> Option<usize> {
        self.live_voices()
            .min_by_key(|&v| (!self.engine.voice_released(v), self.engine.voice_age(v)))
    }

    fn budget_used(&self) -> f64 {
        cost::NETWORK_NS
            + self
                .live_voices()
                .map(|v| self.voices[v].cost_ns)
                .sum::<f64>()
    }

    fn start_note(&mut self, key: u8, channel: i16, note_id: Option<i32>, velocity: f64) {
        // One string per key: re-plucking a sounding key stops it first.
        for v in 0..MAX_VOICES {
            if self.voices[v].key == Some(key) && self.engine.voice_active(v) {
                self.engine.fade_voice(v);
            }
        }
        let (spec, brightness_offset) = self.note_spec(key, velocity);
        let price = cost::voice_ns(spec.strings, 0, false);
        let budget = self.budget_ns();
        while self.live_voices().count() >= POLYPHONY
            || (self.live_voices().count() > 0 && self.budget_used() + price > budget)
        {
            match self.steal_candidate() {
                Some(v) => self.engine.fade_voice(v),
                None => break,
            }
        }
        let voice = match self.engine.note_on(&spec) {
            Ok(v) => v,
            Err(NoteError::NoFreeVoice) => {
                // Every spare slot is still fading: cut the oldest short.
                let oldest = (0..MAX_VOICES)
                    .filter(|&v| self.engine.voice_fading(v))
                    .min_by_key(|&v| self.engine.voice_age(v));
                let Some(oldest) = oldest else { return };
                self.engine.kill_voice(oldest);
                self.readouts.hard_cuts += 1;
                match self.engine.note_on(&spec) {
                    Ok(v) => v,
                    Err(_) => return,
                }
            }
            Err(NoteError::Invalid) => return,
        };
        let release_force = match spec.exciter {
            ExciterSpec::Plectrum(p) => p.release_force(),
            _ => 0.0,
        };
        self.voices[voice] = Voice {
            key: Some(key),
            channel,
            note_id,
            cost_ns: price,
            string: spec.string,
            brightness_offset,
            damper: 1.0,
            release_force,
        };
    }

    fn release(&mut self, m: NoteMatch) {
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v])
                && self.engine.voice_active(v)
                && !self.engine.voice_released(v)
            {
                self.engine.note_off(v);
            }
        }
    }

    fn choke_voices(&mut self, m: NoteMatch) {
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v]) && self.engine.voice_active(v) {
                self.engine.fade_voice(v);
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::NoteOn {
                key,
                channel,
                note_id,
                velocity,
            } => self.start_note(key, channel, note_id, velocity),
            Event::NoteOff(m) => self.release(m),
            Event::Choke(m) => self.choke_voices(m),
            Event::Param { id, value } => self.params.set(id, value),
            Event::Reseed => {
                self.engine.reseed();
                self.scrape_counter = 0;
            }
        }
    }

    /// Moves the physical values one sub-block toward their knobs and
    /// pushes the changes into the held voices.
    fn sub_block(&mut self) {
        let step = (SUB_BLOCK as f64 / (SMOOTHING_S * self.sample_rate)).min(1.0);
        let follow = |current: &mut f64, target: f64| {
            let before = *current;
            *current += (target - *current) * step;
            if (*current - target).abs() < 1e-9 {
                *current = target;
            }
            *current != before
        };
        let loss_moved = follow(&mut self.log_t60, self.params.get(params::DAMPING).ln())
            | follow(&mut self.brightness, self.params.get(params::BRIGHTNESS));
        follow(&mut self.release, self.params.get(params::RELEASE));
        self.gain_target = db_to_gain(self.params.get(params::OUTPUT));
        let t60 = self.log_t60.exp();
        // Gated damper: -60 dB in 3 s (soft) .. 30 ms (hard).
        let damper_t60 = 3.0 * 10f64.powf(-2.0 * self.release);
        let damper = 1e-3f64.powf(1.0 / (damper_t60 * self.sample_rate));
        for v in 0..MAX_VOICES {
            if !self.engine.voice_active(v) || self.engine.voice_fading(v) {
                continue;
            }
            if loss_moved {
                let voice = &self.voices[v];
                let p = StringParams {
                    t60,
                    brightness: (self.brightness + voice.brightness_offset).clamp(0.0, 1.0),
                    ..voice.string
                };
                self.engine.set_voice_string(v, &p);
            }
            if self.engine.voice_released(v) && self.voices[v].damper != damper {
                self.voices[v].damper = damper;
                self.engine.set_voice_damper(v, damper);
            }
        }
    }

    /// Renders `min(out_l.len(), out_r.len())` samples of every event
    /// queued since the last call, in frame order. The mic is mono;
    /// both channels get it.
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len().min(out_r.len());
        // Unstable sort never allocates; seq makes the order total.
        self.events.sort_unstable_by_key(|e| (e.frame, e.seq));
        let mut next = 0;
        for i in 0..len {
            while next < self.events.len() && self.events[next].frame as usize <= i {
                self.apply(self.events[next].event);
                next += 1;
            }
            if self.sub_phase == 0 {
                self.sub_block();
            }
            self.sub_phase = (self.sub_phase + 1) % SUB_BLOCK;
            let y = self.tick();
            out_l[i] = y as f32;
            out_r[i] = y as f32;
        }
        // Events past the block's end (a host bug) land at its end.
        while next < self.events.len() {
            self.apply(self.events[next].event);
            next += 1;
        }
        self.events.clear();
        self.engine.end_block();
        self.body.flush_denormals();
        self.readouts.voices = self.live_voices().count();
        self.readouts.voice_cap = self.voice_cap();
        self.readouts.budget_used_ns = self.budget_used();
        self.readouts.budget_ns = self.budget_ns();
        self.readouts.engine = self.engine.stats();
    }

    fn tick(&mut self) -> f64 {
        let step = self.engine.step();
        let onsets = self.engine.onsets();
        if onsets != 0 {
            self.trigger_scrapes(onsets);
        }
        let mut scrape = 0.0;
        for s in self.scrapes.iter_mut().filter(|s| s.is_active()) {
            scrape += s.tick();
        }
        let body = BODY_TO_OUTPUT * self.body.tick(step.force + SCRAPE_TO_BODY * scrape);
        let direct = db_to_gain(mics::DIRECT_GAIN_DB)
            * FORCE_TO_OUTPUT
            * (step.force + SCRAPE_TO_MIC * scrape);
        // Output follows its knob per sample (a gain, not a coefficient),
        // toward the target the sub-block set.
        self.gain += (self.gain_target - self.gain) / (SMOOTHING_S * self.sample_rate);
        OUTPUT_CALIBRATION * self.gain * self.mic.tick(body, direct)
    }

    fn trigger_scrapes(&mut self, onsets: u32) {
        let amount = self.params.get(params::MECHANICS);
        if amount <= 0.0 {
            return;
        }
        let length = mechanics::scrape_length(self.params.get(params::PICK_STIFFNESS));
        for v in 0..MAX_VOICES {
            if onsets & (1 << v) == 0 {
                continue;
            }
            let release_force = self.voices[v].release_force;
            self.scrape_counter += 1;
            let seed = (v as u64) << 40 | self.scrape_counter;
            self.scrapes[v].trigger(amount * SCRAPE_FORCE_RATIO * release_force, length, seed);
        }
    }

    /// Test hook: a finite, unaccounted force on a sounding voice (trips
    /// its energy guard).
    #[doc(hidden)]
    pub fn kick_a_voice(&mut self, force: f64) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.kick_voice(v, force);
        }
    }

    /// Test hook: poisons a sounding voice with a NaN (exercises the
    /// guards through the instrument path).
    #[doc(hidden)]
    pub fn corrupt_a_voice(&mut self) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.corrupt_voice(v);
        }
    }
}

impl Default for Instrument {
    fn default() -> Self {
        Self::new()
    }
}

pub fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}
