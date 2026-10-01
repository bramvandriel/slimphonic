use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const SR: f32 = 48_000.0;

// A per-thread counting allocator, so `processing_never_allocates` can
// prove the hot path allocation-free while other tests run concurrently.
thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCS.with(|c| c.set(c.get() + 1));
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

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

/// The Drum Kit warmth this crate replaced (`saturation::warm`), for the
/// report.
fn legacy_warm(x: f32, amount: f32) -> f32 {
    if amount <= 0.0 {
        return x;
    }
    let drive = 1.0 + amount * 5.0;
    (drive * x).tanh() / drive.tanh()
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
    let before = ALLOCS.with(|c| c.get());
    w.process_stereo(&mut l, &mut r, 0.7);
    w.process_mono(&mut mono, 0.3);
    w.reset();
    w.set_sample_rate(96_000.0);
    w.process_stereo(&mut l, &mut r, 0.0);
    assert_eq!(ALLOCS.with(|c| c.get()), before);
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

/// Before/after numbers for the report:
/// `cargo test --release -- --ignored --nocapture warmth_report`.
#[test]
#[ignore]
fn warmth_report() {
    let from = (2.0 * SR) as usize;
    let cases = [
        ("pink -18 dBFS RMS", pink_noise(4.0, -18.0)),
        ("drums peak -3 dBFS", drum_loop(6.0, -3.0)),
        ("drums peak 0 dBFS", drum_loop(6.0, 0.0)),
    ];
    for (name, dry) in &cases {
        let dry_lufs = loudness(&dry.0, &dry.1, from);
        println!("{name}: dry {dry_lufs:.1} LUFS");
        println!("  amount   old warm (dB)   new Warmth (dB)");
        let new = loudness_deltas(dry, from);
        for (amount, new_delta) in new {
            let l: Vec<f32> = dry.0.iter().map(|&x| legacy_warm(x, amount)).collect();
            let r: Vec<f32> = dry.1.iter().map(|&x| legacy_warm(x, amount)).collect();
            let old_delta = loudness(&l, &r, from) - dry_lufs;
            println!("  {amount:4.1}     {old_delta:+7.2}         {new_delta:+7.2}");
        }
    }

    // Aliasing at full amount: a 4.97 kHz sine, the harmonics that fold
    // back below Nyquist, ADAA residual against plain evaluation.
    let n = 4800;
    let settle = 24_000;
    let k0 = 497;
    let x = sine(4970.0, 0.9, settle + n);
    let c = Coeffs::new(SR);
    let mut adaa = Channel::default();
    let with_adaa: Vec<f32> = x.iter().map(|&v| adaa.process(v, 1.0, &c)).collect();
    let naive: Vec<f32> = {
        let mut lp = 0.0f32;
        x.iter()
            .map(|&v| {
                lp += c.tilt * (v - lp);
                let t = v - TILT_DEPTH * (v - lp);
                let u = MAX_DRIVE * t as f64;
                t + (residual(u, c.tanh_bias, c.slope) / (MAX_DRIVE * c.slope)) as f32
            })
            .collect()
    };
    for (label, y) in [("ADAA", &with_adaa), ("naive", &naive)] {
        let y = &y[settle..];
        let fund = bin_magnitude(y, k0);
        let mut alias = 0.0;
        for h in 2..=12 {
            let k = h * k0;
            let folded = k % n;
            let folded = if folded > n / 2 { n - folded } else { folded };
            if k > n / 2 {
                alias += bin_magnitude(y, folded).powi(2);
            }
        }
        println!(
            "aliasing ({label}): {:.1} dB below the fundamental",
            -20.0 * (alias.sqrt() / fund).log10()
        );
    }
}
