//! The high end of the range: the correction fades out below the tracker's edge and hands the
//! voice over to the untouched signal (`engine.rs`, `correction::high_fade`). Driven through
//! the `Engine` on synthetic vowels, Glide 0, Amount 100, every note on, MIDI Off.

use crate::correction::{
    high_fade, ratio_of, Correction, CorrectionParams, FAST_MAX_CENTS, HIGH_FADE_FROM_HZ,
    PRECISE_MAX_CENTS_PER_S,
};
use crate::engine::{fast_config, Engine, Heard, Mode};
use crate::ring::EstimateRing;
use pitch_detect::{note_hz, Estimate, Follow, PitchTracker};
use std::f64::consts::TAU;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// Five harmonics, 1/k each, at the pitch `f0_at(t)` gives.
fn vowel(frames: usize, f0_at: impl Fn(f64) -> f64) -> Vec<f32> {
    let mut phase = 0.0f64;
    (0..frames)
        .map(|n| {
            phase += f0_at(n as f64 / f64::from(RATE)) / f64::from(RATE);
            phase -= phase.floor();
            let sum: f64 = (1..=5)
                .map(|k| (TAU * phase * f64::from(k)).sin() / f64::from(k))
                .sum();
            (0.3 * sum) as f32
        })
        .collect()
}

/// `f0` with a vibrato of `cents` either way at 5.5 Hz.
fn vibrato(f0: f64, cents: f64, t: f64) -> f64 {
    f0 * 2f64.powf(cents / 1200.0 * (TAU * 5.5 * t).sin())
}

fn params() -> CorrectionParams {
    CorrectionParams::new(0xFFF, 0.0, 100.0, 0.0, 100.0, 0.0)
}

/// What a run leaves behind.
struct Run {
    out: Vec<f32>,
    /// Every estimate pushed, in order: (frame, ratio, f0, voiced, detected).
    estimates: Vec<(u64, f32, f32, bool, bool)>,
    latency: usize,
    /// What the panel showed after the last block.
    heard: Heard,
}

fn run(mode: Mode, x: &[f32]) -> Run {
    run_with(mode, x, &params())
}

fn run_with(mode: Mode, x: &[f32], params: &CorrectionParams) -> Run {
    let mut engine = Engine::new(RATE, mode);
    engine.midi().set_params(false, 250.0);
    let latency = engine.latency_in(mode) as usize;
    let mut out = vec![0.0f32; x.len()];
    let mut right = vec![0.0f32; x.len()];
    let mut estimates: Vec<(u64, f32, f32, bool, bool)> = Vec::new();
    let mut heard = Heard::default();
    for start in (0..x.len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(x.len());
        engine.stage_input(Some((&x[start..end], &x[start..end])), end - start);
        heard = engine.process_staged(&mut out[start..end], &mut right[start..end], params, 0.0);
        let last = estimates.last().map(|e| e.0);
        estimates.extend(
            engine
                .ring()
                .live_entries()
                .into_iter()
                .filter(|e| last.is_none_or(|l| e.0 > l)),
        );
    }
    Run {
        out,
        estimates,
        latency,
        heard,
    }
}

/// Changes of the voiced flag among the estimates stamped at or after `from_frame`.
fn flips(run: &Run, from_frame: u64) -> usize {
    let flags: Vec<bool> = run
        .estimates
        .iter()
        .filter(|e| e.0 >= from_frame)
        .map(|e| e.3)
        .collect();
    flags.windows(2).filter(|w| w[0] != w[1]).count()
}

