//! A region's filters as sfizz builds them (`sfz_filters.dsp`), from
//! `biquad`'s coefficients. While the cutoff or the resonance moves, the
//! coefficients go to their new values frame by frame. Each set on the way is
//! stable, the sweep as a whole is not: a high resonance swept fast enough
//! can blow up, and then the filter starts anew.

use std::f32::consts::{LN_2, SQRT_2, TAU};

use biquad::{
    narrow_without_subnormals, BiquadCoeffs, FilterKind, FilterParams, DENORMAL_FLOOR_F64,
};

/// Second-order sections of a 6-pole filter.
const SECTIONS: usize = 3;

/// One of a region's filters.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    pub kind: FilterKind,
    /// 2, 4 or 6; 1 too for a low or high pass.
    pub poles: u8,
    /// `cutoff`, Hz.
    pub cutoff: f32,
    /// `resonance`, dB; a shelf's slope, a peak's octaves.
    pub resonance: f32,
    /// `fil_gain`, dB, of a peak or shelf.
    pub gain: f32,
    /// `fil_keytrack`, cents per key from `key_center`.
    pub key_track: f32,
    pub key_center: u8,
    /// `fil_veltrack`, cents at full velocity.
    pub vel_track: f32,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            kind: FilterKind::LowPass,
            poles: 2,
            cutoff: 20_000.0,
            resonance: 0.0,
            gain: 0.0,
            key_track: 0.0,
            key_center: 60,
            vel_track: 0.0,
        }
    }
}

