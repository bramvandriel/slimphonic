//! The piano ringing with itself: the `string_resonance` bank fed by the sounding voices, its
//! strings freed by the sustain pedal, by held keys and by the sostenuto pedal. Also the two
//! pedals the voices do not own, sostenuto (CC66) and soft (CC67), and the key-held table.
//!
//! Everything that changes a string's state is an event on an absolute frame (pedal lanes, key
//! presses) or lands on a fixed 32-frame grid (a voice beginning or ending), so a block cut
//! anywhere renders the same samples. No allocation, lock or system call after `new`.

use crate::damper::{PedalLane, HIGHEST_DAMPED_KEY, LOWEST_KEY};
use crate::keymap;
use crate::set::SoundSet;
use crate::voice::Voice;
use string_resonance::{Bank, KEYS};

/// Frames between looks at which voices sound, the same as the bank's own housekeeping grid.
pub const GRID: u64 = 32;
/// The mid sum of the voices is fed at this gain at Resonance 1 (Resonance scales it
/// linearly). Set so the worst case, a pedalled chord of partials sitting exactly on the
/// strings, rings at -14 dB re the dry sum at Resonance 1, inside the -12 band (`resonance_tests`); real
/// fortissimo chords measure about 5 dB lower.
pub const FEED_GAIN: f32 = 0.8;
/// Sostenuto and soft count as down from here.
const DOWN: f32 = 0.5;
/// How far a fully pressed soft pedal lowers a note: level and tilt in dB, velocity in MIDI
/// units (0.1 of the 127).
pub const SOFT_LEVEL_DB: f64 = -3.0;
pub const SOFT_TILT_DB: f64 = -3.0;
pub const SOFT_VELOCITY: f64 = 12.7;
/// Key presses and releases waiting for their frame; a full queue applies the newest at once.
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

#[derive(Clone, Copy)]
struct KeyEvent {
    frame: u64,
    key: u8,
    down: bool,
}

pub struct Resonance {
    bank: Bank,
    /// Resonance, 0..1; 0 never feeds the bank.
    level: f32,
    held: [bool; 128],
    caught: [bool; 128],
    sounding: [bool; 128],
    sostenuto: f32,
    sost_lane: PedalLane,
    soft: f32,
    soft_lane: PedalLane,
    keys: Box<[KeyEvent]>,
    key_head: usize,
    key_len: usize,
    key_last: u64,
    input: [f32; GRID as usize],
}

impl Resonance {
    pub fn new(set: &SoundSet, sample_rate: f64) -> Self {
        Self {
            bank: Bank::new(sample_rate as f32, &tuning(set, 0.0)),
            level: 0.0,
            held: [false; 128],
            caught: [false; 128],
            sounding: [false; 128],
            sostenuto: 0.0,
            sost_lane: PedalLane::new(),
            soft: 0.0,
            soft_lane: PedalLane::new(),
            keys: vec![
                KeyEvent {
                    frame: 0,
                    key: 0,
                    down: false
                };
                KEY_EVENTS
            ]
            .into_boxed_slice(),
            key_head: 0,
            key_len: 0,
            key_last: 0,
            input: [0.0; GRID as usize],
        }
    }

    /// Retunes the strings for Tune at `cents` (see `Bank::set_tuning`).
    pub fn set_tune_cents(&mut self, set: &SoundSet, cents: f64) {
        self.bank.set_tuning(&tuning(set, cents));
    }

    /// Resonance (0..1): the feed level, and the T60 scale 0.5..1.5 (1.0 at the default 0.5).
    /// 0 stops feeding and silences the bank.
    pub fn set_level(&mut self, level: f32) {
        self.level = level.clamp(0.0, 1.0);
        self.bank.set_t60_scale(0.5 + self.level);
        if self.level == 0.0 {
            self.bank.reset();
        }
    }

    /// The bank's own spread by key position, 0 (mono) to 1.
    pub fn set_width(&mut self, width: f32) {
        self.bank.set_width(width);
    }

    /// Whether the bank takes part at all.
    pub fn enabled(&self) -> bool {
        self.level > 0.0
    }

    pub fn is_asleep(&self) -> bool {
        self.bank.is_asleep()
    }

    /// Back to the start-up state; Resonance stays.
    pub fn reset(&mut self) {
        self.bank.reset();
        self.held = [false; 128];
        self.caught = [false; 128];
        self.sounding = [false; 128];
        self.sostenuto = 0.0;
        self.sost_lane.clear();
        self.soft = 0.0;
        self.soft_lane.clear();
        self.key_head = 0;
        self.key_len = 0;
        self.key_last = 0;
    }

