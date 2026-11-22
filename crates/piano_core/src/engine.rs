//! The piano engine: notes in, stereo out. A note is one voice, or two where its velocity falls
//! between two velocity layers (the morph, `morph.rs`); the nearest root is re-pitched, the
//! level comes from the Touch law. Every array is sized in `new`; `note_on`, `note_off` and
//! `render` allocate nothing and take no lock.

use crate::brightness;
use crate::keymap::{self, KeyPlan};
use crate::levels;
use crate::morph::{self, Part, MAX_BLEND_PAIRS};
use crate::set::SoundSet;
use crate::touch;
use crate::voice::{Pair, Start, Voice};
use biquad::BiquadCoeffs;
use decibel::db_to_gain_f64;
use std::sync::Arc;

/// The most notes the engine can hold at once.
pub const MAX_POLYPHONY: usize = 128;

/// The limits fixed when the engine is built. A deterministic cap, never a measured one, so an
/// export renders what the live session played.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    /// Notes sounding at once; the next one steals.
    pub polyphony: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Self { polyphony: 64 }
    }
}

pub struct Engine {
    set: Arc<SoundSet>,
    keys: [KeyPlan; 128],
    /// Per root and layer (root-major) the factor that equalises a root's layers.
    trims: Box<[f32]>,
    tilts: brightness::Tilts,
    /// Twice the polyphony and room for every blend pair's second voice: a stolen voice keeps
    /// its slot for its fade while the new note takes another.
    voices: Box<[Voice]>,
    polyphony: usize,
    fade_frames: usize,
    touch: f64,
    /// -1..=1: moves the morph position along the layers (brighter above 0).
    tone: f64,
    /// How long the two voices of a blend sound before the farther fades out: 0 never pairs,
    /// infinity keeps the pair for the whole note.
    blend_secs: f64,
    sample_rate: f64,
    blend_fade_frames: usize,
    centres: Box<[u8]>,
    /// The tilt's corner filter at the host's rate.
    high_pass: BiquadCoeffs,
    next_age: u64,
}

/// The default `blend_secs`: the blend lasts through the strike, where the ear judges a
/// velocity layer, and ends before two unrelated takes' partial phases comb the sound.
pub const DEFAULT_BLEND_SECS: f64 = 0.3;

impl Engine {
    pub fn new(set: Arc<SoundSet>, caps: Caps, sample_rate: f64) -> Self {
        let polyphony = caps.polyphony.clamp(1, MAX_POLYPHONY);
        let pairs = MAX_BLEND_PAIRS.min(polyphony);
        Self {
            keys: keymap::plan(&set, sample_rate),
            trims: levels::layer_trims(&set),
            tilts: brightness::Tilts::measure(&set),
            centres: set.layers.iter().map(|l| l.velocity_centre).collect(),
            set,
            voices: vec![Voice::idle(); polyphony * 2 + pairs].into_boxed_slice(),
            polyphony,
            fade_frames: (resampling::STEAL_FADE_SECS as f64 * sample_rate).round() as usize,
            touch: touch::TOUCH_DEFAULT,
            tone: 0.0,
            blend_secs: DEFAULT_BLEND_SECS,
            sample_rate,
            blend_fade_frames: (morph::BLEND_FADE_SECS * sample_rate).round() as usize,
            high_pass: BiquadCoeffs::first_order(true, morph::TILT_CORNER_HZ, sample_rate as f32),
            next_age: 0,
        }
    }

    /// Touch (0..1) for the notes that start from now on.
    pub fn set_touch(&mut self, touch: f64) {
        self.touch = touch.clamp(0.0, 1.0);
    }

    /// Tone (-1..=1) for the notes that start from now on: positive plays the brighter layers
    /// and tilt for a velocity, by a quarter of the layer range at 1.
    pub fn set_tone(&mut self, tone: f64) {
        self.tone = tone.clamp(-1.0, 1.0);
    }

    /// How long, from now on, a note between two layers sounds both before the farther fades
    /// out over 150 ms: 0 plays the nearer layer alone (with the tilt), infinity keeps both
    /// for the whole note.
    pub fn set_blend_secs(&mut self, secs: f64) {
        self.blend_secs = secs.max(0.0);
    }

    /// Notes that count against the polyphony (a blend's second voice is part of its note).
    pub fn active_voices(&self) -> usize {
        self.voices
            .iter()
            .filter(|v| v.active && !v.stolen && !v.far)
            .count()
    }

    /// The voices sounding for `key` (two for a blend pair).
    pub fn voices_of(&self, key: u8) -> usize {
        self.voices
            .iter()
            .filter(|v| v.active && !v.stolen && v.key == key)
            .count()
    }

    /// Blend pairs with both voices still sounding.
    pub fn blend_pairs(&self) -> usize {
        self.voices
            .iter()
            .filter(|v| v.active && !v.stolen && v.far)
            .count()
    }

    /// Whether `key` has a note that has not been stolen (a released one still fading counts).
    pub fn is_sounding(&self, key: u8) -> bool {
        self.voices
            .iter()
            .any(|v| v.active && !v.stolen && v.key == key)
    }

