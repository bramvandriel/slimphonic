//! The audio half: `process`'s walk over a block's events, each on its own frame.
//!
//! A controller has two writers. A parameter that moves sets the engine's controller; MIDI
//! sets the engine's only, and the parameter's value counts again when it moves, on Stop and
//! on CC 121.

use crate::params;
use crate::Shared;
use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use clap_abi::{ClapProcess, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use clap_plugin_support::{
    event_walk, host_transport, is_quiet, port_channels, stereo_slices_mut, NoteEvent, NoteMatch,
    PluginParams, Step,
};
use decibel::db_to_gain_f64;
use region_engine::{Engine, Event, BEND, PRESSURE};

const LEVEL_GLIDE_SECS: f64 = 0.010;

const CC_SOUND_OFF: u8 = 120;
const CC_RESET: u8 = 121;
const CC_NOTES_OFF: u8 = 123;

/// Tone's cutoff: 200 Hz at 0, 20 kHz just short of open.
fn tone_hz(tone: f64) -> f32 {
    (200.0 * 100f64.powf(tone)) as f32
}

pub(crate) struct AudioState {
    pub(crate) engine: Option<Engine>,
    sample_rate: f32,
    /// Per controller, the parameter's value last given to the engine.
    seen: [f32; 128],
    /// The engine's controller values at load.
    initial: [f32; 128],
    /// The controllers MIDI has moved, one bit each.
    midi_moved: u128,
    /// Per key, the id of its latest note-on; -1 for none.
    ids: [i64; 128],
    playing: bool,
    gain: f64,
    gain_coeff: f64,
    tone: f64,
    filter: [Biquad; 2],
}

impl AudioState {
    pub(crate) fn new() -> Self {
        Self {
            engine: None,
            sample_rate: 48_000.0,
            seen: [0.0; 128],
            initial: [0.0; 128],
            midi_moved: 0,
            ids: [-1; 128],
            playing: false,
            gain: 1.0,
            gain_coeff: 1.0,
            tone: 1.0,
            filter: std::array::from_fn(|_| Biquad::new(BiquadCoeffs::default())),
        }
    }

    /// Main thread, after `engine` is in (with `initial` its controllers) or has its new rate.
    pub(crate) fn activate(&mut self, shared: &Shared, sample_rate: f32, initial: [f32; 128]) {
        self.sample_rate = sample_rate;
        self.gain_coeff = smoothing::one_pole_gain_secs(LEVEL_GLIDE_SECS, f64::from(sample_rate));
        self.initial = initial;
        self.tone = 1.0;
        self.reset(shared);
    }

    /// Every note gone, the controllers on their parameters.
    pub(crate) fn reset(&mut self, shared: &Shared) {
        self.send(Event::Reset);
        self.seen = self.initial;
        self.midi_moved = 0;
        self.ids = [-1; 128];
        self.sync(shared);
        // What a controller's change just started has not sounded: gone without a fade.
        self.send(Event::AllSoundOff);
        self.gain = db_to_gain_f64(value(shared, params::LEVEL));
        self.filter.iter_mut().for_each(Biquad::reset);
    }

    fn send(&mut self, event: Event) {
        if let Some(engine) = &mut self.engine {
            engine.event(event);
        }
    }

    fn controller(&mut self, number: u16, value: f32) {
        self.send(Event::Controller { number, value });
    }

    /// Gives the engine what moved in the parameters since it was last told.
    fn sync(&mut self, shared: &Shared) {
        for cc in 0..128u16 {
            let value = value(shared, params::CC_BASE + u32::from(cc)) as f32;
            if value != self.seen[usize::from(cc)] {
                self.seen[usize::from(cc)] = value;
                self.controller(cc, value);
            }
        }
        self.set_tone(value(shared, params::TONE));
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

    fn set_tone(&mut self, tone: f64) {
        if tone == self.tone {
            return;
        }
        self.tone = tone;
        if tone >= 1.0 {
            self.filter.iter_mut().for_each(Biquad::reset);
            return;
        }
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: tone_hz(tone).min(0.45 * self.sample_rate),
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            self.sample_rate,
        );
        self.filter.iter_mut().for_each(|f| f.set_coeffs(coeffs));
    }

    fn render(&mut self, shared: &Shared, left: &mut [f32], right: &mut [f32]) {
        let Some(engine) = &mut self.engine else {
            left.fill(0.0);
            right.fill(0.0);
            return;
        };
        engine.render(left, right);
        if self.tone < 1.0 {
            for (filter, side) in self.filter.iter_mut().zip([&mut *left, &mut *right]) {
                side.iter_mut().for_each(|s| *s = filter.process(*s));
            }
        }
        let target = db_to_gain_f64(value(shared, params::LEVEL));
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let step = target - self.gain;
            self.gain = if step.abs() < 1e-7 {
                target
            } else {
                self.gain + step * self.gain_coeff
            };
            *l *= self.gain as f32;
            *r *= self.gain as f32;
        }
    }

    /// # Safety
    /// `proc` is the host's `clap_process` for this call.
    pub(crate) unsafe fn process(&mut self, shared: &Shared, proc: &ClapProcess) -> i32 {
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
                        self.render(shared, left, right);
                        quiet &= is_quiet(left) && is_quiet(right);
                    }
                }
                Step::Param(id, v) => {
                    if v.is_finite() {
                        if let Some(spec) = params::spec(id) {
                            let v = v.clamp(spec.min, spec.max);
                            shared.apply_value(id, v);
                            if let Some(cc) = params::cc_of(id) {
                                self.seen[usize::from(cc)] = v as f32;
                                self.controller(u16::from(cc), v as f32);
                            } else if id == params::TONE {
                                self.set_tone(v);
                            }
                        }
                    }
                }
                Step::Note(event) => self.note(shared, event),
            }
        }
        if quiet && self.engine.as_ref().is_none_or(Engine::silent) {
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
            (0xB0, CC_RESET) => {
                self.send(Event::ResetControllers);
                self.seen = self.initial;
                self.midi_moved = 0;
                self.sync(shared);
            }
            (0xB0, CC_NOTES_OFF) => self.send(Event::AllNotesOff),
            (0xB0, cc) => {
                self.midi_moved |= 1 << cc;
                self.controller(u16::from(cc), f32::from(b) / 127.0);
            }
            (0xC0, program) => self.send(Event::Program(program)),
            (0xD0, pressure) => self.controller(PRESSURE, f32::from(pressure) / 127.0),
            (0xE0, _) => {
                let bend = f32::from(u16::from(a) | u16::from(b) << 7) - 8192.0;
                self.controller(BEND, (bend / 8191.0).max(-1.0));
            }
            _ => {}
        }
    }
}

fn value(shared: &Shared, id: u32) -> f64 {
    shared.value(id).unwrap_or(0.0)
}
