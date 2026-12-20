//! The piano ringing with itself: the `string_resonance` bank fed by the sounding voices, its
//! strings freed by the sustain pedal, by held keys and by the sostenuto pedal. Also the
//! sostenuto pedal (CC66), which the voices do not own, and the key-held table.
//!
//! Everything that changes a string's state is an event on an absolute frame (the sostenuto
//! lane, key presses) or lands on the grid (a voice beginning or ending), so a block cut
//! anywhere renders the same samples. No allocation, lock or system call after `new`.

use crate::damper::{damper_strength, PedalLane, LOWEST_KEY};
use crate::frame_queue::{FrameQueue, Overflow};
use crate::grid::GRID_LEN;
use crate::keymap;
use crate::manifest::SetKind;
use crate::set::SoundSet;
use crate::voice::Voice;
use string_resonance::{Bank, KEYS};

/// The mid sum of the voices is fed at this gain, times `TOP_BOOST` at Resonance 1 (the gain
/// follows the square of the level, so the knob's lower half stays gentle). Set so the worst
/// case, a pedalled chord of partials sitting exactly on the strings, rings at -4 dB re the
/// dry sum at Resonance 1, inside the -3 band (`resonance_tests`); real fortissimo chords measure about 5 dB lower.
/// Nothing feeds back: the bank only reads the voices and adds to the output, so the gain
/// cannot run away.
pub const FEED_GAIN: f32 = 0.8;
/// Resonance 1 feeds 10 dB more than the first law's top did.
const TOP_BOOST: f32 = 3.16;
/// Sostenuto counts as down from here.
const DOWN: f32 = 0.5;
/// How far a fully pressed soft pedal lowers a note: level and tilt in dB, velocity in MIDI
/// units (0.1 of the 127).
pub const SOFT_LEVEL_DB: f64 = -3.0;
pub const SOFT_TILT_DB: f64 = -3.0;
pub const SOFT_VELOCITY: f64 = 12.7;
/// Key presses and releases waiting for their frame; a full queue applies the newest at once
/// (out of order, but a dropped release would leave a key held for good).
const KEY_EVENTS: usize = 1024;

/// The pitch each string rings at: equal temperament times the set's stretch, plus Tune.
fn tuning(set: &SoundSet, tune_cents: f64) -> [f32; KEYS] {
    let mut tuning = string_resonance::equal_temperament(440.0);
    for (k, hz) in tuning.iter_mut().enumerate() {
        let key = f64::from(LOWEST_KEY) + k as f64;
        *hz *= ((keymap::stretch_cents(set, key) + tune_cents) / 1200.0).exp2() as f32;
    }
    tuning
}

#[derive(Clone, Copy, Default)]
struct KeyEvent {
    key: u8,
    down: bool,
}

pub struct Resonance {
    bank: Bank,
    kind: SetKind,
    /// Resonance, 0..1; 0 never feeds the bank.
    level: f32,
    held: [bool; 128],
    caught: [bool; 128],
    sounding: [bool; 128],
    sostenuto: f32,
    sost_lane: PedalLane,
    keys: FrameQueue<KeyEvent, KEY_EVENTS>,
    key_last: u64,
    input: [f32; GRID_LEN],
}

/// How damped the string of `key` is (0 free, 1 fully damped): free while the key is held or
/// caught, else the key's damper strength, less what the pedal lifts.
pub(crate) fn string_damping(kind: SetKind, key: u8, free: bool, pedal: f32) -> f32 {
    if free {
        0.0
    } else {
        damper_strength(kind, key) as f32 * (1.0 - pedal.clamp(0.0, 1.0))
    }
}

impl Resonance {
    pub(crate) fn new(set: &SoundSet, sample_rate: f64) -> Self {
        Self {
            bank: Bank::new(sample_rate as f32, &tuning(set, 0.0)),
            kind: set.kind,
            level: 0.0,
            held: [false; 128],
            caught: [false; 128],
            sounding: [false; 128],
            sostenuto: 0.0,
            sost_lane: PedalLane::new(),
            keys: FrameQueue::new(Overflow::Reject),
            key_last: 0,
            input: [0.0; GRID_LEN],
        }
    }

    /// Retunes the strings for Tune at `cents` (see `Bank::set_tuning`).
    pub(crate) fn set_tune_cents(&mut self, set: &SoundSet, cents: f64) {
        self.bank.set_tuning(&tuning(set, cents));
    }

    /// Resonance (0..1): the feed level (its gain goes with the square), and the T60 scale 0.5..1.5 (1.0 at the default 0.5).
    /// 0 stops feeding; strings already ringing die out at the shortest T60, not in one frame.
    pub(crate) fn set_level(&mut self, level: f32) {
        self.level = level.clamp(0.0, 1.0);
        self.bank.set_t60_scale(0.5 + self.level);
    }