    /// Starts a note at `frame` of the next `render` block (a frame past the block waits).
    /// `velocity` is on MIDI's scale, 1..=127, fractions allowed.
    pub fn note_on(&mut self, key: u8, velocity: f64, frame: usize) {
        if key > 127 {
            return;
        }
        if self.active_voices() >= self.polyphony {
            self.steal(frame);
        }
        let plan = self.keys[usize::from(key)];
        let x = morph::position(&self.centres, velocity, self.tone);
        let morph = morph::plan(x, self.tilts.gaps(plan.root));
        let samples = &self.set.roots[plan.root].samples;
        // Two layers that are one file blend into themselves (+3 dB, no timbre change): one
        // voice and no tilt, as there is nothing to bridge.
        let shared = morph.far.is_some_and(|far| {
            Arc::ptr_eq(&samples[morph.near.layer].audio, &samples[far.layer].audio)
        });
        let far = morph
            .far
            .filter(|_| !shared && self.blend_secs > 0.0 && self.blend_pairs() < MAX_BLEND_PAIRS);
        let near = match far {
            Some(_) => morph.near,
            None if shared => Part {
                tilt_db: 0.0,
                ..morph.alone()
            },
            None => morph.alone(),
        };
        let wait = if self.blend_secs.is_finite() {
            (self.blend_secs * self.sample_rate).round() as u64
        } else {
            u64::MAX
        };
        let fade_frames = self.blend_fade_frames;
        let coherence = far.map_or(0.0, |f| {
            self.tilts
                .coherence(plan.root, f.layer.min(morph.near.layer))
        });
        let pair = |is_far: bool| {
            far.map(|f| Pair {
                far: is_far,
                angle: f.weight.asin() as f32,
                coherence,
                wait,
                fade_frames,
            })
        };
        let age = self.next_age;
        self.next_age += 1;
        let slot = self.free_slot().unwrap_or(0);
        self.start_voice(slot, key, plan, near, pair(false), age, velocity, frame);
        if let Some(far) = far {
            if let Some(slot) = self.free_slot() {
                self.start_voice(slot, key, plan, far, pair(true), age, velocity, frame);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_voice(
        &mut self,
        slot: usize,
        key: u8,
        plan: KeyPlan,
        part: Part,
        pair: Option<Pair>,
        age: u64,
        velocity: f64,
        frame: usize,
    ) {
        let sample = &self.set.roots[plan.root].samples[part.layer];
        let voice = &mut self.voices[slot];
        voice.key = key;
        voice.root = plan.root;
        voice.layer = part.layer;
        voice.gain = touch::level(velocity, self.touch)
            * sample.gain
            * self.trims[plan.root * self.set.layers.len() + part.layer]
            * self.tilts.level_keep(plan.root, part.layer, part.tilt_db);
        voice.age = age;
        voice.start(Start {
            pos: f64::from(self.set.pre_roll_frames),
            step: plan.ratio,
            start_in: frame,
            fade_frames: self.fade_frames,
            tilt: (db_to_gain_f64(part.tilt_db) - 1.0) as f32,
            high_pass: self.high_pass,
            pair,
        });
    }

    /// Releases the notes of `key` at `frame` of the next block: they fade out over the steal
    /// fade (the damper's own curve is a later unit).
    pub fn note_off(&mut self, key: u8, frame: usize) {
        for v in self.voices.iter_mut() {
            if v.active && !v.stolen && v.key == key {
                v.release(frame);
            }
        }
    }

    /// Fades the quietest note out at `frame` (the oldest of equally quiet ones) and stops
    /// counting it, so the new note has a place.
    fn steal(&mut self, frame: usize) {
        let victim = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.active && !v.stolen && !v.far)
            .min_by(|(_, a), (_, b)| a.level().total_cmp(&b.level()).then(a.age.cmp(&b.age)))
            .map(|(_, v)| v.age);
        // A note's voices share its age: a blend pair goes together.
        if let Some(age) = victim {
            for v in self.voices.iter_mut().filter(|v| v.active && v.age == age) {
                v.stolen = true;
                v.release(frame);
            }
        }
    }

    /// A free slot; with none (more steals inside one fade than the polyphony), the stolen
    /// voice furthest through its fade is cut; `None` when there is no stolen voice either.
    fn free_slot(&self) -> Option<usize> {
        self.voices.iter().position(|v| !v.active).or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.stolen)
                .min_by(|(_, a), (_, b)| a.level().total_cmp(&b.level()))
                .map(|(i, _)| i)
        })
    }

    /// Writes the next `left.len()` frames (both buffers the same length), replacing what
    /// they held.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.0);
        right.fill(0.0);
        for v in self.voices.iter_mut().filter(|v| v.active) {
            v.render(&self.set.roots[v.root].samples[v.layer], left, right);
        }
    }

    /// Silences every note and restores the start-up state (Touch is a parameter and stays).
    pub fn reset(&mut self) {
        self.voices.fill(Voice::idle());
        self.next_age = 0;
    }
}
