use crate::manifest::Decay;
use crate::test_support::{centroid, decay_level, flattened_tone, load_looped, partials, render};
use crate::{Caps, Engine};

const RATE: u32 = 48_000;
/// 100 Hz: a whole number of cycles in 50 ms, and above the key's own 82 Hz (MIDI 40).
const HZ: f64 = 100.0;
const TWO_STAGE: Decay = Decay {
    a: 0.7,
    tau1_secs: 0.3,
    tau2_secs: 3.0,
    from_strike: false,
};

fn engine(set: std::sync::Arc<crate::SoundSet>, rate: u32) -> Engine {
    Engine::new(
        set,
        Caps {
            polyphony: 8,
            ..Caps::default()
        },
        f64::from(rate),
    )
}

fn db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64).log10()
}

/// Level in 50 ms windows from `from` seconds, one per window.
fn windows(x: &[f32], from: f64, to: f64) -> Vec<(f64, f64)> {
    let w = RATE as usize / 20;
    let mut out = Vec::new();
    let mut t = from;
    while t + 0.05 <= to {
        let i = (t * f64::from(RATE)) as usize;
        out.push((t + 0.025, db(&x[i..i + w])));
        t += 0.05;
    }
    out
}

/// The largest deviation in dB of the windows from the curve, after aligning the first.
fn worst_against(win: &[(f64, f64)], curve: impl Fn(f64) -> f64) -> f64 {
    let offset = win[0].1 - 20.0 * curve(win[0].0).log10();
    win.iter()
        .map(|&(t, level)| (level - 20.0 * curve(t).log10() - offset).abs())
        .fold(0.0, f64::max)
}

#[test]
fn a_looped_notes_level_follows_the_manifests_two_stage_curve_within_1_db_over_10_s() {
    let loop_start = u64::from(RATE) / 2;
    let audio = flattened_tone(RATE, 1.0, HZ, loop_start, &TWO_STAGE);
    let mut e = engine(load_looped(RATE, audio, loop_start, Some(TWO_STAGE)), RATE);
    e.note_on(40, 127.0, 0);
    let (x, _) = render(&mut e, 10 * RATE as usize);
    // From the loop start (0.5 s) on: before it the file carries its own decay.
    let win = windows(&x, 0.6, 10.0);
    let worst = worst_against(&win, |t| decay_level(&TWO_STAGE, t));
    assert!(worst < 1.0, "{worst} dB off the curve");
}

#[test]
fn the_level_is_continuous_at_the_loop_start() {
    // A slow decay, so the curve itself moves 0.15 dB over 100 ms: the step must match it.
    let slow = Decay {
        a: 1.0,
        tau1_secs: 3.0,
        tau2_secs: 3.0,
        from_strike: false,
    };
    let loop_start = u64::from(RATE) / 2;
    let audio = flattened_tone(RATE, 1.0, HZ, loop_start, &slow);
    let mut e = engine(load_looped(RATE, audio, loop_start, Some(slow)), RATE);
    e.note_on(40, 127.0, 0);
    let (x, _) = render(&mut e, RATE as usize);
    let at = loop_start as usize;
    let step = db(&x[at..at + 2400]) - db(&x[at - 2400..at]);
    let expected = 20.0 * (decay_level(&slow, 0.525) / decay_level(&slow, 0.475)).log10();
    assert!(
        (step - expected).abs() < 0.2,
        "step {step} dB, curve {expected}"
    );
}

#[test]
fn a_voice_ends_at_minus_90_db() {
    // From the strike, 0.5 s per neper: -90 dB at 0.5 * ln(10^4.5) = 5.18 s.
    let d = Decay {
        a: 1.0,
        tau1_secs: 0.5,
        tau2_secs: 0.5,
        from_strike: true,
    };
    let rate = 8_000;
    let tone: Vec<f32> = (0..rate as usize)
        .map(|i| (0.5 * (std::f64::consts::TAU * HZ * i as f64 / f64::from(rate)).sin()) as f32)
        .collect();
    let mut e = engine(load_looped(rate, tone, 800, Some(d)), rate);
    e.note_on(40, 127.0, 0);
    render(&mut e, 5 * rate as usize + rate as usize / 10);
    assert_eq!(e.active_voices(), 1, "still sounding at 5.1 s");
    render(&mut e, rate as usize / 2);
    assert_eq!(e.active_voices(), 0, "over by 5.6 s");
}

