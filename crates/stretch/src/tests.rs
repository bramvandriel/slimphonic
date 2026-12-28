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

fn never() -> bool {
    false
}

fn offline(x: &[f32], ratio: f64, onsets: &[usize]) -> Stretched {
    let input = StretchInput {
        interleaved: x,
        channels: 1,
        sample_rate: SR,
    };
    stretch_offline(&input, ratio, onsets, &never).unwrap()
}

const CLICK_FIRST: usize = 21_600;
const CLICK_GAP: usize = 24_000;

/// Eight decaying clicks at 120 BPM (24000 frames) in silence, with a lead-in and
/// the last guard ending at the buffer end, so every period is alike.
fn click_train() -> (Vec<f32>, Vec<usize>) {
    let onsets: Vec<usize> = (0..8).map(|i| CLICK_FIRST + i * CLICK_GAP).collect();
    let mut x = vec![0.0f32; 8 * CLICK_GAP];
    for &o in &onsets {
        for i in 0..32 {
            x[o + i] = 0.8 * (1.0 - i as f32 / 32.0);
        }
    }
    (x, onsets)
}

fn peak_near(x: &[f32], at: f64, radius: usize) -> (usize, f32) {
    let lo = (at as usize).saturating_sub(radius);
    let hi = (at as usize + radius).min(x.len());
    let i = (lo..hi)
        .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
        .unwrap();
    (i, x[i].abs())
}

#[test]
fn stretched_length_is_round_n_times_ratio_with_onsets() {
    let x = noise(50_000);
    let sets: [&[usize]; 4] = [&[], &[0], &[3000, 20_000, 40_000], &[100, 49_990]];
    for ratio in [0.5, 0.8, 1.2, 2.5] {
        for onsets in sets {
            let r = offline(&x, ratio, onsets);
            assert_eq!(r.samples.len(), (50_000.0 * ratio).round() as usize);
            assert_eq!(r.map.knots().last().unwrap().1, r.samples.len() as f64);
        }
    }
}

#[test]
fn a_click_train_at_120_stretched_to_100_lands_every_click_within_1_ms() {
    let (x, onsets) = click_train();
    let r = offline(&x, 1.2, &onsets);
    let first = peak_near(&r.samples, r.map.map_frame(onsets[0] as f64), 1000).0;
    for (i, &o) in onsets.iter().enumerate() {
        let want = r.map.map_frame(o as f64);
        let at = peak_near(&r.samples, want, 1000).0;
        assert!(
            (at as f64 - want).abs() <= 48.0,
            "click {i}: {at} vs map {want}"
        );
        let grid = first + i * 28_800;
        assert!(
            (at as i64 - grid as i64).abs() <= 48,
            "click {i}: {at} vs grid {grid}"
        );
    }
}

