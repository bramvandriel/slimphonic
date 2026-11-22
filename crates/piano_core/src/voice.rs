//! One sounding note: a sample read at a ratio through the cubic interpolator, a gain and a
//! short linear fade-out. No allocation, no lock: it runs on the audio thread.

use crate::set::SetSample;
use resampling::{cubic_interpolate, PlaybackSource};

/// A slot of the engine's fixed voice array. `start_in` and `release_in` count frames from the
/// start of the next block, so a note lands on its exact frame and a block cut anywhere
/// renders the same samples.
#[derive(Clone, Debug)]
pub struct Voice {
    pub key: u8,
    pub root: usize,
    pub layer: usize,
    /// The note's linear level: the Touch law times the sample's own gain.
    pub gain: f32,
    /// Order of the note-on that started it; older is smaller.
    pub age: u64,
    pub active: bool,
    /// Faded out to make room for a newer note: no longer counts against the polyphony.
    pub stolen: bool,
    pos: f64,
    step: f64,
    start_in: usize,
    release_in: Option<usize>,
    releasing: bool,
    fade: f32,
    fade_step: f32,
}

impl Voice {
    pub const fn idle() -> Self {
        Self {
            key: 0,
            root: 0,
            layer: 0,
            gain: 0.0,
            age: 0,
            active: false,
            stolen: false,
            pos: 0.0,
            step: 0.0,
            start_in: 0,
            release_in: None,
            releasing: false,
            fade: 1.0,
            fade_step: 0.0,
        }
    }

    /// Starts the voice: reading from `pos` (a frame of the file) `step` frames per output
    /// frame, `start_in` frames into the next block, fading over `fade_frames` when released.
    pub fn start(&mut self, pos: f64, step: f64, start_in: usize, fade_frames: usize) {
        self.pos = pos;
        self.step = step;
        self.start_in = start_in;
        self.release_in = None;
        self.releasing = false;
        self.fade = 1.0;
        self.fade_step = 1.0 / fade_frames.max(1) as f32;
        self.active = true;
        self.stolen = false;
    }

    /// Whether a release is pending or under way.
    pub fn is_released(&self) -> bool {
        self.releasing || self.release_in.is_some()
    }

    /// Releases at `frame` of the next block (an earlier release already pending wins).
    pub fn release(&mut self, frame: usize) {
        if !self.releasing {
            self.release_in = Some(self.release_in.map_or(frame, |r| r.min(frame)));
        }
    }

    /// How loud it sounds now, for choosing what to steal.
    pub fn level(&self) -> f32 {
        self.gain * self.fade
    }

    /// Adds the voice's next `left.len()` frames to the two buffers.
    pub fn render(&mut self, sample: &SetSample, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let mono = sample.audio.channels == 1;
        let source_left = sample.source(0);
        let source_right = sample.source(if mono { 0 } else { 1 });
        let len = source_left.len() as i64;
        let first = self.start_in.min(n);
        self.start_in -= first;
        let release_at = self.release_in.unwrap_or(usize::MAX);
        for i in first..n {
            if !self.releasing && i >= release_at {
                self.releasing = true;
            }
            if self.releasing {
                self.fade -= self.fade_step;
                if self.fade <= 0.0 {
                    self.active = false;
                    return;
                }
            }
            // Every read of the cubic's four taps is past the end: a note without a loop is over.
            if self.pos.floor() as i64 > len {
                self.active = false;
                return;
            }
            let gain = self.gain * self.fade;
            let l = cubic_interpolate(&source_left, self.pos, None);
            let r = if mono {
                l
            } else {
                cubic_interpolate(&source_right, self.pos, None)
            };
            left[i] += l * gain;
            right[i] += r * gain;
            self.pos += self.step;
        }
        if let Some(r) = &mut self.release_in {
            *r = r.saturating_sub(n);
        }
    }
}
