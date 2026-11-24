//! Measurements, not guards (all `#[ignore]`d, they print): how much rounding noise the f32
//! transposed direct form II `Biquad` adds at low cutoffs, and what f64 state would cost.
//! Run: `cargo test --release noise_tests -- --ignored --nocapture --test-threads=1`.
//!
//! Method: the reference runs the SAME coefficients (the f32 ones, widened) through the same
//! recursion with f64 state and arithmetic, so the difference is purely the f32 rounding of
//! the state and products, not a coefficient-quantisation difference. The error is
//! `f32 output - f64 output` over seconds 1..4 of a 4 s run; its level is the RMS in dB
//! relative to the input RMS, and its spectrum (Hann-windowed FFT of the last 2^k samples that
//! fit 3 s) gives the share of error energy below 40 Hz and below 200 Hz.

use super::*;
use std::hint::black_box;
use xorshift::XorShift64Star;

const RATES: [f32; 3] = [48_000.0, 96_000.0, 192_000.0];

/// An f64 transposed DF2 section with the f32 coefficients widened.
#[derive(Clone, Copy)]
struct Ref {
    b: [f64; 3],
    a: [f64; 2],
    s: [f64; 2],
}

impl Ref {
    fn new(c: BiquadCoeffs) -> Self {
        Self {
            b: [c.b0 as f64, c.b1 as f64, c.b2 as f64],
            a: [c.a1 as f64, c.a2 as f64],
            s: [0.0; 2],
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.s[0];
        self.s[0] = self.b[1] * x - self.a[0] * y + self.s[1];
        self.s[1] = self.b[2] * x - self.a[1] * y;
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

fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

/// (error dB re input, share of error energy below 40 Hz, below 200 Hz).
fn error_report(input: &[f32], err: &[f64], rate: f32) -> (f64, f64, f64) {
    let skip = rate as usize;
    let input_rms = rms(&input[skip..].iter().map(|&v| v as f64).collect::<Vec<_>>());
    let db = 20.0 * (rms(&err[skip..]) / input_rms).log10();
    let n = 1usize << ((3.0 * rate as f64).log2().floor() as u32);
    let win = fft::hann_window(n);
    let mut re: Vec<f32> = err[skip..skip + n]
        .iter()
        .zip(&win)
        .map(|(&e, &w)| e as f32 * w)
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut total, mut below40, mut below200) = (0.0f64, 0.0f64, 0.0f64);
    for k in 1..n / 2 {
        let p = (re[k] as f64).powi(2) + (im[k] as f64).powi(2);
        let hz = k as f64 * rate as f64 / n as f64;
        total += p;
        if hz < 40.0 {
            below40 += p;
        }
        if hz < 200.0 {
            below200 += p;
        }
    }
    (db, 100.0 * below40 / total, 100.0 * below200 / total)
}

fn print_row(name: &str, rate: f32, sig: &str, input: &[f32], err: &[f64]) {
    let (db, p40, p200) = error_report(input, err, rate);
    println!(
        "{name:<28} {:>3} kHz {sig:<5} error {db:7.1} dB re input, <40 Hz {p40:5.1}%, <200 Hz {p200:5.1}%",
        rate as u32 / 1000
    );
}

fn inputs(rate: f32) -> [(&'static str, Vec<f32>); 2] {
    let frames = 4 * rate as usize;
    [("sine", sine(rate, frames)), ("noise", noise(frames))]
}

/// The raw f32 `Biquad` against the f64 reference.
#[test]
#[ignore = "measurement: prints"]
fn raw_biquad_rounding_noise_against_an_f64_reference() {
    let filters = [
        ("HP 20 Hz", FilterKind::HighPass, 20.0, 0.0),
        ("HP 30 Hz", FilterKind::HighPass, 30.0, 0.0),
        ("HP 150 Hz", FilterKind::HighPass, 150.0, 0.0),
        ("LowShelf 30 Hz +6 dB", FilterKind::LowShelf, 30.0, 6.0),
        ("Peaking 30 Hz +6 dB", FilterKind::Peaking, 30.0, 6.0),
    ];
    for (name, kind, freq_hz, gain_db) in filters {
        for rate in RATES {
            let params = FilterParams {
                kind,
                freq_hz,
                gain_db,
                q: BUTTERWORTH_Q,
            };
            let c = BiquadCoeffs::from_params(&params, rate);
            for (sig, x) in inputs(rate) {
                let (mut f, mut r) = (Biquad::new(c), Ref::new(c));
                let err: Vec<f64> = x
                    .iter()
                    .map(|&v| f.process(v) as f64 - r.process(v as f64))
                    .collect();
                print_row(name, rate, sig, &x, &err);
            }
        }
    }
}

/// An `EqBand` high-pass (12 dB/oct, one stage; and 48 dB/oct, four stages) against the f64
/// cascade of the same `eq_stage_coeffs`.
#[test]
#[ignore = "measurement: prints"]
fn eq_band_high_pass_rounding_noise_against_an_f64_reference() {
    for (freq_hz, stages) in [(20.0, 1), (20.0, 4), (30.0, 1), (30.0, 4)] {
        for rate in RATES {
            let params = FilterParams {
                kind: FilterKind::HighPass,
                freq_hz,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            };
            let coeffs = eq_stage_coeffs(&params, stages, rate);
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
                let mut chain: Vec<Ref> = coeffs[..stages].iter().map(|&c| Ref::new(c)).collect();
                let err: Vec<f64> = x
                    .iter()
                    .zip(&out)
                    .map(|(&v, &o)| {
                        let y = chain.iter_mut().fold(v as f64, |a, s| s.process(a));
                        o as f64 - y
                    })
                    .collect();
                print_row(
                    &format!("EqBand HP {freq_hz} Hz, {stages} st"),
                    rate,
                    sig,
                    &x,
                    &err,
                );
            }
        }
    }
}

/// ns per sample: the f32 `Biquad::process` against f64 state and coefficients (f32 in and
/// out, the same denormal flush), 1e7 samples of noise, 20 Hz high-pass at 48 kHz, best of 5.
#[test]
#[ignore = "measurement: prints, release only"]
fn biquad_cost_f32_state_against_f64_state() {
    const N: usize = 10_000_000;
    let x = noise(65_536);
    let params = FilterParams {
        kind: FilterKind::HighPass,
        freq_hz: 20.0,
        gain_db: 0.0,
        q: BUTTERWORTH_Q,
    };
    let c = BiquadCoeffs::from_params(&params, 48_000.0);
    let (mut best32, mut best64) = (f64::MAX, f64::MAX);
    let mut sink = 0.0f32;
    for _ in 0..5 {
        let mut f = Biquad::new(c);
        let t = std::time::Instant::now();
        for i in 0..N {
            sink += f.process(black_box(x[i & 65_535]));
        }
        best32 = best32.min(t.elapsed().as_nanos() as f64 / N as f64);

        let mut r = Ref::new(c);
        let t = std::time::Instant::now();
        for i in 0..N {
            let xi = black_box(x[i & 65_535]) as f64;
            let y = r.b[0] * xi + r.s[0];
            r.s[0] = r.b[1] * xi - r.a[0] * y + r.s[1];
            r.s[1] = r.b[2] * xi - r.a[1] * y;
            if r.s[0].abs() < 1e-15 {
                r.s[0] = 0.0;
            }
            if r.s[1].abs() < 1e-15 {
                r.s[1] = 0.0;
            }
            sink += y as f32;
        }
        best64 = best64.min(t.elapsed().as_nanos() as f64 / N as f64);
    }
    println!("f32 state {best32:.3} ns/sample, f64 state {best64:.3} ns/sample (sink {sink})");
}
