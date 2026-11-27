//! The audio half: the engine, and `process`'s walk over a block's events.
//!
//! Events reach the engine on their own frame: they are collected, put in frame order (a host
//! may interleave them) and the block is rendered up to each one before it applies, so a block
//! renders as the same block cut at its events (`mid_block_events_match_a_block_split_at_
//! their_frames`). The engine takes every event at frame 0 of the render that follows it.
//!
//! What a parameter does to the engine, and whether it needs a glide:
//! - Tone, Dynamics and Mechanics only shape notes and noises that start afterwards: applied at
//!   once, nothing sounding can step.
//! - Width glides inside the engine (`Engine::set_width`).
//! - Resonance scales the bank's feed, which sounds on: a 20 ms one-pole glide here, stepped on
//!   a grid of absolute frames so a block cut anywhere takes the same steps.
//! - Level is the plugin's own output gain: a 10 ms one-pole glide per sample.
//! - Polyphony is the engine's size, fixed when it is built at `activate`: a change asks the
//!   host for a restart (`Shared::check_polyphony`).
//! - Tune (cents) shapes notes that start afterwards and retunes the resonance bank at once
//!   (`Engine::set_tune_cents`): a sounding note keeps its pitch.
//! - Pedal only decides how CC64 reads.
//! - Sound picks the set that new notes start on. The grand, the upright and the electric piano
//!   each have an engine, all alive from `activate` (about 100 KB of voices each at Polyphony
//!   64, built off the audio thread), so notes already sounding finish on their own set and a
//!   switch cuts nothing. Every other setting, the pedals and the note-offs go to all; only a
//!   note-on picks one. An idle engine renders silence (it must, to keep its clock and its
//!   pedal lane in step) and its output is summed in.
//! - Tremolo, Chorus, Drive and Tremolo rate shape the electric engine's output chain (the
//!   grand has none: the engine ignores them). The chain smooths them itself.

use crate::loader::Sets;
use crate::params::*;
use crate::Shared;
use clap_abi::{ClapProcess, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET};
use clap_plugin_support::{
    note_events, param_values, NoteEvent, PluginParams, SleepGap, PARAM_EVENT_CAPACITY,
};
use decibel::db_to_gain_f64;
use piano_core::{Caps, Engine, SoundSet};
use std::sync::Arc;

/// Note and controller events a block can carry past its parameter events; the rest are dropped,
/// never a reallocation on the audio thread.
const NOTE_EVENT_CAPACITY: usize = 1024;
/// Frames between the glides' steps.
const GRID: u64 = 64;
const LEVEL_GLIDE_SECS: f64 = 0.010;
const RESONANCE_GLIDE_SECS: f64 = 0.020;
/// A release velocity of 0 is "not sensed", which the engine plays as 64: what a note-off
/// without one (and a choke) sends.
pub(crate) const RELEASE_VELOCITY_NOT_SENSED: f64 = 0.0;

const CC_SUSTAIN: u8 = 64;
const CC_SOSTENUTO: u8 = 66;
const CC_SOFT: u8 = 67;

#[derive(Clone, Copy)]
enum Event {
    Param(u32, f64),
    Note(NoteEvent),
}

/// CLAP's velocity (0..1) as the engine's (MIDI scale 1..=127): 1.0 is 127, any note-on at least 1;
/// a release velocity too (below 1 the engine would take it for "not sensed").
pub(crate) fn engine_velocity(clap_velocity: f64) -> f64 {
    (clap_velocity * 127.0).clamp(1.0, 127.0)
}

/// `value` held inside param `id`'s range (a non-finite one is its default).
fn sanitized(id: usize, value: f64) -> f64 {
    let spec = &PARAM_SPECS[id];
    if value.is_finite() {
        // The engine reads this copy, so it is rounded the way `set_value` stores it.
        let value = if spec.is_stepped() {
            value.round()
        } else {
            value
        };
        value.clamp(spec.min, spec.max)
    } else {
        spec.default
    }
}

/// A stable sort by frame that allocates nothing (`sort_by_key` does, past 20 events).
fn sort_by_frame(events: &mut [(u32, Event)]) {
    if events.is_sorted_by_key(|e| e.0) {
        return;
    }
    for i in 1..events.len() {
        let mut j = i;
        while j > 0 && events[j - 1].0 > events[j].0 {
            events.swap(j - 1, j);
            j -= 1;
        }
    }
}