#[test]
fn a_note_with_a_loop_and_no_fitted_decay_holds_a_default_decay_and_ends() {
    let rate = 8_000;
    let tone: Vec<f32> = (0..rate as usize)
        .map(|i| (0.5 * (std::f64::consts::TAU * HZ * i as f64 / f64::from(rate)).sin()) as f32)
        .collect();
    let mut e = engine(load_looped(rate, tone, 800, None), rate);
    e.note_on(40, 127.0, 0);
    let (x, _) = render(&mut e, 10 * rate as usize);
    let w = rate as usize / 20;
    let early = db(&x[8_000..8_000 + w]);
    let late = db(&x[9 * 8_000..9 * 8_000 + w]);
    // Four seconds per neper from the loop: about -8.7 dB per 4 s, -17 dB over the 8 s.
    assert!(
        (early - late - 17.4).abs() < 2.0,
        "{} dB fell",
        early - late
    );
    render(&mut e, 40 * rate as usize);
    assert_eq!(e.active_voices(), 0, "the default decay ends the note");
}

#[test]
fn an_unflattened_loop_decays_by_its_envelope_from_the_strike_with_no_double_decay() {
    let d = Decay {
        a: 1.0,
        tau1_secs: 0.5,
        tau2_secs: 0.5,
        from_strike: true,
    };
    // A steady tone (the electric's kind of loop): the file itself holds no decay.
    let tone: Vec<f32> = (0..RATE as usize)
        .map(|i| (0.5 * (std::f64::consts::TAU * HZ * i as f64 / f64::from(RATE)).sin()) as f32)
        .collect();
    let mut e = engine(load_looped(RATE, tone, 24_000, Some(d)), RATE);
    e.note_on(40, 127.0, 0);
    let (x, _) = render(&mut e, 3 * RATE as usize);
    // Windows before and after the loop starts (0.5 s) follow one curve.
    let win = windows(&x, 0.0, 3.0);
    let worst = worst_against(&win, |t| decay_level(&d, t));
    assert!(worst < 1.0, "{worst} dB off the envelope");
}

#[test]
fn the_spectral_centroid_falls_monotonically_after_the_loop_starts() {
    let parts: Vec<(f64, f64, f64)> = (1..=16).map(|k| (HZ * f64::from(k), 0.03, 0.0)).collect();
    let tone = partials(RATE as usize, RATE, &parts);
    let slow = Decay {
        a: 1.0,
        tau1_secs: 1e5,
        tau2_secs: 1e5,
        from_strike: false,
    };
    let mut e = engine(load_looped(RATE, tone, 4_800, Some(slow)), RATE);
    e.note_on(40, 127.0, 0);
    let (x, _) = render(&mut e, 10 * RATE as usize);
    let centroids: Vec<f64> = (1..=5)
        .map(|s| centroid(&x[s * RATE as usize..], RATE))
        .collect();
    assert!(
        centroids.windows(2).all(|w| w[1] < w[0]),
        "centroids {centroids:?}"
    );
}

#[test]
fn the_ageing_half_life_follows_the_register_and_never_cuts_the_fundamental() {
    use crate::ageing::rate;
    assert!(rate(60).half_life_secs < rate(36).half_life_secs);
    assert!(rate(36).half_life_secs < rate(21).half_life_secs);
    for key in [21u8, 36, 60, 84, 108] {
        let f0 = 440.0 * 2f32.powf((f32::from(key) - 69.0) / 12.0);
        assert!(rate(key).floor_hz >= 2.9 * f0, "key {key}");
    }
}

/// A unison voice's ageing against a note of `main` whose own file decays as `own`, both at the
/// file's pace, with no loop: the gain is the cap alone.
fn capped(main: Decay, own: Decay, step: f64) -> crate::ageing::Ageing {
    crate::ageing::Ageing::new(crate::ageing::Plan {
        step,
        cap: Some(crate::ageing::Cap {
            main,
            main_step: step,
            own,
        }),
        ..capped_plan(main, own)
    })
}

