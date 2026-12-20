//! Mechanical noises: the hammer-release noise of a key when its damper falls, and the pedal's
//! down and up noises (Mechanics, 0..1). They play from a pool of their own, so they never
//! take a note's voice and a note never takes theirs; no allocation, no lock: it runs on the
//! audio thread.
//!
//! Which noise starts when is the plan's rule (B2 step 6), read against the source's own
//! SFZ (`trigger=release_key`, no re-pitch, the pedal noises on CC64's two ends):
//! - a release noise starts at a note-off of a held key with the pedal below 0.5, for a key
//!   with a damper (a grand's up to F6, a half damper at F6, still a fall; a harpsichord's on every
//!   key);
//! - the dampers that fall together when the pedal comes up are the pedal-up noise's job;
//! - the pedal's down noise starts when CC64 rises past 0.6, the up noise when it falls past
//!   0.4, so a half pedal hovering at 0.5 starts none;
//! - the level is Mechanics times the release velocity (0 counts as 64), and the set's own
//!   gain carries the source's level, so Mechanics 1 is the level the source plays it at. A
//!   plucked set's release is always at the velocity of 127: full level.

use crate::damper::damper_strength;
use crate::frame_queue::{FrameQueue, Overflow};
use crate::set::{SetNoises, SoundSet};
use crate::width;
use resampling::{cubic_interpolate, PlaybackSource};
use std::sync::Arc;

/// Noise voices sounding at once; the next one fades the oldest.
pub const MAX_VOICES: usize = 16;
/// The release velocity of a sound that ignores it: full level.
const FULL_RELEASE_VELOCITY: f64 = 127.0;
/// The fade of a noise a newer one displaces.
pub const FADE_SECS: f64 = 0.02;
/// MIDI's "not sensed" release velocity, which a note-off of 0 stands for.
pub const DEFAULT_RELEASE_VELOCITY: f64 = 64.0;
/// CC64 past this, rising, is the pedal going down; below `PEDAL_UP_AT`, falling, up.
pub const PEDAL_DOWN_AT: f32 = 0.6;
pub const PEDAL_UP_AT: f32 = 0.4;
/// Release noises follow Width at this share of a mono voice's spread: a modest one.
const SPREAD_SHARE: f32 = 0.5;

/// The linear level of a release at `velocity` (MIDI scale; below 1 counts as 64): linear in
/// the velocity, 1 at 127.
pub(crate) fn release_level(velocity: f64) -> f32 {
    let v = if velocity < 1.0 {
        DEFAULT_RELEASE_VELOCITY
    } else {
        velocity.min(127.0)
    };
    (v / 127.0) as f32
}

/// A release noise waiting for its frame: starting at the frame the block is cut on, in the
/// order of the frames, keeps the voices' sum the same bits whichever way blocks are cut.
#[derive(Clone, Copy, Default)]
struct Pending {
    sample: usize,
    level: f32,
    pan: (f32, f32),
}

/// A full queue (more note-offs inside one block than keys) drops the newest: the sixteen
/// voices could not sound it anyway.
const QUEUE_CAPACITY: usize = 128;

#[derive(Clone, Copy)]
struct NoiseVoice {
    active: bool,
    /// Into `SetNoises::samples`.
    sample: usize,
    pos: f64,
    gain: (f32, f32),
    fading: bool,
    fade: f32,
    age: u64,
}

impl NoiseVoice {
    const IDLE: NoiseVoice = NoiseVoice {
        active: false,
        sample: 0,
        pos: 0.0,
        gain: (0.0, 0.0),
        fading: false,
        fade: 1.0,
        age: 0,
    };
}

pub struct NoiseBank {
    set: Arc<SoundSet>,
    /// Per key, the sample its release noise plays: the nearest recorded key's.
    pub(crate) release_of: [Option<usize>; 128],
    voices: Box<[NoiseVoice]>,
    queue: FrameQueue<Pending, QUEUE_CAPACITY>,
    /// Which keys the player holds, so a note-off with no note-on starts nothing.
    held: [bool; 128],
    /// The noise gain Mechanics sets (`set_mechanics`); 0 starts no noise at all.
    mechanics: f32,
    /// Whether a pedal move starts a noise; the key-release noises are not affected.
    pedal_noises: bool,
    /// The pedal's hysteresis state: down since it rose past `PEDAL_DOWN_AT`.
    pedal_is_down: bool,
    /// Pedal takes started so far, to alternate them.
    downs: usize,
    ups: usize,
    next_age: u64,
    step: f64,
    fade_step: f32,
}

impl NoiseBank {
    /// `None` for a set without noises: the engine then plays none and does no work for them.
    pub(crate) fn new(set: &Arc<SoundSet>, sample_rate: f64) -> Option<Self> {
        let noises = set.noises.as_ref()?;
        let mut release_of = [None; 128];
        for (key, slot) in release_of.iter_mut().enumerate() {
            // The nearest recorded key; the lower of two equally near.
            *slot = noises
                .release
                .iter()
                .min_by_key(|(midi, _)| (usize::from(*midi).abs_diff(key), *midi))
                .map(|&(_, sample)| sample);
        }
        Some(Self {
            set: set.clone(),
            release_of,
            voices: vec![NoiseVoice::IDLE; 2 * MAX_VOICES].into_boxed_slice(),
            queue: FrameQueue::new(Overflow::Drop),
            held: [false; 128],
            mechanics: 0.0,
            pedal_noises: true,
            pedal_is_down: false,
            downs: 0,
            ups: 0,
            next_age: 0,
            step: f64::from(noises.sample_rate) / sample_rate,
            fade_step: 1.0 / (FADE_SECS * sample_rate).round().max(1.0) as f32,
        })
    }

