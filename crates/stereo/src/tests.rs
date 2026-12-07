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

fn correlation(l: &[f32], r: &[f32]) -> f64 {
    let (mut ll, mut rr, mut lr) = (0.0f64, 0.0f64, 0.0f64);
    for (&a, &b) in l.iter().zip(r) {
        ll += (a * a) as f64;
        rr += (b * b) as f64;
        lr += (a * b) as f64;
    }
    lr / (ll * rr).sqrt()
}

/// Runs `input` through Stereoize as a mono source: (left, right) after the side add.
fn stereoized(input: &[f32], amount: f32, sample_rate: f32) -> (Vec<f32>, Vec<f32>) {
    let mut z = Stereoize::new(sample_rate);
    input
        .iter()
        .map(|&x| mid_side::decode(x, z.tick(x, amount)))
        .unzip()
}

fn white(seed: u32, n: usize) -> Vec<f32> {
    let mut noise = Noise(seed);
    (0..n).map(|_| noise.next()).collect()
}

/// Exact 1/f pink noise at 48 kHz, 20 Hz and up, shaped in the spectrum of white noise
/// (`n` a power of two), scaled to a peak of about 1.
fn pink(seed: u32, n: usize) -> Vec<f32> {
    let mut re = white(seed, n);
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let first = (20.0 * n as f32 / 48_000.0).ceil() as usize;
    for k in 0..=n / 2 {
        let gain = if k < first {
            0.0
        } else {
            1.0 / (k as f32).sqrt()
        };
        for bin in [k, (n - k) % n] {
            re[bin] *= gain;
            im[bin] *= gain;
        }
    }
    fft::ifft_real_in_place(&mut re, &mut im);
    let peak = re.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    re.iter().map(|v| v / peak).collect()
}

fn tone(hz: f32, sample_rate: f32) -> Vec<f32> {
    (0..sample_rate as usize)
        .map(|n| (TAU * hz * n as f32 / sample_rate).sin())
        .collect()
}

/// Correlation of the second half of a render (the filters have settled).
fn settled_correlation(input: &[f32], amount: f32, sample_rate: f32) -> f64 {
    let (l, r) = stereoized(input, amount, sample_rate);
    let from = input.len() / 4;
    correlation(&l[from..], &r[from..])
}

#[test]
fn pan_centre_is_bit_exact() {
    assert_eq!(image_gains(0.0, -1.0, 1.0), (1.0, 0.0, 0.0, 1.0));
    assert_eq!(constant_power(0.0), (1.0, 0.0));
    assert_eq!(constant_power(1.0), (0.0, 1.0));
}