fn capped_plan(main: Decay, own: Decay) -> crate::ageing::Plan {
    crate::ageing::Plan {
        decay: Some(main),
        loop_start: None,
        rate: crate::ageing::rate(60),
        step: 1.0,
        file_rate: f64::from(RATE),
        host_rate: f64::from(RATE),
        cap: Some(crate::ageing::Cap {
            main,
            main_step: 1.0,
            own,
        }),
    }
}

const FAST: Decay = Decay {
    a: 0.97,
    tau1_secs: 0.25,
    tau2_secs: 4.0,
    from_strike: false,
};
const SLOW: Decay = Decay {
    a: 0.6,
    tau1_secs: 0.4,
    tau2_secs: 12.0,
    from_strike: false,
};

#[test]
fn a_unison_whose_file_holds_more_of_its_strike_is_turned_down_by_the_difference_from_its_first_frame_on(
) {
    let mut a = capped(FAST, SLOW, 1.0);
    let (first, _) = a.next(0.0);
    // At the strike both decays are 1, so the cap is exactly 1 and the attack is the old one.
    assert_eq!(first, 1.0);
    let mut a = capped(FAST, SLOW, 1.0);
    for frame in 0..20 * RATE as usize {
        let (gain, _) = a.next(frame as f64);
        let t = frame as f64 / f64::from(RATE);
        let expected = (decay_level(&FAST, t) / decay_level(&SLOW, t)).min(1.0);
        assert!(
            gain <= 1.0 && (gain - expected).abs() < 1e-9,
            "frame {frame}: {gain} vs {expected}"
        );
    }
}

#[test]
fn a_unison_whose_file_decays_faster_than_its_note_is_never_turned_up() {
    let mut a = capped(SLOW, FAST, 1.0);
    for frame in 0..10 * RATE as usize {
        let (gain, _) = a.next(frame as f64);
        assert_eq!(gain, 1.0, "frame {frame}");
    }
}

#[test]
fn the_cap_follows_each_voices_own_pace_through_its_file() {
    // A note re-pitched up three semitones reads its file 1.19 times as fast as its unison.
    let step = 2f64.powf(3.0 / 12.0);
    let mut a = crate::ageing::Ageing::new(crate::ageing::Plan {
        decay: Some(FAST),
        loop_start: None,
        rate: crate::ageing::rate(60),
        step: 1.0,
        file_rate: f64::from(RATE),
        host_rate: f64::from(RATE),
        cap: Some(crate::ageing::Cap {
            main: FAST,
            main_step: step,
            own: FAST,
        }),
    });
    let frames = 5 * RATE as usize;
    let mut last = 1.0;
    for frame in 0..frames {
        last = a.next(frame as f64).0;
    }
    let t = (frames - 1) as f64 / f64::from(RATE);
    let expected = decay_level(&FAST, t * step) / decay_level(&FAST, t);
    assert!(
        (last - expected.min(1.0)).abs() < 1e-9,
        "{last} vs {expected}"
    );
}

#[test]
fn the_cap_keeps_its_value_from_the_voices_loop_start_on() {
    let loop_at = 3.0 * f64::from(RATE);
    let mut a = crate::ageing::Ageing::new(crate::ageing::Plan {
        loop_start: Some(loop_at),
        ..capped_plan(FAST, SLOW)
    });
    let at = |frame: usize| {
        (decay_level(&FAST, frame as f64 / f64::from(RATE))
            / decay_level(&SLOW, frame as f64 / f64::from(RATE)))
        .min(1.0)
    };
    let mut held = 0.0;
    for frame in 0..10 * RATE as usize {
        let (gain, level) = a.next(frame as f64);
        if frame as f64 == loop_at {
            held = at(frame);
        }
        // Past the loop start the gain is the note's decay (from the loop start) times the cap.
        if frame as f64 >= loop_at {
            let decay_part = level / decay_level(&FAST, loop_at / f64::from(RATE));
            assert!((gain / decay_part - held).abs() < 1e-9, "frame {frame}");
        }
    }
    assert!(held < 0.9);
}