#[test]
fn unevenly_spread_onsets_land_where_an_even_stretch_puts_them() {
    let dense = |from: usize| (0..16).map(move |i| from + i * 12_000);
    let dense_first: Vec<usize> = dense(6000).chain([240_000, 336_000]).collect();
    let dense_last: Vec<usize> = [48_000, 144_000]
        .into_iter()
        .chain(dense(198_000))
        .collect();
    // Each list with the onsets given up at 0.5, 0.8, 1.2 and 2.0.
    let none: [&[usize]; 4] = [&[]; 4];
    let rows: [(&[usize], [&[usize]; 4]); 6] = [
        (&dense_first, none),
        (&dense_last, none),
        // 70 ms apart: 10 ms between the guards, too little to shorten.
        (&[96_000, 99_360, 200_000], [&[99_360], &[99_360], &[], &[]]),
        // In the first 5 ms and the last 20 ms, where halving leaves the end no room.
        (&[40, 100_000, 383_200], [&[383_200], &[], &[], &[]]),
        // Just past the 10 ms a guard starts early: held from the first frame where it must.
        (&[600], none),
        (&[538], none),
    ];
    for (onsets, given_up) in rows {
        let mut x = vec![0.0f32; 384_000];
        for &o in onsets {
            for i in 0..32 {
                x[o + i] = 0.8 * (1.0 - i as f32 / 32.0);
            }
        }
        for (ratio, given_up) in [0.5, 0.8, 1.2, 2.0].into_iter().zip(given_up) {
            let r = offline(&x, ratio, onsets);
            assert_eq!(r.samples.len(), (384_000.0 * ratio).round() as usize);
            let mut kept = onsets.to_vec();
            kept.retain(|o| !given_up.contains(o));
            assert_eq!(r.onsets, kept, "ratio {ratio}");
            for o in kept {
                let want = ratio * o as f64;
                let mapped = r.map.map_frame(o as f64);
                let heard = peak_near(&r.samples, want, 1000).0 as f64;
                // A guard held from the first frame plays its onset at the source's own time.
                let held = o < 1200 && mapped == o as f64;
                let most = if held {
                    (o as f64 - want).abs() + 1.0
                } else {
                    48.0
                };
                for at in [mapped, heard] {
                    assert!((at - want).abs() <= most, "{o} x {ratio}: {at}, not {want}");
                }
            }
        }
    }
}

#[test]
fn a_kept_hit_near_the_end_leaves_the_tail_its_level() {
    let x = sine(220.0, 2.0, 0.0);
    let r = offline(&x, 1.2, &[95_040]);
    assert_eq!(r.onsets, [95_040]);
    let tail = |s: &[f32]| rms(&s[s.len() - 672..]).powi(2);
    let d = db(tail(&r.samples) / tail(&x));
    assert!(d.abs() < 3.0, "the tail is {d} dB off");
}

#[test]
fn a_run_of_fast_hits_never_drifts_further_than_one_guard() {
    let x = vec![0.0f32; 384_000];
    let onsets: Vec<usize> = (0..25).map(|i| 48_000 + i * 1920).collect();
    // 40 ms apart, a guard 60 ms long: every other one is absorbed.
    let every_other: Vec<usize> = onsets.iter().copied().step_by(2).collect();
    for ratio in [0.8f64, 1.2] {
        let r = offline(&x, ratio, &onsets);
        assert_eq!(r.onsets, every_other, "ratio {ratio}");
        for &o in &onsets {
            let off = (r.map.map_frame(o as f64) - ratio * o as f64).abs();
            let kept = r.onsets.contains(&o);
            let most = if kept {
                48.0
            } else {
                2880.0 * (ratio - 1.0).abs() + 48.0
            };
            assert!(off <= most, "{o} x {ratio}: {off} frames off, kept {kept}");
        }
    }
}

#[test]
fn each_click_keeps_its_peak_within_1_db() {
    let (x, onsets) = click_train();
    let r = offline(&x, 1.2, &onsets);
    for &o in &onsets {
        let (_, p) = peak_near(&r.samples, r.map.map_frame(o as f64), 1000);
        assert!(db(p * p / 0.64).abs() < 1.0, "peak {p}");
    }
}

#[test]
fn no_echo_around_a_kept_click() {
    let (x, onsets) = click_train();
    for ratio in [0.8, 1.2, 1.5] {
        let r = offline(&x, ratio, &onsets);
        for &o in &onsets {
            let (at, p) = peak_near(&r.samples, r.map.map_frame(o as f64), 1000);
            let lo = at.saturating_sub(4800);
            let hi = (at + 4800).min(r.samples.len());
            for i in (lo..hi).filter(|&i| i.abs_diff(at) > 40) {
                let v = r.samples[i].abs();
                assert!(
                    db(v * v / (p * p)) < -30.0,
                    "ratio {ratio}: echo {v} at {i} vs click {at}"
                );
            }
        }
    }
}