#[test]
fn constant_power_unity_is_constant_power_times_root_two() {
    for t in [0.0, 0.1, 0.25, 0.5, 0.8, 1.0] {
        let (l, r) = constant_power(t);
        assert_eq!(
            constant_power_unity(t),
            (std::f32::consts::SQRT_2 * l, std::f32::consts::SQRT_2 * r)
        );
    }
    let (l, r) = constant_power_unity(0.5);
    assert!((l - 1.0).abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
}

#[test]
fn balance_only_turns_the_far_side_down() {
    assert_eq!(balance(0.0), (1.0, 1.0));
    assert_eq!(balance(-1.0), (1.0, 0.0));
    assert_eq!(balance(1.0), (0.0, 1.0));
    assert_eq!(balance(0.5), (0.5, 1.0));
    assert_eq!(balance(-0.5), (1.0, 0.5));
    assert_eq!(balance(7.0), (0.0, 1.0));
}

#[test]
fn hard_left_reaches_right_at_full_pan() {
    // A signal only on the left, the pair panned fully right: it is only on the right, at
    // its full level.
    let (l_to_l, l_to_r, _, _) = image_gains(1.0, -1.0, 1.0);
    assert_eq!((l_to_l, l_to_r), (0.0, 1.0));
    // Half way it is in both, with the power constant.
    let (l_to_l, l_to_r, _, _) = image_gains(0.5, -1.0, 1.0);
    assert!(l_to_l > 0.1 && l_to_r > 0.1);
    assert!((l_to_l * l_to_l + l_to_r * l_to_r - 1.0).abs() < 1e-6);
}

#[test]
fn mono_level_at_full_pan_is_plus_6db_peak() {
    // L = R = 1 at full pan: both sources land on the right, the sum is 2 (+6 dB).
    let (l_to_l, l_to_r, r_to_l, r_to_r) = image_gains(1.0, -1.0, 1.0);
    assert_eq!(l_to_l + r_to_l, 0.0);
    assert!((l_to_r + r_to_r - 2.0).abs() < 1e-6);
}

#[test]
fn dual_pan_with_reversed_edges_swaps_the_channels() {
    assert_eq!(image_gains(0.0, 1.0, -1.0), (0.0, 1.0, 1.0, 0.0));
}

#[test]
fn width_one_is_bit_exact() {
    assert_eq!(mid_side::side_step(1.0, 1e-8, 1.0), (1.0, 1e-8));
}

#[test]
fn width_zero_is_mono() {
    let (l, r) = mid_side::side_step(0.8, -0.2, 0.0);
    assert_eq!(l, r);
    assert!((l - 0.3).abs() < 1e-7);
}

#[test]
fn encode_then_decode_is_close() {
    // Halving and adding are exact in f32 except for the rounding of l + r: within 1 ulp-ish.
    let mut noise = Noise(7);
    for _ in 0..10_000 {
        let (l, r) = (noise.next(), noise.next());
        let (m, s) = mid_side::encode(l, r);
        let (l2, r2) = mid_side::decode(m, s);
        assert!((l - l2).abs() < 1e-6 && (r - r2).abs() < 1e-6);
    }
}

#[test]
fn stereoize_keeps_mono_sum() {
    let mut noise = Noise(11);
    for amount in [0.0f32, 0.3, 0.7, 1.0] {
        let mut z = Stereoize::new(48_000.0);
        for _ in 0..20_000 {
            let m = noise.next();
            let (l, r) = mid_side::decode(m, z.tick(m, amount));
            assert!((l + r - 2.0 * m).abs() < 1e-6);
        }
    }
}

#[test]
fn stereoize_leaves_the_bass_centred() {
    let c80 = settled_correlation(&tone(80.0, 48_000.0), 1.0, 48_000.0);
    let c120 = settled_correlation(&tone(120.0, 48_000.0), 1.0, 48_000.0);
    println!("full amount: 80 Hz {c80:.5}, 120 Hz {c120:.5}");
    assert!(c80 > 0.999, "80 Hz {c80}");
    assert!(c120 > 0.99, "120 Hz {c120}");
}

#[test]
fn stereoize_decorrelates_noise() {
    let (w, p) = (white(5, 300_000), pink(6, 1 << 19));
    let full = (
        settled_correlation(&w, 1.0, 48_000.0),
        settled_correlation(&p, 1.0, 48_000.0),
    );
    let half = (
        settled_correlation(&w, 0.5, 48_000.0),
        settled_correlation(&p, 0.5, 48_000.0),
    );
    println!(
        "full: white {:.3} pink {:.3}; half: white {:.3} pink {:.3}",
        full.0, full.1, half.0, half.1
    );
    assert!((0.2..0.3).contains(&full.0), "full white {}", full.0);
    assert!((0.42..0.5).contains(&full.1), "full pink {}", full.1);
    assert!((0.45..0.6).contains(&half.0), "half white {}", half.0);
    assert!((0.65..0.75).contains(&half.1), "half pink {}", half.1);
}

#[test]
fn stereoize_leans_left_and_right_in_turn_in_every_third_octave() {
    use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams};
    let sr = 48_000.0f32;
    let noise = white(21, 3 * 48_000);
    let mut f = 25.0f32;
    while f < 16_100.0 {
        let band = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::BandPass,
                freq_hz: f,
                gain_db: 0.0,
                q: 4.32,
            },
            sr,
        );
        let mut filter = Biquad::new(band);
        let input: Vec<f32> = noise.iter().map(|&x| filter.process(x)).collect();
        let (l, r) = stereoized(&input, 1.0, sr);
        let power = |x: &[f32]| x.iter().map(|&v| (v * v) as f64).sum::<f64>();
        let ratio_db = 10.0 * (power(&l) / power(&r)).log10();
        // Which side leads, per 20 ms block: the sign of mid x side-add.
        let mut z = Stereoize::new(sr);
        let mut signs = Vec::new();
        for block in input.chunks(960) {
            let lean: f32 = block.iter().map(|&m| m * z.tick(m, 1.0)).sum();
            signs.push(lean > 0.0);
        }
        let flips = signs.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(ratio_db.abs() <= 6.0, "{f} Hz: L/R {ratio_db} dB");
        assert!(flips >= 5, "{f} Hz: {flips} sign changes");
        f *= 2.0f32.powf(1.0 / 3.0);
    }
}

#[test]
fn stereoize_behaves_the_same_at_every_sample_rate() {
    let at_48k = settled_correlation(&white(5, 300_000), 1.0, 48_000.0);
    for sr in [44_100.0f32, 96_000.0, 192_000.0] {
        let c = settled_correlation(&white(5, 6 * sr as usize), 1.0, sr);
        let bass = settled_correlation(&tone(120.0, sr), 1.0, sr);
        println!("{sr}: white {c:.3}, 120 Hz {bass:.5}");
        assert!((c - at_48k).abs() < 0.03, "{sr}: {c} against {at_48k}");
        assert!(bass > 0.99, "{sr}: 120 Hz {bass}");
    }
}

#[test]
fn stereoize_reset_then_silence_is_exact_zero() {
    let mut z = Stereoize::new(48_000.0);
    for x in white(3, 5000) {
        z.tick(x, 1.0);
    }
    z.reset();
    for _ in 0..5000 {
        assert_eq!(z.tick(0.0, 1.0), 0.0);
    }
}

#[test]
fn stereoize_never_allocates() {
    let mut z = Stereoize::new(48_000.0);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    let mut acc = 0.0f32;
    for n in 0..4096 {
        let m = (n as f32 * 0.01).sin();
        let (l, r) = mid_side::decode(m, z.tick(m, 0.5));
        let (l, r) = mid_side::side_step(l, r, 0.5);
        acc = l * r + image_gains(0.2, -1.0, 1.0).0;
    }
    z.reset();
    assert!(acc.is_finite());
    assert_eq!(events(), before);
}

#[test]
fn the_pair_stands_where_the_angle_law_says() {
    // (pan, spread in degrees) -> the two sources' angles.
    for (pan, spread, want) in [
        (0.0, 60.0, [-60.0, 60.0]),
        (0.0, 90.0, [-90.0, 90.0]),
        (0.0, 30.0, [-30.0, 30.0]),
        (0.0, 0.0, [0.0, 0.0]),
        (-0.5, 60.0, [-75.0, 0.0]),
        (-1.0, 60.0, [-90.0, -60.0]),
        (-1.0, 0.0, [-90.0, -90.0]),
    ] {
        let got = pair_positions(pan, spread).map(|p| p * 90.0);
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-4, "pan {pan}, spread {spread}: {got:?}");
        }
    }
}
