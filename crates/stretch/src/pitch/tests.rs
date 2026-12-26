use super::*;

const SR: u32 = 48_000;

/// Runs `x` (both channels) through a fresh shifter in calls of `chunk` frames.
fn run(x: &[f32], chunk: usize, character_st: f32, lookup: Lookup) -> Vec<f32> {
    run_turning(x, chunk, character_st, lookup, false)
}

/// [`run`], optionally turning each lobe by the current ratio alone (the rule the mean of two
/// blocks' ratios replaced).
fn run_turning(
    x: &[f32],
    chunk: usize,
    character_st: f32,
    lookup: Lookup,
    by_current_ratio: bool,
) -> Vec<f32> {
    let mut s = PitchShifter::new(SR);
    s.turn_by_current_ratio = by_current_ratio;
    let mut out = vec![0.0f32; x.len()];
    let mut out_r = vec![0.0f32; x.len()];
    let mut at = 0;
    while at < x.len() {
        let end = (at + chunk).min(x.len());
        s.process(
            &Input {
                left: &x[at..end],
                right: &x[at..end],
                character_st,
            },
            lookup,
            &mut out[at..end],
            &mut out_r[at..end],
        );
        at = end;
    }
    out
}

/// A harmonic tone: `count` partials at `f0`, amplitude `1 / h`, scaled to peak about 0.5.
fn harmonic(f0: f32, count: usize, secs: f32) -> Vec<f32> {
    (0..(SR as f32 * secs) as usize)
        .map(|i| {
            let t = i as f64 / SR as f64;
            (1..=count)
                .map(|h| (std::f64::consts::TAU * f0 as f64 * h as f64 * t).sin() / h as f64)
                .sum::<f64>() as f32
                * 0.25
        })
        .collect()
}

/// The frequency of the strongest partial within 4 % of `want`, from the Hann spectrum of
/// 65536 frames starting at `from`, parabolic on the log power.
fn partial(x: &[f32], from: usize, want: f32) -> f32 {
    let n = 1 << 16;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n).map(|i| x[from + i] * w[i]).collect();
    let mut im = vec![0.0; n];
    fft::fft_in_place(&mut re, &mut im);
    let p = |k: usize| re[k] * re[k] + im[k] * im[k];
    let bin = |f: f32| f * n as f32 / SR as f32;
    let (lo, hi) = (bin(want * 0.96) as usize, bin(want * 1.04) as usize + 1);
    let k = (lo..=hi).max_by(|&a, &b| p(a).total_cmp(&p(b))).unwrap();
    let (a, b, c) = (p(k - 1).ln(), p(k).ln(), p(k + 1).ln());
    (k as f32 + 0.5 * (a - c) / (a - 2.0 * b + c)) * SR as f32 / n as f32
}

fn cents(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

/// A pulse train through two broad resonances (a vowel-like line).
fn pulses(f0: f32, frames: usize) -> Vec<f32> {
    pulses_following(|_| f0, frames)
}

/// The same vowel line with the pulse rate `f0_at(frame)`.
fn pulses_following(f0_at: impl Fn(usize) -> f32, frames: usize) -> Vec<f32> {
    let mut y = vec![0.0f32; frames];
    let mut next = 0.0f32;
    let mut state = [[0.0f32; 2]; 3];
    let res = [(700.0f32, 130.0f32), (1220.0, 150.0), (2600.0, 200.0)];
    for (i, v) in y.iter_mut().enumerate() {
        let mut x = 0.0;
        if i as f32 >= next {
            x = 1.0;
            next += SR as f32 / f0_at(i);
        }
        for (st, (f, bw)) in state.iter_mut().zip(res) {
            let r = (-std::f32::consts::PI * bw / SR as f32).exp();
            let a1 = -2.0 * r * (std::f32::consts::TAU * f / SR as f32).cos();
            let a2 = r * r;
            let o = x - a1 * st[0] - a2 * st[1];
            st[1] = st[0];
            st[0] = o;
            x = o * (1.0 - r);
        }
        *v = x;
    }
    y
}

const RESONANCES: [(f32, f32); 3] = [(700.0, 130.0), (1220.0, 150.0), (2600.0, 200.0)];

/// The vowel's magnitude response at `f` Hz, in dB (the three all-pole sections of `pulses`).
fn vowel_db(f: f32) -> f32 {
    let w = TAU * f / SR as f32;
    RESONANCES
        .iter()
        .map(|&(fc, bw)| {
            let r = (-std::f32::consts::PI * bw / SR as f32).exp();
            let (a1, a2) = (-2.0 * r * (TAU * fc / SR as f32).cos(), r * r);
            let (re, im) = (
                1.0 + a1 * w.cos() + a2 * (2.0 * w).cos(),
                -(a1 * w.sin() + a2 * (2.0 * w).sin()),
            );
            db(((1.0 - r) * (1.0 - r)) / (re * re + im * im))
        })
        .sum()
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-30).log10()
}