/// The largest sample-to-sample step of `x[from..to]`.
fn largest_step(x: &[f32], from: usize, to: usize) -> f32 {
    x[from..to]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// The lowest and highest ratio of the output's RMS to the delayed input's over windows of
/// 5 ms in `from..to`: a mark reseeded half a period off cancels the voice for a few periods.
fn rms_swing(run: &Run, x: &[f32], from: usize, to: usize) -> (f32, f32) {
    const WINDOW: usize = 240;
    let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
    let (mut lo, mut hi) = (f32::MAX, 0.0f32);
    for start in (from..to - WINDOW).step_by(WINDOW / 2) {
        let ratio = rms(&run.out[start..start + WINDOW])
            / rms(&x[start - run.latency..start + WINDOW - run.latency]).max(1e-6);
        lo = lo.min(ratio);
        hi = hi.max(ratio);
    }
    (lo, hi)
}

/// The windows of `WINDOW` frames in `from..to` whose largest output step is over `limit` times
/// the delayed input's largest step in the same window (a global maximum would hide a click at
/// 1000 Hz behind the steeper steps of 1200 Hz).
fn click_windows(run: &Run, x: &[f32], from: usize, to: usize, limit: f32) -> (usize, f32) {
    const WINDOW: usize = 240;
    let (mut over, mut worst) = (0, 0.0f32);
    for start in (from..to - WINDOW).step_by(WINDOW) {
        let input = largest_step(x, start - run.latency, start + WINDOW - run.latency);
        let output = largest_step(&run.out, start, start + WINDOW);
        worst = worst.max(output / input.max(1e-6));
        over += usize::from(output > limit * input);
    }
    (over, worst)
}

/// The correction the ring held at the end of the run, in cents (median of the last estimates).
fn settled_cents(run: &Run) -> f32 {
    let mut cents: Vec<f32> = run.estimates[run.estimates.len() - 40..]
        .iter()
        .map(|e| 1200.0 * e.1.log2())
        .collect();
    cents.sort_by(f32::total_cmp);
    cents[cents.len() / 2]
}

/// A tone `cents_flat` under the semitone nearest `near_hz`.
fn flat_of_a_note(near_hz: f64, cents_flat: f64) -> f64 {
    let note = (69.0 + 12.0 * (near_hz / 440.0).log2()).round() as i32;
    f64::from(note_hz(note)) * 2f64.powf(-cents_flat / 1200.0)
}

fn no_clicks(r: &Run, x: &[f32], from: usize, label: &str) {
    let (over, worst) = click_windows(r, x, from, x.len(), 1.5);
    let (lo, hi) = rms_swing(r, x, from, x.len());
    println!(
        "{label}: steps over 1.5x in {over} windows (worst {worst:.2}), RMS ratio {lo:.2}..{hi:.2}"
    );
    assert_eq!(
        over, 0,
        "{label}: {over} windows over 1.5 x the delayed input's largest step"
    );
    assert!(
        lo > 0.85,
        "{label}: the output's level dips to {lo:.2} of the input's"
    );
}

fn edge_vibrato(mode: Mode) {
    let x = vowel(2 * RATE as usize, |t| vibrato(1047.0, 50.0, t));
    let r = run(mode, &x);
    let n = flips(&r, RATE as u64 / 2);
    println!("{mode:?}: voiced flips in 1.5 s: {n}");
    assert!(n <= 1, "{n} voiced flips in 1.5 s");
    no_clicks(&r, &x, RATE as usize, "vibrato at the edge");
}

fn rising_glide(mode: Mode) {
    let frames = 4 * RATE as usize;
    let x = vowel(frames, |t| vibrato(600.0 + 150.0 * t, 50.0, t));
    let r = run(mode, &x);
    // From 2.4 s the voice is 960 Hz and up: the zone has taken it over (the entry's one
    // crossfade, a level dip of a few ms near 2.24 s, is behind) and the old code chattered
    // at the tracker's edge a little later.
    no_clicks(
        &r,
        &x,
        2 * RATE as usize + RATE as usize * 2 / 5,
        "glide 600 to 1200 Hz",
    );
}

#[test]
fn precise_keeps_its_level_on_a_high_glide_with_vibrato() {
    // 600 Hz rising 150 Hz per second with a 5.5 Hz vibrato of 50 cents, over 0.5 s to 1.3 s
    // (below the high zone): the correction follows the vibrato, so the ratio changes from
    // block to block.
    let x = vowel(2 * RATE as usize, |t| vibrato(600.0 + 150.0 * t, 50.0, t));
    let (from, to) = (RATE as usize / 2, RATE as usize * 13 / 10);
    // Bram 2026-11-28: no limit at Glide 0. Hard-tune's bar drops from 0.8 (limit 700) to 0.5
    // (measured 0.552), the defaults' is 0.75 (limit 1200: measured about 0.78).
    for (name, glide, hold, bar) in [("hard-tune", 0.0, 0.0, 0.5), ("defaults", 25.0, 30.0, 0.75)] {
        let r = run_with(
            Mode::Precise,
            &x,
            &CorrectionParams::new(0xFFF, glide, 100.0, 0.0, 100.0, hold),
        );
        let (lo, hi) = rms_swing(&r, &x, from, to);
        println!("{name}: lowest 5 ms level {lo:.3}, highest {hi:.3}");
        assert!(lo > bar, "{name}: lowest level {lo}");
    }
}

#[test]
fn precise_limits_how_fast_its_correction_changes() {
    // A voice on A3 that jumps a semitone up under a set of A alone, Glide 10 ms (from there
    // up the limit is whole): the target step is 100 cents at once, and the ratio written to
    // the ring must ramp at the limit.
    let x = vowel(RATE as usize, |t| {
        if t < 0.5 {
            220.0
        } else {
            220.0 * 2f64.powf(1.0 / 12.0)
        }
    });
    let p = CorrectionParams::new(1 << 9, 10.0, 100.0, 0.0, 100.0, 0.0);
    let r = run_with(Mode::Precise, &x, &p);
    let cents = |ratio: f32| 1200.0 * ratio.log2();
    let mut fastest = 0.0f32;
    let mut last = None;
    for pair in r.estimates.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.3 && b.3 {
            let dt = (b.0 - a.0) as f32 / RATE as f32;
            fastest = fastest.max((cents(b.1) - cents(a.1)).abs() / dt);
        }
        if b.3 {
            last = Some(cents(b.1));
        }
    }
    println!("fastest change of the written ratio: {fastest:.0} cents/s");
    assert!(
        fastest <= PRECISE_MAX_CENTS_PER_S * 1.001,
        "changed at {fastest} cents/s"
    );
    assert!(
        fastest > 0.9 * PRECISE_MAX_CENTS_PER_S,
        "never ramped: {fastest}"
    );
    let last = last.unwrap();
    assert!((last + 100.0).abs() < 8.0, "ended {last} cents");
}

