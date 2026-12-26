use super::*;

const SR: f32 = 48_000.0;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// This thread's allocations plus frees so far.
fn alloc_events() -> usize {
    alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count()
}

// Test signals

/// A deterministic white-noise source (xorshift), uniform in -1..1.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// Stereo pink noise (Paul Kellet's filter) at `rms_db` dBFS RMS.
fn pink_noise(seconds: f32, rms_db: f32) -> (Vec<f32>, Vec<f32>) {
    let n = (seconds * SR) as usize;
    let mut chans = Vec::new();
    for seed in [0x1234_5678u32, 0x9abc_def1] {
        let mut white = Noise(seed);
        let mut b = [0.0f32; 7];
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let w = white.next();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.153_852;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            out.push(b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362);
            b[6] = w * 0.115926;
        }
        chans.push(out);
    }
    let rms = (chans.iter().flatten().map(|x| x * x).sum::<f32>() / (2 * n) as f32).sqrt();
    let scale = 10f32.powf(rms_db / 20.0) / rms;
    let r = chans.pop().unwrap().iter().map(|x| x * scale).collect();
    let l = chans.pop().unwrap().iter().map(|x| x * scale).collect();
    (l, r)
}

/// A 120 BPM kick/snare/hat loop, peaking at `peak_db` dBFS: a pitch-
/// swept sine kick, a tone-plus-noise snare, short noise hats (eighths).
fn drum_loop(seconds: f32, peak_db: f32) -> (Vec<f32>, Vec<f32>) {
    let n = (seconds * SR) as usize;
    let eighth = (SR * 0.25) as usize;
    let mut l = vec![0.0f32; n];
    let mut r = vec![0.0f32; n];
    let mut noise = Noise(0xdead_beef);
    let mut step = 0;
    while step * eighth < n {
        let start = step * eighth;
        let beat = step % 8;
        for i in 0..eighth.min(n - start) {
            let t = i as f32 / SR;
            let mut s_l = 0.0;
            let mut s_r = 0.0;
            if beat == 0 || beat == 3 || beat == 4 {
                let phase = std::f32::consts::TAU * (50.0 * t + 1.6 * (1.0 - (-t / 0.03).exp()));
                let k = phase.sin() * (-t / 0.18).exp();
                s_l += k;
                s_r += k;
            }
            if beat == 2 || beat == 6 {
                let tone = (std::f32::consts::TAU * 190.0 * t).sin() * (-t / 0.06).exp();
                let rattle = noise.next() * (-t / 0.09).exp();
                s_l += 0.5 * tone + 0.45 * rattle;
                s_r += 0.5 * tone + 0.40 * rattle;
            }
            let hat = noise.next() * (-t / 0.02).exp() * 0.25;
            s_l += hat;
            s_r += hat * 0.8;
            l[start + i] += s_l;
            r[start + i] += s_r;
        }
        step += 1;
    }
    let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
    let scale = 10f32.powf(peak_db / 20.0) / peak;
    l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= scale);
    (l, r)
}

// Measurement

/// ITU-R BS.1770 K-weighting at 48 kHz (shelf then high-pass).
fn k_weight(x: &[f32]) -> Vec<f64> {
    let stages: [([f64; 3], [f64; 2]); 2] = [
        (
            [
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85,
            ],
            [-1.690_659_293_182_41, 0.732_480_774_215_85],
        ),
        (
            [1.0, -2.0, 1.0],
            [-1.990_047_454_833_98, 0.990_072_250_366_21],
        ),
    ];
    let mut y: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    for (b, a) in stages {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for v in y.iter_mut() {
            let out = b[0] * *v + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
            x2 = x1;
            x1 = *v;
            y2 = y1;
            y1 = out;
            *v = out;
        }
    }
    y
}

/// Integrated loudness (no gating) of `[from..]`, in LUFS.
fn loudness(l: &[f32], r: &[f32], from: usize) -> f64 {
    let ms = |x: &[f32]| {
        let k = k_weight(x);
        k[from..].iter().map(|v| v * v).sum::<f64>() / (k.len() - from) as f64
    };
    -0.691 + 10.0 * (ms(l) + ms(r)).log10()
}

