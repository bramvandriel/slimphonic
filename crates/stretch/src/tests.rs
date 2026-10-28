use super::*;
use std::f32::consts::TAU;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const SR: u32 = 48_000;

fn sine(freq: f32, secs: f32, phase: f32) -> Vec<f32> {
    (0..(SR as f32 * secs) as usize)
        .map(|i| 0.5 * (TAU * freq * i as f32 / SR as f32 + phase).sin())
        .collect()
}

fn interleave(chans: &[&[f32]]) -> Vec<f32> {
    (0..chans[0].len())
        .flat_map(|i| chans.iter().map(move |c| c[i]))
        .collect()
}

fn channel(buf: &[f32], channels: usize, c: usize) -> Vec<f32> {
    buf.iter().skip(c).step_by(channels).copied().collect()
}

/// Hann-windowed spectrum of the middle 80 % (up to 65536 samples, centred).
fn middle_spectrum(x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let len = x.len();
    let n = (len * 8 / 10).next_power_of_two() / 2;
    let n = n.min(65_536);
    let start = len / 2 - n / 2;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n).map(|i| x[start + i] * w[i]).collect();
    let mut im = vec![0.0; n];
    fft::fft_in_place(&mut re, &mut im);
    (re, im)
}

/// Frequency of the strongest bin, parabolic-interpolated, and its bin.
fn peak(x: &[f32]) -> (f32, usize, usize) {
    let (re, im) = middle_spectrum(x);
    let n = re.len();
    let p: Vec<f32> = (0..n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect();
    let k = (1..n / 2 - 1)
        .max_by(|&a, &b| p[a].total_cmp(&p[b]))
        .unwrap();
    let (a, b, c) = (p[k - 1].ln(), p[k].ln(), p[k + 1].ln());
    let d = 0.5 * (a - c) / (a - 2.0 * b + c);
    ((k as f32 + d) * SR as f32 / n as f32, k, n)
}

/// Power within +-4 bins of `k`, and the total power.
fn band_and_total(x: &[f32], k: usize) -> (f32, f32) {
    let (re, im) = middle_spectrum(x);
    let p = |k: usize| re[k] * re[k] + im[k] * im[k];
    let band = (k - 4..=k + 4).map(p).sum();
    let total = (1..re.len() / 2).map(p).sum();
    (band, total)
}

fn db(x: f32) -> f32 {
    10.0 * x.max(1e-30).log10()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn a_sine_stretched_1_2x_stays_a_sine_at_its_pitch() {
    let out = stretch_buffer(&sine(1000.0, 2.0, 0.0), 1, SR, 1.2);
    let (f, k, _) = peak(&out);
    assert!((f - 1000.0).abs() < 1.0, "dominant {f} Hz");
    let (band, total) = band_and_total(&out, k);
    let thdn = db((total - band) / band);
    assert!(thdn < -40.0, "THD+N {thdn} dB");
}

#[test]
fn a_two_tone_keeps_both_partials() {
    let a = sine(440.0, 2.0, 0.0);
    let b = sine(659.26, 2.0, 0.0);
    let mix: Vec<f32> = a.iter().zip(&b).map(|(x, y)| 0.5 * (x + y)).collect();
    let out = stretch_buffer(&mix, 1, SR, 1.2);
    for (want, source) in [(440.0, &a), (659.26, &b)] {
        let (_, kin, _) = peak(source);
        let (in_band, _) = band_and_total(source, kin);
        let (re, im) = middle_spectrum(&out);
        let n = re.len();
        let k0 = (want * n as f32 / SR as f32).round() as usize;
        let p = |k: usize| re[k] * re[k] + im[k] * im[k];
        let k = (k0 - 3..=k0 + 3)
            .max_by(|&x, &y| p(x).total_cmp(&p(y)))
            .unwrap();
        let f = k as f32 * SR as f32 / n as f32;
        assert!((f - want).abs() < 1.0, "partial {want}: found {f}");
        let band: f32 = (k - 4..=k + 4).map(p).sum();
        // The mix halves each tone; compare with the source tone at half amplitude.
        let diff = db(band / (in_band * 0.25));
        assert!(diff.abs() < 1.0, "partial {want}: level off by {diff} dB");
    }
}

#[test]
fn the_length_is_exact() {
    for ratio in [0.5, 0.8, 1.25, 2.0, 3.7] {
        for frames in [1usize, 777, 10_001, 30_000] {
            let input = sine(300.0, 1.0, 0.0)[..frames.min(48_000)].to_vec();
            let out = stretch_buffer(&input, 1, SR, ratio);
            assert_eq!(
                out.len(),
                (input.len() as f64 * ratio).round() as usize,
                "ratio {ratio} frames {frames}"
            );
        }
    }
    let stereo = interleave(&[&sine(300.0, 0.3, 0.0), &sine(300.0, 0.3, 1.0)]);
    assert_eq!(stretch_buffer(&stereo, 2, SR, 1.3).len() % 2, 0);
}

#[test]
fn a_click_lands_where_the_ratio_puts_it() {
    let mut input = vec![0.0f32; 48_000];
    for i in 0..32 {
        input[24_000 + i] = 1.0 - i as f32 / 32.0;
    }
    for ratio in [0.5, 1.5, 3.0] {
        let out = stretch_buffer(&input, 1, SR, ratio);
        let at = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0 as f64;
        let want = 24_000.0 * ratio;
        assert!(
            (at - want).abs() < 600.0,
            "ratio {ratio}: at {at}, want {want}"
        );
    }
}

#[test]
fn ratio_one_is_bit_for_bit() {
    let input = sine(777.0, 0.5, 0.3);
    assert_eq!(stretch_buffer(&input, 1, SR, 1.0), input);
}

#[test]
fn a_hard_left_signal_stays_hard_left() {
    let left = sine(500.0, 1.0, 0.0);
    let right = vec![0.0; left.len()];
    let out = stretch_buffer(&interleave(&[&left, &right]), 2, SR, 1.5);
    let l = rms(&channel(&out, 2, 0));
    let r = rms(&channel(&out, 2, 1));
    assert!(l > 0.1, "left level {l}");
    assert!(
        db(r * r / (l * l)) < -60.0,
        "right {} dB",
        db(r * r / (l * l))
    );
}

#[test]
fn stereo_phase_difference_is_kept() {
    let l = sine(1000.0, 2.0, 0.0);
    let r = sine(1000.0, 2.0, -TAU / 4.0);
    let out = stretch_buffer(&interleave(&[&l, &r]), 2, SR, 1.2);
    let (lo, ro) = (channel(&out, 2, 0), channel(&out, 2, 1));
    let (lr, li) = middle_spectrum(&lo);
    let (rr, ri) = middle_spectrum(&ro);
    let (_, k, _) = peak(&lo);
    let cross_re = lr[k] * rr[k] + li[k] * ri[k];
    let cross_im = li[k] * rr[k] - lr[k] * ri[k];
    let deg = cross_im.atan2(cross_re).to_degrees();
    assert!((deg - 90.0).abs() < 10.0, "phase difference {deg} degrees");
}

#[test]
fn a_steady_sine_keeps_its_level_within_half_a_db() {
    let input = sine(1000.0, 2.0, 0.0);
    for ratio in [0.7, 1.2, 1.8, 3.0] {
        let out = stretch_buffer(&input, 1, SR, ratio);
        let mid = |x: &[f32]| rms(&x[x.len() / 10..x.len() * 9 / 10]);
        let d = db(mid(&out).powi(2) / mid(&input).powi(2));
        assert!(d.abs() < 0.5, "ratio {ratio}: {d} dB");
    }
}

fn noise(len: usize) -> Vec<f32> {
    let mut s = 12345u32;
    (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

#[test]
fn extreme_ratios_stay_finite_and_bounded() {
    let input = noise(60_000);
    for ratio in [0.25, 4.0] {
        let out = stretch_buffer(&input, 1, SR, ratio);
        assert!(out.iter().all(|v| v.is_finite()));
        let peak_in = input.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let peak_out = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak_out < 4.0 * peak_in, "ratio {ratio}: peak {peak_out}");
    }
}

#[test]
fn process_allocates_nothing_after_new() {
    let mut s = Stretcher::new(2, SR);
    let a = noise(5000);
    let input = [a.as_slice(), a.as_slice()];
    let mut o0 = vec![0.0; 6000];
    let mut o1 = vec![0.0; 6000];
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    {
        let mut out = [o0.as_mut_slice(), o1.as_mut_slice()];
        s.process(&input, &mut out);
        s.flush(&mut out);
    }
    assert_eq!(events() - before, 0);
}

#[test]
fn deterministic() {
    let input = noise(40_000);
    let a = stretch_buffer(&input, 1, SR, 3.0);
    let b = stretch_buffer(&input, 1, SR, 3.0);
    assert_eq!(a, b);
}

#[test]
#[ignore]
fn bench_stretch() {
    let secs = 10.0;
    let l = sine(440.0, secs, 0.0);
    let r = noise(l.len());
    let input = interleave(&[&l, &r]);
    let start = std::time::Instant::now();
    let out = stretch_buffer(&input, 2, SR, 1.2);
    let ms = start.elapsed().as_secs_f64() * 1000.0 / secs as f64;
    println!(
        "stretch: {ms:.2} ms per second of stereo 48 kHz audio at ratio 1.2 ({} frames)",
        out.len() / 2
    );
}
