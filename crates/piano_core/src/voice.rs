//! One voice: a sample read at a ratio through the cubic interpolator, a gain, a tilt and a
//! short linear fade-out; a note is one voice or the two of a blend pair. No allocation, no
//! lock: it runs on the audio thread.

use crate::ageing::{self, Ageing};
use crate::damper::Damping;
use crate::equal_power::correlated_gains;
use crate::grid::GRID_LEN;
use crate::set::SetSample;
use crate::width::{self, Ramp};
use biquad::{Biquad, BiquadCoeffs};
use note_expression::{Kind, NoteExpressions};
use resampling::{cubic_interpolate_at, PlaybackSource};

/// What a voice is to its note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The note's own voice (the nearer layer of a blend pair).
    Main,
    /// The second voice of a blend pair: it never counts as a note of its own.
    Far,
    /// A grand note's second voice: it belongs to its note (same key and age) but never counts
    /// as one.
    Unison,
}

/// What makes a voice one of a blend pair: its weight against the other voice follows the
/// correlated equal-power law (`equal_power`; the near voice the cosine of `angle`, the far
/// voice its sine, `coherence` the correlation), held for `wait` sounding frames and then
/// moved over `fade_frames` until the far voice has faded out and the near one stands alone.
#[derive(Clone, Copy, Debug)]
pub struct Pair {
    /// The far voice's share, as an angle in 0..=pi/4.
    pub angle: f32,
    /// The correlation of the two voices' waveforms (0: unrelated, their powers add).
    pub coherence: f32,
    /// Sounding frames before the far voice fades; `u64::MAX` is for ever.
    pub wait: u64,
    pub fade_frames: usize,
}

impl Pair {
    /// This voice's weight with the far voice's share at `angle`: the two weights sum to a
    /// power of 1 over the correlation, so the note's level does not swell where the takes agree.
    fn weight(&self, angle: f32, far: bool) -> f32 {
        let (near_weight, far_weight) = correlated_gains(angle, self.coherence);
        if far {
            far_weight
        } else {
            near_weight
        }
    }
}

/// The weights of a fade are exact on the grid's lines; between them the weight moves in a
/// straight line (at most 3e-5 dB off the exact curve, `voice_tests`), so no `sin` or `cos`
/// runs per sample.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Blend {
    pair: Pair,
    /// This voice is the pair's far one.
    far: bool,
    /// Frames of the fade rendered so far.
    done: usize,
    steady: f32,
    /// The segment of the fade the weight is moving along: from the weight at `start` to the
    /// weight at `end` (frames of the fade, `end - start` at most one grid cell).
    from: f32,
    to: f32,
    start: usize,
    end: usize,
}

impl Blend {
    pub(crate) fn new(pair: Pair, role: Role) -> Self {
        let far = role == Role::Far;
        let steady = pair.weight(pair.angle, far);
        Self {
            pair,
            far,
            done: 0,
            steady,
            from: steady,
            to: steady,
            start: 0,
            end: 0,
        }
    }

    /// The exact weight `done` frames into the fade, with the angle moving linearly to 0.
    pub(crate) fn exact(&self, done: usize) -> f32 {
        self.pair.weight(
            self.pair.angle * (1.0 - done as f32 / self.pair.fade_frames as f32),
            self.far,
        )
    }

    /// The weight for the next frame; `None` once the far voice has faded out.
    pub(crate) fn next(&mut self) -> Option<f32> {
        if self.pair.wait > 0 {
            if self.pair.wait != u64::MAX {
                self.pair.wait -= 1;
            }
            return Some(self.steady);
        }
        self.done += 1;
        if self.done >= self.pair.fade_frames {
            if self.far {
                return None;
            }
            self.steady = 1.0;
            self.pair.wait = u64::MAX;
            return Some(1.0);
        }
        if self.done > self.end {
            self.from = self.to;
            self.start = self.end;
            self.end = (self.end + GRID_LEN).min(self.pair.fade_frames);
            self.to = self.exact(self.end);
        }
        let t = (self.done - self.start) as f32 / (self.end - self.start) as f32;
        Some(self.from + (self.to - self.from) * t)
    }
}