    fn noises(&self) -> &SetNoises {
        self.set
            .noises
            .as_ref()
            .expect("a bank exists for a set with noises")
    }

    pub(crate) fn set_mechanics(&mut self, mechanics: f64) {
        // 4 * m^2: Mechanics 1 is 12 dB over the source's level, the default 0.3 about as before.
        let m = mechanics.clamp(0.0, 1.0) as f32;
        self.mechanics = 4.0 * m * m;
    }

    /// Noises sounding, a fading one not counted.
    pub(crate) fn sounding(&self) -> usize {
        self.voices.iter().filter(|v| v.active && !v.fading).count()
    }

    /// Noise voices still in a slot, a fading one included.
    #[cfg(test)]
    pub(crate) fn slots_in_use(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// Nothing sounds and nothing waits for its frame.
    pub(crate) fn is_idle(&self) -> bool {
        self.queue.is_empty() && !self.voices.iter().any(|v| v.active)
    }

    pub(crate) fn key_down(&mut self, key: u8) {
        self.held[usize::from(key)] = true;
    }

    /// The key comes up at the absolute `frame` with the pedal at `pedal` there: a held key
    /// with a damper and no pedal under it makes its release noise. Calls come in frame order.
    pub(crate) fn key_up(&mut self, key: u8, velocity: f64, frame: u64, pedal: f32, width: f32) {
        let was_held = std::mem::replace(&mut self.held[usize::from(key)], false);
        let kind = self.set.kind;
        if !was_held || damper_strength(kind, key) == 0.0 || pedal >= 0.5 || self.mechanics == 0.0 {
            return;
        }
        let velocity = if kind.plucked() {
            FULL_RELEASE_VELOCITY
        } else {
            velocity
        };
        let Some(sample) = self.release_of[usize::from(key)] else {
            return;
        };
        let pan = width::pan_gains(width::key_position(key), SPREAD_SHARE * width);
        let level = self.mechanics * release_level(velocity) * self.noises().samples[sample].gain;
        self.queue.push(frame, Pending { sample, level, pan });
    }

    /// The frame of the next release noise waiting.
    pub(crate) fn next_event(&self) -> Option<u64> {
        self.queue.next_frame()
    }

    /// Starts the release noises whose frame is `now` or past.
    pub(crate) fn start_due(&mut self, now: u64) {
        while let Some((_, p)) = self.queue.pop_before(now + 1) {
            self.start(p.sample, p.level, p.pan);
        }
    }

    pub(crate) fn set_pedal_noises(&mut self, on: bool) {
        self.pedal_noises = on;
    }

    /// The pedal now stands at `value`, at the frame the next render stretch begins.
    pub(crate) fn pedal(&mut self, value: f32) {
        let crossed_down = !self.pedal_is_down && value > PEDAL_DOWN_AT;
        let crossed_up = self.pedal_is_down && value < PEDAL_UP_AT;
        if !(crossed_down || crossed_up) {
            return;
        }
        self.pedal_is_down = crossed_down;
        if self.mechanics == 0.0 || !self.pedal_noises {
            return;
        }
        let noises = self
            .set
            .noises
            .as_ref()
            .expect("a bank exists for a set with noises");
        let (takes, count) = if crossed_down {
            (&noises.pedal_down, &mut self.downs)
        } else {
            (&noises.pedal_up, &mut self.ups)
        };
        if takes.is_empty() {
            return;
        }
        let sample = takes[*count % takes.len()];
        *count += 1;
        let level = self.mechanics * noises.samples[sample].gain;
        self.start(sample, level, (1.0, 1.0));
    }

    fn start(&mut self, sample: usize, level: f32, pan: (f32, f32)) {
        if self.sounding() >= MAX_VOICES {
            if let Some(oldest) = self
                .voices
                .iter_mut()
                .filter(|v| v.active && !v.fading)
                .min_by_key(|v| v.age)
            {
                oldest.fading = true;
            }
        }
        let slot = self
            .voices
            .iter()
            .position(|v| !v.active)
            .unwrap_or_else(|| {
                // Every slot is fading: the one furthest through its fade goes.
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.fade.total_cmp(&b.fade))
                    .map_or(0, |(i, _)| i)
            });
        self.voices[slot] = NoiseVoice {
            active: true,
            sample,
            pos: 0.0,
            gain: (level * pan.0, level * pan.1),
            fading: false,
            fade: 1.0,
            age: self.next_age,
        };
        self.next_age += 1;
    }

    /// Adds the next `left.len()` frames of every sounding noise.
    pub(crate) fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let step = self.step;
        let fade_step = self.fade_step;
        let samples = &self.set.noises.as_ref().expect("a bank has noises").samples;
        for v in self.voices.iter_mut().filter(|v| v.active) {
            let source = samples[v.sample].source();
            let len = source.len() as i64;
            for i in 0..n {
                if v.fading {
                    v.fade -= fade_step;
                    if v.fade <= 0.0 {
                        v.active = false;
                        break;
                    }
                }
                if v.pos.floor() as i64 > len {
                    v.active = false;
                    break;
                }
                let s = cubic_interpolate(&source, v.pos, None) * v.fade;
                left[i] += s * v.gain.0;
                right[i] += s * v.gain.1;
                v.pos += step;
            }
        }
    }

    /// Silences every noise and restores the start-up state; Mechanics is a parameter and stays.
    pub(crate) fn reset(&mut self) {
        self.voices.fill(NoiseVoice::IDLE);
        self.queue.clear();
        self.held = [false; 128];
        self.pedal_is_down = false;
        self.downs = 0;
        self.ups = 0;
        self.next_age = 0;
    }
}