fn rms_db(l: &[f32], r: &[f32], from: usize) -> f64 {
    let e: f64 = l[from..]
        .iter()
        .chain(&r[from..])
        .map(|&v| (v as f64) * (v as f64))
        .sum();
    10.0 * (e / (2 * (l.len() - from)) as f64).log10()
}

fn process_blocks(w: &mut Warmth, l: &mut [f32], r: &mut [f32], amount: f32) {
    for (bl, br) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        w.process_stereo(bl, br, amount);
    }
}

/// The level change (dB, wet minus dry) at each tenth of the knob, by
/// K-weighted loudness, measured after the follower has settled.
fn loudness_deltas(dry: &(Vec<f32>, Vec<f32>), from: usize) -> Vec<(f32, f64)> {
    let dry_lufs = loudness(&dry.0, &dry.1, from);
    (0..=10)
        .map(|step| {
            let amount = step as f32 / 10.0;
            let (mut l, mut r) = dry.clone();
            let mut w = Warmth::new(SR);
            process_blocks(&mut w, &mut l, &mut r, amount);
            (amount, loudness(&l, &r, from) - dry_lufs)
        })
        .collect()
}

/// Magnitude of DFT bin `k` (frequency `k·SR/n`).
fn bin_magnitude(x: &[f32], k: usize) -> f64 {
    let n = x.len();
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let ph = std::f64::consts::TAU * (k * i % n) as f64 / n as f64;
        re += v as f64 * ph.cos();
        im -= v as f64 * ph.sin();
    }
    (re * re + im * im).sqrt() * 2.0 / n as f64
}

fn sine(freq: f32, peak: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| peak * (std::f32::consts::TAU * freq * i as f32 / SR).sin())
        .collect()
}

// Tests

#[test]
fn amount_zero_is_a_bit_identical_passthrough() {
    let dry = drum_loop(1.0, -1.0);
    let (mut l, mut r) = dry.clone();
    let mut w = Warmth::new(SR);
    process_blocks(&mut w, &mut l, &mut r, 0.0);
    assert!(l == dry.0 && r == dry.1);

    // And again once the knob has been up and come back down.
    let (mut l, mut r) = dry.clone();
    process_blocks(&mut w, &mut l, &mut r, 0.8);
    let (mut l, mut r) = dry.clone();
    process_blocks(&mut w, &mut l, &mut r, 0.0); // ramps down
    let (mut l, mut r) = (dry.0.clone(), dry.1.clone());
    process_blocks(&mut w, &mut l, &mut r, 0.0);
    assert!(l == dry.0 && r == dry.1);

    let mut mono = dry.0.clone();
    Warmth::new(SR).process_mono(&mut mono, 0.0);
    assert!(mono == dry.0);
}

#[test]
fn loudness_stays_within_one_db_on_pink_noise() {
    for level in [-24.0, -18.0, -10.0] {
        let dry = pink_noise(4.0, level);
        for (amount, delta) in loudness_deltas(&dry, (2.0 * SR) as usize) {
            assert!(
                delta.abs() <= 1.0,
                "pink noise at {level} dBFS, amount {amount}: {delta:+.2} dB"
            );
        }
    }
}

#[test]
fn loudness_stays_within_one_db_on_drums() {
    for peak in [-12.0, -3.0, 0.0] {
        let dry = drum_loop(6.0, peak);
        for (amount, delta) in loudness_deltas(&dry, (2.0 * SR) as usize) {
            assert!(
                delta.abs() <= 1.0,
                "drums peaking at {peak} dBFS, amount {amount}: {delta:+.2} dB"
            );
        }
    }
}

#[test]
fn make_up_gain_does_not_pump_on_drums() {
    let (mut l, mut r) = drum_loop(6.0, 0.0);
    let mut w = Warmth::new(SR);
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for (i, (bl, br)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        w.process_stereo(bl, br, 1.0);
        if i * 64 > (2.0 * SR) as usize {
            lo = lo.min(w.makeup_gain());
            hi = hi.max(w.makeup_gain());
        }
    }
    let swing_db = 20.0 * (hi / lo).log10();
    assert!(
        swing_db < 1.0,
        "make-up swings {swing_db:.2} dB within a bar"
    );
}

