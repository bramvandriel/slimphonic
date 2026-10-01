//! The analyzer's continuity across frequency: steady material must draw
//! with the same level and the same movement on either side of any
//! internal seam (the long/short FFT crossover, the bins-per-band change).

use super::*;

const SR: f32 = 48_000.0;
/// One GUI frame's worth of new samples at 60 fps, the panel's usual rate.
const HOP: usize = 800;

/// Deterministic white noise in -1..1 (xorshift32).
struct Noise(u32);
impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Pink noise (Paul Kellett's refined filter), about -20 dBFS RMS.
fn pink_noise(len: usize) -> Vec<f32> {
    let mut white = Noise(0x1234_5678);
    let mut b = [0.0f32; 7];
    (0..len)
        .map(|_| {
            let w = white.next();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.153_852;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let out = b.iter().sum::<f32>() + w * 0.5362;
            b[6] = w * 0.115926;
            out * 0.05
        })
        .collect()
}

/// A log sweep from `f0` to `f1` over `len` samples.
fn log_sweep(f0: f32, f1: f32, len: usize, amp: f32) -> Vec<f32> {
    let k = (f1 / f0).ln() as f64;
    let t_total = len as f64 / SR as f64;
    (0..len)
        .map(|i| {
            let t = i as f64 / SR as f64;
            let phase = 2.0 * std::f64::consts::PI * f0 as f64 * t_total / k
                * ((k * t / t_total).exp() - 1.0);
            (phase.sin() as f32) * amp
        })
        .collect()
}

/// Per-column statistics of the analyzer run over `signal` frame by
/// frame, `hop` samples apart, all with the tilt removed: the mean raw
/// level, its movement (RMS of the dB change between consecutive frames),
/// and the mean and peak of the ballistic display.
struct Stats {
    mean_db: Vec<f32>,
    movement_db: Vec<f32>,
    shown_db: Vec<f32>,
    max_shown_db: Vec<f32>,
}

fn run_analyzer(signal: &[f32], hop: usize) -> Stats {
    let cols = DISPLAY_COLUMNS;
    let dt = hop as f32 / SR;
    let tilt: Vec<f32> = (0..cols)
        .map(|i| analyzer_display_db(0.0, column_freq(i)))
        .collect();
    let mut smoothed = Vec::new();
    let (mut sum, mut sum_move, mut sum_shown) =
        (vec![0.0f64; cols], vec![0.0f64; cols], vec![0.0f64; cols]);
    let mut max_shown = vec![f32::MIN; cols];
    let mut prev: Option<Vec<f32>> = None;
    let mut frames = 0;
    // A second to settle the ballistics before measuring.
    let warmup = (SR / hop as f32) as usize;
    let mut end = SPECTRUM_LOW_FFT_SIZE;
    let mut frame = 0;
    while end <= signal.len() {
        let window = &signal[end - SPECTRUM_LOW_FFT_SIZE..end];
        let raw = compute_display_spectrum(window, SPECTRUM_LOW_FFT_SIZE, SR).unwrap();
        apply_ballistics(&mut smoothed, raw.clone(), dt);
        if frame >= warmup {
            for i in 0..cols {
                sum[i] += (raw[i] - tilt[i]) as f64;
                sum_shown[i] += (smoothed[i] - tilt[i]) as f64;
                max_shown[i] = max_shown[i].max(smoothed[i] - tilt[i]);
                if let Some(p) = &prev {
                    sum_move[i] += ((raw[i] - p[i]) as f64).powi(2);
                }
            }
            frames += 1;
        }
        prev = Some(raw);
        frame += 1;
        end += hop;
    }
    let n = frames as f64;
    Stats {
        mean_db: sum.iter().map(|s| (s / n) as f32).collect(),
        movement_db: sum_move
            .iter()
            .map(|s| (s / (n - 1.0)).sqrt() as f32)
            .collect(),
        shown_db: sum_shown.iter().map(|s| (s / n) as f32).collect(),
        max_shown_db: max_shown,
    }
}

/// A per-column statistic averaged over the columns within 1/24 octave
/// of `freq_hz`, so a comparison reads past single-column noise.
fn around(values: &[f32], freq_hz: f32) -> f32 {
    let lo = column_index_for(freq_hz * 2f32.powf(-1.0 / 24.0)).ceil() as usize;
    let hi = column_index_for(freq_hz * 2f32.powf(1.0 / 24.0)).floor() as usize;
    values[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32
}

/// 1/6-octave steps from 100 Hz to 1 kHz, across the crossover.
fn probe_freqs() -> Vec<f32> {
    (0..=20)
        .map(|k| 100.0 * 2f32.powf(k as f32 / 6.0))
        .take_while(|f| *f <= 1000.0)
        .collect()
}

/// The largest jump between neighbouring probes of `stat`, and where.
fn largest_step(stat: impl Fn(f32) -> f32) -> (f32, f32) {
    probe_freqs()
        .windows(2)
        .map(|pair| ((stat(pair[1]) - stat(pair[0])).abs(), pair[1]))
        .fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a })
}

/// The analyzer over 15 s of pink noise at 60 fps, shared by the tests
/// that read it: long enough that the bass, where the long FFT sees few
/// independent windows, averages out to well under a dB.
fn pink_stats() -> &'static Stats {
    static STATS: std::sync::OnceLock<Stats> = std::sync::OnceLock::new();
    STATS.get_or_init(|| run_analyzer(&pink_noise(48_000 * 15), HOP))
}