/// The power (dB) within three bins of `f` in the Hann spectrum of 65536 frames from `from`.
fn partial_db(x: &[f32], from: usize, f: f32) -> f32 {
    let n = 1 << 16;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n).map(|i| x[from + i] * w[i]).collect();
    let mut im = vec![0.0; n];
    fft::fft_in_place(&mut re, &mut im);
    let k = (f * n as f32 / SR as f32).round() as usize;
    db((k - 3..=k + 3).map(|j| re[j] * re[j] + im[j] * im[j]).sum())
}

/// How far the harmonics' levels in `out` stray from `target_db(f)` once the mean offset is
/// taken off, over the harmonics `f0 * h * ratio` below 3.6 kHz where both the target and the
/// vowel at the harmonic's source frequency are within 40 dB of their peaks (below that the
/// window's leakage is the measure, or the formant gain's +40 dB limit shows). Returns the
/// largest stray in dB.
fn envelope_stray(out: &[f32], f0: f32, ratio: f32, target_db: impl Fn(f32) -> f32) -> f32 {
    let freqs: Vec<f32> = (1..80)
        .map(|h| h as f32 * f0 * ratio)
        .filter(|&f| f < 3600.0)
        .collect();
    let top = freqs.iter().map(|&f| target_db(f)).fold(f32::MIN, f32::max);
    let top_in = freqs
        .iter()
        .map(|&f| vowel_db(f / ratio))
        .fold(f32::MIN, f32::max);
    let diffs: Vec<f32> = freqs
        .iter()
        .filter(|&&f| target_db(f) > top - 40.0 && vowel_db(f / ratio) > top_in - 40.0)
        .map(|&f| partial_db(out, 100_000, f) - target_db(f))
        .collect();
    let mean = diffs.iter().sum::<f32>() / diffs.len() as f32;
    diffs.iter().map(|d| (d - mean).abs()).fold(0.0, f32::max)
}

#[test]
fn a_harmonic_tone_shifted_by_1_5_and_12_semitones_lands_within_2_cents() {
    let x = harmonic(220.0, 6, 4.0);
    let mut worst = 0.0f32;
    for st in [1.5f32, -1.5, 12.0, -12.0] {
        let r = 2f32.powf(st / 12.0);
        let look = move |_: u64| (r, 220.0, true);
        let out = run(&x, 1024, 0.0, &look);
        for h in 1..=6 {
            let want = 220.0 * h as f32 * r;
            let err = cents(partial(&out, 100_000, want), want).abs();
            worst = worst.max(err);
            assert!(err < 2.0, "{st} st, partial {h}: {err} cents off");
        }
    }
    println!("worst partial error {worst:.3} cents");
}

#[test]
fn the_envelope_holds_within_1_db_at_5_semitones() {
    let f0 = 100.0;
    let x = pulses(f0, SR as usize * 4);
    let r = 2f32.powf(5.0 / 12.0);
    let look = move |_: u64| (r, f0, true);
    let out = run(&x, 1024, 0.0, &look);
    let stray = envelope_stray(&out, f0, r, vowel_db);
    // The same measure on the unshifted line says how much of it is the measure.
    let control = envelope_stray(&x, f0, 1.0, vowel_db);
    println!("envelope stray {stray:.2} dB (the input itself: {control:.2} dB)");
    assert!(stray < 1.0, "envelope strays {stray} dB");
    // The harmonics moved, so a formant that travelled with them would stray far more.
    let moved = envelope_stray(&out, f0, r, |f| vowel_db(f / r));
    // A voice at 80 Hz down 5 st: its harmonics, 5 bins apart, still resolve.
    let low = pulses(80.0, SR as usize * 4);
    let r = 2f32.powf(-5.0 / 12.0);
    let out = run(&low, 1024, 0.0, &move |_: u64| (r, 80.0, true));
    let low_stray = envelope_stray(&out, 80.0, r, vowel_db);
    println!("envelope stray at 80 Hz, -5 st: {low_stray:.2} dB");
    assert!(
        low_stray < 1.5,
        "80 Hz down 5 st: envelope strays {low_stray} dB"
    );
    assert!(
        moved > 3.0,
        "the check cannot tell a moved envelope ({moved} dB)"
    );
}

/// A vowel's formants are 130 to 200 Hz wide, and the envelope is read off the harmonics:
/// at 220 Hz and up they are sampled 220 Hz apart or more and a shift of 5 st lands a
/// harmonic up to a third of that from where it was read, so the figure grows with f0.
/// Measured (dB): 150 Hz 1.7 and 2.8, 220 Hz 3.9 and 3.4, 330 Hz 4.5 and 6.9. Interpolating
/// the peak levels in dB instead of the smoothed power was tried and strayed 16 dB at 330 Hz.
const ENVELOPE_BOUND_DB: [(f32, f32); 3] = [(150.0, 3.5), (220.0, 4.5), (330.0, 7.5)];

#[test]
fn the_envelope_holds_at_150_220_and_330_hz() {
    for (f0, bound) in ENVELOPE_BOUND_DB {
        let x = pulses(f0, SR as usize * 4);
        for st in [5.0f32, -5.0] {
            let r = 2f32.powf(st / 12.0);
            let out = run(&x, 1024, 0.0, &move |_: u64| (r, f0, true));
            let stray = envelope_stray(&out, f0, r, vowel_db);
            println!("f0 {f0} Hz, {st:+} st: stray {stray:.2} dB");
            assert!(stray < bound, "{f0} Hz, {st} st: strays {stray} dB");
        }
    }
}