#[test]
fn a_voice_with_vibrato_across_the_top_edge_does_not_flip() {
    edge_vibrato(Mode::Fast);
}

#[test]
fn high_notes_have_no_clicks() {
    rising_glide(Mode::Fast);
}

#[test]
fn precise_has_no_flips_or_dips_at_the_top_edge_either() {
    edge_vibrato(Mode::Precise);
}

#[test]
fn precise_high_notes_have_no_clicks() {
    rising_glide(Mode::Precise);
}

#[test]
fn above_the_high_zone_the_output_is_the_delayed_input() {
    for hz in [1000.0, 1100.0] {
        let x = vowel(2 * RATE as usize, |_| hz);
        let r = run(Mode::Fast, &x);
        // After the 5 ms crossfade of the entry has long run out.
        let from = RATE as usize;
        assert!(
            (from..x.len()).all(|i| r.out[i] == x[i - r.latency]),
            "{hz} Hz is not the delayed input"
        );
    }
}

#[test]
fn the_correction_fades_between_830_and_940_hz() {
    // A tone 30 cents flat of the semitone near 700, 830, 885, 940 and 990 Hz.
    let mut cents = Vec::new();
    for near in [700.0, 830.0, 885.0, 940.0, 990.0] {
        let hz = flat_of_a_note(near, 30.0);
        let x = vowel(2 * RATE as usize, |_| hz);
        let c = settled_cents(&run(Mode::Fast, &x));
        println!(
            "{hz:.1} Hz: corrected {c:.1} of 30 cents (fade {:.3})",
            high_fade(hz as f32)
        );
        cents.push(c);
    }
    assert!(cents[0] > 27.0 && cents[1] > 27.0, "full: {cents:?}");
    assert!(cents[2] > 20.0 && cents[2] < 28.0, "partly: {cents:?}");
    assert!(
        cents[3] > 1.0 && cents[3] < 6.0 && cents[4].abs() < 0.001,
        "none: {cents:?}"
    );
}

#[test]
fn below_the_fade_nothing_changes() {
    assert!((0..HIGH_FADE_FROM_HZ as u32).all(|hz| high_fade(hz as f32) == 1.0));
    // The ring's ratios are those of the plain Follow + Correction chain over the same estimates.
    let x = vowel(2 * RATE as usize, |t| {
        vibrato(flat_of_a_note(440.0, 30.0), 40.0, t)
    });
    let r = run(Mode::Fast, &x);
    let p = params();
    let (mut follow, mut correction) = (Follow::new(), Correction::default());
    let mut checked = 0;
    for &(frame, ratio, f0_hz, _, detected) in &r.estimates {
        let e = Estimate {
            frame,
            f0_hz,
            confidence: 1.0,
            voiced: detected,
            rms: 0.1,
        };
        let followed = follow.step(&e, p.notes, p.notes, p.hold);
        let applied = correction.step(
            frame,
            RATE as f32,
            &followed,
            &p,
            FAST_MAX_CENTS,
            f32::INFINITY,
        );
        if detected {
            assert_eq!(
                ratio.to_bits(),
                ratio_of(applied).to_bits(),
                "frame {frame}"
            );
            checked += 1;
        }
    }
    assert!(checked > 500, "{checked}");
}

#[test]
fn leaving_the_high_zone_glides_back_in() {
    // 100 ms of Glide: the correction starts from nothing at the exit and is full below the fade.
    let slow = CorrectionParams::new(0xFFF, 100.0, 100.0, 0.0, 100.0, 0.0);
    let frames = 4 * RATE as usize;
    let x = vowel(frames, |t| 1100.0 - 100.0 * t);
    let r = run_with(Mode::Fast, &x, &slow);
    let cents = |e: &(u64, f32, f32, bool, bool)| 1200.0 * e.1.log2();
    let first = r
        .estimates
        .iter()
        .position(|e| e.3)
        .expect("the voice is corrected again");
    let after: Vec<f32> = r.estimates[first..]
        .iter()
        .take(5)
        .map(|e| cents(e).abs())
        .collect();
    println!(
        "first corrections after the exit: {:.1} {:.1} {:.1}",
        after[0], after[1], after[2]
    );
    assert!(after.iter().all(|&c| c < 5.0), "{after:?}");
    let steps = r.estimates[first..].windows(2).filter(|w| w[0].3 && w[1].3);
    let worst = steps
        .map(|w| (cents(&w[1]) - cents(&w[0])).abs())
        .fold(0.0, f32::max);
    println!("largest step between estimates after the exit: {worst:.1} cents");
    assert!(worst < 10.0, "{worst}");
    let (over, _) = click_windows(&r, &x, RATE as usize / 2, frames, 1.5);
    assert_eq!(over, 0);
}

