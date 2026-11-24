//! How much rounding noise the section adds at low cutoffs. The crate's `Biquad` keeps f64
//! coefficients and state; the reference here is a direct form I in f64 (a different
//! recursion, so a shared slip cannot hide), and `OldF32` is the f32 transposed form the
//! crate used to be, kept only to prove these tests would notice a return to it.
//!
//! The error is `section output - reference output` over the last 1.5 s of a 2 s run, as
//! an RMS in dB relative to the input RMS. `cargo test --release noise_tests -- --ignored
//! --nocapture` also prints the cost against the old form.

use super::*;
use std::hint::black_box;
use xorshift::XorShift64Star;

const RATES: [f32; 3] = [48_000.0, 96_000.0, 192_000.0];

/// Every section's error must stay this far below its input. Measured worst case -152.2 dB
/// (the f32 rounding of the output itself); the old f32 form is at -53 to -76 dB.
const EXACT_DB: f64 = -130.0;

/// The reference: direct form I, f64, no flush, the crate's coefficients.
struct Ref {
    c: BiquadCoeffs,
    x: [f64; 2],
    y: [f64; 2],
}

impl Ref {
    fn new(c: BiquadCoeffs) -> Self {
        Self {
            c,
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let c = self.c;
        let y =
            c.b0 * x + c.b1 * self.x[0] + c.b2 * self.x[1] - c.a1 * self.y[0] - c.a2 * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// The section as it was: f32 coefficients and f32 state.
struct OldF32 {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl OldF32 {
    fn new(c: BiquadCoeffs) -> Self {
        Self {
            b: [c.b0 as f32, c.b1 as f32, c.b2 as f32],
            a: [c.a1 as f32, c.a2 as f32],
            z: [0.0; 2],
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = flush_denormal(self.b[1] * x - self.a[0] * y + self.z[1]);
        self.z[1] = flush_denormal(self.b[2] * x - self.a[1] * y);
        y
    }
}

fn sine(rate: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| (std::f64::consts::TAU * 1000.0 * i as f64 / rate as f64).sin() as f32)
        .collect()
}

/// White noise at -12 dBFS RMS (uniform, amplitude 0.2512 * sqrt(3)).
fn noise(frames: usize) -> Vec<f32> {
    let mut rng = XorShift64Star::new(5);
    (0..frames)
        .map(|_| (rng.next_bipolar() * 0.2512 * 3f64.sqrt()) as f32)
        .collect()
}

fn rms(x: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = x.fold((0.0, 0usize), |(s, n), v| (s + v * v, n + 1));
    (sum / n as f64).sqrt()
}

/// The error of `out` against `reference` in dB re `input`, over the last 1.5 s.
fn error_db(input: &[f32], out: &[f32], reference: &[f64], rate: f32) -> f64 {
    let skip = rate as usize / 2;
    let err = rms(out[skip..]
        .iter()
        .zip(&reference[skip..])
        .map(|(&o, &r)| o as f64 - r));
    let level = rms(input[skip..].iter().map(|&v| v as f64));
    // A bit-exact match is -inf: floor it at -300 dB.
    20.0 * (err / level).max(1e-15).log10()
}

fn inputs(rate: f32) -> [(&'static str, Vec<f32>); 2] {
    let frames = 2 * rate as usize;
    [("sine", sine(rate, frames)), ("noise", noise(frames))]
}

const FILTERS: [(&str, FilterKind, f32, f32); 5] = [
    ("HP 20 Hz", FilterKind::HighPass, 20.0, 0.0),
    ("HP 30 Hz", FilterKind::HighPass, 30.0, 0.0),
    ("HP 150 Hz", FilterKind::HighPass, 150.0, 0.0),
    ("LowShelf 30 Hz +6 dB", FilterKind::LowShelf, 30.0, 6.0),
    ("Peaking 30 Hz +6 dB", FilterKind::Peaking, 30.0, 6.0),
];

fn coeffs(kind: FilterKind, freq_hz: f32, gain_db: f32, rate: f32) -> BiquadCoeffs {
    let params = FilterParams {
        kind,
        freq_hz,
        gain_db,
        q: BUTTERWORTH_Q,
    };
    BiquadCoeffs::from_params(&params, rate)
}

#[test]
fn the_section_matches_an_f64_reference_at_every_low_cutoff_and_rate() {
    let mut worst = f64::MIN;
    for (name, kind, freq_hz, gain_db) in FILTERS {
        for rate in RATES {
            let c = coeffs(kind, freq_hz, gain_db, rate);
            for (sig, x) in inputs(rate) {
                let mut f = Biquad::new(c);
                let mut r = Ref::new(c);
                let out: Vec<f32> = x.iter().map(|&v| f.process(v)).collect();
                let want: Vec<f64> = x.iter().map(|&v| r.process(v as f64)).collect();
                let db = error_db(&x, &out, &want, rate);
                worst = worst.max(db);
                println!("{name:<22} {rate:>6} Hz {sig:<5} error {db:7.1} dB");
                assert!(db <= EXACT_DB, "{name} {rate} Hz {sig}: error {db:.1} dB");
            }
        }
    }
    println!("worst error {worst:.1} dB");
}

#[test]
fn an_eq_band_high_pass_matches_an_f64_cascade_at_every_rate() {
    for (freq_hz, stages) in [(20.0, 1), (20.0, 4), (30.0, 1), (30.0, 4)] {
        for rate in RATES {
            let params = FilterParams {
                kind: FilterKind::HighPass,
                freq_hz,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            };
            let stage_coeffs = eq_stage_coeffs(&params, stages, rate);
            for (sig, x) in inputs(rate) {
                let mut band = EqBand::new(
                    FilterKind::HighPass,
                    freq_hz,
                    0.0,
                    BUTTERWORTH_Q,
                    stages,
                    rate,
                    10.0,
                );
                let mut out = x.clone();
                process_block(&mut band, &mut out, &[]);
                let mut chain: Vec<Ref> = stage_coeffs[..stages]
                    .iter()
                    .map(|&c| Ref::new(c))
                    .collect();
                let want: Vec<f64> = x
                    .iter()
                    .map(|&v| chain.iter_mut().fold(v as f64, |a, s| s.process(a)))
                    .collect();
                let db = error_db(&x, &out, &want, rate);
                assert!(
                    db <= EXACT_DB,
                    "EqBand HP {freq_hz} Hz, {stages} st, {rate} Hz {sig}: error {db:.1} dB"
                );
            }
        }
    }
}

#[test]
fn the_old_f32_section_would_fail_these_tests() {
    let rate = 48_000.0;
    let c = coeffs(FilterKind::HighPass, 20.0, 0.0, rate);
    let x = sine(rate, 2 * rate as usize);
    let (mut old, mut r) = (OldF32::new(c), Ref::new(c));
    let out: Vec<f32> = x.iter().map(|&v| old.process(v)).collect();
    let want: Vec<f64> = x.iter().map(|&v| r.process(v as f64)).collect();
    let db = error_db(&x, &out, &want, rate);
    assert!(db > -80.0, "the f32 form's error is {db:.1} dB");
}

#[test]
fn a_filter_fed_silence_emits_no_f32_subnormal() {
    for (kind, freq_hz) in [(FilterKind::HighPass, 20.0), (FilterKind::LowPass, 20.0)] {
        let mut f = Biquad::new(coeffs(kind, freq_hz, 0.0, 48_000.0));
        f.process(1.0);
        for i in 0..200_000 {
            let y = f.process(0.0);
            assert!(y == 0.0 || y.is_normal(), "{kind:?} sample {i}: {y:e}");
        }
        assert_eq!(
            (f.z1, f.z2),
            (0.0, 0.0),
            "{kind:?}: the state never reaches zero"
        );
    }
    // The cascade's narrowing does the same.
    let mut band = BiquadCascade::new(coeffs(FilterKind::HighPass, 20.0, 0.0, 48_000.0), 4);
    band.process(1.0);
    for _ in 0..400_000 {
        let y = band.process(0.0);
        assert!(y == 0.0 || y.is_normal(), "{y:e}");
    }
}

/// ns per sample: the old f32 form against the crate's section, 1e7 samples of noise, 20 Hz
/// high-pass at 48 kHz, best of 5.
#[test]
#[ignore = "measurement: prints, release only"]
fn the_f64_section_costs_no_more_than_ten_percent_over_the_old_f32_one() {
    const N: usize = 10_000_000;
    let x = noise(65_536);
    let c = coeffs(FilterKind::HighPass, 20.0, 0.0, 48_000.0);
    let (mut best_old, mut best_new) = (f64::MAX, f64::MAX);
    let mut sink = 0.0f32;
    for _ in 0..5 {
        let mut f = OldF32::new(c);
        let t = std::time::Instant::now();
        for i in 0..N {
            sink += f.process(black_box(x[i & 65_535]));
        }
        best_old = best_old.min(t.elapsed().as_nanos() as f64 / N as f64);

        let mut f = Biquad::new(c);
        let t = std::time::Instant::now();
        for i in 0..N {
            sink += f.process(black_box(x[i & 65_535]));
        }
        best_new = best_new.min(t.elapsed().as_nanos() as f64 / N as f64);
    }
    println!("old f32 {best_old:.3} ns/sample, f64 {best_new:.3} ns/sample (sink {sink})");
    assert!(best_new <= best_old * 1.10, "f64 is more than 10 % slower");
}
