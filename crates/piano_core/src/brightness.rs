//! What the morph needs to know of how two neighbouring layers of a root differ: how much
//! brighter the upper is, as the tilt would have to make it (the tilt that takes a layer to the
//! next one's brightness), and how alike their waveforms are (the correlation of the first
//! 200 ms, which sets how much two voices of a blend add in power).
//!
//! Brightness is measured like the level trims (`levels.rs`), over the first 200 ms after the
//! strike: the power above the tilt's corner (two first-order high-passes in series, which
//! keeps the leakage of the partials below the corner small) over the whole. The tilt is the
//! voice's shelf, `y = x + (G - 1) hp(x)`; with `h1 = hp(x)`, `h2 = hp(h1)`, `h3 = hp(h2)` the
//! brightness of `y` is `sum (h2 + e h3)^2 / sum (x + e h1)^2` (`e = G - 1`), so six sums per
//! layer give it for every `G` and the `G` that matches the next layer is found by bisection,
//! with no further pass over the audio.

use crate::morph::TILT_CORNER_HZ;
use crate::set::{SetSample, SoundSet};
use biquad::{Biquad, BiquadCoeffs};
use decibel::db_to_gain_f64;

const WINDOW_SECS: f64 = 0.2;
/// The widest shelf looked for; layers further apart than this read as this.
const SEARCH_DB: f64 = 24.0;

/// The sums behind the brightness of one layer under any shelf gain.
struct Sums {
    high: [f64; 3],
    whole: [f64; 3],
}

impl Sums {
    fn of(sample: &SetSample, pre_roll: usize, rate: u32) -> Self {
        let audio = &sample.audio;
        let from = (pre_roll * audio.channels).min(audio.samples.len());
        let window = (WINDOW_SECS * f64::from(rate)) as usize * audio.channels;
        let part = &audio.samples[from..(from + window).min(audio.samples.len())];
        let corner = BiquadCoeffs::first_order(true, TILT_CORNER_HZ, rate as f32);
        let mut filters = vec![[Biquad::new(corner); 3]; audio.channels];
        let (mut high, mut whole) = ([0.0f64; 3], [0.0f64; 3]);
        for (i, &s) in part.iter().enumerate() {
            let x = f32::from(s) / 32768.0;
            let [f1, f2, f3] = &mut filters[i % audio.channels];
            let h1 = f1.process(x);
            let h2 = f2.process(h1);
            let h3 = f3.process(h2);
            let (x, h1, h2, h3) = (f64::from(x), f64::from(h1), f64::from(h2), f64::from(h3));
            whole[0] += x * x;
            whole[1] += x * h1;
            whole[2] += h1 * h1;
            high[0] += h2 * h2;
            high[1] += h2 * h3;
            high[2] += h3 * h3;
        }
        Self { high, whole }
    }

    /// The brightness with the shelf of gain `1 + e`.
    fn at(&self, e: f64) -> f64 {
        let poly = |s: &[f64; 3]| s[0] + 2.0 * e * s[1] + e * e * s[2];
        (poly(&self.high) + 1e-18) / (poly(&self.whole) + 1e-18)
    }
}

/// The shelf, in dB, that takes `low` to the brightness of `high` (clamped to +-24 dB).
fn matching_tilt_db(low: &Sums, high: &Sums) -> f64 {
    let target = high.at(0.0);
    let (mut lo, mut hi) = (-SEARCH_DB, SEARCH_DB);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if low.at(db_to_gain_f64(mid) - 1.0) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// The correlation of the first 200 ms of two samples of one root (all channels, from the
/// strike); 0 when either is silent.
fn correlation(a: &SetSample, b: &SetSample, pre_roll: usize, rate: u32) -> f32 {
    fn window(s: &SetSample, pre_roll: usize, rate: u32) -> &[i16] {
        let from = (pre_roll * s.audio.channels).min(s.audio.samples.len());
        let len = (WINDOW_SECS * f64::from(rate)) as usize * s.audio.channels;
        &s.audio.samples[from..(from + len).min(s.audio.samples.len())]
    }
    let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &y) in window(a, pre_roll, rate)
        .iter()
        .zip(window(b, pre_roll, rate))
    {
        let (x, y) = (f64::from(x), f64::from(y));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    if aa <= 0.0 || bb <= 0.0 {
        return 0.0;
    }
    (ab / (aa * bb).sqrt()).clamp(-1.0, 1.0) as f32
}

/// What the engine knows of its set's brightness: per root the tilt that takes each layer to
/// the next one's, and per layer how much power a shelf adds, so the voice can undo it.
pub struct Tilts {
    layers: usize,
    /// Root-major, `layers - 1` per root: the tilt in dB that takes a layer to the next.
    gaps: Box<[f32]>,
    /// Root-major, `layers - 1` per root: the correlation of a layer's first 200 ms with the
    /// next one's (-1..=1; 0 for unrelated takes, 1 for the same one).
    coherence: Box<[f32]>,
    /// Root-major, one per layer: the shelf's power `1 + 2 e r1 + e^2 r2` as `[r1, r2]`.
    power: Box<[[f32; 2]]>,
}

impl Tilts {
    pub(crate) fn measure(set: &SoundSet) -> Self {
        let pre_roll = set.pre_roll_frames as usize;
        let sums: Vec<Vec<Sums>> = set
            .roots
            .iter()
            .map(|root| {
                root.samples
                    .iter()
                    .map(|s| Sums::of(s, pre_roll, set.sample_rate))
                    .collect()
            })
            .collect();
        Self {
            layers: set.layers.len(),
            gaps: sums
                .iter()
                .flat_map(|r| (1..r.len()).map(|i| matching_tilt_db(&r[i - 1], &r[i]) as f32))
                .collect(),
            coherence: set
                .roots
                .iter()
                .flat_map(|root| {
                    (1..root.samples.len()).map(|i| {
                        correlation(
                            &root.samples[i - 1],
                            &root.samples[i],
                            pre_roll,
                            set.sample_rate,
                        )
                    })
                })
                .collect(),
            power: sums
                .iter()
                .flatten()
                .map(|s| {
                    let whole = s.whole[0].max(1e-18);
                    [(s.whole[1] / whole) as f32, (s.whole[2] / whole) as f32]
                })
                .collect(),
        }
    }

    /// The tilts of `root`'s gaps between layers.
    pub(crate) fn gaps(&self, root: usize) -> &[f32] {
        let n = self.layers - 1;
        &self.gaps[root * n..(root + 1) * n]
    }

    /// The correlation between `root`'s layer `gap` and the next.
    pub(crate) fn coherence(&self, root: usize, gap: usize) -> f32 {
        self.coherence[root * (self.layers - 1) + gap]
    }

    /// The gain that keeps a layer's level under a shelf of `tilt_db` (over the first 200 ms).
    pub(crate) fn level_keep(&self, root: usize, layer: usize, tilt_db: f64) -> f32 {
        let e = (db_to_gain_f64(tilt_db) - 1.0) as f32;
        let [r1, r2] = self.power[root * self.layers + layer];
        1.0 / (1.0 + 2.0 * e * r1 + e * e * r2).max(1e-6).sqrt()
    }
}