#[test]
fn character_moves_the_envelope() {
    let f0 = 100.0;
    let x = pulses(f0, SR as usize * 4);
    for st in [6.0f32, -6.0, 12.0, -12.0] {
        let a = 2f32.powf(st / 12.0);
        let look = move |_: u64| (1.0, f0, true);
        let out = run(&x, 1024, st, &look);
        let stray = envelope_stray(&out, f0, 1.0, |f| vowel_db(f / a));
        let unmoved = envelope_stray(&out, f0, 1.0, vowel_db);
        println!("Character {st:+} st: stray {stray:.2} dB from the moved envelope, {unmoved:.2} dB from the old one");
        assert!(
            stray < 1.5,
            "Character {st}: {stray} dB from the moved envelope"
        );
        assert!(
            unmoved > 3.0,
            "Character {st}: the envelope did not move ({unmoved} dB)"
        );
    }
}

fn white_noise(len: usize, seed: u64) -> Vec<f32> {
    let mut rng = xorshift::XorShift64Star::new(seed);
    (0..len).map(|_| 0.3 * rng.next_bipolar() as f32).collect()
}

#[test]
fn ratio_one_is_transparent_within_a_stated_db() {
    let latency = latency_frames(SR);
    let vowel = pulses(120.0, SR as usize * 3);
    for (name, x) in [("noise", white_noise(SR as usize * 3, 7)), ("vowel", vowel)] {
        let look = |_: u64| (1.0, 120.0, true);
        let out = run(&x, 1024, 0.0, &look);
        let (mut err, mut sig) = (0.0f64, 0.0f64);
        for t in 20_000..x.len() - latency {
            let e = (out[t + latency] - x[t]) as f64;
            err += e * e;
            sig += (x[t] as f64).powi(2);
        }
        let residual = 10.0 * (err / sig).log10();
        println!("{name}: residual {residual:.1} dB");
        assert!(residual < -90.0, "{name}: residual {residual} dB");
    }
}

#[test]
fn an_impulse_arrives_exactly_at_the_reported_latency() {
    let latency = PitchShifter::new(SR).latency_frames();
    assert_eq!(latency, latency_frames(SR));
    let mut x = vec![0.0f32; 30_000];
    x[12_345] = 0.5;
    let look = |_: u64| (1.0, 200.0, true);
    let out = run(&x, 1000, 0.0, &look);
    let at = (0..out.len())
        .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
        .unwrap();
    assert_eq!(at, 12_345 + latency);
    assert!((out[at] - 0.5).abs() < 1e-3, "{}", out[at]);
}

#[test]
fn the_latency_is_one_block_and_one_interval_at_every_rate() {
    for (rate, block) in [(44_100, 4096), (48_000, 4096), (96_000, 8192)] {
        assert_eq!(latency_frames(rate), block + block / 4, "{rate} Hz");
    }
}

/// The level at `f` of the 2048-frame Hann window ending at `end`, in amplitude.
fn level_at(x: &[f32], end: usize, f: f32) -> f32 {
    let n = 2048;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for i in 0..n {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let ph = std::f64::consts::TAU * f as f64 * (end - n + i) as f64 / SR as f64;
        re += x[end - n + i] as f64 * w * ph.cos();
        im += x[end - n + i] as f64 * w * ph.sin();
    }
    ((re * re + im * im).sqrt() / n as f64) as f32
}

#[test]
fn the_correction_lands_on_the_audio_it_describes() {
    let latency = latency_frames(SR);
    let step = 40 * 1024;
    let r = 2f32.powf(5.0 / 12.0);
    let x = harmonic(440.0, 1, 3.0);
    let look = move |frame: u64| (if frame < step as u64 { 1.0 } else { r }, 440.0, true);
    let out = run(&x, 256, 0.0, &look);
    let new = 440.0 * r;
    let settled = level_at(&out, 2 * step, new);
    let half = (step..2 * step)
        .step_by(32)
        .find(|&end| level_at(&out, end, new) > 0.5 * settled)
        .unwrap();
    // The window's centre is half its length before `end`.
    let at = half - 1024;
    let want = step + latency;
    println!(
        "the step shows at {at}, expected {want} (off {})",
        at as i64 - want as i64
    );
    assert!(at.abs_diff(want) <= 600, "step at {at}, expected {want}");
}

/// A correction that moves with the frame and toggles voicing, f0 and ratio at odd places.
fn wandering(frame: u64) -> (f32, f32, bool) {
    let k = frame / 700;
    let ratio = 2f32.powf(((k % 9) as f32 - 4.0) / 12.0);
    (ratio, 80.0 + (k % 5) as f32 * 40.0, k % 7 != 3)
}

