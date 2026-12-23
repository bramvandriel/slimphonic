//! The wind engine: notes in, stereo out. Chords: every key plays on its own (up to `MAX_NOTES`;
//! the next note takes the quietest, a key struck again fades its older note). Mono: one line;
//! a key struck while another is held, or the sounding key let go with another held, ends the
//! sounding note in the steal fade and attacks the new one. Mono glide: the same line, but the
//! move slurs (no attack: the new note enters in its steady part, in phase, over 40 ms, on one
//! gliding pitch); the line returns to the newest key still held, which kept its own velocity
//! and expressions. A key outside the
//! set's range is silent and never held. Every array is sized in `new`; nothing after
//! allocates or locks.
//!
//! Calling rules: `frame` is an offset into the next `render` block, and events must come in
//! order of frame, across all kinds; a later call with an earlier frame is applied at the later
//! one. Events wait in a queue and are applied on their absolute frame, the block cut there, so
//! a render cut anywhere gives the same bits. Of the events due on one frame the note-offs go
//! first (a note ending where another starts does not overlap it), and in a line only the highest
//! note-on sounds, the others being held keys the line returns to.

use crate::transition::{Family, Transition};
use crate::voice::{Law, Own, Slide, Slur, Start, Voice};
use note_expression::{Kind, NoteStack};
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
/// A glided slur whose two notes correlate under this (0..1) cross-fades on equal power.
const POOR_MATCH: f32 = 0.6;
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
    /// An event already applied out of order.
    Nop,
}

/// How the held keys sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    /// Every key on its own.
    Chords,
    /// One note at a time, every move a new attack.
    Mono,
    /// One note at a time, a move slurs on a short glide.
    MonoGlide,
}

/// What a one-note line (Mono, Mono glide) has seen of the frame being applied.
#[derive(Default)]
struct Frame {
    /// The key whose note sounded the line when the frame began.
    line: Option<u8>,
    /// The highest key struck.
    struck: Option<u8>,
    /// The line's key was let go.
    released: bool,
}

/// A slur whose new note waits for the end of the old note's glide.
#[derive(Clone, Copy)]
struct Pending {
    at: u64,
    from: u8,
    to: u8,
    transition: Transition,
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
    /// The events due on the frame being applied, in the order they apply.
    batch: Vec<Event>,
    play: Play,
    family: Family,
    frame: Frame,
    /// The keys held, in range, oldest first.
    stack: NoteStack,
    /// What each held key keeps of its own: velocity, pressure, expressions.
    held: Box<[Own]>,
    strikes: [u32; 128],
    next_age: u64,
    clock: u64,
    /// The channel's breath, 0..1.
    breath: f32,
    /// The bend in semitones as asked and as it has glided to.
    bend: f64,
    bend_now: f64,
    tune_ratio: f64,
    pending: Option<Pending>,
}

