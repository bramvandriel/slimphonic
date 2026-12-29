//! A region's filters as sfizz builds them (`sfz_filters.dsp`), from
//! `biquad`'s coefficients. While the cutoff or the resonance moves, the
//! coefficients go to their new values frame by frame. Each set on the way is
//! stable, the sweep as a whole is not: a high resonance swept fast enough
//! can blow up, and then the filter starts anew.

use std::f32::consts::{LN_2, SQRT_2, TAU};

use biquad::{narrow_without_subnormals, BiquadCoeffs, FilterKind, FilterParams};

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
    /// A SoundFont's two-pole low pass, as FluidSynth's: `resonance` is the
    /// peak over a flat filter (Q = that less 3.01 dB), and the whole is
    /// turned down by half of the resonance.
    pub sf2: bool,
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
            sf2: false,
        }
    }
}

/// `filter` with its cutoff `cents` away and `more` dB on its resonance.
pub(crate) fn moved(filter: &Filter, cents: f32, more: f32) -> Filter {
    Filter {
        cutoff: filter.cutoff * (cents / 1200.0).exp2(),
        resonance: filter.resonance + more,
        ..*filter
    }
}

/// An EQ band with `more` on its gain (dB), frequency (Hz) and width
/// (octaves).
pub(crate) fn moved_band(band: &Filter, [gain, freq, bw]: [f32; 3]) -> Filter {
    Filter {
        cutoff: band.cutoff + freq,
        resonance: band.resonance + bw,
        gain: band.gain + gain,
        ..*band
    }
}

/// In the order of the bounds, no number becomes the lower one.
#[allow(clippy::manual_clamp)]
fn coefficients(filter: &Filter, rate: f32) -> BiquadCoeffs {
    // A SoundFont's sum of cutoff and modulators stays in 1500 to 13500 cents.
    let (low, high) = match filter.sf2 {
        true => (19.445, 19_912.0),
        false => (1.0, f32::MAX),
    };
    let hz = filter.cutoff.max(low).min(high).min(0.39 * rate);
    let resonance = filter.resonance.max(-60.0).min(60.0);
    let w0 = TAU * hz / rate;
    if filter.sf2 {
        let q = decibel::db_to_gain(resonance - 3.01);
        let params = FilterParams {
            kind: filter.kind,
            freq_hz: hz,
            gain_db: 0.0,
            q,
        };
        let c = BiquadCoeffs::from_params(&params, rate);
        let gain = f64::from(decibel::db_to_gain(-resonance / 2.0));
        return BiquadCoeffs {
            b0: c.b0 * gain,
            b1: c.b1 * gain,
            b2: c.b2 * gain,
            ..c
        };
    }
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
/// side of a [`Filter`] or EQ band, and the player's Tone.
#[derive(Clone, Copy, Default)]
pub(crate) struct VoiceFilter {
    /// Per section the left and the right state; those past `stages` are not
    /// run.
    state: [[[f64; 2]; 2]; SECTIONS],
    stages: usize,
    /// The cutoff, resonance and gain that `to` was made of.
    made: [f32; 3],
    /// b0, b1, b2, a1, a2: as they are, where they go and by how much a frame.
    now: [f64; 5],
    to: [f64; 5],
    step: [f64; 5],
    moving: bool,
}

/// What of a filter a voice can move.
fn values(filter: &Filter) -> [f32; 3] {
    [filter.cutoff, filter.resonance, filter.gain]
}

fn parts(c: BiquadCoeffs) -> [f64; 5] {
    [c.b0, c.b1, c.b2, c.a1, c.a2]
}

#[inline(always)]
fn coeffs([b0, b1, b2, a1, a2]: [f64; 5]) -> BiquadCoeffs {
    BiquadCoeffs { b0, b1, b2, a1, a2 }
}

/// Past this a sweep has blown the filter up: +100 dB.
const BLOWN: f32 = 1e5;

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
    pub fn new(filter: &Filter, rate: f32) -> Self {
        let stages = usize::from(filter.poles / 2).clamp(1, SECTIONS);
        VoiceFilter {
            made: values(filter),
            ..VoiceFilter::at(coefficients(filter, rate), stages)
        }
    }

    /// Heads for `filter` as it now is over `frames`, from where it is.
    pub fn aim(&mut self, filter: &Filter, rate: f32, frames: usize) {
        let mut to = self.to;
        if self.made != values(filter) {
            self.made = values(filter);
            to = parts(coefficients(filter, rate));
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
        let c = coeffs(self.now);
        for (z, x) in self.state[0].iter_mut().zip([left, right]) {
            c.settle(z, f64::from(x));
        }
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
        let c = coeffs(self.now);
        let (mut l, mut r) = (f64::from(left), f64::from(right));
        for z in &mut self.state[..self.stages] {
            l = c.step(&mut z[0], l);
            if stereo {
                r = c.step(&mut z[1], r);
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
