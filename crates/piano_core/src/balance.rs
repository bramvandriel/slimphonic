//! What the engine needs to know of how a root's layers differ, measured once when the set is
//! built (the set builder calls [`write_balanced`]; the engine reads the numbers from the
//! manifest and measures nothing).
//!
//! All of it is taken over the first 200 ms after the strike, from the 16-bit audio the engine
//! will hold (the loader's own dither, so the numbers are the ones the engine used to measure
//! at every start):
//!
//! - the **trim** that makes a root's layers equally loud, so the Touch law alone sets a note's
//!   level: each sample's level with its `gain` applied, trimmed to the top layer's, never more
//!   than 12 dB either way (a broken sample must not be boosted to match). It is folded into
//!   the sample's `gain`.
//! - the **tilt** that takes a layer to the next one's brightness, as the voice's shelf would
//!   have to make it: brightness is the power above the shelf's corner (two first-order
//!   high-passes in series, which keeps the leakage of the partials below the corner small)
//!   over the whole. The shelf is `y = x + (G - 1) hp(x)`; with `h1 = hp(x)`, `h2 = hp(h1)`,
//!   `h3 = hp(h2)` the brightness of `y` is `sum (h2 + e h3)^2 / sum (x + e h1)^2` (`e = G - 1`),
//!   so six sums per layer give it for every `G` and the `G` that matches the next layer is
//!   found by bisection, with no further pass over the audio.
//! - the **coherence** with the next layer: the correlation of the two windows, which sets how
//!   much two voices of a blend add in power.
//! - the **shelf power** of each layer: how much power a shelf adds, `1 + 2 e r1 + e^2 r2`, so
//!   the voice can undo it.

use crate::manifest::{Manifest, Sample, SetKind};
use crate::morph::TILT_CORNER_HZ;
use crate::set::{SetSample, SoundSet};
use crate::LoadError;
use biquad::{Biquad, BiquadCoeffs};
use decibel::db_to_gain_f64;
use std::path::Path;

const WINDOW_SECS: f64 = 0.2;
/// A trim is never more than 12 dB either way.
const MAX_TRIM: f64 = 4.0;
/// The widest shelf looked for; layers further apart than this read as this.
pub const SEARCH_DB: f64 = 24.0;

/// What was measured of one sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    /// The linear factor folded into the sample's `gain`.
    pub trim: f32,
    /// The shelf, in dB, that takes this layer to the next one's brightness; `None` on the top.
    pub tilt_to_next_db: Option<f32>,
    /// The correlation with the next layer's window (-1..=1); `None` on the top.
    pub coherence_to_next: Option<f32>,
    /// The shelf's power terms `[r1, r2]`.
    pub shelf_power: [f32; 2],
}

/// The first 200 ms after the strike, all channels interleaved.
fn window(sample: &SetSample, pre_roll: usize, rate: u32) -> &[i16] {
    let audio = &sample.audio;
    let from = (pre_roll * audio.channels).min(audio.samples.len());
    let len = (WINDOW_SECS * f64::from(rate)) as usize * audio.channels;
    &audio.samples[from..(from + len).min(audio.samples.len())]
}

/// RMS of the window, `gain` applied.
fn level(sample: &SetSample, pre_roll: usize, rate: u32) -> f64 {
    let part = window(sample, pre_roll, rate);
    let sum: f64 = part.iter().map(|&s| f64::from(s).powi(2)).sum();
    (sum / part.len().max(1) as f64).sqrt() * f64::from(sample.gain) / 32768.0
}

/// The sums behind the brightness of one layer under any shelf gain.
struct Sums {
    high: [f64; 3],
    whole: [f64; 3],
}

impl Sums {
    fn of(sample: &SetSample, pre_roll: usize, rate: u32) -> Self {
        let channels = sample.audio.channels;
        let corner = BiquadCoeffs::first_order(true, TILT_CORNER_HZ, rate as f32);
        let mut filters = vec![[Biquad::new(corner); 3]; channels];
        let (mut high, mut whole) = ([0.0f64; 3], [0.0f64; 3]);
        for (i, &s) in window(sample, pre_roll, rate).iter().enumerate() {
            let x = f32::from(s) / 32768.0;
            let [f1, f2, f3] = &mut filters[i % channels];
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

/// The correlation of two windows of one root; 0 when either is silent.
fn correlation(a: &SetSample, b: &SetSample, pre_roll: usize, rate: u32) -> f32 {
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

/// Measures every sample of `set`: per root, one entry per layer.
pub fn measure(set: &SoundSet) -> Vec<Vec<Measured>> {
    let (pre_roll, rate) = (set.pre_roll_frames as usize, set.sample_rate);
    set.roots
        .iter()
        .map(|root| {
            let levels: Vec<f64> = root
                .samples
                .iter()
                .map(|s| level(s, pre_roll, rate))
                .collect();
            let top = levels.len() - 1;
            let sums: Vec<Sums> = root
                .samples
                .iter()
                .map(|s| Sums::of(s, pre_roll, rate))
                .collect();
            (0..levels.len())
                .map(|l| {
                    // A wind's layers are two takes of a player, levelled by the builder.
                    let trim = if set.kind != SetKind::Wind && levels[l] > 0.0 && levels[top] > 0.0
                    {
                        (levels[top] / levels[l]).clamp(1.0 / MAX_TRIM, MAX_TRIM) as f32
                    } else {
                        1.0
                    };
                    let whole = sums[l].whole[0].max(1e-18);
                    Measured {
                        trim,
                        tilt_to_next_db: (l < top)
                            .then(|| matching_tilt_db(&sums[l], &sums[l + 1]) as f32),
                        coherence_to_next: (l < top).then(|| {
                            correlation(&root.samples[l], &root.samples[l + 1], pre_roll, rate)
                        }),
                        shelf_power: [
                            (sums[l].whole[1] / whole) as f32,
                            (sums[l].whole[2] / whole) as f32,
                        ],
                    }
                })
                .collect()
        })
        .collect()
}

/// Writes `manifest` into `dir`, measures the set it describes and writes it again with the
/// measurements in (the trim folded into every `gain`, the other numbers in their fields).
/// The measured fields the caller holds are replaced; the audio files must be final.
pub fn write_balanced(dir: &Path, manifest: &mut Manifest) -> Result<(), String> {
    let path = dir.join("manifest.json");
    // The first write carries neutral numbers: the loader reads them but the measuring does not.
    for root in &mut manifest.roots {
        let top = root.samples.len().saturating_sub(1);
        for (l, s) in root.samples.iter_mut().enumerate() {
            let tail = (l < top).then_some(0.0);
            (s.tilt_to_next_db, s.coherence_to_next, s.shelf_power) = (tail, tail, [0.0; 2]);
        }
    }
    manifest.write(&path)?;
    let set = SoundSet::load(dir).map_err(|e: LoadError| e.to_string())?;
    for (root, measured) in manifest.roots.iter_mut().zip(measure(&set)) {
        for (s, m) in root.samples.iter_mut().zip(measured) {
            fold(s, m);
        }
    }
    manifest.write(&path)
}

fn fold(sample: &mut Sample, m: Measured) {
    sample.gain *= m.trim;
    sample.tilt_to_next_db = m.tilt_to_next_db;
    sample.coherence_to_next = m.coherence_to_next;
    sample.shelf_power = m.shelf_power;
}