/// `x` through a fresh shifter in calls cycling through `cuts`.
fn cut_run(x: &[f32], cuts: &[usize]) -> Vec<f32> {
    let mut s = PitchShifter::new(SR);
    let (mut l, mut r) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
    let (mut at, mut i) = (0, 0);
    while at < x.len() {
        let end = (at + cuts[i % cuts.len()]).min(x.len());
        s.process(
            &Input {
                left: &x[at..end],
                right: &x[at..end],
                character_st: 3.0,
            },
            &wandering,
            &mut l[at..end],
            &mut r[at..end],
        );
        at = end;
        i += 1;
    }
    l.extend(r);
    l
}

#[test]
fn whole_and_cut_every_53_and_every_1_frames_are_identical() {
    let x: Vec<f32> = harmonic(150.0, 5, 2.0)
        .iter()
        .zip(white_noise(96_000, 3))
        .map(|(a, b)| a + 0.1 * b)
        .collect();
    let whole = cut_run(&x, &[x.len()]);
    assert!(whole.iter().any(|v| v.abs() > 0.05), "the render is silent");
    for cuts in [&[53usize][..], &[1], &[1024], &[1, 7, 255, 1000, 64]] {
        assert!(cut_run(&x, cuts) == whole, "cuts {cuts:?} differ");
    }
}

#[test]
fn process_never_allocates() {
    let mut s = PitchShifter::new(SR);
    let x = harmonic(200.0, 4, 1.0);
    let (mut l, mut r) = (vec![0.0f32; 1000], vec![0.0f32; 1000]);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for (i, chunk) in x.chunks(1000).enumerate() {
        let chunk = &chunk[..chunk.len().min(1000)];
        let n = chunk.len();
        s.process(
            &Input {
                left: chunk,
                right: chunk,
                character_st: (i as f32 - 20.0) * 2.0,
            },
            &wandering,
            &mut l[..n],
            &mut r[..n],
        );
    }
    s.reset();
    assert_eq!(events() - before, 0);
}

#[test]
fn the_output_stays_finite_and_under_plus_12_db_for_any_ratio_f0_and_voicing() {
    let secs = 0.8;
    let len = (SR as f32 * secs) as usize;
    let square: Vec<f32> = (0..len)
        .map(|i| if (i / 110) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let mut poisoned = harmonic(300.0, 3, secs);
    for i in (5000..len).step_by(997) {
        poisoned[i] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][i % 3];
    }
    let mut huge = harmonic(300.0, 3, secs);
    for i in (5000..len).step_by(997) {
        huge[i] = 3e38;
    }
    let inputs = [
        ("silence", vec![0.0f32; len]),
        ("noise", white_noise(len, 11)),
        ("square", square),
        ("vowel", pulses(100.0, len)),
        ("poisoned", poisoned),
        // A finite sample beyond any signal is clamped at the input; the host's own guard is
        // at +120 dBFS, so this must stay far under it.
        ("huge", huge),
    ];
    let ratios = [
        0.0,
        -1.0,
        f32::NAN,
        f32::INFINITY,
        0.01,
        0.25,
        1.0,
        4.0,
        100.0,
    ];
    let f0s = [
        0.0,
        -50.0,
        f32::NAN,
        f32::INFINITY,
        1e9,
        20.0,
        70.0,
        1000.0,
        5000.0,
    ];
    let mut worst = 0.0f32;
    for (name, x) in &inputs {
        for (i, &ratio) in ratios.iter().enumerate() {
            for character in [0.0, 12.0, -12.0, 100.0, f32::NAN] {
                // Voicing toggles every 1500 frames; f0 walks through its list.
                let look = move |frame: u64| {
                    let k = (frame / 1500) as usize;
                    (ratio, f0s[(k + i) % f0s.len()], k % 3 != 1)
                };
                let out = run(x, 512, character, &look);
                let limit = if *name == "huge" { 1e4 } else { 4.0 };
                for (t, v) in out.iter().enumerate() {
                    assert!(
                        v.is_finite() && v.abs() < limit,
                        "{name}: ratio {ratio}, Character {character}: {v} at {t}"
                    );
                    if *name != "huge" {
                        worst = worst.max(v.abs());
                    }
                }
            }
        }
    }
    println!(
        "loudest output sample {worst:.3} ({:.1} dBFS)",
        20.0 * worst.log10()
    );
}

/// The correction a case applies in cents at interval `k` (the block centred at `k * 1024`).
#[derive(Clone, Copy)]
enum Wobble {
    /// Alternating `+-cents / 2` every interval: steps of `cents` per interval.
    Steps(f32),
    /// 6 Hz vibrato, 40 cents either way.
    Vibrato,
}

impl Wobble {
    fn cents_at(self, k: u64) -> f32 {
        match self {
            Wobble::Steps(c) => {
                if k.is_multiple_of(2) {
                    -c / 2.0
                } else {
                    c / 2.0
                }
            }
            Wobble::Vibrato => {
                40.0 * (std::f32::consts::TAU * 6.0 * (k * 1024) as f32 / SR as f32).sin()
            }
        }
    }

    fn ratio_at(self, k: u64) -> f32 {
        2f32.powf(self.cents_at(k) / 1200.0)
    }

