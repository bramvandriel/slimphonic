//! Drive: a per-voice soft clip between the oscillators and the filter, bit for bit absent at 0.

use super::loudness_diag::{hold, peak_dbfs, render, C3, SR};
use super::plugin_tests::{env_all, new_synth, param};
use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// B5, about 1 kHz.
const B5: i16 = 83;
const SKIP: usize = 9_600;

/// Three centred saws at full Level and no output trim, so a sample is what Drive sees.
fn three_saws(drive: f64) -> Vec<TimedEvent> {
    let mut patch = vec![param(PARAM_OUTPUT_GAIN, 0.0), param(PARAM_DRIVE, drive)];
    patch.extend((0..NUM_OSC).map(|o| param(osc_level(o), 1.0)));
    patch.extend(env_all(ENV_SUSTAIN, 1.0));
    patch
}

/// The amplitude of `x` at `hz` over its whole length (a single-bin DFT).
fn level_at(x: &[f32], hz: f64) -> f64 {
    let w = std::f64::consts::TAU * hz / SR;
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, &s)| {
        let (sin, cos) = (w * i as f64).sin_cos();
        (re + f64::from(s) * cos, im + f64::from(s) * sin)
    });
    2.0 * re.hypot(im) / x.len() as f64
}

fn hz_of(note: i16) -> f64 {
    440.0 * 2f64.powf((f64::from(note) - 69.0) / 12.0)
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// After Drive has been up and is back at 0 and has arrived, every voice's ADAA is unprimed (the
/// stage runs no code and the histories do not span the gap), and the output is the never-driven
/// render's, bit for bit.
#[test]
fn drive_at_0_runs_no_stage() {
    let primed = |synth: &TestPlugin| {
        // SAFETY: nothing else processes this instance while it is read here.
        let audio = unsafe { Plugin::audio_of(synth.ptr()) };
        audio
            .voices
            .iter()
            .any(|v| format!("{:?}", v.drive_adaa).contains("primed: true"))
    };
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
    let mut block = |events: &[TimedEvent]| {
        synth.process_events(None, &mut l, &mut r, &EventList::new(events));
        l.clone()
    };
    let mut patch = three_saws(60.0);
    patch.push(TimedEvent::On(0, C3, 1.0));
    block(&patch);
    assert!(primed(&synth), "the stage runs at Drive 60");
    block(&[param(PARAM_DRIVE, 0.0)]);
    block(&[]);
    let back = block(&[]);
    assert!(!primed(&synth), "no history survives at rest");

    let notes = [(0, TimedEvent::On(0, C3, 1.0))];
    let (never, _) = render(&three_saws(0.0), &notes, 0.4);
    assert_eq!(
        back,
        never[3 * 4800..],
        "Drive back at 0 renders as if it never moved"
    );
}

/// A sine at Level 0.03 stays far under the clip's knee: Drive 100 % only costs the ADAA's
/// two-tap dulling and the cubic's last hundredth.
#[test]
fn a_quiet_sine_passes_full_drive_at_unity() {
    let level_with = |drive: f64| {
        let patch = [
            param(osc_wave(0), SINE_WAVE),
            param(osc_level(0), 0.03),
            param(PARAM_DRIVE, drive),
            param(PARAM_OUTPUT_GAIN, 0.0),
        ];
        let (l, _) = hold(&patch, B5, 1.0);
        level_at(&l[SKIP..], hz_of(B5))
    };
    let change = db(level_with(100.0) / level_with(0.0));
    assert!(change.abs() < 0.1, "{change:.3} dB");
}

/// One full-Level saw at Drive 100 % is squashed (its peak down by 6 dB at least) and its
/// third harmonic rises against its second (the odd curve makes odd harmonics, not even ones).
#[test]
fn a_full_level_saw_is_squashed_at_full_drive() {
    let play = |drive: f64| {
        let patch = [param(PARAM_DRIVE, drive), param(PARAM_OUTPUT_GAIN, 0.0)];
        let (l, r) = hold(&patch, C3, 1.0);
        let steady = &l[SKIP..];
        let (h2, h3) = (
            level_at(steady, 2.0 * hz_of(C3)),
            level_at(steady, 3.0 * hz_of(C3)),
        );
        (peak_dbfs(&l, &r), db(h3 / h2))
    };
    let ((plain_peak, plain_h3), (hot_peak, hot_h3)) = (play(0.0), play(100.0));
    assert!(
        hot_peak < plain_peak - 6.0,
        "{plain_peak:.2} -> {hot_peak:.2} dBFS"
    );
    assert!(
        hot_h3 > plain_h3,
        "third over second harmonic {plain_h3:.2} -> {hot_h3:.2} dB"
    );
}

/// Drive leaving 0 under a held chord of hot saws blends in: what the move adds to the chord
/// (the difference of the two renders, the first 16 frames after it) never steps by more than
/// 5 % of the chord's own largest step. Without the blend the first frame adds the clip's whole
/// bend at once; the move is placed just before a peak of the chord.
#[test]
fn drive_leaving_0_under_a_held_chord_does_not_click() {
    let chord = |at: Option<usize>| {
        let mut notes: Vec<_> = [C3, C3 + 4, C3 + 7]
            .map(|k| (0, TimedEvent::On(0, k, 1.0)))
            .to_vec();
        notes.extend(at.map(|at| (at, param(PARAM_DRIVE, 30.0))));
        render(&three_saws(0.0), &notes, 0.4).0
    };
    let plain = chord(None);
    let (peak_at, _) = (14_000..14_800)
        .map(|i| (i, plain[i].abs()))
        .fold((0, 0.0), |m, c| if c.1 > m.1 { c } else { m });
    let at = peak_at - 4;
    let moved = chord(Some(at));
    let added: Vec<f32> = moved.iter().zip(&plain).map(|(m, p)| m - p).collect();
    let (step, own) = (largest_step(&added[at..at + 16]), largest_step(&plain));
    assert!(step <= 0.05 * own, "added step {step:.3} against {own:.3}");
}
