//! Bram #13: every exciter plays the Init note (A3, v100) as loud as the
//! pick, on both tiers: BS.1770 K-weighted loudness over the note's first
//! 400 ms, within 1 LU.

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

/// One BS.1770 K-weighting biquad (48 kHz coefficients).
struct Biquad {
    b: [f64; 3],
    a: [f64; 3],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[1] * self.y[0]
            - self.a[2] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Loudness (LUFS, mono) of `x`: K-weighting, then -0.691 + 10 log10 of
/// the mean square.
pub fn loudness(x: &[f32]) -> f64 {
    let mut shelf = Biquad {
        b: [
            1.535_124_859_586_97,
            -2.691_696_189_406_38,
            1.198_392_810_852_85,
        ],
        a: [1.0, -1.690_659_293_182_41, 0.732_480_774_215_85],
        x: [0.0; 2],
        y: [0.0; 2],
    };
    let mut high_pass = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [1.0, -1.990_047_454_833_98, 0.990_072_250_366_21],
        x: [0.0; 2],
        y: [0.0; 2],
    };
    let ms = x
        .iter()
        .map(|&v| high_pass.tick(shelf.tick(v as f64)).powi(2))
        .sum::<f64>()
        / x.len() as f64;
    -0.691 + 10.0 * ms.log10()
}

/// (peak dBFS over 1 s, loudness of the first 400 ms) of A3 at `velocity`.
pub fn level(tier: f64, exciter: usize, velocity: f64) -> (f64, f64) {
    let mut inst = Instrument::new();
    inst.set_param_now(params::TIER, tier);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.activate(FS, 256);
    inst.note_on(57, velocity, 0);
    let (mut l, mut r) = (vec![0.0f32; 48_000], vec![0.0f32; 48_000]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    let peak = l.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    (20.0 * peak.log10(), loudness(&l[..19_200]))
}

#[test]
fn every_exciter_is_as_loud_as_the_pick() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        let (_, pick) = level(tier, 0, V100);
        for e in 0..4 {
            let (peak, lufs) = level(tier, e, V100);
            println!(
                "{name} {:<6}: peak {peak:>6.1} dBFS, loudness {lufs:>6.1} LUFS ({:+.1} LU re pick)",
                params::EXCITER_LABELS[e],
                lufs - pick
            );
            assert!(
                (lufs - pick).abs() <= 1.0,
                "{name} {}: {:+.1} LU",
                params::EXCITER_LABELS[e],
                lufs - pick
            );
        }
    }
}