/// Pink noise has equal power per 1/24-octave band, so with the tilt
/// taken out it reads flat, raw and through the ballistics, with no step
/// anywhere between 100 Hz and 1 kHz. (A hard switch between the two
/// FFTs at 250 Hz once drew the shown level 7 dB higher above it.) Below
/// ~150 Hz a column is wider than 1/24 octave (`MIN_BAND_BINS`), so noise
/// rises there, gently: +1.8 dB at 100 Hz.
#[test]
fn pink_noise_reads_flat_with_no_seam() {
    let s = pink_stats();
    let resolved: Vec<f32> = probe_freqs().into_iter().filter(|&f| f > 150.0).collect();
    let mean: Vec<f32> = resolved.iter().map(|&f| around(&s.mean_db, f)).collect();
    let average = mean.iter().sum::<f32>() / mean.len() as f32;
    for (f, m) in resolved.iter().zip(&mean) {
        assert!(
            (m - average).abs() < 1.5,
            "{f:.0} Hz reads {m:.1}, average {average:.1}"
        );
    }
    for (name, stat) in [("mean", &s.mean_db), ("shown", &s.shown_db)] {
        let (step, at) = largest_step(|f| around(stat, f));
        assert!(step < 1.5, "{name} level steps {step:.1} dB at {at:.0} Hz");
    }
}

/// How fast the display moves on noise changes gradually, not at one
/// frequency: the long FFT is slower by nature, and the cross-fade
/// spreads the change over more than an octave. (The hard switch made it
/// ten times faster from one column to the next.)
#[test]
fn movement_changes_gradually_across_the_crossover() {
    let s = pink_stats();
    for pair in probe_freqs().windows(2) {
        let (a, b) = (
            around(&s.movement_db, pair[0]),
            around(&s.movement_db, pair[1]),
        );
        let ratio = a.max(b) / a.min(b);
        assert!(
            ratio < 1.6,
            "movement {a:.2} -> {b:.2} dB/frame from {:.0} to {:.0} Hz",
            pair[0],
            pair[1]
        );
    }
}

/// A steady tone reads its own level (a 0.5 sine at -6 dB) at every
/// frequency, on a bin or between bins, in the bass, across the crossover
/// and above it.
#[test]
fn a_steady_tone_reads_its_level_at_every_frequency() {
    let freqs = [
        40.0, 63.3, 100.0, 141.7, 200.0, 263.1, 300.0, 377.7, 450.0, 555.5, 800.0, 1000.0, 1234.5,
        3000.0, 10_000.0,
    ];
    for f in freqs {
        let tone: Vec<f32> = (0..SPECTRUM_LOW_FFT_SIZE)
            .map(|i| (std::f32::consts::TAU * f * i as f32 / SR).sin() * 0.5)
            .collect();
        let columns = compute_display_spectrum(&tone, SPECTRUM_LOW_FFT_SIZE, SR).unwrap();
        let lo = column_index_for(f / 1.03).floor() as usize;
        let hi = column_index_for(f * 1.03).ceil() as usize;
        let peak = (lo..=hi)
            .map(|i| columns[i] - analyzer_display_db(0.0, column_freq(i)))
            .fold(f32::MIN, f32::max);
        assert!(
            (peak + 6.02).abs() < 0.5,
            "{f} Hz tone peaks at {peak:.2} dB"
        );
    }
}

/// A sweep peaks at the same height on both sides of the crossover, with
/// no step anywhere (the hard switch drew it 7 dB higher above 250 Hz).
/// It reads a little under -6 dB where the long window still holds the
/// frequencies the tone has just left (-7.6 dB in the bass at this sweep
/// rate), most of all mid-fade (-9 dB near 450 Hz), where the two FFTs
/// see the moving tone at slightly different frequencies.
#[test]
fn a_sweep_peaks_at_the_same_height_on_both_sides_of_the_crossover() {
    let s = run_analyzer(&log_sweep(80.0, 1250.0, 48_000 * 20, 0.5), 1600);
    for f in probe_freqs() {
        let peak = around(&s.max_shown_db, f);
        assert!(
            (peak + 6.02).abs() < 3.5,
            "sweep peaks at {peak:.1} dB at {f:.0} Hz"
        );
    }
    let (step, at) = largest_step(|f| around(&s.max_shown_db, f));
    assert!(step < 1.25, "sweep peak steps {step:.1} dB at {at:.0} Hz");
}

/// `cargo test --release print_analyzer_table -- --ignored --nocapture`:
/// the numbers behind the tests above, over a wider range.
#[test]
#[ignore]
fn print_analyzer_table() {
    let pink = run_analyzer(&pink_noise(48_000 * 12), HOP);
    let sweep = run_analyzer(&log_sweep(80.0, 1250.0, 48_000 * 20, 0.5), 1600);
    eprintln!("pink noise (mean, movement, shown) | sweep peak (0.5 amp = -6 dB)");
    for f in (6..=26).map(|k| 62.5 * 2f32.powf(k as f32 / 6.0)) {
        eprintln!(
            "{f:6.0} Hz {:6.1} {:5.2} {:6.1} | {:6.1}",
            around(&pink.mean_db, f),
            around(&pink.movement_db, f),
            around(&pink.shown_db, f),
            around(&sweep.max_shown_db, f),
        );
    }
}

/// `cargo test --release bench_analyzer_frame -- --ignored --nocapture`:
/// one channel's analysis per GUI frame (the panel runs it for Pre and
/// Post).
#[test]
#[ignore]
fn bench_analyzer_frame() {
    let signal = pink_noise(SPECTRUM_LOW_FFT_SIZE);
    let runs = 200;
    let start = std::time::Instant::now();
    for _ in 0..runs {
        std::hint::black_box(compute_display_spectrum(
            std::hint::black_box(&signal),
            SPECTRUM_LOW_FFT_SIZE,
            SR,
        ));
    }
    eprintln!(
        "analyzer frame: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3 / runs as f64
    );
}