#[test]
fn harmonics_grow_with_amount() {
    // 1 kHz in exact bins: 4800 frames is 10 Hz per bin.
    let n = 4800;
    let settle = 24_000;
    let mut last_thd = 0.0;
    let mut last_second = 0.0;
    for amount in [0.2, 0.4, 0.6, 0.8, 1.0] {
        let mut x = sine(1000.0, 0.5, settle + n);
        Warmth::new(SR).process_mono(&mut x, amount);
        let x = &x[settle..];
        let fundamental = bin_magnitude(x, 100);
        let second = bin_magnitude(x, 200) / fundamental;
        let third = bin_magnitude(x, 300) / fundamental;
        let thd = (second * second + third * third).sqrt();
        assert!(
            thd > last_thd,
            "THD fell at amount {amount}: {thd} <= {last_thd}"
        );
        assert!(second > last_second, "2nd harmonic fell at amount {amount}");
        last_thd = thd;
        last_second = second;
    }
    // A clearly audible, still "warm" (not fuzzy) amount at full knob.
    assert!(last_thd > 0.03 && last_thd < 0.3, "THD at full: {last_thd}");
}

#[test]
fn processing_never_allocates() {
    let (mut l, mut r) = drum_loop(0.5, 0.0);
    let mut mono = l.clone();
    let mut w = Warmth::new(SR);
    let before = alloc_events();
    w.process_stereo(&mut l, &mut r, 0.7);
    w.process_mono(&mut mono, 0.3);
    w.reset();
    w.set_sample_rate(96_000.0);
    w.process_stereo(&mut l, &mut r, 0.0);
    assert_eq!(alloc_events(), before);
}

/// The largest second difference: a click shows up as a spike in it.
fn max_curvature(x: &[f32]) -> f32 {
    x.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn jumping_and_sweeping_the_knob_does_not_click() {
    let frames = 48_000;
    // Steady-state references at both ends of the knob.
    let mut ref_off = sine(110.0, 0.8, frames);
    Warmth::new(SR).process_mono(&mut ref_off, 0.0);
    let mut ref_full = sine(110.0, 0.8, frames);
    Warmth::new(SR).process_mono(&mut ref_full, 1.0);
    let bound = max_curvature(&ref_off).max(max_curvature(&ref_full[frames / 2..]));

    // Hard jumps 0 <-> 1 every 100 ms, block-granular like a param event.
    let mut x = sine(110.0, 0.8, frames);
    let mut w = Warmth::new(SR);
    for (i, block) in x.chunks_mut(480).enumerate() {
        let amount = if (i / 10) % 2 == 0 { 1.0 } else { 0.0 };
        w.process_mono(block, amount);
    }
    let jumped = max_curvature(&x);
    assert!(jumped < bound * 1.25, "jumps: {jumped} vs steady {bound}");

    // A slow automation sweep up and down.
    let mut x = sine(110.0, 0.8, frames);
    let mut w = Warmth::new(SR);
    let blocks = frames / 64;
    for (i, block) in x.chunks_mut(64).enumerate() {
        let pos = i as f32 / blocks as f32;
        w.process_mono(block, 1.0 - (2.0 * pos - 1.0).abs());
    }
    let swept = max_curvature(&x);
    assert!(swept < bound * 1.25, "sweep: {swept} vs steady {bound}");
}

#[test]
fn works_at_other_sample_rates() {
    // Plain RMS (the K-weighting coefficients above are for 48 kHz).
    for sr in [44_100.0f32, 96_000.0] {
        let dry = drum_loop(4.0, -3.0);
        let from = (2.0 * SR) as usize;
        let dry_db = rms_db(&dry.0, &dry.1, from);
        let (mut l, mut r) = dry.clone();
        let mut w = Warmth::new(sr);
        process_blocks(&mut w, &mut l, &mut r, 1.0);
        let delta = rms_db(&l, &r, from) - dry_db;
        assert!(delta.abs() < 1.0, "{sr} Hz: {delta:+.2} dB");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    }
}

#[test]
fn hostile_input_stays_finite() {
    let mut w = Warmth::new(SR);
    let mut l = vec![0.0, 1e6, -1e6, f32::MIN_POSITIVE, 0.0, 30.0, -30.0];
    let mut r = l.clone();
    w.process_stereo(&mut l, &mut r, 1.0);
    w.process_stereo(&mut l, &mut r, f32::NAN);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
}

fn fnv1a(l: &[f32], r: &[f32]) -> u64 {
    l.iter().chain(r).fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
    })
}

