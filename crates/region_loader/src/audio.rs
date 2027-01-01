//! The audio half: the engine that plays, what MIDI has said to it, and its replacement.
//!
//! There is one engine. When the loader offers the next one, the old one is faded out and only
//! then replaced, at a block's start.

use crate::worker::{Loader, Swap};
use clap_plugin_support::{ExpressionKind, NoteEvent, NoteMatch};
use region_engine::{Engine, Event, BEND, PRESSURE};
use std::sync::atomic::Ordering;

const CC_SOUND_OFF: u8 = 120;
const CC_RESET: u8 = 121;
const CC_NOTES_OFF: u8 = 123;

pub struct AudioSide {
    /// Replaced by [`AudioSide::swap_in`] only.
    pub engine: Option<Engine>,
    rate: f32,
    /// The engine is on its way out: it takes no new note and no controller.
    fading: bool,
    /// The controllers MIDI has moved, one bit each, and what it last said.
    midi_moved: u128,
    midi_values: [f32; 128],
    bend: f32,
    pressure: f32,
    program: Option<u8>,
    /// Per key, the id of its latest note-on; -1 for none.
    ids: [i64; 128],
}

impl Default for AudioSide {
    fn default() -> Self {
        AudioSide {
            engine: None,
            rate: 0.0,
            fading: false,
            midi_moved: 0,
            midi_values: [0.0; 128],
            bend: 0.0,
            pressure: 0.0,
            program: None,
            ids: [-1; 128],
        }
    }
}

impl AudioSide {
    /// Main thread, at every activation: the sounds stay, whatever the rate.
    pub fn set_sample_rate(&mut self, rate: f32) {
        self.rate = rate;
        if let Some(engine) = &mut self.engine {
            engine.set_sample_rate(rate);
        }
    }

    /// Every note gone, and what MIDI has said with it.
    pub fn reset(&mut self) {
        self.fading = false;
        self.send(Event::Reset);
        self.midi_moved = 0;
        (self.bend, self.pressure) = (0.0, 0.0);
        self.program = None;
        self.ids = [-1; 128];
    }

    /// Takes a host's note event. A choke is the caller's: what it cuts differs. True as
    /// [`AudioSide::midi`].
    pub fn note(&mut self, event: NoteEvent) -> bool {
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
                } else {
                    self.ids[usize::from(key & 0x7F)] = id;
                    self.send(Event::NoteOn {
                        key,
                        velocity: velocity as f32,
                        id,
                    });
                }
            }
            NoteEvent::Off { note, .. } => self.note_off(note),
            NoteEvent::Choke(_) => {}
            NoteEvent::Expression { note, kind, value } => {
                if kind == ExpressionKind::Pressure {
                    let (key, value) = (note.key, value as f32);
                    self.send(Event::PolyPressure { key, value });
                }
                if let Some(kind) = kind.known() {
                    self.send(Event::Expression {
                        key: note.key,
                        id: note.note_id.map_or(-1, i64::from),
                        kind,
                        value,
                    });
                }
            }
            NoteEvent::Midi(data) => return self.midi(data),
        }
        false
    }

    /// Releases the notes `note` addresses.
    pub fn note_off(&mut self, note: NoteMatch) {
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

    pub fn send(&mut self, event: Event) {
        use Event::{Controller, NoteOn, PolyPressure};
        let starts = matches!(
            event,
            NoteOn { .. } | Controller { .. } | PolyPressure { .. }
        );
        if let Some(engine) = self.engine.as_mut().filter(|_| !(self.fading && starts)) {
            engine.event(event);
        }
    }

    pub fn controller(&mut self, number: u16, value: f32) {
        self.send(Event::Controller { number, value });
    }

    /// A MIDI message that is no note. True for CC 121: the wheel and the pressure are
    /// back, and the caller gives back what stands for the controllers
    /// ([`AudioSide::restore_moved`]).
    fn midi(&mut self, data: [u8; 3]) -> bool {
        let [status, a, b] = data;
        let (a, b) = (a & 0x7F, b & 0x7F);
        match (status & 0xF0, a) {
            (0xB0, CC_SOUND_OFF) => self.send(Event::AllSoundOff),
            // Not `ResetControllers`: from the file's values the caller's own would count as
            // moves, and a move can start a sound.
            (0xB0, CC_RESET) => {
                (self.bend, self.pressure) = (0.0, 0.0);
                self.controller(BEND, 0.0);
                self.controller(PRESSURE, 0.0);
                let (key, value) = (None, 0.0);
                self.send(Event::PolyPressure { key, value });
                return true;
            }
            (0xB0, CC_NOTES_OFF) => self.send(Event::AllNotesOff),
            (0xB0, cc) => {
                let value = f32::from(b) / 127.0;
                self.midi_moved |= 1 << cc;
                self.midi_values[usize::from(cc)] = value;
                self.controller(u16::from(cc), value);
            }
            (0xA0, _) => {
                let (key, value) = (Some(a), f32::from(b) / 127.0);
                self.send(Event::PolyPressure { key, value });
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
        false
    }

    /// Gives the controllers MIDI has moved what `value` says stands for each; they count as
    /// not moved from now on.
    pub fn restore_moved(&mut self, mut value: impl FnMut(u16) -> f32) {
        let moved = std::mem::take(&mut self.midi_moved);
        for cc in (0..128u16).filter(|cc| moved & (1 << cc) != 0) {
            let value = value(cc);
            self.controller(cc, value);
        }
    }

    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let Some(engine) = &mut self.engine else {
            left.fill(0.0);
            right.fill(0.0);
            return;
        };
        engine.render(left, right);
    }

    /// At a block's start: takes the engine the loader offers. A sounding one is faded out
    /// first (6 ms). After a swap the caller gives the new engine its own values and ends with
    /// [`AudioSide::adopt`].
    pub fn swap_in(&mut self, loader: &Loader) -> Option<Box<Swap>> {
        if !loader.has_offer() {
            return None;
        }
        if self.engine.as_ref().is_some_and(|e| !e.silent()) {
            if !self.fading {
                self.send(Event::AllSoundOff);
                self.fading = true;
            }
            return None;
        }
        // Nothing while the engine replaced last has not been collected.
        let mut swap = loader.install.take()?;
        self.fading = false;
        if swap.seq != loader.seq.load(Ordering::SeqCst) {
            loader.retire(swap);
            return None;
        }
        std::mem::swap(&mut self.engine, &mut swap.engine);
        Some(swap)
    }

    /// The new engine hears what MIDI has moved (the pedal among it) and gets the host's rate;
    /// the old one goes back to be freed. Held keys are not started again.
    pub fn adopt(&mut self, loader: &Loader, swap: Box<Swap>) {
        let moved = self.midi_moved;
        for cc in (0..128u16).filter(|cc| moved & (1 << cc) != 0) {
            self.controller(cc, self.midi_values[usize::from(cc)]);
        }
        self.controller(BEND, self.bend);
        self.controller(PRESSURE, self.pressure);
        if let Some(program) = self.program {
            self.send(Event::Program(program));
        }
        // Last: the host's rate, the caller's values where they are rather than gliding
        // there, and nothing a controller has just started.
        self.set_sample_rate(self.rate);
        loader.installed.store(swap.seq, Ordering::SeqCst);
        loader.retire(swap);
    }
}
