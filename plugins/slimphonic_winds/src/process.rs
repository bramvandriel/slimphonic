//! The audio half: the engines, and `process`'s walk over a block's events.
//!
//! Events reach the engines on their own frame (`event_walk`: the block is rendered up to each
//! one before it applies), so a block renders as the same block cut at its events.
//!
//! What a parameter does:
//! - Instrument asks `loader` for that instrument's engine. Until it arrives (`install`) new
//!   notes start on the old one; then the old one rings out beside it until silent (freed
//!   through `loader.release`), so a switch cuts nothing unless a third one comes before the
//!   first one's old engine is silent (`install`); every other event goes to both, only a
//!   note-on picks the new one.
//! - Breath is one source of the channel's breath, the highest of it, the mod wheel (CC 1) and
//!   the breath controller (CC 2); a note's own Pressure is the engine's. Stop (`reset`) puts
//!   both controllers back to 0.
//! - Play, Glide, Vibrato and Vibrato rate go to every engine (`wind_core::Engine`'s setters).
//! - Level is the plugin's output gain, a 10 ms one-pole glide per sample.
//! - Tune and Section shape notes that start afterwards.

use crate::loader::{self, Loader};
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
    /// The engine new notes start on, then the one that is ringing out after a switch (freed
    /// through `Loader::release` once silent); `None`: that set was not found, silence.
    engines: [Option<Engine>; 2],
    /// Per key, the engine slot its latest note-on started on: its expressions belong there.
    key_engine: [u8; 128],
    scratch: [[f32; CHUNK]; 2],
    loader: Arc<Loader>,
    /// This block's parameter values, updated by its own events in order.
    p: [f64; PARAM_COUNT],
    /// The mod wheel (CC 1) and the breath controller (CC 2), 0..1; Stop puts both back to 0.
    wheel: f64,
    controller: f64,
    /// The breath the engines were last given.
    breath: f64,
    /// The pitch wheel in semitones, for an engine installed while it is held; Stop puts it
    /// back to 0.
    bend: f64,
    gain: f64,
    gain_coeff: f64,
}

impl AudioState {
    pub(crate) fn new(loader: Arc<Loader>) -> Self {
        Self {
            engines: [const { None }; 2],
            key_engine: [0; 128],
            scratch: [[0.0; CHUNK]; 2],
            loader,
            p: std::array::from_fn(|i| PARAM_SPECS[i].default),
            wheel: 0.0,
            controller: 0.0,
            breath: 0.0,
            bend: 0.0,
            gain: 1.0,
            gain_coeff: 1.0,
        }
    }

    /// Builds the engine of `instrument`, whose set loaded as `set` (a failed one is silence),
    /// for `sample_rate` (main thread: it allocates).
    pub(crate) fn activate(
        &mut self,
        shared: &Shared,
        sample_rate: f64,
        instrument: usize,
        set: Option<Arc<SoundSet>>,
    ) {
        self.engines = [
            set.map(|set| loader::engine(set, sample_rate, instrument)),
            None,
        ];
        self.loader
            .start_at(instrument, sample_rate, self.engines[0].is_some());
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
        self.key_engine = [0; 128];
        self.wheel = 0.0;
        self.controller = 0.0;
        self.breath = 0.0;
        self.bend = 0.0;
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
            PARAM_INSTRUMENT => self.loader.want(instrument_of(self.p[id])),
            PARAM_BREATH => self.push_breath(),
            PARAM_TUNE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_tune_cents(self.p[id]);
                }
            }
            PARAM_PLAY => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_play(
                        PLAYS[self.p[id].round().clamp(0.0, (PLAYS.len() - 1) as f64) as usize],
                    );
                }
            }
            PARAM_GLIDE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_glide_secs(self.p[id] / 1000.0);
                }
            }
            PARAM_VIBRATO | PARAM_VIBRATO_RATE => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_vibrato(self.p[PARAM_VIBRATO], self.p[PARAM_VIBRATO_RATE]);
                }
            }
            PARAM_SECTION => {
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_section(self.p[id] as usize);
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
        self.install();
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
        self.release_ringing();
        let idle = self.engines.iter().flatten().all(Engine::is_silent);
        if idle && self.engines[1].is_none() && !self.loader.pending() {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    }

    /// Puts the engine a worker built in front: the one that played new notes rings out beside
    /// it, the one that was ringing is cut and handed back with the mailbox's box. Every held
    /// key's expressions now belong to the ringing engine. Accepted edge: a third switch
    /// before the first one's old engine has fallen silent cuts that engine's notes.
    /// An engine built for an earlier `activate` (another rate) is handed back unused and
    /// built again.
    fn install(&mut self) {
        let Some(mut swap) = self.loader.install.take() else {
            return;
        };
        if swap.generation != self.loader.generation() {
            self.loader.install.retire(swap);
            self.loader.reload();
            self.loader.wake_main();
            return;
        }
        self.engines.swap(0, 1);
        std::mem::swap(&mut self.engines[0], &mut swap.engine);
        self.key_engine = [1; 128];
        // The new engine knows nothing of the breath yet; the parameters follow with this block.
        self.breath = f64::NAN;
        if let Some(engine) = &mut self.engines[0] {
            engine.set_bend(self.bend, 0);
        }
        self.loader.install.retire(swap);
        self.loader.wake_main();
    }

    /// Hands the ringing engine back for the main thread to free once it is silent. A carrier
    /// comes with every install; none yet (or the last not collected) tries again next block.
    fn release_ringing(&mut self) {
        if !self.engines[1].as_ref().is_some_and(Engine::is_silent) {
            return;
        }
        if let Some(mut carrier) = self.loader.release.take() {
            std::mem::swap(&mut self.engines[1], &mut carrier.engine);
            self.loader.release.retire(carrier);
            self.loader.wake_main();
        }
    }

    fn apply_note(&mut self, event: NoteEvent) {
        match event {
            NoteEvent::On { key, velocity, .. } => {
                self.key_engine[usize::from(key & 0x7F)] = 0;
                if let Some(engine) = &mut self.engines[0] {
                    engine.note_on(key, engine_velocity(velocity), 0);
                }
            }
            NoteEvent::Off { note, .. } => self.for_keys(note.key, |e, key| e.note_off(key, 0)),
            NoteEvent::Choke(note) => self.for_keys(note.key, |e, key| e.choke(key, 0)),
            NoteEvent::Midi(data) => self.midi(data),
            NoteEvent::Expression { note, kind, value } => {
                if let Some(kind) = kind.known() {
                    // The newest note on the key, on the engine it started on.
                    let started_on = note
                        .key
                        .map(|k| usize::from(self.key_engine[usize::from(k & 0x7F)]));
                    for (i, engine) in self.engines.iter_mut().enumerate() {
                        if let (Some(engine), true) = (engine, started_on.is_none_or(|n| n == i)) {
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
                self.bend = (value - 8192.0) / 8192.0 * MAX_BEND;
                for engine in self.engines.iter_mut().flatten() {
                    engine.set_bend(self.bend, 0);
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