    /// The ratio the ideal output has at output frame `u`: the interval values joined
    /// linearly, as the overlapping blocks join them, a latency late.
    fn ideal_ratio(self, u: usize, latency: usize) -> f32 {
        let x = (u as f64 - latency as f64) / 1024.0;
        if x < 0.0 {
            return 1.0;
        }
        let k = x.floor() as u64;
        let f = (x - k as f64) as f32;
        let (a, b) = (self.cents_at(k), self.cents_at(k + 1));
        2f32.powf((a + (b - a) * f) / 1200.0)
    }
}

/// A harmonic tone whose pitch follows `f0_at(frame)`, phase-continuous.
fn gliding(len: usize, count: usize, f0_at: impl Fn(usize) -> f32) -> Vec<f32> {
    let mut phase = 0.0f64;
    (0..len)
        .map(|u| {
            phase += std::f64::consts::TAU * f0_at(u) as f64 / SR as f64;
            (1..=count)
                .map(|h| (phase * h as f64).sin() / h as f64)
                .sum::<f64>() as f32
                * 0.25
        })
        .collect()
}

/// The median over 2048-frame Hann frames of the harmonic-to-noise ratio in dB: power within
/// three bins of the first 8 harmonics of `f0_at(frame centre)` against the rest of
/// 100 Hz to 4 kHz.
fn median_hnr(x: &[f32], from: usize, to: usize, f0_at: impl Fn(usize) -> f32) -> f32 {
    let n = 2048;
    let w = fft::hann_window(n);
    let bin_hz = SR as f32 / n as f32;
    let mut all = Vec::new();
    for start in (from..to - n).step_by(1024) {
        let mut re: Vec<f32> = (0..n).map(|i| x[start + i] * w[i]).collect();
        let mut im = vec![0.0; n];
        fft::fft_in_place(&mut re, &mut im);
        let f0 = f0_at(start + n / 2);
        let (mut harmonic, mut rest) = (0.0f32, 0.0f32);
        for k in (100.0 / bin_hz) as usize..(4000.0 / bin_hz) as usize {
            let p = re[k] * re[k] + im[k] * im[k];
            let near = (1..=8).any(|h| (k as f32 - h as f32 * f0 / bin_hz).abs() <= 3.0);
            if near {
                harmonic += p;
            } else {
                rest += p;
            }
        }
        all.push(10.0 * (harmonic / rest.max(1e-30)).log10());
    }
    all.sort_by(f32::total_cmp);
    all[all.len() / 2]
}

#[test]
fn a_ratio_changing_every_interval_stays_clean() {
    let latency = latency_frames(SR);
    let f0 = 220.0;
    let len = SR as usize * 4;
    let x = harmonic(f0, 8, 4.0);
    let (from, to) = (48_000, len - 8192);
    let input_hnr = median_hnr(&x, from, to, |_| f0);
    println!("input: {input_hnr:.1} dB");
    let cases = [
        ("steps of 5 cents", Wobble::Steps(5.0)),
        ("steps of 20 cents", Wobble::Steps(20.0)),
        ("steps of 50 cents", Wobble::Steps(50.0)),
        ("6 Hz vibrato 40 cents", Wobble::Vibrato),
    ];
    println!("| correction | ideal HNR | Precise HNR | excess noise |");
    for (name, wobble) in cases {
        let look = move |frame: u64| (wobble.ratio_at(frame / 1024), f0, true);
        let out = run(&x, 1024, 0.0, &look);
        let f_out = |u: usize| f0 * wobble.ideal_ratio(u, latency);
        let ideal = gliding(len, 8, f_out);
        let ideal_hnr = median_hnr(&ideal, from, to, f_out);
        let out_hnr = median_hnr(&out, from, to, f_out);
        println!(
            "| {name} | {ideal_hnr:.1} dB | {out_hnr:.1} dB | {:.1} dB |",
            ideal_hnr - out_hnr
        );
        assert!(
            ideal_hnr - out_hnr < 6.0,
            "{name}: {:.1} dB more noise than the ideal glide",
            ideal_hnr - out_hnr
        );
    }
}

#[test]
#[ignore = "prints timings; run with --ignored --nocapture in release"]
fn bench_worst_call_cost() {
    let budget = |n: usize| n as f64 / SR as f64 * 1e6;
    for f0 in [70.0f32, 1000.0] {
        let x = pulses(f0, SR as usize * 3);
        for block in [64usize, 128, 256] {
            // The ratio moves every call, Character +6: no shortcut is possible.
            let mut s = PitchShifter::new(SR);
            let (mut ol, mut or) = (vec![0.0f32; block], vec![0.0f32; block]);
            let (mut worst, mut total, mut calls) = (0.0f64, 0.0f64, 0usize);
            for (i, chunk) in x.chunks(block).filter(|c| c.len() == block).enumerate() {
                let r = 1.0 + 0.3 * ((i / 16) as f32 * 0.7).sin();
                let look = move |_: u64| (r, f0, true);
                let start = std::time::Instant::now();
                s.process(
                    &Input {
                        left: chunk,
                        right: chunk,
                        character_st: 6.0,
                    },
                    &look,
                    &mut ol,
                    &mut or,
                );
                let us = start.elapsed().as_secs_f64() * 1e6;
                if i > 200 {
                    worst = worst.max(us);
                    total += us;
                    calls += 1;
                }
            }
            println!(
                "f0 {f0} calls of {block}: worst {worst:.1} us = {:.1} % of the {:.0} us budget, mean {:.1} us",
                100.0 * worst / budget(block),
                budget(block),
                total / calls as f64
            );
        }
    }
}

