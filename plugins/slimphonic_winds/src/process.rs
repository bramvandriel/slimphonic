//! The audio half: the engines, and `process`'s walk over a block's events.
//!
//! Events reach the engines on their own frame (`event_walk`: the block is rendered up to each
//! one before it applies), so a block renders as the same block cut at its events.
//!
//! What a parameter does:
//! - Instrument picks the engine new notes start on. Both engines are alive from `activate`, so
//!   a note already sounding finishes on its own and a switch cuts nothing; every other event
//!   goes to both, only a note-on picks one.
//! - Breath is one source of the channel's breath, the highest of it, the mod wheel (CC 1) and
//!   the breath controller (CC 2); a note's own Pressure is the engine's. Stop (`reset`) puts
//!   both controllers back to 0.
//! - Play, Glide, Vibrato and Vibrato rate go to every engine (`wind_core::Engine`'s setters).
//! - Level is the plugin's output gain, a 10 ms one-pole glide per sample.
//! - Tune shapes notes that start afterwards.

use crate::loader::Sets;
use crate::params::*;
use crate::Shared;
use clap_abi::{ClapProcess, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use clap_plugin_support::{
    event_walk, port_channels, stereo_slices_mut, NoteEvent, PluginParams, Step,
};
use decibel::db_to_gain_f64;
use piano_core::SoundSet;
use std::sync::Arc;
use wind_core::{Engine, MAX_BEND};

/// Frames per piece rendered into the scratch (the second engine's block is summed in).
const CHUNK: usize = 256;
const LEVEL_GLIDE_SECS: f64 = 0.010;

const CC_MOD_WHEEL: u8 = 1;
const CC_BREATH: u8 = 2;
const CC_SOUND_OFF: u8 = 120;
const CC_ALL_NOTES_OFF: u8 = 123;

/// CLAP's velocity (0..1) as the engine's (MIDI scale 1..=127), any note-on at least 1.
fn engine_velocity(clap_velocity: f64) -> f64 {
    (clap_velocity * 127.0).clamp(1.0, 127.0)
}

/// `value` held inside param `id`'s range (a non-finite one is its default).
fn sanitized(id: usize, value: f64) -> f64 {
    let spec = &PARAM_SPECS[id];
    if !value.is_finite() {
        return spec.default;
    }
    let value = if spec.is_stepped() {
        value.round()
    } else {
        value
    };
    value.clamp(spec.min, spec.max)
}

pub(crate) struct AudioState {
    /// One engine per instrument; `None`: that set was not found, its notes play silence.
    engines: [Option<Engine>; INSTRUMENT_COUNT],
    /// The instrument new notes start on.
    instrument: usize,
    /// Per key, the instrument its latest note-on started on: its expressions belong there.
    key_instrument: [u8; 128],
    scratch: [[f32; CHUNK]; 2],
    /// The sets `init` loaded, kept until `destroy` so they are freed on the main thread.
    sets: [Option<Arc<SoundSet>>; INSTRUMENT_COUNT],
    /// This block's parameter values, updated by its own events in order.
    p: [f64; PARAM_COUNT],
    /// The mod wheel (CC 1) and the breath controller (CC 2), 0..1; Stop puts both back to 0.
    wheel: f64,
    controller: f64,
    /// The breath the engines were last given.
    breath: f64,
    gain: f64,
    gain_coeff: f64,
}

impl AudioState {
    pub(crate) fn new() -> Self {
        Self {
            engines: [const { None }; INSTRUMENT_COUNT],
            instrument: 0,
            key_instrument: [0; 128],
            scratch: [[0.0; CHUNK]; 2],
            sets: [const { None }; INSTRUMENT_COUNT],
            p: std::array::from_fn(|i| PARAM_SPECS[i].default),
            wheel: 0.0,
            controller: 0.0,
            breath: 0.0,
            gain: 1.0,
            gain_coeff: 1.0,
        }
    }

    /// Main thread, from `init`: takes the loaded sets (a failed one stays `None`: silence).
    pub(crate) fn keep_sets(&mut self, sets: Sets) {
        self.sets = sets.sets.map(Result::ok);
    }

    /// Builds the engines for `sample_rate` (main thread: it allocates).
    pub(crate) fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.engines = std::array::from_fn(|i| {
            self.sets[i]
                .clone()
                .map(|set| Engine::new(set, sample_rate))
        });
        for (engine, family) in self.engines.iter_mut().zip(FAMILIES) {
            if let Some(engine) = engine {
                engine.set_family(family);
            }
        }
        self.gain_coeff = smoothing::one_pole_gain_secs(LEVEL_GLIDE_SECS, sample_rate);
        for id in 0..PARAM_COUNT {
            self.p[id] = sanitized(id, shared.value(id as u32).unwrap_or(f64::NAN));
            self.push_to_engines(id);
        }
        self.reset();
    }

    /// Back to the start-up state: every note gone, the wheel at 0, the glide on its target.
    /// Parameters are settings and stay.
    pub(crate) fn reset(&mut self) {
        for engine in self.engines.iter_mut().flatten() {
            engine.reset();
        }
        self.key_instrument = [0; 128];
        self.wheel = 0.0;
        self.controller = 0.0;
        self.breath = 0.0;
        self.push_breath();
        self.gain = db_to_gain_f64(self.p[PARAM_LEVEL]);
    }

    /// Tells the engines the highest of the breath sources, when it changed.
    fn push_breath(&mut self) {
        let breath = self.wheel.max(self.controller).max(self.p[PARAM_BREATH]);
        if breath != self.breath {
            self.breath = breath;
            for engine in self.engines.iter_mut().flatten() {
                engine.set_breath(breath, 0);
            }
        }
    }

    fn push_to_engines(&mut self, id: usize) {
        match id {
            PARAM_INSTRUMENT => self.instrument = instrument_of(self.p[id]),
            PARAM_BREATH => self.push_breath(),
            PARAM_TUNE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_tune_cents(self.p[id]);
                }
            }
            PARAM_PLAY => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_solo(self.p[id] == 0.0);
                }
            }
            PARAM_GLIDE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_glide_secs(self.p[id] / 1000.0);
                }
            }
            PARAM_COLOUR => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_colour(self.p[id] == 1.0);
                }
            }
            PARAM_VIBRATO | PARAM_VIBRATO_RATE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_vibrato(self.p[PARAM_VIBRATO], self.p[PARAM_VIBRATO_RATE]);
                }
            }
            _ => {}
        }
    }

    /// One piece (at most `CHUNK` frames) from every engine, each after the first summed into it.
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

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let target = db_to_gain_f64(self.p[PARAM_LEVEL]);
        for (l, r) in left.chunks_mut(CHUNK).zip(right.chunks_mut(CHUNK)) {
            self.render_engines(l, r);
            for (l, r) in l.iter_mut().zip(r.iter_mut()) {
                let step = target - self.gain;
                self.gain = if step.abs() < 1e-7 {
                    target
                } else {
                    self.gain + step * self.gain_coeff
                };
                let gain = self.gain as f32;
                *l *= gain;
                *r *= gain;
            }
        }
    }

    /// One block: its events applied each on its own frame, the audio rendered in between.
    ///
    /// # Safety
    /// `proc` is the host's `clap_process` for this call.
    pub(crate) unsafe fn process(&mut self, shared: &Shared, proc: &ClapProcess) -> i32 {
        for id in 0..PARAM_COUNT {
            self.p[id] = sanitized(id, shared.value(id as u32).unwrap_or(f64::NAN));
            self.push_to_engines(id);
        }
        let frames = proc.frames_count as usize;
        let mut output = port_channels(proc.audio_outputs, proc.audio_outputs_count, 0, 2)
            .map(|pair| stereo_slices_mut(pair, frames));
        for step in event_walk(proc.in_events, frames) {
            match step {
                Step::Render(range) => {
                    if let Some((left, right)) = output.as_mut() {
                        self.render(&mut left[range.clone()], &mut right[range]);
                    }
                }
                Step::Param(id, value) if (id as usize) < PARAM_COUNT => {
                    self.p[id as usize] = sanitized(id as usize, value);
                    shared.apply_value(id, self.p[id as usize]);
                    self.push_to_engines(id as usize);
                }
                Step::Param(..) => {}
                Step::Note(event) => self.apply_note(event),
            }
        }
        if self.engines.iter().flatten().all(Engine::is_silent) {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    }

    fn apply_note(&mut self, event: NoteEvent) {
        match event {
            NoteEvent::On { key, velocity, .. } => {
                self.key_instrument[usize::from(key & 0x7F)] = self.instrument as u8;
                if let Some(engine) = &mut self.engines[self.instrument] {
                    engine.note_on(key, engine_velocity(velocity), 0);
                }
            }
            NoteEvent::Off { note, .. } => self.for_keys(note.key, |e, key| e.note_off(key, 0)),
            NoteEvent::Choke(note) => self.for_keys(note.key, |e, key| e.choke(key, 0)),
            NoteEvent::Midi(data) => self.midi(data),
            NoteEvent::Expression { note, kind, value } => {
                if let Some(kind) = kind.known() {
                    // The newest note on the key, on the instrument it started on.
                    let instrument = note
                        .key
                        .map(|k| usize::from(self.key_instrument[usize::from(k & 0x7F)]));
                    for (i, engine) in self.engines.iter_mut().enumerate() {
                        if let (Some(engine), true) = (engine, instrument.is_none_or(|n| n == i)) {
                            for_addressed(engine, note.key, |e, key| {
                                e.express(key, kind, value, 0)
                            });
                        }
                    }
                }
            }
        }
    }

    /// Runs `act` on `key` in every engine (a note may have started on the other instrument), or
    /// with a wildcard on every key that sounds.
    fn for_keys(&mut self, key: Option<u8>, mut act: impl FnMut(&mut Engine, u8)) {
        for engine in self.engines.iter_mut().flatten() {
            for_addressed(engine, key, &mut act);
        }
    }

    /// The mod wheel (CC 1), all-sound-off and all-notes-off, and the pitch bend; the sustain
    /// pedal and everything else do nothing.
    fn midi(&mut self, data: [u8; 3]) {
        let [status, a, b] = data;
        let (a, b) = (a & 0x7F, b & 0x7F);
        match (status & 0xF0, a) {
            (0xB0, CC_MOD_WHEEL) => {
                self.wheel = f64::from(b) / 127.0;
                self.push_breath();
            }
            (0xB0, CC_BREATH) => {
                self.controller = f64::from(b) / 127.0;
                self.push_breath();
            }
            (0xB0, CC_SOUND_OFF | CC_ALL_NOTES_OFF) => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.all_off(0);
                }
            }
            (0xE0, _) => {
                let value = f64::from(u16::from(a) | u16::from(b) << 7);
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_bend((value - 8192.0) / 8192.0 * MAX_BEND, 0);
                }
            }
            _ => {}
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
