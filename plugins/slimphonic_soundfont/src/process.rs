//! The audio half: `process`'s walk over a block's events, each on its own frame.
//!
//! A controller has two writers. A parameter that moves sets the engine's controller; MIDI
//! sets the engine's only, and the parameter's value counts again when it moves, on Stop and
//! on CC 121.

use crate::params;
use crate::Shared;
use clap_abi::{ClapProcess, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use clap_plugin_support::{
    event_walk, host_transport, is_quiet, port_channels, stereo_slices_mut, NoteEvent, NoteMatch,
    PluginParams, Step,
};
use decibel::db_to_gain_f64;
use region_engine::{Engine, Event, Part};
use region_loader::AudioSide;
use std::sync::atomic::Ordering;

pub(crate) struct AudioState {
    side: AudioSide,
    /// Per controller, the parameter's value last given to the engine.
    seen: [f32; 128],
    /// The engine's controller values at load.
    initial: [f32; 128],
    /// Per key, the id of its latest note-on; -1 for none.
    ids: [i64; 128],
    playing: bool,
    /// Attack, Release, Tone, Tune and Level as last given to the engine.
    knobs: [f64; params::KNOBS as usize],
}

impl AudioState {
    pub(crate) fn new() -> Self {
        Self {
            side: AudioSide::default(),
            seen: [0.0; 128],
            initial: [0.0; 128],
            ids: [-1; 128],
            playing: false,
            knobs: [f64::NAN; params::KNOBS as usize],
        }
    }

    /// Main thread, at every activation: the sounds stay, whatever the rate.
    pub(crate) fn activate(&mut self, shared: &Shared, rate: f32) {
        self.side.set_sample_rate(rate);
        self.reset(shared);
        self.install(shared);
    }

    /// Every note gone, the controllers on their parameters.
    pub(crate) fn reset(&mut self, shared: &Shared) {
        self.side.reset();
        self.seen = self.initial;
        self.ids = [-1; 128];
        self.sync(shared);
        // What a controller's change just started has not sounded: gone without a fade.
        self.side.send(Event::AllSoundOff);
    }

    /// Takes the engine the loader offers, once the old one is silent. The new one's first
    /// moment: the file's start values go into the parameters nobody gave, and it hears the
    /// knobs, the parameters and what MIDI has moved.
    fn install(&mut self, shared: &Shared) {
        let Some(swap) = self.side.swap_in(&shared.loader) else {
            return;
        };
        shared.start_values(&swap.controls);
        self.initial = swap.controls;
        self.seen = swap.controls;
        self.knobs = [f64::NAN; params::KNOBS as usize];
        self.sync(shared);
        self.side.adopt(&shared.loader, swap);
    }

    /// Gives the engine the knobs when one of them moved.
    fn turn_knobs(&mut self, shared: &Shared) {
        let knobs = std::array::from_fn(|id| value(shared, id as u32));
        if knobs == self.knobs {
            return;
        }
        self.knobs = knobs;
        let at = |id: u32| knobs[id as usize];
        if let Some(engine) = &mut self.side.engine {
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

    /// Gives the engine what moved in the parameters since it was last told.
    fn sync(&mut self, shared: &Shared) {
        self.turn_knobs(shared);
        for cc in 0..128u16 {
            let value = value(shared, params::CC_BASE + u32::from(cc)) as f32;
            if value != self.seen[usize::from(cc)] {
                self.seen[usize::from(cc)] = value;
                self.side.controller(cc, value);
            }
        }
    }

    /// The controllers MIDI moved go back to their parameters.
    fn forget_midi(&mut self, shared: &Shared) {
        let moved = self.side.take_moved();
        for cc in (0..128u16).filter(|cc| moved & (1 << cc) != 0) {
            let value = value(shared, params::CC_BASE + u32::from(cc)) as f32;
            self.seen[usize::from(cc)] = value;
            self.side.controller(cc, value);
        }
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
                        self.side.render(left, right);
                        quiet &= is_quiet(left) && is_quiet(right);
                    }
                }
                Step::Param(id, v) => {
                    shared.apply_value(id, v);
                    if let Some(cc) = params::cc_of(id) {
                        let v = value(shared, id) as f32;
                        self.seen[usize::from(cc)] = v;
                        self.side.controller(u16::from(cc), v);
                    } else {
                        self.turn_knobs(shared);
                    }
                }
                Step::Note(event) => self.note(shared, event),
            }
        }
        let engine = self.side.engine.as_ref();
        let switch = engine.and_then(Engine::switch);
        shared
            .switch
            .store(switch.map_or(-1, i32::from), Ordering::Relaxed);
        if quiet && !shared.loader.has_offer() && engine.is_none_or(Engine::silent) {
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
                    self.side.send(Event::NoteOff { key, id });
                    return;
                }
                self.ids[usize::from(key & 0x7F)] = id;
                self.side.send(Event::NoteOn {
                    key,
                    velocity: velocity as f32,
                    id,
                });
            }
            NoteEvent::Off { note, .. } => self.note_off(note),
            // The engine cannot cut one key: it releases, and a choke of all is silence.
            NoteEvent::Choke(note) => {
                if note.key.is_none() && note.note_id.is_none() {
                    self.side.send(Event::AllSoundOff);
                } else {
                    self.note_off(note);
                }
            }
            NoteEvent::Expression { note, kind, value } => {
                if let Some(kind) = kind.known() {
                    self.side.send(Event::Expression {
                        key: note.key,
                        id: note.note_id.map_or(-1, i64::from),
                        kind,
                        value,
                    });
                }
            }
            NoteEvent::Midi(data) => {
                if self.side.midi(data) {
                    self.forget_midi(shared);
                }
            }
        }
    }

    fn note_off(&mut self, note: NoteMatch) {
        let id = note.note_id.map_or(-1, i64::from);
        match note.key {
            Some(key) => self.side.send(Event::NoteOff { key, id }),
            None => {
                for key in 0..128u8 {
                    if id < 0 || self.ids[usize::from(key)] == id {
                        self.side.send(Event::NoteOff { key, id });
                    }
                }
            }
        }
    }
}

fn value(shared: &Shared, id: u32) -> f64 {
    shared.value(id).unwrap_or(0.0)
}