#[test]
fn a_sustained_pad_under_hits_keeps_its_level_within_1_5_db() {
    let (clicks, onsets) = click_train();
    let pad: Vec<f32> = sine(220.0, 4.0, 0.0)
        .iter()
        .zip(sine(330.0, 4.0, 0.0))
        .map(|(a, b)| 0.25 * (a + b))
        .collect();
    let x: Vec<f32> = clicks.iter().zip(&pad).map(|(c, p)| c + p).collect();
    let r = offline(&x, 1.2, &onsets);
    let mut levels = Vec::new();
    for w in onsets.windows(2) {
        let start = r.map.map_frame((w[0] + 2400) as f64) as usize;
        let end = r.map.map_frame((w[1] - 480) as f64) as usize;
        let mut at = start;
        while at + 2400 <= end {
            levels.push(db(rms(&r.samples[at..at + 2400]).powi(2)));
            at += 2400;
        }
    }
    levels.sort_by(f32::total_cmp);
    let median = levels[levels.len() / 2];
    assert!(
        median - levels[0] <= 1.5,
        "pad dips {} dB",
        median - levels[0]
    );
}

#[test]
fn the_map_puts_an_onset_on_its_output_click() {
    let (x, onsets) = click_train();
    let r = offline(&x, 1.3, &onsets);
    for &o in &onsets {
        let want = r.map.map_frame(o as f64);
        let (at, _) = peak_near(&r.samples, want, 1000);
        assert!((at as f64 - want).abs() <= 1.0, "{at} vs {want}");
    }
}

#[test]
fn map_and_unmap_round_trip() {
    let (x, onsets) = click_train();
    let r = offline(&x, 0.7, &onsets);
    for f in [0.0, 1.0, 5000.0, 77_777.5, 150_000.0, x.len() as f64] {
        let back = r.map.unmap_frame(r.map.map_frame(f));
        assert!((back - f).abs() < 1e-6, "{f} -> {back}");
    }
    for p in [0.0, 0.1, 0.5, 0.99, 1.0] {
        assert!((r.map.unmap_fraction(r.map.map_fraction(p)) - p).abs() < 1e-9);
    }
    assert_eq!(r.map.map_frame(-5.0), 0.0);
}

#[test]
fn without_onsets_the_map_is_linear() {
    let r = offline(&noise(20_000), 1.5, &[]);
    assert_eq!(r.map.knots(), &[(0.0, 0.0), (20_000.0, 30_000.0)]);
    assert_eq!(r.map.map_frame(1000.0), 1500.0);
}

#[test]
fn a_ratio_that_leaves_no_onset_a_gap_falls_back_to_a_plain_stretch() {
    let x = noise(48_000);
    let onsets: Vec<usize> = (0..48).map(|i| i * 1000).collect();
    // At the end of `RATIO_RANGE` a gap beside a guard always needs more.
    let r = offline(&x, 0.125, &onsets);
    assert!(r.onsets.is_empty());
    assert_eq!(r.map.knots().len(), 2);
    assert_eq!(r.samples.len(), 6000);
}

#[test]
fn ratio_one_with_onsets_is_bit_for_bit() {
    let x = noise(10_000);
    let r = offline(&x, 1.0, &[100, 5000]);
    assert_eq!(r.samples, x);
    assert_eq!(r.map.map_frame(1234.0), 1234.0);
}

#[test]
fn abort_stops_within_one_interval() {
    let x = noise(96_000);
    let input = StretchInput {
        interleaved: &x,
        channels: 1,
        sample_rate: SR,
    };
    let calls = std::cell::Cell::new(0usize);
    let flipped = std::cell::Cell::new(false);
    let abort = || {
        calls.set(calls.get() + 1);
        if calls.get() == 5 {
            flipped.set(true);
        }
        flipped.get()
    };
    assert!(stretch_offline(&input, 1.5, &[1000], &abort).is_none());
    assert_eq!(calls.get(), 5);
}