    /// The bank's own spread by key position, 0 (mono) to 1.
    pub(crate) fn set_width(&mut self, width: f32) {
        self.bank.set_width(width);
    }

    /// Whether the bank takes part at all.
    pub(crate) fn enabled(&self) -> bool {
        self.level > 0.0
    }

    pub(crate) fn is_asleep(&self) -> bool {
        self.bank.is_asleep()
    }

    /// Back to the start-up state; Resonance stays.
    pub(crate) fn reset(&mut self) {
        self.bank.reset();
        self.held = [false; 128];
        self.caught = [false; 128];
        self.sounding = [false; 128];
        self.sostenuto = 0.0;
        self.sost_lane.clear();
        self.keys.clear();
        self.key_last = 0;
    }

    /// A key goes down or up at absolute `frame`.
    pub(crate) fn push_key(&mut self, frame: u64, key: u8, down: bool) {
        let frame = frame.max(self.key_last);
        self.key_last = frame;
        if let Some(e) = self.keys.push(frame, KeyEvent { key, down }) {
            self.apply_key(e.key, e.down);
        }
    }

    pub(crate) fn push_sostenuto(&mut self, frame: u64, value: f32) {
        self.sost_lane.push(frame, value);
    }

    /// Makes the pedal events due before `end` visible.
    pub(crate) fn close_until(&mut self, end: u64) {
        self.sost_lane.close_until(end);
    }

    /// The frame of the next waiting event of this module's lanes.
    pub(crate) fn next_event(&self) -> Option<u64> {
        [self.sost_lane.next_frame(), self.keys.next_frame()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Applies every event at or before `now`, key events before the sostenuto that shares a
    /// frame with them (a key struck as the pedal goes down is caught).
    pub(crate) fn apply_due(&mut self, now: u64) {
        loop {
            let key = self.keys.next_frame();
            let sost = self.sost_lane.next_frame();
            if key.is_some_and(|k| k <= now && sost.is_none_or(|s| k <= s)) {
                if let Some((_, e)) = self.keys.pop() {
                    self.apply_key(e.key, e.down);
                }
            } else if let Some((_, v)) = self.sost_lane.pop_before(now + 1) {
                self.apply_sostenuto(v);
            } else {
                break;
            }
        }
    }

    fn apply_key(&mut self, key: u8, down: bool) {
        if let Some(h) = self.held.get_mut(usize::from(key)) {
            *h = down;
        }
    }

    fn apply_sostenuto(&mut self, value: f32) {
        let was = self.sostenuto >= DOWN;
        self.sostenuto = value;
        let now = value >= DOWN;
        if now && !was {
            self.caught = self.held;
        } else if !now {
            self.caught = [false; 128];
        }
    }

    /// The sostenuto events a block up to `end` leaves after coalescing (drained).
    #[cfg(test)]
    pub(crate) fn coalesced_events(&mut self, end: u64) -> usize {
        self.close_until(end);
        std::iter::from_fn(|| self.sost_lane.pop_before(u64::MAX)).count()
    }

    /// Sets every string's damper and skip from the pedal (as applied), the held and caught
    /// keys and the voices that have begun.
    pub(crate) fn refresh(&mut self, voices: &[Voice], pedal: f32) {
        self.sounding = [false; 128];
        for v in voices.iter().filter(|v| v.active && v.has_begun()) {
            self.sounding[usize::from(v.key)] = true;
        }
        for k in 0..KEYS {
            let key = usize::from(LOWEST_KEY) + k;
            let free = self.held[key] || self.caught[key];
            self.bank
                .set_damped(k, string_damping(self.kind, key as u8, free, pedal));
            self.bank.set_skip(k, self.sounding[key]);
        }
    }

    /// Whether a segment needs the bank: the bank still rings (even at level 0, where it is
    /// fed nothing), or Resonance is on and something sounds.
    pub(crate) fn wants_grid(&self, voices: &[Voice]) -> bool {
        !self.bank.is_asleep() || (self.enabled() && voices.iter().any(|v| v.active))
    }

    /// Feeds the voices' mid sum in `left`/`right` (at most one grid cell, voices only so far)
    /// to the bank and adds its output to them.
    pub(crate) fn feed(&mut self, left: &mut [f32], right: &mut [f32]) {
        let gain = 0.5 * FEED_GAIN * TOP_BOOST * self.level * self.level;
        let n = left.len();
        for ((u, &l), &r) in self.input[..n].iter_mut().zip(&*left).zip(&*right) {
            *u = (l + r) * gain;
        }
        self.bank.process(&self.input[..n], left, right);
    }
}