/// What `Voice::start` needs beyond the sample's position and step.
#[derive(Clone, Copy, Debug)]
pub struct Start {
    /// The frame of the file to read from.
    pub pos: f64,
    /// Frames of the file advanced per output frame.
    pub step: f64,
    /// Frames into the next block the note begins.
    pub start_in: usize,
    /// The decay and low-pass of a looped note; `None` for a sample that ends by itself and has
    /// no decay.
    pub ageing: Option<ageing::Plan>,
    /// The key's damper fall in nepers per frame, how much of it acts (`damper::damper_strength`)
    /// and the pedal as it stands.
    pub damper: f64,
    pub damper_strength: f64,
    pub pedal: f32,
    /// The tilt's high-frequency gain minus 1 (0: none); `high_pass` is its corner filter.
    pub tilt: f32,
    pub high_pass: BiquadCoeffs,
    pub pair: Option<Pair>,
    /// A unison voice reads the file's channels swapped and follows Width's unison amount; a
    /// far one carries a `pair`.
    pub role: Role,
    /// Where a mono set's voice sits across the stereo field, -0.5..=0.5 (0: centred, no pan).
    pub pan_x: f32,
    /// Neutral expressions made for the host's rate: the note's own start.
    pub expressions: NoteExpressions,
}

/// A slot of the engine's fixed voice array. `start_in` and `release_in` count frames from the
/// start of the next block, so a note lands on its exact frame and a block cut anywhere
/// renders the same samples.
#[derive(Clone)]
pub struct Voice {
    pub key: u8,
    pub root: usize,
    pub layer: usize,
    /// The note's linear level: the Touch law times the sample's own gain.
    pub gain: f32,
    /// Order of the note-on that started it; older is smaller; the voices of a pair share it.
    pub age: u64,
    pub active: bool,
    /// Faded out to make room for a newer note: no longer counts against the polyphony.
    pub stolen: bool,
    pub role: Role,
    pan_x: f32,
    pos: f64,
    step: f64,
    tilt: f32,
    high_pass: [Biquad; 2],
    /// The note's own pan, tuning, pressure and brightness; neutral costs the frame nothing.
    expressions: NoteExpressions,
    blend: Option<Blend>,
    start_in: usize,
    /// A steal's or re-strike's fade-out, and the note-off's damper release.
    release_in: Option<usize>,
    releasing: bool,
    off_in: Option<usize>,
    fade: f32,
    fade_step: f32,
    ageing: Option<Ageing>,
    damping: Damping,
    /// The decay times the damper factor of the last frame, for choosing what to steal.
    env: f32,
    /// From its first expressed cut to its end: the voice narrows its own sample by Width
    /// before its pan, and renders after the summed bus's side stage (see `classify_cut`).
    own_side: bool,
}

impl Voice {
    pub(crate) fn idle() -> Self {
        Self {
            key: 0,
            root: 0,
            layer: 0,
            gain: 0.0,
            age: 0,
            active: false,
            stolen: false,
            role: Role::Main,
            pan_x: 0.0,
            pos: 0.0,
            step: 0.0,
            tilt: 0.0,
            high_pass: [Biquad::default(); 2],
            expressions: NoteExpressions::default(),
            blend: None,
            start_in: 0,
            release_in: None,
            releasing: false,
            off_in: None,
            fade: 1.0,
            fade_step: 0.0,
            ageing: None,
            damping: Damping::new(0.0, 0.0, 0.0),
            env: 1.0,
            own_side: false,
        }
    }

    /// Turns on, at a cut where the gains are not unity, and stays on for the note's life (so
    /// no block cut shows): whether the voice's own pan or pressure puts it after the side
    /// stage, so a note's Pan places it independently of Width. Only a stereo set has one.
    pub(crate) fn classify_cut(&mut self, stereo: bool) {
        self.own_side |= stereo && !self.expressions.gains_are_unity();
    }