#[test]
fn chunked_process_matches_one_call() {
    let x = noise(20_000);
    let mut a = Stretcher::new(1, SR);
    let mut whole = vec![0.0f32; 24_000];
    a.process(&[&x], &mut [whole.as_mut_slice()]);
    let mut b = Stretcher::new(1, SR);
    let mut pieces = Vec::new();
    for chunk in x.chunks(1000) {
        let mut o = vec![0.0f32; 1200];
        b.process(&[chunk], &mut [o.as_mut_slice()]);
        pieces.extend(o);
    }
    let worst = whole
        .iter()
        .zip(&pieces)
        .map(|(p, q)| (p - q).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "worst difference {worst}");
}

#[test]
fn the_first_and_last_tenths_are_not_silent_or_ringing() {
    let x = sine(1000.0, 2.0, 0.0);
    let r = offline(&x, 1.5, &[]);
    let n = r.samples.len();
    let want = rms(&x);
    for part in [&r.samples[..n / 10], &r.samples[n * 9 / 10..]] {
        let d = db(rms(part).powi(2) / want.powi(2));
        assert!(d.abs() < 3.0, "edge level off by {d} dB");
    }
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
    let onsets: Vec<usize> = (0..16).map(|i| 5000 + i * 28_000).collect();
    let start = std::time::Instant::now();
    let stereo = StretchInput {
        interleaved: &input,
        channels: 2,
        sample_rate: SR,
    };
    let r = stretch_offline(&stereo, 1.2, &onsets, &never).unwrap();
    let ms = start.elapsed().as_secs_f64() * 1000.0 / secs as f64;
    println!(
        "stretch_offline: {ms:.2} ms per second at ratio 1.2 with 16 onsets ({} frames)",
        r.samples.len() / 2
    );
    let start = std::time::Instant::now();
    let q = stretch_quick(&stereo, 1.2, &never).unwrap();
    let ms = start.elapsed().as_secs_f64() * 1000.0 / secs as f64;
    println!(
        "stretch_quick: {ms:.2} ms per second at ratio 1.2 ({} frames)",
        q.samples.len() / 2
    );
}

/// Zero crossings per second of the middle half of a mono buffer.
fn crossings_per_sec(x: &[f32]) -> f64 {
    let mid = &x[x.len() / 4..x.len() * 3 / 4];
    let n = mid
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    n as f64 / (mid.len() as f64 / SR as f64)
}

#[test]
fn stretch_quick_keeps_the_length() {
    let x = sine(220.0, 1.0, 0.0);
    let input = StretchInput {
        interleaved: &x,
        channels: 1,
        sample_rate: SR,
    };
    for ratio in [0.25, 0.5, 0.8, 1.0, 1.3, 2.0, 4.0] {
        let q = stretch_quick(&input, ratio, &never).unwrap();
        let o = stretch_offline(&input, ratio, &[], &never).unwrap();
        assert_eq!(q.samples.len(), o.samples.len(), "ratio {ratio}");
    }
}

#[test]
fn stretch_quick_keeps_the_pitch() {
    let x = sine(440.0, 2.0, 0.0);
    let input = StretchInput {
        interleaved: &x,
        channels: 1,
        sample_rate: SR,
    };
    for ratio in [0.6, 1.5, 2.5] {
        let q = stretch_quick(&input, ratio, &never).unwrap();
        let rate = crossings_per_sec(&q.samples);
        assert!(
            (rate / 880.0 - 1.0).abs() < 0.03,
            "ratio {ratio}: {rate} crossings/s"
        );
        let peak = q.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(
            peak > 0.4 && peak < 0.6,
            "ratio {ratio}: level {peak} (the sine is at 0.5)"
        );
    }
}

#[test]
fn stretch_quick_handles_samples_shorter_than_a_grain() {
    for frames in [100usize, 1, 0] {
        let x: Vec<f32> = (0..frames * 2).map(|i| (i as f32 * 0.37).sin()).collect();
        let input = StretchInput {
            interleaved: &x,
            channels: 2,
            sample_rate: SR,
        };
        for ratio in [0.25, 1.3, 4.0] {
            let q = stretch_quick(&input, ratio, &never).unwrap();
            let want = (frames as f64 * ratio).round() as usize;
            assert_eq!(q.samples.len(), want * 2, "{frames} frames at {ratio}");
            assert!(q.samples.iter().all(|v| v.is_finite()));
        }
    }
}

