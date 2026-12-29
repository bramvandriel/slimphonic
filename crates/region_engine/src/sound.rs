//! An instrument's sounds in memory, and what one region plays of one: its
//! frame range and loop. [`Playback::fill`] copies any stretch of it, looped
//! or not, into a voice's f32 buffers. It does not allocate or lock.

use crate::Sound;

/// Interleaved frames. A 16-bit file stays 16-bit, everything else is f32.
#[derive(Debug)]
pub enum Frames {
    Int(Box<[i16]>),
    Float(Box<[f32]>),
}

/// One decoded sound, mono or stereo. The loader builds it off the audio
/// thread.
#[derive(Debug)]
pub struct SoundData {
    frames: Frames,
    channels: usize,
    sample_rate: u32,
    len: usize,
}

impl SoundData {
    /// `None` unless `channels` is 1 or 2. A last, partial frame is not played.
    pub fn new(frames: Frames, channels: usize, sample_rate: u32) -> Option<Self> {
        if !(1..=2).contains(&channels) {
            return None;
        }
        let samples = match &frames {
            Frames::Int(s) => s.len(),
            Frames::Float(s) => s.len(),
        };
        Some(SoundData {
            frames,
            channels,
            sample_rate,
            len: samples / channels,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Length in frames.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Memory the frames take.
    pub fn bytes(&self) -> usize {
        match &self.frames {
            Frames::Int(s) => std::mem::size_of_val::<[i16]>(s),
            Frames::Float(s) => std::mem::size_of_val::<[f32]>(s),
        }
    }
}

/// `loop_mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoopMode {
    #[default]
    NoLoop,
    /// No loop, and the note's release does not end it: the voice's to honour.
    OneShot,
    Continuous,
    /// `loop_sustain`: loops until the release, then plays on past the loop.
    Sustain,
}

#[derive(Clone, Copy, Debug)]
struct Loop {
    start: i64,
    /// First frame after the loop.
    end: i64,
    /// Frames before `end` in which the audio before `start` fades in.
    fade: i64,
}

impl Loop {
    fn len(&self) -> i64 {
        self.end - self.start
    }
}

/// What one region plays of its sound, clamped to the data.
#[derive(Clone, Copy, Debug)]
pub struct Playback {
    start: i64,
    end: i64,
    looped: Option<Loop>,
    until_release: bool,
}

/// Where a voice is in a [`Playback`].
#[derive(Clone, Copy, Debug)]
pub struct Playhead {
    /// In frames of the sound. The voice advances it, then calls
    /// [`Playback::wrap`], so it stays inside the loop and never grows.
    pub position: f64,
    looping: bool,
    /// It has jumped back once: what lies before the loop start is now the
    /// loop's end, not the frames of the first pass.
    wrapped: bool,
}

impl Playback {
    /// A loop ending past the region's frames stops there; one shorter than 2
    /// frames, or not ending past their start, is none.
    pub fn new(sound: &Sound, data: &SoundData) -> Self {
        let clamp = |frame: u64| frame.min(data.len as u64) as i64;
        let end = clamp(sound.frames.end);
        let start = clamp(sound.frames.start).min(end);
        let loops = matches!(sound.loop_mode, LoopMode::Continuous | LoopMode::Sustain);
        let from = clamp(sound.loop_frames.start);
        let to = clamp(sound.loop_frames.end).min(end);
        let looped = (loops && to - from >= 2 && to > start).then(|| {
            let wanted = f64::from(sound.loop_crossfade) * f64::from(data.sample_rate);
            // As f64 to i64 saturates and takes NaN to 0.
            let fade = (wanted.round() as i64).clamp(0, from.min(to - from));
            Loop {
                start: from,
                end: to,
                fade,
            }
        });
        Playback {
            start,
            end,
            looped,
            until_release: sound.loop_mode == LoopMode::Sustain,
        }
    }

    /// At the first frame of the region.
    pub fn playhead(&self) -> Playhead {
        Playhead {
            position: self.start as f64,
            looping: self.looped.is_some(),
            wrapped: false,
        }
    }

    /// A `head` put before the region's start plays from there, not silence.
    pub(crate) fn reach_back(&mut self, head: &Playhead) {
        self.start = self.start.min(head.position as i64);
    }

    /// Takes the playhead back into the loop once it has passed the loop end.
    /// A released `loop_sustain` leaves the loop here: before the crossfade,
    /// or else at the jump back, not from within it, where that would click.
    pub fn wrap(&self, head: &mut Playhead, released: bool) {
        let Some(lp) = self.looped.filter(|_| head.looping) else {
            return;
        };
        let jumped = head.position >= lp.end as f64;
        if jumped {
            head.position =
                lp.start as f64 + (head.position - lp.start as f64).rem_euclid(lp.len() as f64);
            head.wrapped = true;
        }
        if released && self.until_release && (jumped || head.position < (lp.end - lp.fade) as f64) {
            head.looping = false;
        }
    }

    /// True once the playhead has run off the region's end, or is no number.
    pub fn ended(&self, head: &Playhead) -> bool {
        !head.looping && (head.position >= self.end as f64 || head.position.is_nan())
    }

    /// Whether the region's last frame is silence: a voice that runs out there
    /// ends without a click.
    pub fn ends_at_zero(&self, data: &SoundData) -> bool {
        if self.end <= self.start {
            return true;
        }
        let at = (self.end as usize - 1) * data.channels;
        let last = at..at + data.channels;
        match &data.frames {
            Frames::Int(s) => s[last].iter().all(|&x| x == 0),
            Frames::Float(s) => s[last].iter().all(|&x| x == 0.0),
        }
    }

    /// Writes the frames a voice at `head` hears, from `before` frames ahead
    /// of the playhead on: loop wraps and crossfade resolved, 0 before the
    /// region's start, its last frame held past its end. A mono sound leaves
    /// `right` silent.
    pub fn fill(
        &self,
        data: &SoundData,
        head: &Playhead,
        before: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        // Far enough out to stay silent, near enough never to overflow.
        const REACH: i64 = 1 << 40;
        let from = (head.position.floor() as i64).clamp(-REACH, REACH) - before as i64;
        left.fill(0.0);
        right.fill(0.0);
        match &data.frames {
            Frames::Int(s) => {
                let to_f32 = |x: i16| f32::from(x) * (1.0 / 32768.0);
                self.runs(s, data.channels, to_f32, head, from, left, right)
            }
            Frames::Float(s) => self.runs(s, data.channels, |x| x, head, from, left, right),
        }
    }

    /// Cuts the wanted frames into runs that are consecutive in the sound, so
    /// that no frame asks about the loop.
    #[allow(clippy::too_many_arguments)]
    fn runs<T: Copy>(
        &self,
        samples: &[T],
        channels: usize,
        to_f32: impl Fn(T) -> f32 + Copy,
        head: &Playhead,
        from: i64,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let wanted = if channels == 1 {
            left.len()
        } else {
            left.len().min(right.len())
        };
        let mut done = 0;
        while done < wanted {
            let at = from + done as i64;
            // The frame of the sound that `at` is (`None`: silence), where
            // that run ends, and whether it is heard as part of the loop.
            let (frame, stop, in_loop) = match self.looped {
                Some(lp) if (head.wrapped && at < lp.start) || (head.looping && at >= lp.end) => {
                    let frame = lp.start + (at - lp.start).rem_euclid(lp.len());
                    (Some(frame), lp.end, true)
                }
                _ if at < self.start && !head.wrapped => (None, self.start, false),
                Some(lp) if head.looping => (Some(at), lp.end, true),
                _ if at < self.end => (Some(at), self.end, false),
                // Past the end its last frame holds.
                _ if self.end > self.start => (Some(self.end - 1), self.end, false),
                _ => (None, i64::MAX, false),
            };
            let run = (stop - frame.unwrap_or(at)).min((wanted - done) as i64) as usize;
            let out = done..done + run;
            done += run;
            let Some(frame) = frame else {
                continue;
            };
            let first = frame as usize * channels;
            let source = &samples[first..first + run * channels];
            if channels == 1 {
                for (l, &x) in left[out.clone()].iter_mut().zip(source) {
                    *l = to_f32(x);
                }
            } else {
                let pairs = left[out.clone()].iter_mut().zip(&mut right[out.clone()]);
                for ((l, r), &[x, y]) in pairs.zip(source.as_chunks::<2>().0) {
                    (*l, *r) = (to_f32(x), to_f32(y));
                }
            }
            let Some(lp) = self.looped.filter(|lp| in_loop && lp.fade > 0) else {
                continue;
            };
            // sfizz's S-curve: towards the loop end the frames one loop
            // earlier, those leading up to the loop start, take over.
            let zone = lp.end - lp.fade;
            for k in (zone - frame).max(0) as usize..run {
                let at = frame + k as i64;
                let t = (at - zone) as f32 / lp.fade as f32;
                let gain_in = 0.5 - 0.5 * (t * std::f32::consts::PI).cos();
                let gain_out = 1.0 - gain_in;
                let earlier = (at - lp.len()) as usize * channels;
                let i = out.start + k;
                left[i] = left[i] * gain_out + to_f32(samples[earlier]) * gain_in;
                if channels == 2 {
                    right[i] = right[i] * gain_out + to_f32(samples[earlier + 1]) * gain_in;
                }
            }
        }
    }
}