    /// Whether this cut renders the voice after the side stage.
    pub(crate) fn renders_after_side(&self) -> bool {
        self.own_side
    }

    /// Starts the voice (see `Start`).
    pub(crate) fn start(&mut self, s: Start) {
        self.pos = s.pos;
        self.step = s.step;
        self.start_in = s.start_in;
        self.own_side = false;
        self.tilt = s.tilt;
        self.high_pass = [Biquad::new(s.high_pass); 2];
        self.expressions = s.expressions;
        self.blend = s.pair.map(|p| Blend::new(p, s.role));
        self.role = s.role;
        self.pan_x = s.pan_x;
        self.release_in = None;
        self.releasing = false;
        self.off_in = None;
        self.fade = 1.0;
        self.fade_step = 0.0;
        self.ageing = s.ageing.map(Ageing::new);
        self.damping = Damping::new(s.damper, s.damper_strength, s.pedal);
        self.env = 1.0;
        self.active = true;
        self.stolen = false;
    }

    /// The role of a voice that counts against a limit: active and not stolen.
    pub(crate) fn counted_role(&self) -> Option<Role> {
        (self.active && !self.stolen).then_some(self.role)
    }

    /// Whether the voice is a note of `key` that still counts (a stolen one fading out does not).
    pub(crate) fn counts_on(&self, key: u8) -> bool {
        self.counted_role().is_some() && self.key == key
    }

    /// Whether the note's first frame has been rendered (a note given a later frame has not).
    pub(crate) fn has_begun(&self) -> bool {
        self.start_in == 0
    }

    /// Fades the voice out over `frames` from `frame` of the next block (an earlier fade
    /// already pending wins).
    pub(crate) fn fade_out(&mut self, frame: usize, frames: usize) {
        if !self.releasing {
            if self.release_in.is_none() {
                self.fade_step = 1.0 / frames.max(1) as f32;
            }
            self.release_in = Some(self.release_in.map_or(frame, |r| r.min(frame)));
        }
    }

    /// The key comes up at `frame` of the next block: the damper takes over.
    pub(crate) fn note_off(&mut self, frame: usize) {
        self.off_in = Some(self.off_in.map_or(frame, |r| r.min(frame)));
    }

    /// One of the note's expressions, from the next frame rendered on.
    pub(crate) fn express(&mut self, kind: Kind, value: f64) {
        self.expressions.set(kind, value);
    }

    /// The pedal now stands at `pedal`; a released voice re-derives its fall.
    pub(crate) fn set_pedal(&mut self, pedal: f32, host_rate: f64) {
        let natural = self.ageing.as_ref().map_or(0.0, Ageing::natural_rate);
        self.damping.set_pedal(pedal, natural, host_rate);
    }

    /// How loud it sounds now, for choosing what to steal.
    pub(crate) fn level(&self) -> f32 {
        self.gain * self.fade * self.env
    }

    /// The per-channel factor Width puts on this voice: the unison's amount, a mono set's pan
    /// by key position, or none (1) for a main voice of a stereo set.
    fn width_gains(&self, w: f32) -> (f32, f32) {
        if self.role == Role::Unison {
            let a = width::unison_amount(w);
            (a, a)
        } else {
            width::pan_gains(self.pan_x, w)
        }
    }

