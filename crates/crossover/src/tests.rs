use super::*;
use std::f32::consts::TAU;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

struct Noise(u32);

impl Noise {
    /// Uniform in -1..1 (xorshift32).
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

fn log_tones(sample_rate: f32) -> Vec<f32> {
    let (lo, hi) = (20.0f32, 0.42 * sample_rate);
    (0..60)
        .map(|i| lo * (hi / lo).powf(i as f32 / 59.0))
        .collect()
}

fn db(ratio: f32) -> f32 {
    20.0 * ratio.log10()
}

#[test]
fn lr4_sum_is_flat() {
    for sr in [48_000.0f32, 96_000.0] {
        for split in [250.0f32, 1000.0] {
            // Analytic: the bands are in phase, so their magnitudes add. Not 60 Hz: the f32
            // evaluator itself loses ~0.06 dB near DC at 96 kHz; the measured check covers it.
            let lp = band_coeffs(FilterKind::LowPass, split, sr);
            let hp = band_coeffs(FilterKind::HighPass, split, sr);
            for f in log_tones(sr) {
                let l = 2.0 * lp.magnitude_response_db(f, sr);
                let h = 2.0 * hp.magnitude_response_db(f, sr);
                let sum = db(10f32.powf(l / 20.0) + 10f32.powf(h / 20.0));
                assert!(
                    sum.abs() < 0.02,
                    "analytic sr {sr} split {split} f {f}: {sum} dB"
                );
            }
        }
        // Measured: steady-state RMS of low + high against the input.
        let mut worst = 0.0f32;
        for split in [250.0f32, 1000.0] {
            for f in log_tones(sr) {
                let mut x = Lr4Crossover::new(split, sr);
                let settle = (2.0 * sr) as usize;
                let measure = (2.0 * sr) as usize;
                let (mut e_in, mut e_out) = (0.0f64, 0.0f64);
                for n in 0..settle + measure {
                    let s = 0.5 * (TAU * f * n as f32 / sr).sin();
                    let (lo, hi) = x.split(s);
                    if n >= settle {
                        e_in += (s * s) as f64;
                        e_out += ((lo + hi) * (lo + hi)) as f64;
                    }
                }
                let err = db((e_out / e_in).sqrt() as f32);
                worst = worst.max(err.abs());
                assert!(err.abs() < 0.05, "sr {sr} split {split} f {f}: {err} dB");
            }
        }
        println!("sr {sr}: worst measured sum error {worst:.4} dB");
    }
}

#[test]
fn each_band_is_6_db_down_at_the_split() {
    for sr in [48_000.0f32, 96_000.0] {
        for split in [60.0f32, 250.0, 1000.0] {
            for kind in [FilterKind::LowPass, FilterKind::HighPass] {
                let c = band_coeffs(kind, split, sr);
                let d = 2.0 * c.magnitude_response_db(split, sr);
                assert!(
                    (d + 6.02).abs() < 0.05,
                    "{kind:?} sr {sr} split {split}: {d} dB"
                );
            }
        }
    }
}

#[test]
fn a_frequency_sweep_mid_stream_stays_finite_and_bounded() {
    let sr = 48_000.0;
    let mut x = StereoLr4::new(60.0, sr);
    let mut noise = Noise(0x1234_5678);
    let total = 4 * sr as usize;
    for n in 0..total {
        if n % 16 == 0 {
            x.set_frequency(60.0 * (1000.0f32 / 60.0).powf(n as f32 / total as f32));
        }
        let s = 0.5 * noise.next();
        for c in [&mut x.l, &mut x.r] {
            let (lo, hi) = c.split(s);
            for y in [lo, hi, lo + hi] {
                assert!(y.is_finite() && y.abs() < 4.0, "n {n}: {y}");
            }
        }
    }
}

#[test]
fn set_frequency_clamps() {
    let mut x = Lr4Crossover::new(1.0, 48_000.0);
    assert_eq!(x.frequency(), MIN_FREQ_HZ);
    x.set_frequency(1e9);
    assert_eq!(x.frequency(), 0.45 * 48_000.0);
}

#[test]
fn reset_returns_exact_silence() {
    let mut x = StereoLr4::new(250.0, 48_000.0);
    let mut noise = Noise(7);
    for _ in 0..1000 {
        x.l.split(noise.next());
        x.r.split(noise.next());
    }
    x.reset();
    let z = [0.0f32; 64];
    let (mut a, mut b, mut c, mut d) = ([1.0f32; 64], [1.0f32; 64], [1.0f32; 64], [1.0f32; 64]);
    x.split_block(&z, &z, &mut a, &mut b, &mut c, &mut d);
    for buf in [a, b, c, d] {
        assert!(buf.iter().all(|&v| v == 0.0));
    }
}

#[test]
fn split_never_allocates() {
    let mut x = StereoLr4::new(250.0, 48_000.0);
    let input = vec![0.25f32; 512];
    let mut out = vec![vec![0.0f32; 512]; 4];
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for i in 0..100 {
        x.set_frequency(100.0 + i as f32);
        let [a, b, c, d] = &mut out[..] else {
            unreachable!()
        };
        x.split_block(&input, &input, a, b, c, d);
    }
    assert_eq!(events(), before);
}

#[test]
#[ignore]
fn bench_ns_per_sample() {
    let mut x = StereoLr4::new(250.0, 48_000.0);
    let mut noise = Noise(99);
    let input: Vec<f32> = (0..4096).map(|_| noise.next()).collect();
    let mut out = vec![vec![0.0f32; 4096]; 4];
    let reps = 2000;
    let start = std::time::Instant::now();
    for _ in 0..reps {
        let [a, b, c, d] = &mut out[..] else {
            unreachable!()
        };
        x.split_block(&input, &input, a, b, c, d);
        std::hint::black_box(&out);
    }
    let ns = start.elapsed().as_nanos() as f64 / (reps * 4096) as f64;
    println!(
        "stereo LR4 split: {ns:.2} ns per frame ({:.2} per channel-sample)",
        ns / 2.0
    );
}
