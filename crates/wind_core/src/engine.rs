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

use crate::life::entry_ms;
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
/// The recordings of a section: the key's own root, then its neighbours.
const RECORDINGS: usize = 3;
/// The players of the largest section: one per recording, then a double of each (`player %
/// RECORDINGS` is its original). The steps are the owner's design: 1 the key's own recording, 2
/// the nearer neighbour with it, 3 both neighbours, 4 to 6 the doubles of the three in turn.
const PLAYERS: usize = 2 * RECORDINGS;
/// Per player its detune in cents, the first as a note without a section plays: no two alike, a
/// double on the other side of its original, the mean near 0 (to tune by ear, the owner's to change).
const DETUNE_CENTS: [f64; PLAYERS] = [0.0, -6.0, 7.0, 4.0, 2.0, -4.0];
/// By how many players sound, each one's left and right gains at the centre's power; the comment
/// says where they stand, -1 left to 1 right, the farther side at 1 less that (by ear, the
/// owner's too). A key that lacks a neighbour takes the row of the players it has.
const GAINS: [&[[f32; 2]]; PLAYERS] = [
    &[[1.0, 1.0]],
    // -0.15, 0.15
    &[[1.0776, 0.9159], [0.9159, 1.0776]],
    // 0, -0.3, 0.3
    &[[1.0, 1.0], [1.1586, 0.811], [0.811, 1.1586]],
    // -0.15, -0.45, 0.15, 0.45
    &[
        [1.0776, 0.9159],
        [1.2392, 0.6815],
        [0.9159, 1.0776],
        [0.6815, 1.2392],
    ],
    // 0, -0.26, 0.26, -0.52, 0.52
    &[
        [1.0, 1.0],
        [1.1368, 0.8412],
        [0.8412, 1.1368],
        [1.2749, 0.612],
        [0.612, 1.2749],
    ],
    // -0.12, -0.36, 0.12, 0.36, 0.6, -0.6
    &[
        [1.0617, 0.9343],
        [1.1912, 0.7623],
        [0.9343, 1.0617],
        [0.7623, 1.1912],
        [0.5252, 1.3131],
        [1.3131, 0.5252],
    ],
];
/// A neighbour more semitones than this from the key is left out: the recording's formants shift
/// with it and its top aliases. Every set but the horn already stays within it.
const MAX_SHIFT: u8 = 9;
/// A note struck, no player of it slurred.
const ATTACK: [Option<Slur>; PLAYERS] = [None; PLAYERS];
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

/// What every key's players play: its nearest root, then the roots beside that one (at either end
/// of the set the two on the inner side) that lie within `MAX_SHIFT`, each a recording of its own;
/// then the same again for their doubles.
pub(crate) fn section_plan(set: &SoundSet, rate: f64) -> Box<[[Option<KeyPlan>; PLAYERS]]> {
    let count = set.roots.len();
    let players = |(key, own): (usize, KeyPlan)| {
        let first = (own.root.saturating_sub(1)).min(count.saturating_sub(RECORDINGS));
        let near = |r: usize| set.roots[r].midi.abs_diff(key as u8) <= MAX_SHIFT;
        let mut beside =
            (first..count.min(first + RECORDINGS)).filter(|&r| r != own.root && near(r));
        let roots = [Some(own.root), beside.next(), beside.next()];
        std::array::from_fn(|p| {
            let root = roots[p % RECORDINGS]?;
            let ratio = keymap::ratio(set, key as u8, root, DETUNE_CENTS[p], rate);
            Some(KeyPlan { root, ratio })
        })
    };
    (0..).zip(keymap::plan(set, rate)).map(players).collect()
}

pub struct Engine {
    set: Arc<SoundSet>,
    /// Per key, what each player of the largest section plays; `part` picks from them.
    plan: Box<[[Option<KeyPlan>; PLAYERS]]>,
    /// The players a note asks for, 1 to `PLAYERS`.
    section: usize,
    /// The lowest and highest root: the keys that sound.
    range: (u8, u8),
    law: Law,
    /// A voice per player: room for the notes and as many again that are fading out.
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
    /// Every note's gain, the caller's balance between instruments.
    gain: f32,
    pending: Option<Pending>,
}