pub(crate) struct AudioState {
    /// One engine per sound, in the order of `SOUND_NAMES`; `None`: that set was not found,
    /// notes sent to it play silence.
    engines: [Option<Engine>; SOUND_COUNT],
    /// The sound new notes start on (an index into `engines`, `sound_of` of the parameter).
    sound: usize,
    /// Per key, the sound its latest note-on started on: a key's expressions belong to that
    /// note, which lives in one engine (a note of another sound may still ring on the key).
    key_sound: [u8; 128],
    /// A later engine's block, summed into the first's (a piece is at most `GRID` frames).
    scratch: [[f32; GRID as usize]; 2],
    /// The sets `init` loaded, kept until `destroy` so they are freed on the main thread; the
    /// engines are built from them in `activate`.
    sets: [Option<Arc<SoundSet>>; SOUND_COUNT],
    /// Frames the host let the plugin sleep, for the electric chain's LFOs.
    sleep_gap: SleepGap,
    /// This block's parameter values, updated by its own events in order.
    p: [f64; PARAM_COUNT],
    /// What the engine was last given per parameter (NaN: nothing yet).
    applied: [f64; PARAM_COUNT],
    events: Vec<(u32, Event)>,
    /// Frames rendered since `activate` or `reset`: the glides' grid.
    frames: u64,
    resonance: f64,
    resonance_coeff: f64,
    gain: f64,
    gain_coeff: f64,
}

impl AudioState {
    pub(crate) fn new() -> Self {
        Self {
            engines: [const { None }; SOUND_COUNT],
            sound: 0,
            key_sound: [0; 128],
            scratch: [[0.0; GRID as usize]; 2],
            sleep_gap: SleepGap::default(),
            sets: [const { None }; SOUND_COUNT],
            p: std::array::from_fn(|i| PARAM_SPECS[i].default),
            applied: [f64::NAN; PARAM_COUNT],
            events: Vec::with_capacity(PARAM_EVENT_CAPACITY + NOTE_EVENT_CAPACITY),
            frames: 0,
            resonance: PARAM_SPECS[PARAM_RESONANCE].default,
            resonance_coeff: 1.0,
            gain: 1.0,
            gain_coeff: 1.0,
        }
    }

    /// Main thread, from `init`: takes the loaded sets (a failed one stays `None`: silence).
    pub(crate) fn keep_sets(&mut self, sets: Sets) {
        self.sets = [sets.grand.ok(), sets.upright.ok(), sets.electric.ok()];
    }

