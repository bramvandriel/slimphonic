//! The wind engine: notes in, stereo out. Every key plays on its own (up to `MAX_NOTES`; the next
//! note takes the quietest, a key struck again fades its older note); a key outside the set's
//! range is silent and never held. Every array is sized in `new`; nothing after allocates or
//! locks.
//!
//! Calling rules: `frame` is an offset into the next `render` block, and events must come in
//! order of frame, across all kinds; a later call with an earlier frame is applied at the later
//! one. Events wait in a queue and are applied on their absolute frame, the block cut there, so
//! a render cut anywhere gives the same bits.

use crate::voice::{Law, Start, Voice};
use note_expression::Kind;
use piano_core::frame_queue::{FrameQueue, Overflow};
use piano_core::grid::{self, GRID};
use piano_core::keymap::{self, KeyPlan};
use piano_core::SoundSet;
use std::sync::Arc;

/// Notes sounding at once; the next takes the quietest.
pub const MAX_NOTES: usize = 16;
/// The bend's range in semitones either way.
pub const MAX_BEND: f64 = 2.0;
/// Tune's range in cents either way.
pub const MAX_TUNE_CENTS: f64 = 50.0;
/// Events the engine holds for a block; one past it is dropped.
const EVENTS: usize = 1024;

#[derive(Clone, Copy, Default)]
enum Event {
    #[default]
    AllOff,
    On {
        key: u8,
        velocity: f32,
    },
    Off(u8),
    Choke(u8),
    Express {
        key: u8,
        kind: Kind,
        value: f64,
    },
    Bend(f64),
    Breath(f32),
}

pub struct Engine {
    set: Arc<SoundSet>,
    plan: [KeyPlan; 128],
    /// The lowest and highest root: the keys that sound.
    range: (u8, u8),
    law: Law,
    /// Room for the notes and as many again that are fading out.
    voices: Box<[Voice]>,
    events: FrameQueue<Event, EVENTS>,
    strikes: [u32; 128],
    next_age: u64,
    clock: u64,
    /// The channel's breath, 0..1.
    breath: f32,
    /// The bend in semitones as asked and as it has glided to.
    bend: f64,
    bend_now: f64,
    tune_ratio: f64,
}

impl Engine {
    /// An engine for a wind set, which holds two takes per root.
    pub fn new(set: Arc<SoundSet>, sample_rate: f64) -> Self {
        assert_eq!(set.layers.len(), 2, "a wind set holds two takes");
        let midis = set.roots.iter().map(|r| r.midi);
        Self {
            plan: keymap::plan(&set, sample_rate),
            range: (midis.clone().min().unwrap_or(0), midis.max().unwrap_or(0)),
            law: Law::new(&set, sample_rate),
            voices: vec![Voice::idle(); 2 * MAX_NOTES].into_boxed_slice(),
            events: FrameQueue::new(Overflow::Drop),
            strikes: [0; 128],
            next_age: 0,
            clock: 0,
            breath: 0.0,
            bend: 0.0,
            bend_now: 0.0,
            tune_ratio: 1.0,
            set,
        }
    }

    fn push(&mut self, frame: usize, event: Event) {
        self.events.push(self.clock + frame as u64, event);
    }

    /// Starts a note at `frame`; `velocity` is MIDI's 1..=127, fractions allowed, and 0 or below
    /// is a note-off.
    pub fn note_on(&mut self, key: u8, velocity: f64, frame: usize) {
        if velocity.is_nan() || velocity <= 0.0 {
            self.note_off(key, frame);
        } else {
            let velocity = velocity.min(127.0) as f32;
            self.push(frame, Event::On { key, velocity });
        }
    }

    /// Lets go of `key`: its notes fall over about 80 ms.
    pub fn note_off(&mut self, key: u8, frame: usize) {
        self.push(frame, Event::Off(key));
    }

    /// Cuts the notes of `key` in the short fade a steal takes, not the release.
    pub fn choke(&mut self, key: u8, frame: usize) {
        self.push(frame, Event::Choke(key));
    }

    pub fn all_off(&mut self, frame: usize) {
        self.push(frame, Event::AllOff);
    }

    /// One of the newest note's expressions on `key` (`note_expression::NoteExpressions::set`'s
    /// values); Pressure is that note's own breath.
    pub fn express(&mut self, key: u8, kind: Kind, value: f64, frame: usize) {
        self.push(frame, Event::Express { key, kind, value });
    }

    /// The pitch bend in semitones (clamped to `MAX_BEND`), every sounding note, glided.
    pub fn set_bend(&mut self, semitones: f64, frame: usize) {
        if !semitones.is_nan() {
            self.push(frame, Event::Bend(semitones.clamp(-MAX_BEND, MAX_BEND)));
        }
    }

    /// The channel's breath, 0..1: the highest of the plugin's sources, worked out by the caller.
    pub fn set_breath(&mut self, breath: f64, frame: usize) {
        if !breath.is_nan() {
            self.push(frame, Event::Breath(breath.clamp(0.0, 1.0) as f32));
        }
    }

