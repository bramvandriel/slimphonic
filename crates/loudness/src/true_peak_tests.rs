use crate::true_peak::interpolation_rows;
use crate::TruePeak;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}

/// Counts the allocations of the thread that switched `COUNTING` on.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Samples of a sine at fs/4 whose samples sit at +-0.707 of its peak.
fn sine_at_45_degrees(peak: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| {
            let p = std::f64::consts::TAU * n as f64 / 4.0 + std::f64::consts::FRAC_PI_4;
            // A fade in and out: a sine that starts abruptly rings.
            let fade = (n.min(frames - 1 - n) as f64 / 100.0).min(1.0);
            (peak as f64 * fade * p.sin()) as f32
        })
        .collect()
}

fn db(linear: f32) -> f32 {
    20.0 * linear.log10()
}

/// The classic inter-sample case (BS.1770-4 Annex 2): all samples at
/// +-1/sqrt 2 of the peak, so a full-scale peak hides 3 dB above them.
#[test]
#[allow(non_snake_case)]
fn true_peak_of_a_fs_over_4_sine_at_45_degrees_reads_plus_3_dB_over_its_samples() {
    let signal = sine_at_45_degrees(1.0, 400);
    let sample_peak = signal.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let mut tp = TruePeak::new();
    let peak = tp.process(&signal);
    println!("samples {:.3} dB, true {:.3} dB", db(sample_peak), db(peak));
    assert!((db(peak) - db(sample_peak) - 3.01).abs() < 0.05);
}

#[test]
fn phase_zero_is_the_sample_itself() {
    // A lone impulse: the in-between phases ring, phase 0 is exactly the
    // sample, so the peak read at the impulse's own centre is its value.
    let mut tp = TruePeak::new();
    let mut out = Vec::new();
    for n in 0..40 {
        out.push(tp.push(if n == 10 { 0.5 } else { 0.0 }));
    }
    assert_eq!(out[10 + TruePeak::GROUP_DELAY_FRAMES], 0.5);
    assert!(out.iter().all(|&v| v <= 0.5));
}

#[test]
fn true_peak_allocates_nothing() {
    let signal = sine_at_45_degrees(0.9, 4096);
    let mut tp = TruePeak::new();
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    let a = tp.process(&signal);
    let b = signal.iter().fold(0.0f32, |m, &s| m.max(tp.push(s)));
    tp.reset();
    COUNTING.with(|c| c.set(false));
    assert!(a > 0.0 && b > 0.0);
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}

#[test]
fn true_peak_block_and_per_sample_agree() {
    let signal: Vec<f32> = (0..5000u32)
        .map(|k| ((k.wrapping_mul(2_654_435_761) >> 8) % 2001) as f32 / 1000.0 - 1.0)
        .collect();
    let mut whole = TruePeak::new();
    let mut by_block = TruePeak::new();
    let mut by_sample = TruePeak::new();
    let one = whole.process(&signal);
    let blocks = signal
        .chunks(333)
        .fold(0.0f32, |m, c| m.max(by_block.process(c)));
    let samples = signal.iter().fold(0.0f32, |m, &s| m.max(by_sample.push(s)));
    assert_eq!(one.to_bits(), blocks.to_bits());
    assert_eq!(one.to_bits(), samples.to_bits());
}

/// The straightforward detector: shift the whole history, one full dot
/// product per phase. The reference the restructured one must match bit for bit.
struct Naive<const T: usize, const P: usize> {
    rows: [[f32; T]; P],
    history: [f32; T],
}

impl<const T: usize, const P: usize> Naive<T, P> {
    fn new() -> Self {
        Self {
            rows: interpolation_rows::<T, P>(),
            history: [0.0; T],
        }
    }

    fn push(&mut self, sample: f32) -> f32 {
        let h = &mut self.history;
        h.copy_within(1.., 0);
        h[T - 1] = sample;
        let mut peak = h[T / 2 - 1].abs();
        for row in &self.rows {
            let v: f32 = h.iter().zip(row).map(|(x, w)| x * w).sum();
            peak = peak.max(v.abs());
        }
        peak
    }
}

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        })
        .collect()
}

#[test]
fn the_restructured_detector_reads_bit_for_bit_like_the_straightforward_one() {
    let mut fast = TruePeak::new();
    let mut naive = Naive::<24, 7>::new();
    for (n, s) in noise(20_000, 7).into_iter().enumerate() {
        let (a, b) = (fast.push(s), naive.push(s));
        assert_eq!(a.to_bits(), b.to_bits(), "sample {n}");
    }
    // After a reset it starts from silence again, as a new one does.
    fast.reset();
    let mut naive = Naive::<24, 7>::new();
    for (n, s) in noise(500, 9).into_iter().enumerate() {
        assert_eq!(
            fast.push(s).to_bits(),
            naive.push(s).to_bits(),
            "sample {n}"
        );
    }
}

#[test]
fn the_detector_is_eight_times_oversampled_with_a_twelve_frame_delay() {
    assert_eq!(TruePeak::GROUP_DELAY_FRAMES, 12);
    // An fs/4 sine at 45 degrees: the half-way phases reach the +3 dB peak
    // the samples hide; the eighth-way ones are read too.
    let signal = sine_at_45_degrees(1.0, 400);
    let peak = TruePeak::new().process(&signal);
    assert!(peak > 0.999 && peak < 1.01, "peak {peak}");
}

/// ns per `push`: 4x16 and 8x24 straightforward, 8x24 restructured.
/// `cargo test --release push_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn push_cost_of_the_detector_variants() {
    use std::hint::black_box;
    use std::time::Instant;
    let signal = noise(1 << 20, 3);
    let per_push = |mut f: Box<dyn FnMut(f32) -> f32>| {
        let mut best = f64::MAX;
        for _ in 0..7 {
            let start = Instant::now();
            let mut acc = 0.0f32;
            for &s in &signal {
                acc += f(black_box(s));
            }
            black_box(acc);
            best = best.min(start.elapsed().as_nanos() as f64 / signal.len() as f64);
        }
        best
    };
    let mut n416 = Naive::<16, 3>::new();
    let mut n824 = Naive::<24, 7>::new();
    let mut fast = TruePeak::new();
    println!(
        "4x16 naive      {:.1} ns/push",
        per_push(Box::new(move |s| n416.push(s)))
    );
    println!(
        "8x24 naive      {:.1} ns/push",
        per_push(Box::new(move |s| n824.push(s)))
    );
    println!(
        "8x24 restructured {:.1} ns/push",
        per_push(Box::new(move |s| fast.push(s)))
    );
}
