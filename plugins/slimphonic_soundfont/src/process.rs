//! The audio half: `process`'s walk over a block's events, each on its own frame.
//!
//! A controller has two writers. A parameter that moves sets the engine's controller; MIDI
//! sets the engine's only, and the parameter's value counts again when it moves, on Stop and
//! on CC 121.
//!
//! There is one engine. When the worker offers the next one, the old one is faded out and only
//! then replaced, at a block's start.

use crate::params;
use crate::worker::Swap;
use crate::Shared;
use clap_abi::{ClapProcess, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use clap_plugin_support::{
    event_walk, host_transport, is_quiet, port_channels, stereo_slices_mut, NoteEvent, NoteMatch,
    PluginParams, Step,
};
use decibel::db_to_gain_f64;
use region_engine::{Engine, Event, Part, BEND, PRESSURE};
use std::sync::atomic::Ordering;

const CC_SOUND_OFF: u8 = 120;
const CC_RESET: u8 = 121;
const CC_NOTES_OFF: u8 = 123;

pub(crate) struct AudioState {
    pub(crate) engine: Option<Engine>,
    rate: f32,
    /// The engine is on its way out: it takes no new note and no controller.
    fading: bool,
    /// Per controller, the parameter's value last given to the engine.
    seen: [f32; 128],
    /// The engine's controller values at load.
    initial: [f32; 128],
    /// The controllers MIDI has moved, one bit each, and what it last said.
    midi_moved: u128,
    midi_values: [f32; 128],
    bend: f32,
    pressure: f32,
    program: Option<u8>,
    /// Per key, the id of its latest note-on; -1 for none.
    ids: [i64; 128],
    playing: bool,
    /// Attack, Release, Tone, Tune and Level as last given to the engine.
    knobs: [f64; params::KNOBS as usize],
}

impl AudioState {
    pub(crate) fn new() -> Self {
        Self {
            engine: None,
            rate: 0.0,
            fading: false,
            seen: [0.0; 128],
            initial: [0.0; 128],
            midi_moved: 0,
            midi_values: [0.0; 128],
            bend: 0.0,
            pressure: 0.0,
            program: None,
            ids: [-1; 128],
            playing: false,
            knobs: [f64::NAN; params::KNOBS as usize],
        }
    }

    /// Main thread, at every activation: the sounds stay, whatever the rate.
    pub(crate) fn activate(&mut self, shared: &Shared, rate: f32) {
        self.rate = rate;
        if let Some(engine) = &mut self.engine {
            engine.set_sample_rate(rate);
        }
        self.reset(shared);
        self.install(shared);
    }

    /// Every note gone, the controllers on their parameters.
    pub(crate) fn reset(&mut self, shared: &Shared) {
        self.fading = false;
        self.send(Event::Reset);
        self.seen = self.initial;
        self.midi_moved = 0;
        (self.bend, self.pressure) = (0.0, 0.0);
        self.program = None;
        self.ids = [-1; 128];
        self.sync(shared);
        // What a controller's change just started has not sounded: gone without a fade.
        self.send(Event::AllSoundOff);
    }

    /// Takes the engine the worker offers. A sounding one is faded out first (6 ms); then it
    /// goes back to be freed.
    fn install(&mut self, shared: &Shared) {
        let loader = &shared.loader;
        if !loader.install.has_offer() {
            return;
        }
        if self.engine.as_ref().is_some_and(|e| !e.silent()) {
            if !self.fading {
                self.send(Event::AllSoundOff);
                self.fading = true;
            }
            return;
        }
        // Nothing while the engine replaced last has not been collected.
        let Some(mut swap) = loader.install.take() else {
            return;
        };
        self.fading = false;
        if swap.seq == loader.seq.load(Ordering::SeqCst) {
            std::mem::swap(&mut self.engine, &mut swap.engine);
            self.adopt(shared, &swap);
            loader.installed.store(swap.seq, Ordering::SeqCst);
        }
        loader.install.retire(swap);
        loader.wake.store(true, Ordering::Release);
    }

    /// A new engine's first moment: the file's start values go into the parameters nobody
    /// gave, and it hears the knobs, the parameters and what MIDI has moved (the pedal among
    /// it). Held keys are not started again.
    fn adopt(&mut self, shared: &Shared, swap: &Swap) {
        shared.start_values(&swap.controls);
        self.initial = swap.controls;
        self.seen = swap.controls;
        self.knobs = [f64::NAN; params::KNOBS as usize];
        self.sync(shared);
        let moved = self.midi_moved;
        for cc in (0..128u16).filter(|cc| moved & (1 << cc) != 0) {
            self.controller(cc, self.midi_values[usize::from(cc)]);
        }
        self.controller(BEND, self.bend);
        self.controller(PRESSURE, self.pressure);
        if let Some(program) = self.program {
            self.send(Event::Program(program));
        }
        // Last: the host's rate, the knobs where they are rather than gliding there, and
        // nothing a controller has just started.
        if let Some(engine) = &mut self.engine {
            engine.set_sample_rate(self.rate);
        }
    }

    /// Gives the engine the knobs when one of them moved.
    fn turn_knobs(&mut self, shared: &Shared) {
        let knobs = std::array::from_fn(|id| value(shared, id as u32));
        if knobs == self.knobs {
            return;
        }
        self.knobs = knobs;
        let at = |id: u32| knobs[id as usize];
        if let Some(engine) = &mut self.engine {
            // The player's regions are all part 0's.
            engine.set_part(
                0,
                Part {
                    attack: 10f64.powf(at(params::ATTACK)) as f32,
                    release: 10f64.powf(at(params::RELEASE)) as f32,
                    tune: at(params::TUNE) as f32,
                    ..Part::default()
                },
            );
            engine.set_tone(params::tone_hz(at(params::TONE)) as f32);
            engine.set_level(db_to_gain_f64(at(params::LEVEL)) as f32);
        }
    }

    fn send(&mut self, event: Event) {
        let starts = matches!(event, Event::NoteOn { .. } | Event::Controller { .. });
        if let Some(engine) = self.engine.as_mut().filter(|_| !(self.fading && starts)) {
            engine.event(event);
        }
    }

    fn controller(&mut self, number: u16, value: f32) {
        self.send(Event::Controller { number, value });
    }

    /// Gives the engine what moved in the parameters since it was last told.
    fn sync(&mut self, shared: &Shared) {
        self.turn_knobs(shared);
        for cc in 0..128u16 {
            let value = value(shared, params::CC_BASE + u32::from(cc)) as f32;
            if value != self.seen[usize::from(cc)] {
                self.seen[usize::from(cc)] = value;
                self.controller(cc, value);
            }
        }
    }

    /// The controllers MIDI moved go back to their parameters.
    fn forget_midi(&mut self, shared: &Shared) {
        let moved = std::mem::take(&mut self.midi_moved);
        for cc in (0..128u16).filter(|cc| moved & (1 << cc) != 0) {
            let value = value(shared, params::CC_BASE + u32::from(cc)) as f32;
            self.seen[usize::from(cc)] = value;
            self.controller(cc, value);
        }
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let Some(engine) = &mut self.engine else {
            left.fill(0.0);
            right.fill(0.0);
            return;
        };
        engine.render(left, right);
    }

    /// # Safety
    /// `proc` is the host's `clap_process` for this call.
    pub(crate) unsafe fn process(&mut self, shared: &Shared, proc: &ClapProcess) -> i32 {
        self.install(shared);
        let playing = host_transport(proc).playing;
        if std::mem::replace(&mut self.playing, playing) && !playing {
            self.forget_midi(shared);
        }
        self.sync(shared);
        let frames = proc.frames_count as usize;
        let mut output = port_channels(proc.audio_outputs, proc.audio_outputs_count, 0, 2)
            .map(|pair| stereo_slices_mut(pair, frames));
        let mut quiet = true;
        for step in event_walk(proc.in_events, frames) {
            match step {
                Step::Render(range) => {
                    if let Some((left, right)) = output.as_mut() {
                        let (left, right) = (&mut left[range.clone()], &mut right[range]);
                        self.render(left, right);
                        quiet &= is_quiet(left) && is_quiet(right);
                    }
                }
                Step::Param(id, v) => {
                    shared.apply_value(id, v);
                    if let Some(cc) = params::cc_of(id) {
                        let v = value(shared, id) as f32;
                        self.seen[usize::from(cc)] = v;
                        self.controller(u16::from(cc), v);
                    } else {
                        self.turn_knobs(shared);
                    }
                }
                Step::Note(event) => self.note(shared, event),
            }
        }
        let switch = self.engine.as_ref().and_then(Engine::switch);
        shared
            .switch
            .store(switch.map_or(-1, i32::from), Ordering::Relaxed);
        let waiting = shared.loader.install.has_offer();
        if quiet && !waiting && self.engine.as_ref().is_none_or(Engine::silent) {
            CLAP_PROCESS_SLEEP
        } else {
            CLAP_PROCESS_CONTINUE
        }
    }

    fn note(&mut self, shared: &Shared, event: NoteEvent) {
        match event {
            NoteEvent::On {
                key,
                velocity,
                note_id,
                ..
            } => {
                let id = note_id.map_or(-1, i64::from);
                if velocity <= 0.0 {
                    self.send(Event::NoteOff { key, id });
                    return;
                }
                self.ids[usize::from(key & 0x7F)] = id;
                self.send(Event::NoteOn {
                    key,
                    velocity: velocity as f32,
                    id,
                });
            }
            NoteEvent::Off { note, .. } => self.note_off(note),
            // The engine cannot cut one key: it releases, and a choke of all is silence.
            NoteEvent::Choke(note) => {
                if note.key.is_none() && note.note_id.is_none() {
                    self.send(Event::AllSoundOff);
                } else {
                    self.note_off(note);
                }
            }
            NoteEvent::Expression { note, kind, value } => {
                if let Some(kind) = kind.known() {
                    self.send(Event::Expression {
                        key: note.key,
                        id: note.note_id.map_or(-1, i64::from),
                        kind,
                        value,
                    });
                }
            }
            NoteEvent::Midi(data) => self.midi(shared, data),
        }
    }

    fn note_off(&mut self, note: NoteMatch) {
        let id = note.note_id.map_or(-1, i64::from);
        match note.key {
            Some(key) => self.send(Event::NoteOff { key, id }),
            None => {
                for key in 0..128u8 {
                    if id < 0 || self.ids[usize::from(key)] == id {
                        self.send(Event::NoteOff { key, id });
                    }
                }
            }
        }
    }

    fn midi(&mut self, shared: &Shared, data: [u8; 3]) {
        let [status, a, b] = data;
        let (a, b) = (a & 0x7F, b & 0x7F);
        match (status & 0xF0, a) {
            (0xB0, CC_SOUND_OFF) => self.send(Event::AllSoundOff),
            // Not `ResetControllers`: from the file's values the parameters' own would
            // count as moves, and a move can start a sound.
            (0xB0, CC_RESET) => {
                self.forget_midi(shared);
                (self.bend, self.pressure) = (0.0, 0.0);
                self.controller(BEND, 0.0);
                self.controller(PRESSURE, 0.0);
            }
            (0xB0, CC_NOTES_OFF) => self.send(Event::AllNotesOff),
            (0xB0, cc) => {
                let value = f32::from(b) / 127.0;
                self.midi_moved |= 1 << cc;
                self.midi_values[usize::from(cc)] = value;
                self.controller(u16::from(cc), value);
            }
            (0xC0, program) => {
                self.program = Some(program);
                self.send(Event::Program(program));
            }
            (0xD0, pressure) => {
                self.pressure = f32::from(pressure) / 127.0;
                self.controller(PRESSURE, self.pressure);
            }
            (0xE0, _) => {
                let bend = f32::from(u16::from(a) | u16::from(b) << 7) - 8192.0;
                self.bend = (bend / 8191.0).max(-1.0);
                self.controller(BEND, self.bend);
            }
            _ => {}
        }
    }
}

fn value(shared: &Shared, id: u32) -> f64 {
    shared.value(id).unwrap_or(0.0)
}