#[test]
#[ignore = "prints timings; run with --ignored --nocapture in release"]
fn bench_unit_costs() {
    let x = pulses(70.0, SR as usize * 2);
    let mut s = PitchShifter::new(SR);
    let look = |_: u64| (1.2f32, 70.0f32, true);
    let mut sum = [0.0f64; UNITS];
    let mut worst = [0.0f64; UNITS];
    let mut blocks = 0;
    let (mut ol, mut or) = (vec![0.0f32; 1], vec![0.0f32; 1]);
    for (i, v) in x.iter().enumerate() {
        // Feed one frame at a time, timing the units by hand around `run_unit`.
        let offset = i % s.interval;
        if offset == 0 {
            s.start_block(&look, 6.0);
        }
        while s.unit < UNITS && s.due[s.unit] <= offset {
            let start = std::time::Instant::now();
            s.run_unit();
            let us = start.elapsed().as_secs_f64() * 1e6;
            if i > SR as usize {
                sum[s.unit] += us;
                worst[s.unit] = worst[s.unit].max(us);
            }
            s.unit += 1;
        }
        if offset == s.interval - 1 && i > SR as usize {
            blocks += 1;
        }
        let slot = s.frames as usize & s.mask;
        s.in_ring[0][slot] = *v;
        s.in_ring[1][slot] = *v;
        s.frames += 1;
        let _ = (&mut ol, &mut or);
    }
    for u in 0..UNITS {
        println!(
            "unit {u}: mean {:.1} us, worst {:.1} us",
            sum[u] / blocks as f64,
            worst[u]
        );
    }
}

/// The input pitch of the moving-pitch tests: a 6 Hz vibrato of +-50 cents round 220 Hz.
fn vibrato_f0(frame: usize) -> f32 {
    220.0 * 2f32.powf(50.0 / 1200.0 * (TAU * 6.0 * frame as f32 / SR as f32).sin())
}

/// An octave glide over 1 s (exponential), starting at 0.5 s, from 150 Hz.
fn octave_glide_f0(frame: usize) -> f32 {
    150.0 * 2f32.powf(((frame as f32 / SR as f32 - 0.5) / 1.0).clamp(0.0, 1.0))
}

/// Per harmonic `h` in 1..=6, the level in dB (Hann 2048, within four bins of
/// `h * f0_at(centre)`) of every frame of `x` from `from` to `to`.
fn harmonic_levels(
    x: &[f32],
    from: usize,
    to: usize,
    f0_at: impl Fn(usize) -> f32,
) -> Vec<Vec<f32>> {
    let n = 2048;
    let w = fft::hann_window(n);
    let bin_hz = SR as f32 / n as f32;
    let mut levels = vec![Vec::new(); 6];
    for start in (from..to - n).step_by(1024) {
        let mut re: Vec<f32> = (0..n).map(|i| x[start + i] * w[i]).collect();
        let mut im = vec![0.0; n];
        fft::fft_in_place(&mut re, &mut im);
        let f0 = f0_at(start + n / 2);
        for (h, level) in levels.iter_mut().enumerate() {
            let k = ((h + 1) as f32 * f0 / bin_hz).round() as usize;
            level.push(db((k - 4..=k + 4)
                .map(|j| re[j] * re[j] + im[j] * im[j])
                .sum()));
        }
    }
    levels
}

/// What a moving input pitch costs the shifter against the ideal glide (the sound made at
/// the shifted pitch track): `(ideal HNR - HNR, the worst harmonic's dip)`. `make` renders a
/// tone or a vowel for a pitch track. A harmonic's dip is the 90th percentile over frames of
/// how far its level is under the ideal's, beyond the median offset (the envelope's own
/// error, which the steady tests bound).
fn moving_input_cost(
    make: impl Fn(&dyn Fn(usize) -> f32) -> Vec<f32>,
    f0_at: fn(usize) -> f32,
    ratio: f32,
    len: usize,
) -> (f32, f32) {
    let latency = latency_frames(SR);
    let (from, to) = (40_000, len - 8192);
    let x = make(&f0_at);
    let look = move |frame: u64| (ratio, f0_at(frame as usize), true);
    let out = run(&x, 1024, 0.0, &look);
    let f_out = move |u: usize| f0_at(u.saturating_sub(latency)) * ratio;
    let ideal = make(&f_out);
    let hnr_loss = median_hnr(&ideal, from, to, f_out) - median_hnr(&out, from, to, f_out);
    let (want, got) = (
        harmonic_levels(&ideal, from, to, f_out),
        harmonic_levels(&out, from, to, f_out),
    );
    let mut worst = 0.0f32;
    for (w, g) in want.iter().zip(&got) {
        let mut loss: Vec<f32> = w.iter().zip(g).map(|(w, g)| w - g).collect();
        loss.sort_by(f32::total_cmp);
        worst = worst.max(loss[loss.len() * 9 / 10] - loss[loss.len() / 2]);
    }
    (hnr_loss, worst)
}