#[test]
fn the_playback_stage_is_bit_identical_to_the_one_before_oversampling_existed() {
    let (mut l, mut r) = drum_loop(0.5, -1.0);
    let mut w = Warmth::new(SR);
    process_blocks(&mut w, &mut l, &mut r, 0.7);
    // Hash of the output of the stage (re-pinned: warmth's make-up moved to a 32-frame grid
    // (Bram, 2026-11-22); the per-sample follower's output differed by at most 1e-4 here).
    // Per system: the platform's C maths library rounds the last bit differently.
    let pinned = if cfg!(windows) {
        0x9570fa1a26504ec2
    } else {
        0x31956542e3a3c789
    };
    assert_eq!(fnv1a(&l, &r), pinned);
}

const N: usize = 2048;
const GAIN: f32 = 1.0;

/// Energy, in dB, of the harmonics (of a sine on DFT bin `k0`) above
/// Nyquist, which fold back into the band: pure aliasing. Coherent
/// sampling, no window.
fn alias_energy_db(signal: &[f32], k0: usize) -> f64 {
    let mut total = 0.0;
    for h in 1..=60usize {
        if h * k0 <= N / 2 {
            continue;
        }
        let m = (h * k0) % N;
        let k = if m > N / 2 { N - m } else { m };
        total += bin_magnitude(signal, k).powi(2);
    }
    10.0 * (total + 1e-30).log10()
}

fn coherent_sine(k0: usize) -> Vec<f32> {
    (0..N)
        .map(|i| (std::f64::consts::TAU * ((k0 * i) % N) as f64 / N as f64).sin() as f32)
        .collect()
}

/// Runs `x` (both channels) through a stage settled at full amount, then
/// returns the last `N` samples (a whole number of periods).
fn settled_tone(oversampled: bool, x: &[f32]) -> Vec<f32> {
    let mut w = Warmth::new(SR);
    w.set_oversampled(oversampled);
    let mut l: Vec<f32> = x.iter().cycle().take(N * 8).map(|v| v * GAIN).collect();
    let mut r = l.clone();
    process_blocks(&mut w, &mut l, &mut r, 1.0);
    l[N * 7..].to_vec()
}

#[test]
fn oversampling_cuts_the_aliasing_of_high_tones_by_at_least_10_db() {
    // Bins 227, 331, 479 and 613 of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
    for k0 in [227usize, 331, 479, 613] {
        let x = coherent_sine(k0);
        let plain = alias_energy_db(&settled_tone(false, &x), k0);
        let over = alias_energy_db(&settled_tone(true, &x), k0);
        println!(
            "warmth alias bin {k0}: plain {plain:.1} dB, 2x {over:.1} dB, gain {:.1}",
            plain - over
        );
        assert!(
            plain - over >= 10.0,
            "bin {k0}: plain {plain} dB vs 2x {over} dB"
        );
    }
}

/// Where the largest sample of `out` sits.
fn peak_index(out: &[f32]) -> usize {
    (0..out.len())
        .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
        .unwrap()
}