#[test]
fn stretch_quick_is_finite_on_silence_and_clicks_and_aborts() {
    let mut x = vec![0.0f32; SR as usize * 2];
    for i in (0..x.len()).step_by(SR as usize / 4) {
        x[i] = 1.0;
        x[i + 1] = -1.0;
    }
    let stereo = interleave(&[&x, &vec![0.0; x.len()]]);
    let input = StretchInput {
        interleaved: &stereo,
        channels: 2,
        sample_rate: SR,
    };
    let q = stretch_quick(&input, 1.7, &never).unwrap();
    assert!(q.samples.iter().all(|v| v.is_finite()));
    assert!(stretch_quick(&input, 1.7, &|| true).is_none());
}

#[test]
fn with_block_secs_sizes_the_block_and_the_latency() {
    for rate in [44_100, 48_000] {
        let s = Stretcher::with_block_secs(2, rate, 0.046);
        assert_eq!(s.input_latency(), 1024, "2048-frame block at {rate}");
        assert_eq!(s.output_latency(), 1024);
    }
    let long = Stretcher::new(2, 48_000);
    assert_eq!(long.input_latency(), 4096, "the default block is untouched");
    // A mono and a stereo stretcher of the same block still process.
    let mut s = Stretcher::with_block_secs(1, 48_000, 0.046);
    let input = vec![0.5f32; 600];
    let mut out = vec![0.0f32; 700];
    s.process(&[&input], &mut [&mut out]);
    assert!(out.iter().all(|v| v.is_finite()));
}

#[test]
fn bounded_ratio_holds_the_range_and_replaces_nonsense_by_one() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -2.0] {
        assert_eq!(bounded_ratio(bad), 1.0, "{bad}");
    }
    assert_eq!(bounded_ratio(100.0), 8.0);
    assert_eq!(bounded_ratio(0.001), 1.0 / 8.0);
    assert_eq!(bounded_ratio(0.5), 0.5);
}

fn sine_second() -> Vec<f32> {
    sine(440.0, 1.0, 0.0)
}

fn click_second() -> Vec<f32> {
    let mut x = vec![0.0f32; SR as usize];
    for k in 0..4 {
        for i in 0..32 {
            x[k * 12_000 + 500 + i] = 0.8 * (1.0 - i as f32 / 32.0);
        }
    }
    x
}

#[test]
fn extreme_ratios_keep_length_and_level_in_offline_and_quick() {
    let never_abort = || false;
    for (name, x) in [("sine", sine_second()), ("clicks", click_second())] {
        let input = StretchInput {
            interleaved: &x,
            channels: 1,
            sample_rate: SR,
        };
        let onsets: Vec<usize> = if name == "clicks" {
            (0..4).map(|k| k * 12_000 + 500).collect()
        } else {
            Vec::new()
        };
        for ratio in [0.125, 0.25, 4.0, 8.0] {
            let want = (x.len() as f64 * ratio).round() as usize;
            let off = stretch_offline(&input, ratio, &onsets, &never_abort).unwrap();
            let quick = stretch_quick(&input, ratio, &never_abort).unwrap();
            for (which, out) in [("offline", off.samples), ("quick", quick.samples)] {
                let tag = format!("{which} {name} x{ratio}");
                assert_eq!(out.len(), want, "{tag}: length");
                assert!(out.iter().all(|v| v.is_finite()), "{tag}: finite");
                let diff = 20.0 * (rms(&out) / rms(&x)).max(1e-30).log10();
                println!("{tag}: len {} rms diff {diff:.2} dB", out.len());
                assert!(diff.abs() < 12.0, "{tag}: rms {diff} dB");
            }
        }
    }
}