#[test]
fn an_input_with_vibrato_or_a_glide_shifted_stays_as_clean_as_an_ideal_glide() {
    let len = SR as usize * 3;
    let tone = |f0_at: &dyn Fn(usize) -> f32| gliding(len, 8, f0_at);
    let vowel = |f0_at: &dyn Fn(usize) -> f32| pulses_following(f0_at, len);
    let mut failures = Vec::new();
    println!("| input | ratio | HNR below the ideal | worst harmonic dip (p90 over the median) |");
    for (name, make, f0_at) in [
        (
            "tone, vibrato",
            &tone as &dyn Fn(&dyn Fn(usize) -> f32) -> Vec<f32>,
            vibrato_f0 as fn(usize) -> f32,
        ),
        ("vowel, vibrato", &vowel, vibrato_f0),
        ("tone, octave glide", &tone, octave_glide_f0),
        ("vowel, octave glide", &vowel, octave_glide_f0),
    ] {
        for ratio in [1.06f32, 0.94] {
            let (hnr, loss) = moving_input_cost(make, f0_at, ratio, len);
            println!("| {name} | {ratio} | {hnr:.1} dB | {loss:.1} dB |");
            if hnr >= 6.0 {
                failures.push(format!(
                    "{name} at {ratio}: {hnr:.1} dB more noise than ideal"
                ));
            }
            // Over the vowel's glide the envelope's own error moves with f0 (see
            // `ENVELOPE_BOUND_DB`), and the dip measure cannot tell it from a phase fault.
            let bound = if name == "vowel, octave glide" {
                5.0
            } else {
                3.0
            };
            if loss >= bound {
                failures.push(format!("{name} at {ratio}: a harmonic dips {loss:.1} dB"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn ratio_one_is_transparent_after_two_seconds_of_shifting() {
    let latency = latency_frames(SR);
    let (shifted, burst, gap, second) = (
        SR as usize * 2,
        SR as usize / 2,
        SR as usize / 4,
        SR as usize / 4,
    );
    let mut x = pulses(120.0, shifted + burst + gap + second);
    // An "s": white noise, twice differenced (a rising spectrum); a quiet gap; a second one.
    let noise = white_noise(burst + second + 4, 11);
    let hiss = |i: usize| 0.5 * (noise[i + 2] - 2.0 * noise[i + 1] + noise[i]);
    for i in 0..burst {
        x[shifted + i] = hiss(i);
    }
    x[shifted + burst..shifted + burst + gap].fill(0.0);
    for i in 0..second {
        x[shifted + burst + gap + i] = hiss(burst + i);
    }
    let look = move |frame: u64| {
        if (frame as usize) < shifted {
            (1.2, 120.0, true)
        } else {
            (1.0, 120.0, false)
        }
    };
    let out = run(&x, 1024, 0.0, &look);
    let windows = |from: usize, to: usize| -> Vec<(usize, f32, f64)> {
        (from..to)
            .step_by(1024)
            .map(|from| {
                let (mut err, mut sig, mut got) = (0.0f64, 0.0f64, 0.0f64);
                for t in from..from + 1024 {
                    let e = (out[t + latency] - x[t]) as f64;
                    err += e * e;
                    sig += (x[t] as f64).powi(2);
                    got += (out[t + latency] as f64).powi(2);
                }
                (from, 10.0 * (got / sig).log10() as f32, err / sig)
            })
            .collect()
    };
    // The first burst, window by window from the end of the voicing: its level in the output
    // against the input's (a step at the turns' reset would show as a dip or a jump). A loud
    // burst keeps the turns, because the reset waits for a quiet window: its output has the
    // input's spectra with the shifted phases, so the level holds and the residual is the
    // phase's, not transparency.
    let mut worst_level = 0.0f32;
    for (from, level, residual) in windows(shifted + 2048, shifted + burst - latency - 1024) {
        println!(
            "  {:5} frames after the voicing: level {level:+.2} dB, residual {:.1} dB",
            from - shifted,
            10.0 * residual.log10()
        );
        if level.abs() > worst_level.abs() {
            worst_level = level;
        }
    }
    assert!(
        worst_level.abs() < 1.0,
        "the burst's level moved {worst_level} dB"
    );
    // The gap is quiet, so the turns went back to unit there: the second burst is the input
    // delayed by the latency to float error.
    let start = shifted + burst + gap;
    for (from, _, residual) in windows(start + 5120, start + second - latency - 1024) {
        assert!(
            residual < 1e-10,
            "{} frames into the second burst: not transparent ({residual})",
            from - start
        );
    }
}

/// `x` through a fresh shifter, voiced, the ratio alternating between `ratios` every `hold`
/// intervals (an interval is 1024 frames at 48 kHz).
fn alternating(x: &[f32], ratios: [f32; 2], hold: u64) -> Vec<f32> {
    let look = move |frame: u64| (ratios[(frame / (hold * 1024)) as usize % 2], 150.0, true);
    run(x, 1024, 0.0, &look)
}

#[test]
fn a_vowel_crossing_ratio_one_and_back_has_no_step() {
    // Ratio 1.001 (1.7 cents) and exactly 1, every 3 intervals, on a steady vowel and on one
    // with vibrato; the reference never takes the exact-1 path (1 + 1.2e-7). The residual is
    // taken per 2048 frames: a step at a switch shows as one frame far above the rest.
    let len = SR as usize * 3;
    let latency = latency_frames(SR);
    let steady = pulses(150.0, len);
    let vibrato = pulses_following(
        |i| 150.0 * 2f32.powf(0.03 * (TAU * 5.5 * i as f32 / SR as f32).sin()),
        len,
    );
    for (name, x) in [("steady", steady), ("vibrato", vibrato)] {
        let out = alternating(&x, [1.001, 1.0], 3);
        let reference = alternating(&x, [1.001, 1.000_000_1], 3);
        let mut worst = f32::MIN;
        for from in (SR as usize / 2..len - latency - 2048).step_by(2048) {
            let (mut err, mut sig) = (0.0f64, 0.0f64);
            for t in from..from + 2048 {
                let e = (out[t] - reference[t]) as f64;
                err += e * e;
                sig += (reference[t] as f64).powi(2);
            }
            worst = worst.max(10.0 * (err / sig.max(1e-30)).log10() as f32);
        }
        println!("{name}: worst residual against the continuous-phase reference {worst:.1} dB");
        assert!(worst < -45.0, "{name}: {worst} dB");
    }
}

/// The lowest 5 ms RMS of `out` over the delayed `x` (windows half overlapped), from 1 s to
/// the end of the settled part.
fn lowest_level(x: &[f32], out: &[f32]) -> f32 {
    let latency = latency_frames(SR);
    let win = SR as usize / 200;
    let rms =
        |v: &[f32]| (v.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    (SR as usize..x.len() - latency - win)
        .step_by(win / 2)
        .map(|at| {
            (rms(&out[at + latency..at + latency + win]) / rms(&x[at..at + win]).max(1e-9)) as f32
        })
        .fold(f32::MAX, f32::min)
}

#[test]
fn a_ratio_that_follows_a_vibrato_keeps_the_level() {
    let mut worst = f32::MAX;
    for f0 in [800.0f32, 440.0, 220.0] {
        let x = harmonic(f0, 5, 3.0);
        let look = |frame: u64| {
            let cents = 40.0 * (TAU * 5.5 * frame as f32 / SR as f32).sin();
            (2f32.powf(cents / 1200.0), f0, true)
        };
        let low = lowest_level(&x, &run(&x, 1024, 0.0, &look));
        println!("vibrato {f0} Hz: lowest 5 ms level {low:.3}");
        worst = worst.min(low);
    }
    // A constant ratio of 1.06 already measures 0.83 at 220 Hz (a 5 ms window holds a fraction
    // of a period there), so the bar is what the mean-ratio turn reaches, not 0.85.
    assert!(worst > 0.77, "lowest level {worst}");
}

#[test]
fn a_semitone_step_of_the_ratio_dips_less() {
    // Not cured by the mean ratio alone: two blocks of different ratios still overlap.
    let x = harmonic(800.0, 5, 3.0);
    let look = |frame: u64| {
        let up = (frame / (SR as u64 / 5)) % 2 == 1;
        (if up { 2f32.powf(1.0 / 12.0) } else { 1.0 }, 800.0, true)
    };
    let low = lowest_level(&x, &run(&x, 1024, 0.0, &look));
    let before = lowest_level(&x, &run_turning(&x, 1024, 0.0, &look, true));
    println!("semitone steps: lowest 5 ms level {low:.3}, by the current ratio alone {before:.3}");
    assert!(
        low > before,
        "the mean {low} must dip less than the current ratio {before}"
    );
    assert!(low > 0.6, "lowest level {low}");
}

/// The hash is what the build before the mean-ratio turn renders (parent 9b5f24dc, checked).
/// Only the first shifted block turns by mean(1, r) rather than r; on this fixture that
/// changes no output bit, and every later block of a steady ratio turns by r exactly.
#[test]
fn a_constant_ratio_is_bit_identical_to_before() {
    let x = pulses(150.0, SR as usize * 2);
    let out = run(&x, 1024, 0.0, &|_| (1.06, 150.0, true));
    let hash = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
    });
    println!("hash {hash:#x}");
    // Per system: the platform's C maths library rounds the last bit differently, and an MSVC
    // build turns `powi` with a run-time exponent into a `pow` call where Linux multiplies.
    let pinned = if cfg!(windows) {
        0x77a3_3231_1ecd_8d30
    } else {
        0x8912_20d3_db08_7020
    };
    assert_eq!(hash, pinned);
}