#[test]
fn the_reported_latency_is_where_an_impulse_comes_out_active_or_bypassed() {
    assert_eq!(Warmth::new(SR).latency_samples(), 0);
    for amount in [0.0f32, 0.8] {
        let mut w = Warmth::new(SR);
        w.set_oversampled(true);
        assert_eq!(w.latency_samples(), OVERSAMPLED_LATENCY);
        let mut l = vec![0.0f32; 256];
        l[10] = 0.5;
        let mut r = l.clone();
        w.process_stereo(&mut l, &mut r, amount);
        assert_eq!(
            peak_index(&l),
            10 + OVERSAMPLED_LATENCY as usize,
            "amount {amount}"
        );
        assert_eq!(
            peak_index(&r),
            10 + OVERSAMPLED_LATENCY as usize,
            "amount {amount}"
        );
    }
    let mut plain = Warmth::new(SR);
    let mut l = vec![0.0f32; 64];
    l[10] = 0.5;
    plain.process_mono(&mut l, 0.8);
    assert_eq!(peak_index(&l), 10);
}

#[test]
fn the_oversampled_path_never_allocates_and_survives_a_sample_rate_change() {
    let (mut l, mut r) = drum_loop(0.5, 0.0);
    let mut mono = l.clone();
    let mut w = Warmth::new(SR);
    w.set_oversampled(true);
    let before = alloc_events();
    w.process_stereo(&mut l, &mut r, 0.7);
    w.process_mono(&mut mono, 0.3);
    w.process_stereo(&mut l, &mut r, 0.0);
    w.reset();
    assert_eq!(alloc_events(), before);
    w.set_sample_rate(96_000.0);
    assert_eq!(
        w.latency_samples(),
        OVERSAMPLED_LATENCY,
        "the option is kept"
    );
}

/// `cargo test --release bench_ -- --ignored --nocapture`: plain against oversampled, interleaved
/// in one process, ns per stereo frame.
#[test]
#[ignore]
fn bench_the_oversampled_stage_against_the_plain_one() {
    let (src_l, src_r) = drum_loop(2.0, -1.0);
    let time = |oversampled: bool| {
        let mut w = Warmth::new(SR);
        w.set_oversampled(oversampled);
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        let t = std::time::Instant::now();
        process_blocks(&mut w, &mut l, &mut r, 0.7);
        std::hint::black_box(&l);
        t.elapsed().as_nanos() as f64 / l.len() as f64
    };
    let (mut plain, mut over) = (f64::MAX, f64::MAX);
    for _ in 0..7 {
        plain = plain.min(time(false));
        over = over.min(time(true));
    }
    println!(
        "warmth: plain {plain:.1} ns/frame, 2x {over:.1} ns/frame ({:.1}x)",
        over / plain
    );
}

/// `process` over `frames` in blocks of `block`, stereo.
fn stereo_in_blocks(over: bool, frames: usize, block: usize, amount: f32) -> Vec<f32> {
    let (mut l, mut r) = drum_loop(frames as f32 / SR, -1.0);
    let mut w = Warmth::new(SR);
    w.set_oversampled(over);
    for (bl, br) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
        w.process_stereo(bl, br, amount);
    }
    l.into_iter().chain(r).collect()
}

#[test]
fn a_block_split_anywhere_gives_the_same_bits_with_the_makeup_grid() {
    // 30 and 17 straddle the 32-frame grid cell; 1 puts a block boundary on every frame.
    for over in [false, true] {
        let whole = stereo_in_blocks(over, 24_000, 24_000, 0.8);
        for block in [1, 17, 30, 33, 256] {
            assert_eq!(
                stereo_in_blocks(over, 24_000, block, 0.8),
                whole,
                "stereo, 2x {over}, block {block}"
            );
        }
        let (src, _) = drum_loop(0.5, -1.0);
        let mono = |block: usize| {
            let mut x = src.clone();
            let mut w = Warmth::new(SR);
            w.set_oversampled(over);
            x.chunks_mut(block).for_each(|b| w.process_mono(b, 0.8));
            x
        };
        let whole = mono(src.len());
        for block in [1, 31, 100] {
            assert_eq!(mono(block), whole, "mono, 2x {over}, block {block}");
        }
    }
}