    /// Adds the voice's next `left.len()` frames to the two buffers; `widths` is Width across
    /// the smoothing cell they fall in, which the voice's gains follow linearly. A voice
    /// classified `own_side` narrows its own sample by that Width first, then takes its balance.
    pub(crate) fn render(
        &mut self,
        sample: &SetSample,
        left: &mut [f32],
        right: &mut [f32],
        widths: Ramp,
        host_rate: f64,
    ) {
        let n = left.len();
        let mono = sample.audio.channels == 1;
        let unison = self.role == Role::Unison;
        let swap = usize::from(unison && !mono);
        let source_left = sample.source(swap);
        let source_right = sample.source(if mono { 0 } else { 1 - swap });
        let shaped = unison || self.pan_x != 0.0;
        let own_side = self.own_side;
        let (from, to) = (self.width_gains(widths.from), self.width_gains(widths.to));
        let len = source_left.len() as i64;
        let loop_span = sample.loop_points.map(|l| (l.start as i64, l.end as i64));
        let first = self.start_in.min(n);
        self.start_in -= first;
        if first < n {
            self.expressions.begin_playing();
        }
        // Tuning is a step change, set between renders: constant over this call.
        let step = self.step * f64::from(self.expressions.tune_ratio());
        let release_at = self.release_in.unwrap_or(usize::MAX);
        let off_at = self.off_in.unwrap_or(usize::MAX);
        for i in first..n {
            if !self.damping.is_released() && i >= off_at {
                let natural = self.ageing.as_ref().map_or(0.0, Ageing::natural_rate);
                self.damping.release(natural, host_rate);
            }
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
            let weight = match &mut self.blend {
                Some(blend) => match blend.next() {
                    Some(w) => w,
                    None => {
                        self.active = false;
                        return;
                    }
                },
                None => 1.0,
            };
            let (decay, level) = match &mut self.ageing {
                Some(a) => a.next(self.pos),
                None => (1.0, 1.0),
            };
            let damper = self.damping.advance();
            if level * damper < ageing::END_GAIN {
                self.active = false;
                return;
            }
            self.env = (decay * damper) as f32;
            let gain = self.gain * self.fade * weight * self.env;
            let floor = self.pos.floor() as i64;
            let t = (self.pos - floor as f64) as f32;
            // Past the loop's end the source reads the same frame of an earlier lap: one
            // modulo here instead of one in each of the eight reads (the same samples).
            let at = match loop_span {
                Some((start, end)) if floor >= end => {
                    start + 1 + (floor - start - 1) % (end - start)
                }
                _ => floor,
            };
            let mut l = cubic_interpolate_at(&source_left, at, t, None);
            let mut r = if mono {
                l
            } else {
                cubic_interpolate_at(&source_right, at, t, None)
            };
            if let Some(a) = self.ageing.as_mut().filter(|a| a.has_loop()) {
                (l, r) = a.filter(l, r);
            }
            // Brightness joins the voice's own tilt in its one filter: the two gains multiply.
            let tilt = if self.expressions.brightness_is_neutral() {
                self.tilt
            } else {
                self.expressions.next_brightness();
                if self.tilt == 0.0 && self.expressions.brightness_is_neutral() {
                    // Landed on neutral: this filter is not fed from here on, so clear what it
                    // held, for the next time brightness leaves.
                    self.high_pass.iter_mut().for_each(Biquad::reset);
                }
                (1.0 + self.tilt) * self.expressions.tilt_gain() - 1.0
            };
            if tilt != 0.0 {
                l += tilt * self.high_pass[0].process(l);
                r += tilt * self.high_pass[1].process(r);
            }
            // Held for the whole cut, even if the balance ramp lands on unity inside it.
            if own_side {
                (l, r) = width::side_step(l, r, widths.side_gain(i));
            }
            if !self.expressions.gains_are_unity() {
                let (gain_l, gain_r) = self.expressions.next_gains();
                l *= gain_l;
                r *= gain_r;
            }
            if shaped {
                let t = widths.t(i);
                left[i] += l * gain * (from.0 + (to.0 - from.0) * t);
                right[i] += r * gain * (from.1 + (to.1 - from.1) * t);
            } else {
                left[i] += l * gain;
                right[i] += r * gain;
            }
            self.pos += step;
        }
        if let Some(r) = &mut self.release_in {
            *r = r.saturating_sub(n);
        }
        if let Some(r) = &mut self.off_in {
            *r = r.saturating_sub(n);
        }
    }
}