/// `filter` with its cutoff `cents` away and `more` dB on its resonance.
/// In the order of the bounds, no number becomes the lower one.
#[allow(clippy::manual_clamp)]
fn coefficients(filter: &Filter, cents: f32, more: f32, rate: f32) -> BiquadCoeffs {
    let hz = filter.cutoff * (cents / 1200.0).exp2();
    let hz = hz.max(1.0).min(0.39 * rate);
    let resonance = (filter.resonance + more).max(-60.0).min(60.0);
    let w0 = TAU * hz / rate;
    // The Q of a bandwidth, the RBJ cookbook's.
    let q_of = |octaves: f32| 0.5 / (0.5 * LN_2 * octaves * w0 / w0.sin()).sinh();
    let gain = filter.gain.max(-120.0).min(60.0);
    let (q, gain) = match filter.kind {
        FilterKind::LowPass | FilterKind::HighPass if filter.poles == 1 => {
            let p = f64::from(1.0 - 2.0 * hz / rate).powi(2);
            let high = filter.kind == FilterKind::HighPass;
            let (b0, b1) = if high { (p, -p) } else { (1.0 - p, 0.0) };
            return BiquadCoeffs {
                b0,
                b1,
                b2: 0.0,
                a1: -p,
                a2: 0.0,
            };
        }
        FilterKind::LowPass | FilterKind::HighPass | FilterKind::BandPass | FilterKind::Notch => {
            // sfizz's resonance is a bandwidth, at least 0.5 dB of it.
            let linear = decibel::db_to_gain(resonance.max(0.5));
            (q_of(SQRT_2 / linear), 0.0)
        }
        FilterKind::Peaking => {
            let gain = if resonance > 0.0 { gain } else { 0.0 };
            (q_of(resonance.max(0.01).min(24.0)), gain)
        }
        FilterKind::LowShelf | FilterKind::HighShelf => {
            let a = decibel::db_to_gain(0.5 * gain);
            let slope = resonance.max(0.001);
            let under = (a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0;
            (under.max(0.01).sqrt().recip(), gain)
        }
    };
    let params = FilterParams {
        kind: filter.kind,
        freq_hz: hz,
        gain_db: gain,
        q,
    };
    BiquadCoeffs::from_params(&params, rate)
}

/// A cascade of equal sections that can head for other coefficients: a voice's
/// side of a [`Filter`], and the player's Tone.
#[derive(Clone, Copy, Default)]
pub(crate) struct VoiceFilter {
    /// Per section the left and the right state; those past `stages` are not
    /// run.
    state: [[[f64; 2]; 2]; SECTIONS],
    stages: usize,
    /// The cents and the resonance's dB that `to` was made of.
    made: (f32, f32),
    /// b0, b1, b2, a1, a2: as they are, where they go and by how much a frame.
    now: [f64; 5],
    to: [f64; 5],
    step: [f64; 5],
    moving: bool,
}

fn parts(c: BiquadCoeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

/// One sample of a direct form II transposed section, as `Biquad::process_f64`.
#[inline(always)]
fn section(c: &[f64; 5], z: &mut [f64; 2], x: f64) -> f64 {
    let y = c[0] * x + z[0];
    let z1 = c[1] * x - c[3] * y + z[1];
    let z2 = c[2] * x - c[4] * y;
    let quiet = z1.abs() < DENORMAL_FLOOR_F64 && z2.abs() < DENORMAL_FLOOR_F64;
    *z = if quiet { [0.0; 2] } else { [z1, z2] };
    y
}

/// Past this a sweep has blown the filter up: +180 dB.
const BLOWN: f32 = 1e9;

impl VoiceFilter {
    pub fn at(coefficients: BiquadCoeffs, stages: usize) -> Self {
        VoiceFilter {
            stages,
            now: parts(coefficients),
            to: parts(coefficients),
            ..VoiceFilter::default()
        }
    }

    /// At the voice's birth.
    pub fn new(filter: &Filter, cents: f32, more: f32, rate: f32) -> Self {
        let stages = usize::from(filter.poles / 2).clamp(1, SECTIONS);
        VoiceFilter {
            made: (cents, more),
            ..VoiceFilter::at(coefficients(filter, cents, more, rate), stages)
        }
    }

    /// Heads for `cents` and `more` over `frames`, from where it is.
    pub fn aim(&mut self, filter: &Filter, cents: f32, more: f32, rate: f32, frames: usize) {
        let mut to = self.to;
        if self.made != (cents, more) {
            self.made = (cents, more);
            to = parts(coefficients(filter, cents, more, rate));
        }
        self.head(to, frames);
    }

    pub fn head_for(&mut self, coefficients: BiquadCoeffs, frames: usize) {
        self.head(parts(coefficients), frames);
    }

    fn head(&mut self, to: [f64; 5], frames: usize) {
        self.to = to;
        self.moving = self.now != self.to;
        self.step = std::array::from_fn(|i| (self.to[i] - self.now[i]) / frames as f64);
    }

    /// The end of the way it set out on.
    pub fn land(&mut self) {
        self.now = self.to;
        self.moving = false;
    }

    /// The state a held input settles to, so that it starts without a step: of
    /// the first section, Tone's only one.
    pub fn prime(&mut self, left: f32, right: f32) {
        let [b0, b1, b2, a1, a2] = self.now;
        let dc = (b0 + b1 + b2) / (1.0 + a1 + a2);
        self.state[0] = [left, right].map(|x| {
            let x = f64::from(x);
            [x * dc - b0 * x, b2 * x - a2 * x * dc]
        });
    }

    pub fn ringing(&self) -> bool {
        self.state != [[[0.0; 2]; 2]; SECTIONS]
    }

    /// One frame; a mono voice's `right` is its `left`.
    #[inline]
    pub fn process(&mut self, left: f32, right: f32, stereo: bool) -> (f32, f32) {
        if self.moving {
            self.now
                .iter_mut()
                .zip(self.step)
                .for_each(|(c, by)| *c += by);
        }
        let c = self.now;
        let (mut l, mut r) = (f64::from(left), f64::from(right));
        for z in &mut self.state[..self.stages] {
            l = section(&c, &mut z[0], l);
            if stereo {
                r = section(&c, &mut z[1], r);
            }
        }
        let l = narrow_without_subnormals(l);
        let r = if stereo {
            narrow_without_subnormals(r)
        } else {
            l
        };
        // No number fails both.
        if !(l.abs() < BLOWN && r.abs() < BLOWN) {
            self.state = Default::default();
            return (0.0, 0.0);
        }
        (l, r)
    }
}