impl Engine {
    /// An engine for a wind set, which holds two takes per root.
    pub fn new(set: Arc<SoundSet>, sample_rate: f64) -> Self {
        assert_eq!(set.layers.len(), 2, "a wind set holds two takes");
        let midis = set.roots.iter().map(|r| r.midi);
        let law = Law::new(&set, sample_rate);
        Self {
            plan: section_plan(&set, sample_rate),
            section: 1,
            range: (midis.clone().min().unwrap_or(0), midis.max().unwrap_or(0)),
            held: vec![law.own(0.0); 128].into_boxed_slice(),
            law,
            voices: vec![Voice::idle(); 2 * MAX_NOTES * PLAYERS].into_boxed_slice(),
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
            gain: 1.0,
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

    /// Scales the notes that start from now on (1: the set's own level).
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = gain;
    }

    /// The vibrato's depth (0..1, 0 is none) and rate in Hz, for every sounding and new note.
    pub fn set_vibrato(&mut self, depth: f64, hz: f64) {
        if !depth.is_nan() && !hz.is_nan() {
            self.law.vibrato = depth.clamp(0.0, 1.0);
            self.law.vibrato_hz = hz.clamp(0.1, 20.0);
        }
    }

    /// How many players a note is, 1 to 6 (`section_plan`); for the notes that start from now on.
    pub fn set_section(&mut self, players: usize) {
        self.section = players;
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
            self.start(to, now, ATTACK);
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
                    self.start(key, now, ATTACK);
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
                // One note, its players: a key struck again stole the older one.
                for v in self.voices.iter_mut().filter(|v| v.counts_on(key)) {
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

    /// The voice of `player` in the note on `key` that is not letting go: the one the line sounds.
    fn line_voice(&self, key: u8, player: usize) -> Option<usize> {
        (self.voices.iter()).position(|v| v.counts_on(key) && v.player == player && !v.releasing())
    }

    /// The root `player` plays `key` with and its step, if a note struck now has that player.
    pub(crate) fn part(&self, key: u8, player: usize) -> Option<(usize, f64)> {
        let players = &self.plan[usize::from(key)];
        let away =
            |p: usize| players[p].map_or(u8::MAX, |k| self.set.roots[k.root].midi.abs_diff(key));
        let plays = match self.section {
            // The nearer neighbour, the lower one at a tie.
            2 => player == 0 || player == 1 + usize::from(away(2) < away(1)),
            step => player < step.max(1),
        };
        let plan = players[player].filter(|_| plays)?;
        Some((plan.root, plan.ratio * self.tune_ratio))
    }

    /// Moves the line from the note sounding on `from` to `to` with no attack: `to` enters in
    /// its steady part, in phase with `from`, and the two cross-fade on one gliding pitch.
    /// False when nothing sounds on `from` to slur from.
    fn slur(&mut self, from: u8, to: u8, now: u64) -> bool {
        let Some(i) = self.line_voice(from, 0) else {
            return false;
        };
        let transition = Transition::new(
            self.family,
            from,
            to,
            self.strikes[usize::from(to)],
            now,
            &self.law,
        );
        let semitones = self.voices[i].slide();
        // Where `to` must start so both sound the same pitch, and how the line then moves. Passing
        // partials step the pitch themselves, so no glide runs under them; the trombone never
        // glides between positions.
        let gap = f64::from(from) + semitones - f64::from(to);
        let cells = if transition.steps() || transition.no_glide {
            0
        } else {
            self.law.glide_cells
        };
        // The old note glides the whole way by grains and the new one enters then, unbent; or it
        // moves over one grid cell: a jump in one frame ticks.
        let over = cells.max(1);
        for old in (self.voices.iter_mut()).filter(|v| v.counts_on(from) && !v.releasing()) {
            old.set_transition(transition);
            old.set_slide(Slide {
                semitones,
                rate: -gap / f64::from(over),
                cells: over,
            });
        }
        if cells > 0 {
            let at = now + self.law.glide_cells_frames();
            self.pending = Some(Pending {
                at,
                from,
                to,
                transition,
            });
            return true;
        }
        // A jump ends the glide still running: its end would strike the new key again.
        self.pending = None;
        self.cross_fade(from, to, now, transition, false);
        true
    }

    /// Every player of the note on `from` fades out while the players of `to` enter in phase with
    /// it, or attack when there is no note. Each follows the same player of `from`; when `from`
    /// lacks that one (step 2's neighbour changes sides, a root lies too far) a double follows its
    /// original, then a neighbour the other neighbour, and the first player is the last resort.
    /// `glided`: the old note is matched as its grains sound.
    fn cross_fade(&mut self, from: u8, to: u8, now: u64, transition: Transition, glided: bool) {
        let period = self.law.period_frames(f64::from(to));
        let slurs = std::array::from_fn(|p| {
            let (root, step) = self.part(to, p)?;
            let original = p % RECORDINGS;
            let other = (RECORDINGS - original) % RECORDINGS;
            let mut follows = [p, original, other, 0].into_iter();
            let i = follows.find_map(|q| self.line_voice(from, q))?;
            // The old voice fades by its own successor's match, or by this one's without one.
            let followed = self.voices[i].player;
            let leads = followed == p || self.part(to, followed).is_none();
            let new = (root, step, period);
            let channel = (self.breath, self.bend_ratio());
            let old = &mut self.voices[i];
            let (pos, like) = if glided {
                old.phase_match_rendered(&self.set, &self.law, channel, now, new)
            } else {
                (old.phase_match(&self.set, new, now), 1.0)
            };
            // Two waves that do not agree add in power, and the fade follows suit.
            let power = like < POOR_MATCH;
            if glided && leads {
                old.power = power;
            }
            Some(Slur {
                pos,
                slide: Slide::default(),
                transition,
                power,
            })
        });
        for old in (self.voices.iter_mut()).filter(|v| v.counts_on(from) && !v.releasing()) {
            old.steal(self.law.slur_step);
        }
        self.start(to, now, slurs);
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
                    self.start(held, now, ATTACK);
                }
                return;
            }
            None => {
                self.let_go(|v| v.counts_on(p.from));
                return;
            }
            Some(_) => {}
        }
        self.cross_fade(p.from, p.to, now, p.transition, true);
    }