    /// A key goes down or up at absolute `frame`.
    pub fn push_key(&mut self, frame: u64, key: u8, down: bool) {
        let frame = frame.max(self.key_last);
        self.key_last = frame;
        if self.key_len == self.keys.len() {
            self.apply_key(key, down);
            return;
        }
        let at = (self.key_head + self.key_len) % self.keys.len();
        self.keys[at] = KeyEvent { frame, key, down };
        self.key_len += 1;
    }

    pub fn push_sostenuto(&mut self, frame: u64, value: f32) {
        self.sost_lane.push(frame, value);
    }

    pub fn push_soft(&mut self, frame: u64, value: f32) {
        self.soft_lane.push(frame, value);
    }

    /// Makes the pedal events due before `end` visible.
    pub fn close_until(&mut self, end: u64) {
        self.sost_lane.close_until(end);
        self.soft_lane.close_until(end);
    }

    /// The frame of the next waiting event of this module's lanes.
    pub fn next_event(&self) -> Option<u64> {
        let key = (self.key_len > 0).then(|| self.keys[self.key_head].frame);
        [
            self.sost_lane.next_frame(),
            self.soft_lane.next_frame(),
            key,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Applies every event at or before `now`, key events before the sostenuto that shares a
    /// frame with them (a key struck as the pedal goes down is caught).
    pub fn apply_due(&mut self, now: u64) {
        loop {
            let key = (self.key_len > 0).then(|| self.keys[self.key_head].frame);
            let sost = self.sost_lane.next_frame();
            if key.is_some_and(|k| k <= now && sost.is_none_or(|s| k <= s)) {
                let e = self.keys[self.key_head];
                self.key_head = (self.key_head + 1) % self.keys.len();
                self.key_len -= 1;
                self.apply_key(e.key, e.down);
            } else if let Some((_, v)) = self.sost_lane.pop_before(now + 1) {
                self.apply_sostenuto(v);
            } else {
                break;
            }
        }
        while let Some((_, v)) = self.soft_lane.pop_before(now + 1) {
            self.soft = v;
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

    /// The sostenuto and soft events a block up to `end` leaves after coalescing (drained).
    #[cfg(test)]
    pub(crate) fn coalesced_events(&mut self, end: u64) -> (usize, usize) {
        self.close_until(end);
        let drain = |lane: &mut PedalLane| std::iter::from_fn(|| lane.pop_before(u64::MAX)).count();
        (drain(&mut self.sost_lane), drain(&mut self.soft_lane))
    }

    /// The soft pedal (0..1) as it stands at absolute `frame`, events not yet applied included.
    pub fn soft_at(&self, frame: u64) -> f32 {
        self.soft_lane.value_at(frame, self.soft)
    }

    /// Sets every string's damper and skip from the pedal (as applied), the held and caught
    /// keys and the voices that have begun.
    pub fn refresh(&mut self, voices: &[Voice], pedal: f32) {
        self.sounding = [false; 128];
        for v in voices.iter().filter(|v| v.active && v.has_begun()) {
            self.sounding[usize::from(v.key)] = true;
        }
        for k in 0..KEYS {
            let key = usize::from(LOWEST_KEY) + k;
            let free = self.held[key] || self.caught[key] || key > usize::from(HIGHEST_DAMPED_KEY);
            self.bank.set_damped(
                k,
                if free {
                    0.0
                } else {
                    1.0 - pedal.clamp(0.0, 1.0)
                },
            );
            self.bank.set_skip(k, self.sounding[key]);
        }
    }

    /// Whether a segment needs the bank: something sounds or the bank still rings.
    pub fn wants_grid(&self, voices: &[Voice]) -> bool {
        self.enabled() && (!self.bank.is_asleep() || voices.iter().any(|v| v.active))
    }

    /// Feeds the voices' mid sum in `left`/`right` (at most `GRID` frames, voices only so far)
    /// to the bank and adds its output to them.
    pub fn feed(&mut self, left: &mut [f32], right: &mut [f32]) {
        let gain = 0.5 * FEED_GAIN * self.level;
        let n = left.len();
        for ((u, &l), &r) in self.input[..n].iter_mut().zip(&*left).zip(&*right) {
            *u = (l + r) * gain;
        }
        self.bank.process(&self.input[..n], left, right);
    }
}