impl Engine {
    /// An engine for a wind set, which holds two takes per root.
    pub fn new(set: Arc<SoundSet>, sample_rate: f64) -> Self {
        assert_eq!(set.layers.len(), 2, "a wind set holds two takes");
        let midis = set.roots.iter().map(|r| r.midi);
        let law = Law::new(&set, sample_rate);
        Self {
            plan: keymap::plan(&set, sample_rate),
            range: (midis.clone().min().unwrap_or(0), midis.max().unwrap_or(0)),
            held: vec![law.own(0.0); 128].into_boxed_slice(),
            law,
            voices: vec![Voice::idle(); 2 * MAX_NOTES].into_boxed_slice(),
            events: FrameQueue::new(Overflow::Drop),
            batch: Vec::with_capacity(EVENTS),
            play: Play::Chords,
            family: Family::Plain,
            frame: Frame::default(),
            stack: NoteStack::default(),
            strikes: [0; 128],
            next_age: 0,
            clock: 0,
            breath: 0.0,
            bend: 0.0,
            bend_now: 0.0,
            tune_ratio: 1.0,
            pending: None,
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

    /// Lets go of `key`: its notes decay, -20 dB after 138 ms.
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

    /// How the held keys sound; from the next note on.
    pub fn set_play(&mut self, play: Play) {
        self.play = play;
    }

    /// How long a slur's pitch takes to move to the new note, in seconds (0: at once; the glide's
    /// old note moves by grains, which keep its recording's colour, and the new note enters at its
    /// own pitch when the glide ends); for the slurs that start from now on.
    pub fn set_glide_secs(&mut self, secs: f64) {
        self.law
            .set_glide_secs(if secs.is_nan() { 0.0 } else { secs });
    }

    /// Whose transition a slur gets (rule 7b); `Plain` is the plain slur. From the next slur on.
    pub fn set_family(&mut self, family: Family) {
        self.family = family;
    }

    /// The vibrato's depth (0..1, 0 is none) and rate in Hz, for every sounding and new note.
    pub fn set_vibrato(&mut self, depth: f64, hz: f64) {
        if !depth.is_nan() && !hz.is_nan() {
            self.law.vibrato = depth.clamp(0.0, 1.0);
            self.law.vibrato_hz = hz.clamp(0.1, 20.0);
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
        self.pending = None;
        self.stack.clear();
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

    /// Whether the keys make one line of notes.
    fn lines(&self) -> bool {
        self.play != Play::Chords
    }

    fn in_range(&self, key: u8) -> bool {
        (self.range.0..=self.range.1).contains(&key)
    }

    /// Applies what is due at `now`: note-offs first (unless the same key's note-on came before
    /// in the batch), in a line the lower note-ons of the batch as held keys only, then the rest
    /// in the order they came.
    fn apply_due(&mut self, now: u64) {
        let mut batch = std::mem::take(&mut self.batch);
        batch.clear();
        while let Some((_, event)) = self.events.pop_before(now + 1) {
            batch.push(event);
        }
        if self.lines() && !batch.is_empty() {
            let line = (self.voices.iter())
                .filter(|v| v.counted() && !v.releasing())
                .max_by_key(|v| v.age);
            self.frame = Frame {
                line: line.map(|v| v.key),
                ..Frame::default()
            };
        }
        for i in 0..batch.len() {
            let Event::Off(key) = batch[i] else { continue };
            if !batch[..i]
                .iter()
                .any(|e| matches!(e, Event::On { key: k, .. } if *k == key))
            {
                self.apply(batch[i], now);
                batch[i] = Event::Nop;
            }
        }
        for i in 0..batch.len() {
            let Event::On { key, velocity } = batch[i] else {
                continue;
            };
            let higher =
                |e: &Event| matches!(e, Event::On { key: k, .. } if *k > key && self.in_range(*k));
            if self.lines() && batch.iter().any(higher) {
                self.hold(key, velocity);
                batch[i] = Event::Nop;
            }
        }
        for &event in &batch {
            self.apply(event, now);
        }
        self.batch = batch;
        self.settle_line(now);
    }

    /// A line, once a frame's events are in: it moves from the note that sounded to the
    /// highest key struck, or, when that note was let go, back to the newest key still held;
    /// with no slur to make (Mono, a gap, or a note ending where another starts) a struck key
    /// attacks and a released note falls.
    fn settle_line(&mut self, now: u64) {
        let Frame {
            line,
            struck,
            released,
        } = std::mem::take(&mut self.frame);
        let (from, to) = match (struck, line) {
            (Some(to), from) => (from, Some(to)),
            (None, Some(from)) if released => (Some(from), self.stack.top()),
            _ => return,
        };
        let moved = match (from, to) {
            (Some(f), Some(t)) if f != t && !(released && struck.is_some()) => Some((f, t)),
            _ => None,
        };
        // Mono makes the same move as an attack: the sounding note ends in the steal fade.
        let restart = moved.is_some() && self.play == Play::Mono;
        if let (Some((f, t)), false) = (moved, restart) {
            if self.slur(f, t, now) {
                return;
            }
        }
        if let (Some(from), true) = (from, restart) {
            self.steal_key(from);
        } else if let (Some(from), true) = (from, released) {
            self.let_go(|v| v.counts_on(from));
        }
        if let (Some(to), true) = (to, struck.is_some() || restart) {
            // An attack ends the slur still gliding: its new note never enters.
            self.pending = None;
            self.start(to, now, None);
        }
    }

    /// Takes `key` as held, with its own velocity and neutral expressions; false outside the
    /// set's range.
    fn hold(&mut self, key: u8, velocity: f32) -> bool {
        let held = self.in_range(key);
        if held {
            self.stack.push(key);
            self.held[usize::from(key)] = self.law.own(velocity);
        }
        held
    }

    fn apply(&mut self, event: Event, now: u64) {
        match event {
            // In a line what the frame's notes do to the line is settled once they are all in.
            Event::On { key, velocity } if self.hold(key, velocity) => {
                if self.lines() {
                    self.frame.struck = Some(key);
                } else {
                    self.start(key, now, None);
                }
            }
            Event::On { .. } => {}
            Event::Off(key) => {
                self.stack.remove(key);
                // A note struck and let go on one frame never sounds.
                if self.frame.struck == Some(key) {
                    self.frame.struck = None;
                }
                if self.pending.is_some_and(|p| p.from == key) {
                    // Overlapped legato: the old note's glide goes on to the new key.
                } else if self.lines() && self.frame.line == Some(key) {
                    self.frame.released = true;
                } else {
                    self.let_go(|v| v.counts_on(key));
                }
            }
            Event::Choke(key) => {
                self.stack.remove(key);
                self.steal_key(key);
            }
            Event::AllOff => {
                self.stack.clear();
                self.fall(|_| true);
            }
            Event::Express { key, kind, value } => {
                self.held[usize::from(key & 0x7F)].express(kind, value);
                let newest = self.voices.iter_mut().filter(|v| v.counts_on(key));
                if let Some(v) = newest.max_by_key(|v| v.age) {
                    v.express(kind, value);
                }
            }
            Event::Bend(semitones) => self.bend = semitones,
            Event::Breath(breath) => self.breath = breath,
            Event::Nop => {}
        }
    }

    /// Ends the notes of `key` in the short steal fade.
    fn steal_key(&mut self, key: u8) {
        let step = self.law.steal_step;
        for v in self.voices.iter_mut().filter(|v| v.counts_on(key)) {
            v.steal(step);
        }
    }

    /// All notes off: the short fall.
    fn fall(&mut self, pick: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| v.active && pick(v)) {
            v.fade_out(self.law.fall_step);
        }
    }

    /// Keys let go: the release.
    fn let_go(&mut self, pick: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| v.active && pick(v)) {
            v.release(self.law.release_mul);
        }
    }

    /// The newest note on `key` that is not letting go: the one the line sounds.
    fn line_voice(&self, key: u8) -> Option<usize> {
        let on_key = (self.voices.iter().enumerate()).filter(|(_, v)| v.counts_on(key));
        on_key
            .filter(|(_, v)| !v.releasing())
            .max_by_key(|(_, v)| v.age)
            .map(|(i, _)| i)
    }

    /// Moves the line from the note sounding on `from` to `to` with no attack: `to` enters in
    /// its steady part, in phase with `from`, and the two cross-fade on one gliding pitch.
    /// False when nothing sounds on `from` to slur from.
    fn slur(&mut self, from: u8, to: u8, now: u64) -> bool {
        let Some(i) = self.line_voice(from) else {
            return false;
        };
        let plan = self.plan[usize::from(to)];
        let step = plan.ratio * self.tune_ratio;
        let transition = Transition::new(
            self.family,
            from,
            to,
            self.strikes[usize::from(to)],
            now,
            &self.law,
        );
        let old = &mut self.voices[i];
        old.set_transition(transition);
        // Where `to` must start so both sound the same pitch, and how the line then moves. Passing
        // partials step the pitch themselves, so no glide runs under them; the trombone never
        // glides between positions.
        let gap = f64::from(from) + old.slide() - f64::from(to);
        let cells = if transition.steps() || transition.no_glide {
            0
        } else {
            self.law.glide_cells
        };
        if cells > 0 {
            // The old note glides the whole way by grains; the new one enters then, unbent.
            old.set_slide(Slide {
                semitones: old.slide(),
                rate: -gap / f64::from(cells),
                cells,
            });
            let at = now + self.law.glide_cells_frames();
            self.pending = Some(Pending {
                at,
                from,
                to,
                transition,
            });
            return true;
        }
        // Over one grid cell: a jump in one frame ticks.
        old.set_slide(Slide {
            semitones: old.slide(),
            rate: -gap,
            cells: 1,
        });
        // A jump ends the glide still running: its end would strike the new key again.
        self.pending = None;
        old.steal(self.law.slur_step);
        let period = self.law.period_frames(f64::from(to));
        let pos = old.phase_match(&self.set, (plan.root, step, period), now);
        let slur = Slur {
            pos,
            slide: Slide::default(),
            transition,
        };
        self.start(to, now, Some(slur));
        true
    }

    /// The end of a glide: the old note, now at the new note's pitch, fades out over the
    /// slur's cross-fade and the new note enters at its own pitch, in phase with what the old one
    /// sounds. A key struck meanwhile has made a slur of its own, which replaced this one. If the
    /// new key was let go the line goes back to the key still held (the old note glides there),
    /// or ends with none.
    fn glide_end(&mut self, now: u64) {
        let Some(p) = self.pending.take() else {
            return;
        };
        match self.stack.top() {
            Some(held) if held != p.to => {
                if !self.slur(p.from, held, now) {
                    self.start(held, now, None);
                }
                return;
            }
            None => {
                self.let_go(|v| v.counts_on(p.from));
                return;
            }
            Some(_) => {}
        }
        let Some(i) = self.line_voice(p.from) else {
            self.start(p.to, now, None);
            return;
        };
        let plan = self.plan[usize::from(p.to)];
        let rate = plan.ratio * self.tune_ratio;
        let period = self.law.period_frames(f64::from(p.to));
        let (pos, like) = self.voices[i].phase_match_rendered(
            &self.set,
            &self.law,
            (self.breath, self.bend_ratio()),
            now,
            (plan.root, rate, period),
        );
        self.voices[i].steal(self.law.slur_step);
        // Two waves that do not agree add in power, not amplitude, so the fade follows suit.
        let power = like < POOR_MATCH;
        self.voices[i].power = power;
        let slur = Slur {
            pos,
            slide: Slide::default(),
            transition: p.transition,
        };
        let new = self.start(p.to, now, Some(slur));
        self.voices[new].power = power;
    }

    /// Starts a note and says which voice it took.
    fn start(&mut self, key: u8, now: u64, slur: Option<Slur>) -> usize {
        // A note after silence starts on the bend, with no glide in from where it last was.
        if self.voices.iter().all(|v| !v.active) {
            self.bend_now = self.bend;
        }
        self.steal_key(key);
        let step = self.law.steal_step;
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
            own: self.held[usize::from(key)],
            now,
            slur,
        };
        let (breath, bend) = (self.breath, self.bend_ratio());
        self.voices[slot].start(start, &self.set, &self.law, breath, bend);
        slot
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
            self.apply_due(now);
            if self.pending.is_some_and(|p| p.at == now) {
                self.glide_end(now);
            }
            if now.is_multiple_of(GRID) {
                self.bend_now += (self.bend - self.bend_now) * f64::from(self.law.smooth);
                let (breath, bend) = (self.breath, self.bend_ratio());
                for v in self.voices.iter_mut().filter(|v| v.active) {
                    v.aim(&self.set, &self.law, breath, bend, now);
                }
            }
            // The queue is first in, first out, so a glide's end is no event in it.
            let glide_end = self.pending.map(|p| p.at);
            let next_event = (self.events.next_frame().into_iter().chain(glide_end))
                .min()
                .map_or(end, |f| f.max(now + 1));
            let cut = (next_event.min(grid::next_line(now)).min(end) - self.clock) as usize;
            for v in self.voices.iter_mut().filter(|v| v.active) {
                v.render(&self.set, now, &mut left[at..cut], &mut right[at..cut]);
            }
            at = cut;
        }
        self.clock = end;
    }
}