#[test]
fn the_makeup_gain_ramps_between_grid_points_without_a_step() {
    let (mut l, mut r) = drum_loop(1.0, -1.0);
    let mut w = Warmth::new(SR);
    let mut last = w.makeup_gain();
    let mut biggest = 0.0f32;
    for i in 0..l.len() {
        w.process_stereo(&mut l[i..=i], &mut r[i..=i], 1.0);
        biggest = biggest.max((w.makeup_gain() - last).abs());
        last = w.makeup_gain();
    }
    // The follower smooths over 80 ms: one frame of its ramp is tiny.
    assert!(biggest < 1e-3, "the gain moved {biggest} in one frame");
    assert!(last > 1.0, "the make-up never rose: {last}");
}

// ADAA precision

/// `ln(cosh(v))` accurate relative to its own size near 0, the reference for the residual's
/// antiderivative.
fn ln_cosh_exact(v: f64) -> f64 {
    let a = v.abs();
    if a < 4.0 {
        let s = (0.5 * a).sinh();
        (2.0 * s * s).ln_1p()
    } else {
        a + (-2.0 * a).exp().ln_1p() - std::f64::consts::LN_2
    }
}

/// The residual's exact divided difference, scaled as `Channel::residual` returns it, or its
/// value at `u` where the two samples are equal.
fn exact_residual(u: f64, u_prev: Option<f64>, c: &Coeffs, drive: f64) -> f64 {
    let anti = |u: f64| ln_cosh_exact(u + BIAS) - c.tanh_bias * u - 0.5 * c.slope * u * u;
    let r = match u_prev {
        Some(p) if p != u => (anti(u) - anti(p)) / (u - p),
        _ => residual(u, c.tanh_bias, c.slope),
    };
    r / (drive * c.slope)
}

/// The residual stage matches the exact quotient to the f32 output's own rounding, loud and
/// quiet (measured about -140 dB re the signal's peak, at or below -110 required).
#[test]
fn the_residual_matches_the_exact_quotient_on_loud_and_quiet_signals() {
    use std::f64::consts::TAU;
    let sine = |hz: f64, rate: f64, amplitude: f64| -> Vec<f32> {
        (0..rate as usize)
            .map(|n| (amplitude * (TAU * hz * n as f64 / rate).sin()) as f32)
            .collect()
    };
    let mut white = Noise(0x2468_ace1);
    let noise: Vec<f32> = (0..96_000).map(|_| white.next() * 0.43).collect();
    let cases = [
        (
            "sine 50 Hz full scale, 48 kHz",
            sine(50.0, 48e3, 1.0),
            -110.0,
        ),
        (
            "sine 50 Hz full scale, 192 kHz",
            sine(50.0, 192e3, 1.0),
            -110.0,
        ),
        ("noise -12 dBFS", noise, -110.0),
        ("sine 1 kHz at -40 dBFS", sine(1000.0, 48e3, 0.01), -100.0),
        (
            "sine 1 kHz at -40 dBFS, 192 kHz",
            sine(1000.0, 192e3, 0.01),
            -100.0,
        ),
    ];
    let c = Coeffs::new(SR);
    for amount in [0.25f32, 0.5, 1.0] {
        let drive = MAX_DRIVE * f64::from(amount);
        for (case, signal, bound) in &cases {
            let mut channel = Channel::default();
            let peak = signal
                .iter()
                .fold(0.0f64, |m, &x| m.max(f64::from(x).abs()));
            let (mut sum_sq, mut max, mut p) = (0.0f64, 0.0f64, None);
            for &t in signal {
                let got = f64::from(channel.residual(t, amount, &c));
                let u = drive * f64::from(t);
                let e = (got - exact_residual(u, p, &c, drive)).abs();
                sum_sq += e * e;
                max = max.max(e);
                p = Some(u);
            }
            let db = |e: f64| 20.0 * (e.max(1e-30) / peak).log10();
            let rms_db = db((sum_sq / signal.len() as f64).sqrt());
            println!(
                "amount {amount:4} {case:34} rms {rms_db:7.1} dB  max {:7.1} dB",
                db(max)
            );
            assert!(db(max) <= *bound, "amount {amount}, {case}: {} dB", db(max));
        }
    }
}