    /// Builds the engines for `sample_rate` from the loaded sets (main thread: it allocates)
    /// and starts them on the current parameter values.
    pub(crate) fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        let polyphony = polyphony_of(shared.value(PARAM_POLYPHONY as u32).unwrap_or(f64::NAN));
        let build = |set: &Option<Arc<SoundSet>>| {
            set.clone().map(|set| {
                Engine::new(
                    set,
                    Caps {
                        polyphony,
                        ..Caps::default()
                    },
                    sample_rate,
                )
            })
        };
        self.engines = std::array::from_fn(|i| build(&self.sets[i]));
        self.resonance_coeff = 1.0 - (-(GRID as f64) / (RESONANCE_GLIDE_SECS * sample_rate)).exp();
        self.gain_coeff = 1.0 - (-1.0 / (LEVEL_GLIDE_SECS * sample_rate)).exp();
        self.applied = [f64::NAN; PARAM_COUNT];
        self.sleep_gap.forget();
        self.route_pedal_noises();
        self.load_params(shared);
        self.settle();
    }

    /// Back to the start-up state: every note and pedal gone, the glides standing on their
    /// targets. Parameters are settings and stay.
    pub(crate) fn reset(&mut self) {
        for engine in self.engines.iter_mut().flatten() {
            engine.reset();
        }
        self.key_sound = [0; 128];
        self.sleep_gap.forget();
        self.settle();
    }

    fn settle(&mut self) {
        self.frames = 0;
        self.resonance = self.p[PARAM_RESONANCE];
        self.gain = db_to_gain_f64(self.p[PARAM_LEVEL]);
        for engine in self.engines.iter_mut().flatten() {
            engine.set_resonance(self.resonance);
        }
    }

    /// Every engine follows the pedal, but only the current sound's makes its noise (the sets'
    /// pedal recordings are alike, so several would add up).
    fn route_pedal_noises(&mut self) {
        for (i, engine) in self.engines.iter_mut().enumerate() {
            if let Some(engine) = engine {
                engine.set_pedal_noises(i == self.sound);
            }
        }
    }

    /// Copies the shared values into this block's and tells the engine what changed.
    fn load_params(&mut self, shared: &Shared) {
        for id in 0..PARAM_COUNT {
            self.p[id] = sanitized(id, shared.value(id as u32).unwrap_or(f64::NAN));
            self.push_to_engine(id);
        }
    }

    fn push_to_engine(&mut self, id: usize) {
        let value = self.p[id];
        if self.applied[id] == value {
            return;
        }
        self.applied[id] = value;
        if id == PARAM_SOUND {
            self.sound = sound_of(value);
            self.route_pedal_noises();
        }
        for engine in self.engines.iter_mut().flatten() {
            match id {
                PARAM_TONE => engine.set_tone(value * 2.0 - 1.0),
                PARAM_TOUCH => engine.set_touch(value),
                PARAM_MECHANICS => engine.set_mechanics(value),
                PARAM_WIDTH => engine.set_width(value),
                PARAM_TUNE => engine.set_tune_cents(value),
                PARAM_DRIVE => engine.set_drive(value),
                PARAM_CHORUS => engine.set_chorus(value),
                PARAM_TREMOLO => engine.set_tremolo(value),
                PARAM_TREMOLO_RATE => engine.set_tremolo_rate(value),
                _ => {}
            }
        }
    }

    /// Whether the block is silent and will stay so until a note: no note sounds, no noise, and
    /// the resonance bank has died away, in every engine.
    fn is_idle(&self) -> bool {
        self.engines.iter().flatten().all(Engine::is_silent)
    }

    /// One piece (at most `GRID` frames) from every engine, each after the first summed into it.
    fn render_engines(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut engines = self.engines.iter_mut().flatten();
        let Some(first) = engines.next() else {
            left.fill(0.0);
            right.fill(0.0);
            return;
        };
        first.render(left, right);
        let n = left.len();
        let [sl, sr] = &mut self.scratch;
        for engine in engines {
            engine.render(&mut sl[..n], &mut sr[..n]);
            for (out, add) in left.iter_mut().zip(&sl[..n]) {
                *out += add;
            }
            for (out, add) in right.iter_mut().zip(&sr[..n]) {
                *out += add;
            }
        }
    }

    /// Renders `left`/`right` (one length) in pieces cut on the glides' grid.
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let gain_target = db_to_gain_f64(self.p[PARAM_LEVEL]);
        let resonance_target = self.p[PARAM_RESONANCE];
        let mut at = 0;
        while at < left.len() {
            let into_grid = self.frames % GRID;
            if into_grid == 0 && self.resonance != resonance_target {
                let step = resonance_target - self.resonance;
                self.resonance = if step.abs() < 1e-4 {
                    resonance_target
                } else {
                    self.resonance + step * self.resonance_coeff
                };
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_resonance(self.resonance);
                }
            }
            let n = (left.len() - at).min((GRID - into_grid) as usize);
            let (l, r) = (&mut left[at..at + n], &mut right[at..at + n]);
            self.render_engines(l, r);
            for (l, r) in l.iter_mut().zip(r.iter_mut()) {
                let step = gain_target - self.gain;
                self.gain = if step.abs() < 1e-7 {
                    gain_target
                } else {
                    self.gain + step * self.gain_coeff
                };
                let gain = self.gain as f32;
                *l *= gain;
                *r *= gain;
            }
            at += n;
            self.frames += n as u64;
        }
    }

    /// One block: its events decoded, put in frame order and applied each on its own frame,
    /// the audio rendered in between.
    ///
    /// # Safety
    /// `proc` is the host's `clap_process` for this call.
    pub(crate) unsafe fn process(&mut self, shared: &Shared, proc: &ClapProcess) -> i32 {
        self.load_params(shared);
        self.collect_events(proc);
        let frames = proc.frames_count as usize;
        let slept = self.sleep_gap.skipped(proc.steady_time, frames as u32);
        if slept > 0 {
            for engine in self.engines.iter_mut().flatten() {
                engine.advance(slept);
            }
        }
        let mut output = if proc.audio_outputs_count == 0 || proc.audio_outputs.is_null() {
            None
        } else {
            let output = &*proc.audio_outputs;
            (output.channel_count >= 2 && !output.data32.is_null()).then(|| {
                (
                    std::slice::from_raw_parts_mut(*output.data32, frames),
                    std::slice::from_raw_parts_mut(*output.data32.add(1), frames),
                )
            })
        };
        let mut rendered = 0;
        for i in 0..self.events.len() {
            let (time, event) = self.events[i];
            let at = (time as usize).clamp(rendered, frames);
            if let (Some((left, right)), true) = (output.as_mut(), at > rendered) {
                self.render(&mut left[rendered..at], &mut right[rendered..at]);
            }
            rendered = at;
            self.apply(shared, event);
        }
        if let Some((left, right)) = output.as_mut() {
            self.render(&mut left[rendered..], &mut right[rendered..]);
        }
        if self.is_idle() {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    }

    /// The block's parameter events, then its note events, stably sorted by frame: at one frame
    /// a parameter lands before a note, so the note plays with it.
    unsafe fn collect_events(&mut self, proc: &ClapProcess) {
        self.events.clear();
        for (time, id, value) in param_values(proc.in_events) {
            if (id as usize) < PARAM_COUNT && self.events.len() < PARAM_EVENT_CAPACITY {
                self.events.push((time, Event::Param(id, value)));
            }
        }
        for (time, note) in note_events(proc.in_events) {
            if self.events.len() < PARAM_EVENT_CAPACITY + NOTE_EVENT_CAPACITY {
                self.events.push((time, Event::Note(note)));
            }
        }
        sort_by_frame(&mut self.events);
    }

    fn apply(&mut self, shared: &Shared, event: Event) {
        match event {
            Event::Param(id, value) => {
                let id = id as usize;
                self.p[id] = sanitized(id, value);
                shared.apply_value(id as u32, self.p[id]);
                self.push_to_engine(id);
                if id == PARAM_POLYPHONY {
                    shared.check_polyphony();
                }
            }
            Event::Note(NoteEvent::On { key, velocity, .. }) => {
                self.key_sound[usize::from(key & 0x7F)] = self.sound as u8;
                if let Some(engine) = &mut self.engines[self.sound] {
                    engine.note_on(key, engine_velocity(velocity), 0);
                }
            }
            Event::Note(NoteEvent::Off {
                note,
                release_velocity,
            }) => self.release(
                note.key,
                release_velocity.map_or(RELEASE_VELOCITY_NOT_SENSED, engine_velocity),
            ),
            // The engine has no hard stop for one key: a choke is a release.
            Event::Note(NoteEvent::Choke(note)) => {
                self.release(note.key, RELEASE_VELOCITY_NOT_SENSED)
            }
            Event::Note(NoteEvent::Midi(data)) => self.midi(data),
            Event::Note(NoteEvent::Expression { note, kind, value }) => {
                if let Some(kind) = kind.known() {
                    self.express(note.key, kind, value);
                }
            }
        }
    }

    /// Releases `key`, or with a wildcard every key that sounds, on every set: the note may
    /// have started on the sound that was current before a switch.
    fn release(&mut self, key: Option<u8>, release_velocity: f64) {
        for engine in self.engines.iter_mut().flatten() {
            for_addressed(engine, key, |engine, key| {
                engine.note_off(key, release_velocity, 0)
            });
        }
    }

    /// One note expression for the newest note on `key`, on the sound that note started on
    /// (a wildcard: on every key that sounds, on every set, like a release).
    fn express(&mut self, key: Option<u8>, kind: note_expression::Kind, value: f64) {
        for (sound, engine) in self.engines.iter_mut().enumerate() {
            let Some(engine) = engine else { continue };
            if key.is_some_and(|key| usize::from(self.key_sound[usize::from(key & 0x7F)]) != sound)
            {
                continue;
            }
            for_addressed(engine, key, |engine, key| {
                engine.express(key, kind, value, 0)
            });
        }
    }

    /// CC64 (sustain, read as a switch when Pedal says so), CC66 (sostenuto) and CC67 (una
    /// corda); other messages are ignored.
    fn midi(&mut self, data: [u8; 3]) {
        let [status, controller, raw] = data;
        if status & 0xF0 != 0xB0 {
            return;
        }
        let raw = raw & 0x7F;
        let value = f64::from(raw) / 127.0;
        let switch = self.p[PARAM_PEDAL] >= PEDAL_SWITCH;
        for engine in self.engines.iter_mut().flatten() {
            match controller {
                CC_SUSTAIN if switch => engine.set_pedal(if raw >= 64 { 1.0 } else { 0.0 }, 0),
                CC_SUSTAIN => engine.set_pedal(value, 0),
                CC_SOSTENUTO => engine.set_sostenuto(value, 0),
                CC_SOFT => engine.set_soft(value),
                _ => {}
            }
        }
    }
}

/// Runs `act` on `key`, or with a wildcard on every key that sounds.
fn for_addressed(engine: &mut Engine, key: Option<u8>, mut act: impl FnMut(&mut Engine, u8)) {
    match key {
        Some(key) => act(engine, key),
        None => {
            for key in 0..128 {
                if engine.is_sounding(key) {
                    act(engine, key);
                }
            }
        }
    }
}