    /// Starts a note, each of its players slurred or (`None`) struck.
    fn start(&mut self, key: u8, now: u64, slurs: [Option<Slur>; PLAYERS]) {
        // A note after silence starts on the bend, with no glide in from where it last was.
        if self.voices.iter().all(|v| !v.active) {
            self.bend_now = self.bend;
        }
        self.steal_key(key);
        let step = self.law.steal_step;
        // A note counts, and is judged, by its first player; it goes with all of them.
        let notes = || (self.voices.iter()).filter(|v| v.counted() && v.player == 0);
        if notes().count() >= MAX_NOTES {
            let quietest = notes()
                .min_by(|a, b| {
                    // A note already letting go goes before a held one.
                    (!a.releasing())
                        .cmp(&!b.releasing())
                        .then(a.level().total_cmp(&b.level()))
                        .then(a.age.cmp(&b.age))
                })
                .map(|v| v.age);
            for v in (self.voices.iter_mut()).filter(|v| v.counted() && Some(v.age) == quietest) {
                v.steal(step);
            }
        }
        let strikes = self.strikes[usize::from(key)];
        self.strikes[usize::from(key)] = strikes.wrapping_add(1);
        self.next_age += 1;
        let parts: [_; PLAYERS] = std::array::from_fn(|p| self.part(key, p));
        let players = parts.iter().flatten().count();
        // Without a section a note has the slots it always had, so it steals as it always did.
        let sections = players > 1 || self.voices.iter().any(|v| v.active && v.player > 0);
        let room = 2 * MAX_NOTES * if sections { PLAYERS } else { 1 };
        let sounding = (0..).zip(parts).filter_map(|(p, part)| Some((p, part?)));
        for ((player, (root, step)), gains) in sounding.zip(GAINS[players - 1]) {
            // A slot that is free, else the one nearest silence, never another of this note's.
            let voices = &self.voices[..room];
            let slot = voices.iter().position(|v| !v.active).unwrap_or_else(|| {
                (0..room)
                    .filter(|&i| voices[i].age != self.next_age)
                    .min_by(|&a, &b| voices[a].level().total_cmp(&voices[b].level()))
                    .unwrap_or(0)
            });
            // Detuned players add in power.
            let gain = (1.0 / players as f32).sqrt() * self.gain;
            // Every player drifts, sways and enters by draws of its own.
            let strikes = strikes ^ (player as u32 % 4) << 30 ^ (player as u32 / 4) << 29;
            let entry = self.law.frames(entry_ms(key, strikes));
            let start = Start {
                key,
                age: self.next_age,
                root,
                step,
                strikes,
                own: self.held[usize::from(key)],
                now,
                slur: slurs[player],
                player,
                gains: gains.map(|g| g * gain),
                delay: if player == 0 { 0 } else { entry },
                like: parts[0].map_or(root, |(first, _)| first),
            };
            let (breath, bend) = (self.breath, self.bend_ratio());
            self.voices[slot].start(start, &self.set, &self.law, breath, bend);
        }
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