#[test]
fn the_zone_has_hysteresis() {
    let x = vowel(3 * RATE as usize, |t| 945.0 + 15.0 * (TAU * 3.0 * t).sin());
    let r = run(Mode::Fast, &x);
    let n = flips(&r, RATE as u64 / 2);
    println!("voiced flips of a voice hovering 930 to 960 Hz: {n}");
    assert!(n <= 2, "{n} flips");
}

#[test]
fn the_shifter_is_built_for_the_trackers_whole_range() {
    // A 1030 Hz tone through the Fast shifter, outside the zone logic, one semitone up.
    let hz = 1030.0;
    let x = vowel(2 * RATE as usize, |_| hz);
    let mut tracker = PitchTracker::new(RATE, 100.0, 1000.0);
    let mut shifter = psola::Shifter::new(fast_config(RATE, &tracker));
    let ratio = 2f32.powf(1.0 / 12.0);
    let mut ring = EstimateRing::new(256);
    let mut out = vec![0.0f32; x.len()];
    let mut right = vec![0.0f32; x.len()];
    for start in (0..x.len()).step_by(BLOCK) {
        let end = start + BLOCK;
        tracker.process(&x[start..end], |e| {
            ring.push(e.frame, ratio, e.f0_hz, e.voiced, e.voiced, e.voiced)
        });
        let (decimated, newest) = tracker.decimated_history();
        shifter.process(
            &psola::Input {
                left: &x[start..end],
                right: &x[start..end],
                decimated,
                decimated_newest_frame: newest,
                character_st: 0.0,
            },
            &|frame| ring.lookup(frame),
            &mut out[start..end],
            &mut right[start..end],
        );
    }
    // The output period from the autocorrelation's peak, parabolic.
    let tail = &out[RATE as usize..RATE as usize + 9600];
    let ac = |lag: usize| -> f64 {
        tail[..tail.len() - 64]
            .iter()
            .zip(&tail[lag..])
            .map(|(a, b)| f64::from(a * b))
            .sum()
    };
    let best = (36..52).max_by(|&a, &b| ac(a).total_cmp(&ac(b))).unwrap();
    let (l, m, h) = (ac(best - 1), ac(best), ac(best + 1));
    let period = best as f64 + 0.5 * (l - h) / (l - 2.0 * m + h);
    let heard = f64::from(RATE) / period;
    let wanted = hz * f64::from(ratio);
    println!(
        "output pitch {heard:.1} Hz, f x ratio {wanted:.1}, 1000 x ratio {:.1}",
        1000.0 * f64::from(ratio)
    );
    assert!((heard / wanted - 1.0).abs() < 0.01, "{heard} vs {wanted}");
}

#[test]
fn the_fast_latency_is_970_frames_at_48_khz_and_20_ms_at_any_rate() {
    let engine = Engine::new(RATE, Mode::Fast);
    assert_eq!(engine.latency_in(Mode::Fast), 970);
    for rate in [44_100, 48_000, 96_000] {
        let frames = Engine::new(rate, Mode::Fast).latency_in(Mode::Fast);
        assert!(frames as f64 * 1000.0 / f64::from(rate) < 24.0, "{rate} Hz");
    }
}

#[test]
fn the_readout_hides_the_output_pitch_in_the_zone_and_places_it_in_the_fade() {
    let x = vowel(2 * RATE as usize, |_| 1000.0);
    let heard = run(Mode::Fast, &x).heard;
    println!("1000 Hz: {heard:?}");
    assert!(heard.voiced && (heard.heard_hz - 1000.0).abs() < 5.0);
    assert_eq!(heard.output_hz, 0.0);

    let hz = flat_of_a_note(885.0, 30.0);
    let x = vowel(2 * RATE as usize, |_| hz);
    let heard = run(Mode::Fast, &x).heard;
    let note = f64::from(heard.heard_hz) * 2f64.powf(30.0 / 1200.0);
    println!("{hz:.1} Hz: {heard:?}, note {note:.1}");
    assert!(heard.output_hz > heard.heard_hz && f64::from(heard.output_hz) < note);
}
