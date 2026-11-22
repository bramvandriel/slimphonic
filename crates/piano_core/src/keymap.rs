//! Which root a key plays and at what ratio: the nearest root, re-pitched.

use crate::set::SoundSet;

/// One key's plan.
#[derive(Clone, Copy, Debug)]
pub struct KeyPlan {
    /// Index into `SoundSet::roots`.
    pub root: usize,
    /// The frames of the file advanced per output frame: the pitch ratio from the root times
    /// the file's rate over the host's.
    pub ratio: f64,
}

/// The plan of every MIDI key for a host at `host_rate`.
///
/// A key plays the nearest root (the higher one on a tie: reading slower never aliases). Each
/// root's `cents` is its own deviation from equal temperament, the tuner's stretch; a key
/// between two roots takes the stretch interpolated linearly in key between them (held flat
/// beyond the outer ones), so the stretch stays one smooth curve and a root itself plays at
/// its recorded pitch, ratio 1 (`stretch_cents`).
pub(crate) fn plan(set: &SoundSet, host_rate: f64) -> [KeyPlan; 128] {
    let roots = &set.roots;
    std::array::from_fn(|key| {
        let root = (0..roots.len())
            .min_by_key(|&r| {
                let d = (key as i32 - i32::from(roots[r].midi)).abs();
                // On a tie the higher root, which sorts first.
                (d, std::cmp::Reverse(roots[r].midi))
            })
            .unwrap_or(0);
        KeyPlan {
            root,
            ratio: ratio(set, key as u8, root, 0.0, host_rate),
        }
    })
}

/// The frames of `root`'s file advanced per output frame at `host_rate` to sound `key`, plus
/// `extra_cents` (a unison's detune): the semitones from the root, the tuner's stretch at the
/// key less the root's own deviation, the extra cents, over the file's rate against the host's.
pub(crate) fn ratio(set: &SoundSet, key: u8, root: usize, extra_cents: f64, host_rate: f64) -> f64 {
    let r = &set.roots[root];
    let semitones = f64::from(key) - f64::from(r.midi)
        + (stretch_cents(set, f64::from(key)) - f64::from(r.cents)) / 100.0
        + extra_cents / 100.0;
    2f64.powf(semitones / 12.0) * (f64::from(set.sample_rate) / host_rate)
}

/// The tuner's stretch at `key` in cents: the roots' own deviations interpolated linearly in
/// key, flat beyond the outer roots.
pub(crate) fn stretch_cents(set: &SoundSet, key: f64) -> f64 {
    let roots = &set.roots;
    match roots.iter().position(|r| f64::from(r.midi) >= key) {
        None => f64::from(roots[roots.len() - 1].cents),
        Some(0) => f64::from(roots[0].cents),
        Some(i) if f64::from(roots[i].midi) == key => f64::from(roots[i].cents),
        Some(i) => {
            let (lo, hi) = (&roots[i - 1], &roots[i]);
            let t = (key - f64::from(lo.midi)) / f64::from(hi.midi - lo.midi);
            f64::from(lo.cents) + t * (f64::from(hi.cents) - f64::from(lo.cents))
        }
    }
}