    /// Tune in cents (clamped to `MAX_TUNE_CENTS`) for the notes that start from now on.
    pub fn set_tune_cents(&mut self, cents: f64) {
        if !cents.is_nan() {
            self.tune_ratio = (cents.clamp(-MAX_TUNE_CENTS, MAX_TUNE_CENTS) / 1200.0).exp2();
        }
    }

    /// Whether nothing sounds and nothing will without a new event: the plugin's sleep decision.
    pub fn is_silent(&self) -> bool {
        self.events.is_empty() && self.voices.iter().all(|v| !v.active)
    }

    /// Whether `key` has a note that has not been stolen (a released one still falling counts).
    pub fn is_sounding(&self, key: u8) -> bool {
        self.voices.iter().any(|v| v.counts_on(key))
    }

    /// Silences every note and restores the start-up state (Tune is a parameter and stays).
    pub fn reset(&mut self) {
        self.voices.fill(Voice::idle());
        self.events.clear();
        self.strikes = [0; 128];
        self.next_age = 0;
        self.clock = 0;
        self.breath = 0.0;
        self.bend = 0.0;
        self.bend_now = 0.0;
    }

    fn bend_ratio(&self) -> f64 {
        (self.bend_now / 12.0).exp2()
    }

    fn apply(&mut self, event: Event, now: u64) {
        match event {
            Event::On { key, velocity } => self.start(key, velocity, now),
            Event::Off(key) => self.fall(|v| v.counts_on(key)),
            Event::Choke(key) => {
                let step = self.law.steal_step;
                for v in self.voices.iter_mut().filter(|v| v.counts_on(key)) {
                    v.steal(step);
                }
            }
            Event::AllOff => self.fall(|_| true),
            Event::Express { key, kind, value } => {
                let newest = self.voices.iter_mut().filter(|v| v.counts_on(key));
                if let Some(v) = newest.max_by_key(|v| v.age) {
                    v.express(kind, value);
                }
            }
            Event::Bend(semitones) => self.bend = semitones,
            Event::Breath(breath) => self.breath = breath,
        }
    }

    fn fall(&mut self, pick: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| v.active && pick(v)) {
            v.fade_out(self.law.fall_step);
        }
    }

    fn start(&mut self, key: u8, velocity: f32, now: u64) {
        if key < self.range.0 || key > self.range.1 {
            return;
        }
        // A note after silence starts on the bend, with no glide in from where it last was.
        if self.voices.iter().all(|v| !v.active) {
            self.bend_now = self.bend;
        }
        let step = self.law.steal_step;
        for v in self.voices.iter_mut().filter(|v| v.counts_on(key)) {
            v.steal(step);
        }
        if self.voices.iter().filter(|v| v.counted()).count() >= MAX_NOTES {
            let quietest = self
                .voices
                .iter_mut()
                .filter(|v| v.counted())
                .min_by(|a, b| {
                    // A note already letting go goes before a held one.
                    (!a.releasing())
                        .cmp(&!b.releasing())
                        .then(a.level().total_cmp(&b.level()))
                        .then(a.age.cmp(&b.age))
                });
            if let Some(v) = quietest {
                v.steal(step);
            }
        }
        // A slot that is free, else the one nearest silence.
        let slot = self
            .voices
            .iter()
            .position(|v| !v.active)
            .unwrap_or_else(|| {
                let level = |i: &usize| self.voices[*i].level();
                (0..self.voices.len())
                    .min_by(|a, b| level(a).total_cmp(&level(b)))
                    .unwrap_or(0)
            });
        let plan = self.plan[usize::from(key)];
        let strikes = self.strikes[usize::from(key)];
        self.strikes[usize::from(key)] = strikes.wrapping_add(1);
        self.next_age += 1;
        let start = Start {
            key,
            age: self.next_age,
            root: plan.root,
            step: plan.ratio * self.tune_ratio,
            strikes,
            velocity,
            now,
        };
        let (breath, bend) = (self.breath, self.bend_ratio());
        self.voices[slot].start(start, &self.set, &self.law, breath, bend);
    }

    /// Writes the next frames, replacing what the buffers held; the shorter sets how many.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.0);
        right.fill(0.0);
        let frames = left.len().min(right.len());
        let end = self.clock + frames as u64;
        let mut at = 0;
        while at < frames {
            let now = self.clock + at as u64;
            while let Some((_, event)) = self.events.pop_before(now + 1) {
                self.apply(event, now);
            }
            if now.is_multiple_of(GRID) {
                self.bend_now += (self.bend - self.bend_now) * f64::from(self.law.smooth);
                let (breath, bend) = (self.breath, self.bend_ratio());
                for v in self.voices.iter_mut().filter(|v| v.active) {
                    v.aim(&self.set, &self.law, breath, bend, now);
                }
            }
            let next_event = self.events.next_frame().map_or(end, |f| f.max(now + 1));
            let cut = (next_event.min(grid::next_line(now)).min(end) - self.clock) as usize;
            for v in self.voices.iter_mut().filter(|v| v.active) {
                v.render(&self.set, now, &mut left[at..cut], &mut right[at..cut]);
            }
            at = cut;
        }
        self.clock = end;
    }
}
