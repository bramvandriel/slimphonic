use super::*;

const RATE: u32 = 48_000;

/// A 997 Hz sine with a running phase, so blocks join without a click.
struct Tone {
    n: u64,
}

impl Tone {
    fn new() -> Self {
        Self { n: 0 }
    }

    /// `seconds` of the tone at `amplitude` in `channels` identical channels, interleaved.
    fn block(&mut self, amplitude: f32, seconds: f32, channels: usize) -> Vec<f32> {
        let frames = (seconds * RATE as f32).round() as usize;
        let mut out = Vec::with_capacity(frames * channels);
        for _ in 0..frames {
            let s = amplitude
                * (2.0 * std::f64::consts::PI * 997.0 * self.n as f64 / RATE as f64).sin() as f32;
            self.n += 1;
            out.extend(std::iter::repeat_n(s, channels));
        }
        out
    }
}

/// The amplitude of a 997 Hz sine in every one of `channels` channels that reads `lufs`
/// (BS.1770: the K filter's +0.691 dB at 997 Hz cancels the offset in the loudness formula,
/// the channels' mean squares add, a sine's is amplitude^2 / 2: a full-scale sine in one
/// channel reads -3.01).
fn amplitude_for(lufs: f32, channels: usize) -> f32 {
    10f32.powf((lufs - 10.0 * (channels as f32).log10() + 3.0103) / 20.0)
}

#[test]
fn short_term_loudness_of_a_minus_23_lufs_tone_reads_minus_23() {
    for channels in [1, 2] {
        let mut meter = LevelMeter::new(channels, RATE);
        let block = Tone::new().block(amplitude_for(-23.0, channels), 6.0, channels);
        meter.push(&block, channels);
        let read = meter.short_term_lufs();
        assert!(
            (read - -23.0).abs() < 0.1,
            "{channels} channel(s) read {read}"
        );
    }
}

#[test]
fn short_term_covers_three_seconds() {
    // Silence fills the window until the tone has played: after 1 s a third of it is tone
    // (10 log10(1/3) = -4.8 dB), after 2 s two thirds (-1.8 dB), after 3 s all of it.
    let mut meter = LevelMeter::new(2, RATE);
    let mut tone = Tone::new();
    let amplitude = amplitude_for(-23.0, 2);
    assert_eq!(meter.short_term_lufs(), f32::NEG_INFINITY);
    for (seconds, expected) in [(1, -27.8), (2, -24.8), (3, -23.0), (4, -23.0)] {
        meter.push(&tone.block(amplitude, 1.0, 2), 2);
        let read = meter.short_term_lufs();
        assert!(
            (read - expected).abs() < 0.2,
            "after {seconds} s: {read}, expected {expected}"
        );
    }
}

#[test]
fn a_step_from_minus_40_to_minus_20_lufs_takes_three_seconds_to_arrive() {
    // The window is a plain mean of mean squares: with a fraction f of it at -20 LUFS the
    // reading is 10 log10((1 - f) 1e-4 + f 1e-2) (in the -40 / -20 units): -30 dB, the
    // midpoint in dB, is passed at f = 0.09, one 100 ms block of 30 is f = 0.033, so the
    // third block (0.3 s) is the first above it; -20 is reached only at 3.0 s.
    let mut meter = LevelMeter::new(2, RATE);
    let mut tone = Tone::new();
    meter.push(&tone.block(amplitude_for(-40.0, 2), 4.0, 2), 2);
    assert!((meter.short_term_lufs() - -40.0).abs() < 0.1);
    let loud = amplitude_for(-20.0, 2);
    let mut reads = Vec::new();
    for _ in 0..31 {
        meter.push(&tone.block(loud, 0.1, 2), 2);
        reads.push(meter.short_term_lufs());
    }
    let midpoint = reads.iter().position(|&r| r > -30.0).unwrap();
    assert_eq!(midpoint, 2, "the midpoint falls at 0.3 s: {reads:?}");
    assert!(reads[28] < -20.1, "2.9 s: {}", reads[28]);
    assert!((reads[29] - -20.0).abs() < 0.1, "3.0 s: {}", reads[29]);
}

#[test]
fn dba_reads_the_400_ms_level_of_a_tone() {
    // A-weighting is 0 dB at 1 kHz, a stereo sine's own mean square is amplitude^2 / 2.
    let mut meter = LevelMeter::new(2, RATE);
    meter.push(&Tone::new().block(0.1, 1.0, 2), 2);
    let expected = 20.0 * 0.1f32.log10() - 3.01;
    assert!((meter.dba() - expected).abs() < 0.15, "{}", meter.dba());
}

#[test]
fn the_meter_allocates_nothing() {
    let mut meter = LevelMeter::new(2, RATE);
    let block = Tone::new().block(0.3, 0.05, 2);
    for _ in 0..4 {
        meter.push(&block, 2);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..400 {
        meter.push(&block, 2);
        std::hint::black_box((meter.short_term_lufs(), meter.dba()));
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
}

#[test]
fn a_reset_meter_reads_what_a_new_one_reads() {
    let mut used = LevelMeter::new(2, RATE);
    let mut tone = Tone::new();
    used.push(&tone.block(0.5, 4.0, 2), 2);
    used.reset();
    let mut fresh = LevelMeter::new(2, RATE);
    let block = Tone::new().block(0.1, 4.0, 2);
    used.push(&block, 2);
    fresh.push(&block, 2);
    assert_eq!(used.short_term_lufs(), fresh.short_term_lufs());
    assert_eq!(used.dba(), fresh.dba());
}