fn fnv(values: impl IntoIterator<Item = f32>) -> u64 {
    values.into_iter().fold(0xcbf29ce484222325, |h, v| {
        (h ^ v.to_bits() as u64).wrapping_mul(0x100000001b3)
    })
}

/// A fixed stereo noise input through three `process` calls at different ratios, then `flush`.
fn legacy_process_hash() -> u64 {
    let mut s = Stretcher::new(2, SR);
    let a = noise(10_000);
    let b: Vec<f32> = a.iter().rev().copied().collect();
    let mut all = Vec::new();
    for (from, to, out_len) in [(0, 4000, 5000), (4000, 10_000, 5000)] {
        let mut o0 = vec![0.0; out_len];
        let mut o1 = vec![0.0; out_len];
        s.process(
            &[&a[from..to], &b[from..to]],
            &mut [o0.as_mut_slice(), o1.as_mut_slice()],
        );
        all.extend(o0.into_iter().chain(o1));
    }
    let (mut f0, mut f1) = (vec![0.0; 3000], vec![0.0; 3000]);
    s.flush(&mut [f0.as_mut_slice(), f1.as_mut_slice()]);
    all.extend(f0.into_iter().chain(f1));
    fnv(all)
}

/// Per system: the platform's C maths library rounds the last bit differently, and an MSVC
/// build turns `powi` with a run-time exponent into a `pow` call where Linux multiplies.
pub(crate) const fn pin(linux: u64, windows: u64) -> u64 {
    if cfg!(windows) {
        windows
    } else {
        linux
    }
}

const LEGACY_HASH: u64 = pin(10_584_285_475_627_018_263, 4_768_099_812_486_341_225);

#[test]
fn process_output_is_unchanged_by_the_anchored_map() {
    // Pins the per-call-ratio path's bits, which the anchored map must not touch.
    assert_eq!(legacy_process_hash(), LEGACY_HASH);
}

/// Renders `total` output frames of stereo noise through `process_anchored`, cut at the
/// lengths `cuts` yields in turn (cycled), with `rates` taking effect from the given output
/// frame (a rate set before a block of the cut that starts there).
fn anchored_render(total: usize, cuts: &[usize], rates: &[(usize, f64)]) -> Vec<Vec<f32>> {
    let mut s = Stretcher::new(2, SR);
    let a = noise(60_000);
    let b: Vec<f32> = a.iter().rev().copied().collect();
    let (mut out, mut t, mut fed, mut k) = (vec![Vec::new(); 2], 0, 0, 0);
    while t < total {
        let mut len = cuts[k % cuts.len()].min(total - t);
        k += 1;
        // A rate lands at a cut, as a tuning does (the voice's chunks end where one is due).
        if let Some(&(at, _)) = rates.iter().find(|&&(at, _)| at > t && at < t + len) {
            len = at - t;
        }
        if let Some(&(_, rate)) = rates.iter().find(|&&(at, _)| at == t) {
            s.set_rate(rate);
        }
        let need = s.input_needed(len);
        let (mut o0, mut o1) = (vec![0.0; len], vec![0.0; len]);
        s.process_anchored(
            &[&a[fed..fed + need], &b[fed..fed + need]],
            &mut [o0.as_mut_slice(), o1.as_mut_slice()],
        );
        out[0].extend(o0);
        out[1].extend(o1);
        fed += need;
        t += len;
    }
    out
}

#[test]
fn anchored_output_is_the_same_whatever_the_cuts_and_rate_changes() {
    let rates = [(0, 0.8), (7000, 1.7), (13_001, 0.3), (13_001, 0.3)];
    let whole = anchored_render(20_000, &[20_000], &rates);
    for cut in [53, 1, 97, 256] {
        let cut_render = anchored_render(20_000, &[cut], &rates);
        assert!(cut_render == whole, "cut {cut}");
    }
    let mixed = anchored_render(20_000, &[53, 7, 400, 1, 97], &rates);
    assert!(mixed == whole, "mixed cuts");
    assert!(whole[0].iter().any(|v| v.abs() > 0.01));
}

