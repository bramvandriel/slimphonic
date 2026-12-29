//! A region's filters as sfizz builds them (`sfz_filters.dsp`), from
//! `biquad`'s coefficients. While the cutoff or the resonance moves, the
//! coefficients go to their new values frame by frame over a cell: the stable
//! sets are convex, so every set on the way is stable.

use std::f32::consts::{LN_2, SQRT_2, TAU};

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams};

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

/// A voice's side of a [`Filter`].
#[derive(Clone, Copy, Default)]
pub(crate) struct VoiceFilter {
    /// Left and right; the sections past `stages` are not run.
    sections: [[Biquad; 2]; SECTIONS],
    stages: usize,
    /// What `to` was made of: the cents and the resonance's dB.
    made: (f32, f32),
    to: BiquadCoeffs,
    step: [f64; 5],
    moving: bool,
}

fn parts(c: BiquadCoeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

impl VoiceFilter {
    fn set(&mut self, coeffs: BiquadCoeffs) {
        for section in self.sections.iter_mut().flatten() {
            section.set_coeffs(coeffs);
        }
    }

    /// At the voice's birth.
    pub fn new(filter: &Filter, cents: f32, more: f32, rate: f32) -> Self {
        let mut made = VoiceFilter {
            stages: usize::from(filter.poles / 2).clamp(1, SECTIONS),
            made: (cents, more),
            to: coefficients(filter, cents, more, rate),
            ..VoiceFilter::default()
        };
        made.set(made.to);
        made
    }

    /// Heads for `cents` and `more` over `frames`, from where it is.
    pub fn aim(&mut self, filter: &Filter, cents: f32, more: f32, rate: f32, frames: usize) {
        if self.made != (cents, more) {
            self.made = (cents, more);
            self.to = coefficients(filter, cents, more, rate);
        }
        let now = self.sections[0][0].coeffs();
        self.moving = now != self.to;
        let (from, to) = (parts(now), parts(self.to));
        self.step = std::array::from_fn(|i| (to[i] - from[i]) / frames as f64);
    }

    /// The end of the way [`VoiceFilter::aim`] set out on.
    pub fn land(&mut self) {
        if self.moving {
            self.set(self.to);
            self.moving = false;
        }
    }

    /// One frame; a mono voice's `right` is its `left`.
    #[inline]
    pub fn process(&mut self, mut left: f32, mut right: f32, stereo: bool) -> (f32, f32) {
        if self.moving {
            let mut c = parts(self.sections[0][0].coeffs());
            c.iter_mut().zip(self.step).for_each(|(c, by)| *c += by);
            let [b0, b1, b2, a1, a2] = c;
            self.set(BiquadCoeffs { b0, b1, b2, a1, a2 });
        }
        for section in &mut self.sections[..self.stages] {
            left = section[0].process(left);
            right = if stereo {
                section[1].process(right)
            } else {
                left
            };
        }
        (left, right)
    }
}
