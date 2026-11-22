//! The piano engine: notes in, stereo out. One voice per note, one velocity layer per note,
//! the nearest root re-pitched, the level from the Touch law. Every array is sized in `new`;
//! `note_on`, `note_off` and `render` allocate nothing and take no lock.

use crate::keymap::{self, KeyPlan};
use crate::levels;
use crate::set::SoundSet;
use crate::touch;
use crate::voice::Voice;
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
    /// Twice the polyphony: a stolen voice keeps its slot for its fade while the new note
    /// takes another.
    voices: Box<[Voice]>,
    polyphony: usize,
    fade_frames: usize,
    touch: f64,
    next_age: u64,
}

impl Engine {
    pub fn new(set: Arc<SoundSet>, caps: Caps, sample_rate: f64) -> Self {
        let polyphony = caps.polyphony.clamp(1, MAX_POLYPHONY);
        Self {
            keys: keymap::plan(&set, sample_rate),
            trims: levels::layer_trims(&set),
            set,
            voices: vec![Voice::idle(); polyphony * 2].into_boxed_slice(),
            polyphony,
            fade_frames: (resampling::STEAL_FADE_SECS as f64 * sample_rate).round() as usize,
            touch: touch::TOUCH_DEFAULT,
            next_age: 0,
        }
    }

    /// Touch (0..1) for the notes that start from now on.
    pub fn set_touch(&mut self, touch: f64) {
        self.touch = touch.clamp(0.0, 1.0);
    }

    /// Notes that count against the polyphony.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active && !v.stolen).count()
    }

    /// Whether `key` has a note that has not been stolen (a released one still fading counts).
    pub fn is_sounding(&self, key: u8) -> bool {
        self.voices
            .iter()
            .any(|v| v.active && !v.stolen && v.key == key)
    }

    /// The layer that stands for `velocity`: the nearest centre, the lower on a tie; no
    /// morph yet, so the level (which does not depend on the layer) is the only thing that
    /// changes smoothly across the change.
    fn layer_for(&self, velocity: f64) -> usize {
        let layers = &self.set.layers;
        (0..layers.len())
            .min_by(|&a, &b| {
                let da = (f64::from(layers[a].velocity_centre) - velocity).abs();
                let db = (f64::from(layers[b].velocity_centre) - velocity).abs();
                da.total_cmp(&db)
            })
            .unwrap_or(0)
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
        let slot = self.free_slot();
        let plan = self.keys[usize::from(key)];
        let layer = self.layer_for(velocity);
        let sample = &self.set.roots[plan.root].samples[layer];
        let voice = &mut self.voices[slot];
        voice.key = key;
        voice.root = plan.root;
        voice.layer = layer;
        voice.gain = touch::level(velocity, self.touch)
            * sample.gain
            * self.trims[plan.root * self.set.layers.len() + layer];
        voice.age = self.next_age;
        self.next_age += 1;
        voice.start(
            f64::from(self.set.pre_roll_frames),
            plan.ratio,
            frame,
            self.fade_frames,
        );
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
            .filter(|(_, v)| v.active && !v.stolen)
            .min_by(|(_, a), (_, b)| a.level().total_cmp(&b.level()).then(a.age.cmp(&b.age)))
            .map(|(i, _)| i);
        if let Some(i) = victim {
            self.voices[i].stolen = true;
            self.voices[i].release(frame);
        }
    }

    /// A free slot; with none (more steals inside one fade than the polyphony), the stolen
    /// voice furthest through its fade is cut.
    fn free_slot(&self) -> usize {
        self.voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v.stolen)
                    .min_by(|(_, a), (_, b)| a.level().total_cmp(&b.level()))
                    .map(|(i, _)| i)
            })
            .unwrap_or(0)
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