#[test]
fn setting_the_same_rate_again_changes_nothing() {
    let rates = [(0, 0.8)];
    let again: Vec<(usize, f64)> = (0..20).map(|i| (i * 900, 0.8)).collect();
    let a = anchored_render(18_000, &[100], &rates);
    let b = anchored_render(18_000, &[100], &again);
    assert!(a == b);
}

#[test]
fn anchored_calls_allocate_nothing() {
    let mut s = Stretcher::new(2, SR);
    let a = noise(5000);
    let mut o0 = vec![0.0; 2000];
    let mut o1 = vec![0.0; 2000];
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for rate in [0.7, 1.9] {
        s.set_rate(rate);
        let need = s.input_needed(1000);
        let mut out = [&mut o0[..1000], &mut o1[..1000]];
        s.process_anchored(&[&a[..need], &a[..need]], &mut out);
    }
    assert_eq!(events() - before, 0);
}

/// The bits of a buffer stretch and of an anchored stream with a rate change and ragged cuts,
/// pinned from the crate before the pitch shifter joined it.
fn hash_bits(bits: impl Iterator<Item = u32>) -> u64 {
    bits.fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

fn time_only_fingerprint() -> (usize, u64, u64) {
    let input: Vec<f32> = (0..30_000)
        .map(|i| {
            let t = i as f32 / SR as f32;
            0.3 * (TAU * 440.0 * t).sin() + 0.2 * (TAU * 1234.5 * t).sin() * (t * 3.0).cos()
        })
        .collect();
    let buffer = stretch_buffer(&interleave(&[&input, &input]), 2, SR, 1.3);
    let mut s = Stretcher::new(2, SR);
    let mut streamed = Vec::new();
    let mut at = 0usize;
    for (i, out_len) in [700usize, 513, 2049, 64, 1500]
        .into_iter()
        .cycle()
        .take(12)
        .enumerate()
    {
        s.set_rate(if i < 6 { 0.8 } else { 1.6 });
        let need = s.input_needed(out_len);
        let chunk: Vec<f32> = (0..need).map(|j| input[(at + j) % input.len()]).collect();
        at += need;
        let (mut a, mut b) = (vec![0.0; out_len], vec![0.0; out_len]);
        s.process_anchored(&[&chunk, &chunk], &mut [&mut a, &mut b]);
        streamed.extend(a.iter().chain(&b).copied());
    }
    (
        std::mem::size_of::<Stretcher>(),
        hash_bits(buffer.iter().map(|v| v.to_bits())),
        hash_bits(streamed.iter().map(|v| v.to_bits())),
    )
}

#[test]
fn the_time_only_stretcher_is_unchanged() {
    let (size, buffer, streamed) = time_only_fingerprint();
    // The stretcher grew no field for the pitch shifter, which has a state of its own.
    assert_eq!(size, 384);
    let pinned_buffer = pin(6_042_628_004_775_103_869, 135_324_016_450_622_958);
    let pinned_stream = pin(7_201_445_580_078_866_888, 9_772_901_203_375_343_949);
    assert_eq!(buffer, pinned_buffer);
    assert_eq!(streamed, pinned_stream);
}

#[test]
fn a_map_scaled_to_a_new_output_length_maps_each_fraction_to_the_same_fraction() {
    let map = TimeMap {
        knots: vec![(0.0, 0.0), (100.0, 150.0), (200.0, 300.0)],
    };
    let scaled = map.scaled_to(200);
    assert_eq!(scaled.knots().last(), Some(&(200.0, 200.0)));
    for p in [0.0, 0.2, 0.5, 0.75, 1.0] {
        assert!(
            (scaled.map_fraction(p) - map.map_fraction(p)).abs() < 1e-12,
            "{p}"
        );
    }
}
