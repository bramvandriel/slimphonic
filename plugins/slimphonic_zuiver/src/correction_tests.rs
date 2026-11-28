//! The correction's pure maths (plan 2.5, steps 3-7) driven by `Follow` and `Correction`
//! over synthetic pitch tracks, one estimate per 2.67 ms hop; no audio.

use crate::correction::{
    ratio_of, Correction, CorrectionParams, FAST_MAX_CENTS, PRECISE_MAX_CENTS,
    PRECISE_MAX_CENTS_PER_S,
};
use pitch_detect::{Estimate, Follow, Followed};
use std::f64::consts::TAU;

const A3: f64 = 57.0;
const B3: f64 = 59.0;
const A4: f64 = 69.0;
const ONLY_A: u16 = 1 << 9;
const A_AND_B: u16 = 1 << 9 | 1 << 11;

/// Glide, Amount, Humanize, Vibrato and Hold in the parameters' units.
#[derive(Clone, Copy)]
struct Knobs {
    speed: f32,
    amount: f32,
    humanize: f32,
    vibrato: f32,
    hold: f32,
}

/// The plugin's defaults.
const DEFAULTS: Knobs = Knobs {
    speed: 25.0,
    amount: 100.0,
    humanize: 0.0,
    vibrato: 0.0,
    hold: 30.0,
};

fn params(notes: u16, k: Knobs) -> CorrectionParams {
    CorrectionParams::new(
        u32::from(notes),
        k.speed,
        k.amount,
        k.humanize,
        k.vibrato,
        k.hold,
    )
}

/// One estimate of the run: the sung pitch and what the correction did to it.
#[derive(Clone, Copy, Debug)]
struct Hop {
    t: f64,
    /// Sung pitch in MIDI note units.
    pitch: f64,
    /// Applied correction in cents.
    applied: f32,
    note: Option<i32>,
}

impl Hop {
    /// The corrected pitch in MIDI note units.
    fn out(&self) -> f64 {
        self.pitch + f64::from(self.applied) / 100.0
    }
}

fn hop_frames(rate: u32) -> u64 {
    (f64::from(rate) * 0.002_667).round() as u64
}

/// Runs `pitch_at(t)` (MIDI note units) for `seconds` through the chain.
fn run_at(
    rate: u32,
    seconds: f64,
    notes: u16,
    k: Knobs,
    max_cents: f32,
    pitch_at: impl Fn(f64) -> f64,
) -> Vec<Hop> {
    run_gapped(rate, seconds, notes, k, max_cents, f32::INFINITY, |t| {
        Some(pitch_at(t))
    })
}

/// As [`run_at`], with `None` from `pitch_at` an unvoiced estimate (a gap in the voice).
fn run_gapped(
    rate: u32,
    seconds: f64,
    notes: u16,
    k: Knobs,
    max_cents: f32,
    max_cents_per_s: f32,
    pitch_at: impl Fn(f64) -> Option<f64>,
) -> Vec<Hop> {
    let p = params(notes, k);
    let (mut follow, mut correction) = (Follow::new(), Correction::default());
    let hop = hop_frames(rate);
    (1..)
        .map(|i| i * hop)
        .take_while(|&frame| (frame as f64) < seconds * f64::from(rate))
        .map(|frame| {
            let t = frame as f64 / f64::from(rate);
            let sung = pitch_at(t);
            let pitch = sung.unwrap_or(0.0);
            let e = Estimate {
                frame,
                f0_hz: if sung.is_some() {
                    (440.0 * 2f64.powf((pitch - 69.0) / 12.0)) as f32
                } else {
                    0.0
                },
                confidence: if sung.is_some() { 1.0 } else { 0.0 },
                voiced: sung.is_some(),
                rms: 0.1,
            };
            let followed = follow.step(&e, p.notes, p.notes, p.hold);
            let applied = correction.step(
                frame,
                rate as f32,
                &followed,
                &p,
                max_cents,
                max_cents_per_s,
            );
            Hop {
                t,
                pitch,
                applied,
                note: followed.current_note,
            }
        })
        .collect()
}

fn run(seconds: f64, notes: u16, k: Knobs, pitch_at: impl Fn(f64) -> f64) -> Vec<Hop> {
    run_at(48_000, seconds, notes, k, FAST_MAX_CENTS, pitch_at)
}

fn vibrato(t: f64, cents: f64) -> f64 {
    cents / 100.0 * (TAU * 6.0 * t).sin()
}

/// `from` to `to` over `over` seconds from `at`, smoothstep; a step when `over` is 0.
fn move_pitch(t: f64, from: f64, to: f64, at: f64, over: f64) -> f64 {
    if over <= 0.0 {
        return if t < at { from } else { to };
    }
    let x = ((t - at) / over).clamp(0.0, 1.0);
    from + (to - from) * x * x * (3.0 - 2.0 * x)
}

fn last_second(hops: &[Hop]) -> &[Hop] {
    let from = hops.last().map_or(0.0, |h| h.t) - 1.0;
    let start = hops.iter().position(|h| h.t >= from).unwrap();
    &hops[start..]
}

/// The seconds after `at` until `applied` is within `share` of its way from `from` to `to`.
fn settle_time(hops: &[Hop], at: f64, from: f32, to: f32, share: f32) -> f64 {
    let hop = hops
        .iter()
        .filter(|h| h.t > at)
        .find(|h| (h.applied - to).abs() <= (1.0 - share) * (to - from).abs())
        .expect("it settles");
    hop.t - at
}

#[test]
fn note_change_glides_over_speed() {
    // 30 cents flat on A3 (the correction settles at +30), then in tune on B3 at 3 s: the
    // correction glides from +30 to 0, 95 % of the way in Glide.
    for speed in [25.0, 100.0, 400.0] {
        let k = Knobs { speed, ..DEFAULTS };
        let hops = run(4.0, A_AND_B, k, |t| if t < 3.0 { A3 - 0.3 } else { B3 });
        let before = hops.iter().rev().find(|h| h.t < 3.0).unwrap().applied;
        assert!((before - 30.0).abs() < 0.5, "settled at {before}");
        let after: Vec<f32> = hops
            .iter()
            .filter(|h| h.t >= 3.0)
            .map(|h| h.applied)
            .collect();
        assert!(after.windows(2).all(|w| w[1] <= w[0] + 1e-4), "monotonic");
        let first_move = before - after[0];
        assert!(
            first_move < 0.4 * 30.0,
            "speed {speed}: the first hop moved {first_move} of 30"
        );
        let t95 = settle_time(&hops, 3.0, 30.0, 0.0, 0.95);
        let half = settle_time(&hops, 3.0, 30.0, 0.0, 0.5);
        println!(
            "speed {speed} ms: 95 % in {:.1} ms, 50 % in {:.1} ms",
            t95 * 1e3,
            half * 1e3
        );
        let (lo, hi) = (
            f64::from(speed) / 1000.0,
            f64::from(speed) / 1000.0 + 0.0045,
        );
        assert!(t95 >= lo * 0.9 && t95 <= hi, "speed {speed}: 95 % in {t95}");
    }
}

/// A `Followed` for a note and a deviation.
fn followed(note: i32, cents: f32, note_changed: bool) -> Followed {
    Followed {
        current_note: Some(note),
        cents_from_note: cents,
        note_changed,
        voicing_ended: false,
    }
}

#[test]
fn a_target_change_under_a_steady_voice_glides_over_speed() {
    // The voice stays 30 cents flat while its target moves a tone up (a MIDI note arriving):
    // the correction goes from +30 to +230 and is 95 % there in Glide.
    for speed in [25.0, 100.0, 400.0] {
        let p = params(A_AND_B, Knobs { speed, ..DEFAULTS });
        let (mut c, hop) = (Correction::default(), 128u64);
        let mut applied = Vec::new();
        for i in 1..(4.0 * 48_000.0 / 128.0) as u64 {
            let up = i * hop >= 3 * 48_000;
            let f = if up {
                followed(71, -230.0, i * hop < 3 * 48_000 + hop)
            } else {
                followed(69, -30.0, false)
            };
            applied.push((
                i * hop,
                c.step(i * hop, 48_000.0, &f, &p, 1000.0, f32::INFINITY),
            ));
        }
        let at = 3 * 48_000;
        let from = applied.iter().rev().find(|a| a.0 < at).unwrap().1;
        assert!((from - 30.0).abs() < 0.5);
        let reach = |share: f32| {
            let (_, _) = (0, 0);
            applied
                .iter()
                .find(|a| a.0 >= at && a.1 >= from + share * 200.0)
                .map(|a| (a.0 - at) as f64 / 48_000.0)
                .unwrap()
        };
        println!(
            "target change at {speed} ms: 95 % in {:.1} ms",
            reach(0.95) * 1e3
        );
        assert!(reach(0.95) <= f64::from(speed) / 1000.0 + 0.0045);
        assert!(
            reach(0.5) < f64::from(speed) / 1000.0 * 0.6,
            "not before its time"
        );
    }
}

#[test]
fn speed_zero_is_hard_tune() {
    // Vibrato, Hold and Amount at their defaults (Vibrato 0, Hold 30): the output sits on
    // the target within a cent at every hop, vibrato, flatness and note change included.
    let k = Knobs {
        speed: 0.0,
        ..DEFAULTS
    };
    let hops = run(3.0, A_AND_B, k, |t| {
        let centre = move_pitch(t, A3 - 0.3, B3 + 0.2, 1.5, 0.05);
        centre + vibrato(t, 25.0)
    });
    let worst = hops
        .iter()
        .map(|h| (h.out() - f64::from(h.note.unwrap())).abs() * 100.0)
        .fold(0.0, f64::max);
    println!("speed 0: worst distance from the target {worst:.4} cents");
    assert!(worst < 1.0, "{worst}");
}

#[test]
fn amount_zero_is_identity_at_any_vibrato() {
    for vibrato_pct in [0.0, 37.0, 100.0] {
        for speed in [0.0, 5.0, 25.0, 400.0] {
            let k = Knobs {
                amount: 0.0,
                vibrato: vibrato_pct,
                speed,
                hold: 0.0,
                humanize: 100.0,
            };
            let hops = run(3.0, A_AND_B, k, |t| {
                move_pitch(t, A3 - 0.3, B3 + 0.2, 1.5, 0.0) + vibrato(t, 30.0)
            });
            assert!(
                hops.iter().all(|h| h.applied == 0.0),
                "vibrato {vibrato_pct}"
            );
            assert!(hops.iter().all(|h| ratio_of(h.applied) == 1.0));
        }
    }
}

#[test]
fn amount_fifty_halves_the_correction() {
    for speed in [0.0, 25.0] {
        let steady = |amount| {
            let k = Knobs {
                amount,
                speed,
                hold: 0.0,
                ..DEFAULTS
            };
            run(3.0, ONLY_A, k, |_| A3 - 0.3).last().unwrap().applied
        };
        let (full, half) = (steady(100.0), steady(50.0));
        println!("speed {speed}: full {full:.3}, half {half:.3}");
        assert!((full - 30.0).abs() < 0.3);
        assert!((half - full / 2.0).abs() < 0.01);
    }
}

#[test]
fn note_step_has_no_overshoot() {
    // A3 to B3 with a 6 Hz +-30 cent vibrato, as a step and as a 10 ms move: the output never
    // leaves [A3 - 35 c, B3 + 35 c].
    for over in [0.0, 0.01] {
        for speed in [0.0, 25.0] {
            for vibrato_pct in [0.0, 100.0] {
                let k = Knobs {
                    speed,
                    vibrato: vibrato_pct,
                    ..DEFAULTS
                };
                let hops = run(3.0, A_AND_B, k, |t| {
                    move_pitch(t, A3, B3, 1.5, over) + vibrato(t, 30.0)
                });
                let (lowest, highest) = hops.iter().fold((f64::MAX, f64::MIN), |(lo, hi), h| {
                    (lo.min(h.out()), hi.max(h.out()))
                });
                println!(
                    "move {over} s, speed {speed}, vibrato {vibrato_pct}: {:.1} .. {:.1} cents of A3..B3",
                    (lowest - A3) * 100.0,
                    (highest - B3) * 100.0
                );
                assert!(
                    lowest >= A3 - 0.35 && highest <= B3 + 0.35,
                    "{lowest} {highest}"
                );
            }
        }
    }
}

#[test]
fn a_slide_over_a_tenth_of_a_second_overshoots_by_less_than_the_vibrato() {
    // The slower the singer's move, the more of it the 3 Hz centre lags behind: measured, and
    // held to a third of a semitone beyond the target at Vibrato 100.
    let k = Knobs {
        vibrato: 100.0,
        ..DEFAULTS
    };
    let hops = run(3.0, A_AND_B, k, |t| move_pitch(t, A3, B3, 1.5, 0.1));
    let over = hops
        .iter()
        .map(|h| (h.out() - B3) * 100.0)
        .fold(f64::MIN, f64::max);
    println!("100 ms slide, no vibrato: output peaks {over:.1} cents above B3");
    assert!(over < 35.0, "{over}");
}

#[test]
fn octave_leap_on_same_pitch_class_stays_in_tune() {
    let hops = run(4.0, ONLY_A, DEFAULTS, |t| {
        if t < 2.0 {
            A3 - 0.2
        } else {
            A4 - 0.2
        }
    });
    let after: Vec<&Hop> = hops.iter().filter(|h| h.t >= 2.0).collect();
    let worst = after
        .iter()
        .map(|h| ((h.out() - A4) * 100.0).abs())
        .fold(0.0, f64::max);
    assert!(after.iter().all(|h| h.note == Some(69)));
    println!(
        "after an octave leap: worst {worst:.1} cents off A4, last {:.2}",
        (after.last().unwrap().out() - A4) * 100.0
    );
    assert!(
        worst <= 20.5,
        "no flick past the singer's own error: {worst}"
    );
    assert!(((after.last().unwrap().out() - A4) * 100.0).abs() < 0.5);
}

/// Peak to peak of the corrected pitch over the last second, in cents.
fn output_swing(vibrato_pct: f32) -> f64 {
    let k = Knobs {
        vibrato: vibrato_pct,
        hold: 0.0,
        ..DEFAULTS
    };
    let hops = run(4.0, ONLY_A, k, |t| A3 - 0.1 + vibrato(t, 30.0));
    let tail = last_second(&hops);
    let hi = tail.iter().map(|h| h.out()).fold(f64::MIN, f64::max);
    let lo = tail.iter().map(|h| h.out()).fold(f64::MAX, f64::min);
    (hi - lo) * 100.0
}

#[test]
fn the_default_vibrato_is_0_and_a_sung_vibrato_is_mostly_pulled_to_the_note() {
    // A new instance has Vibrato 0; +-30 cents at 6 Hz (60 cents peak to peak) at Glide 25 and
    // the defaults comes out at a small share of that (measured 12.7 Fast, 22.9 Precise): Precise's
    // 700 cents/s limit follows a 6 Hz swing less closely than Fast, so its share is larger.
    assert_eq!(
        crate::PARAM_SPECS[crate::PARAM_VIBRATO as usize].default,
        0.0
    );
    assert_eq!(DEFAULTS.vibrato, 0.0);
    let swing = |max_cents, per_s, speed| {
        let k = Knobs { speed, ..DEFAULTS };
        let hops = run_gapped(48_000, 4.0, ONLY_A, k, max_cents, per_s, |t| {
            Some(A3 - 0.1 + vibrato(t, 30.0))
        });
        let tail = last_second(&hops);
        let hi = tail.iter().map(|h| h.out()).fold(f64::MIN, f64::max);
        let lo = tail.iter().map(|h| h.out()).fold(f64::MAX, f64::min);
        (hi - lo) * 100.0
    };
    let fast = swing(FAST_MAX_CENTS, f32::INFINITY, 25.0);
    let precise = swing(PRECISE_MAX_CENTS, PRECISE_MAX_CENTS_PER_S, 25.0);
    let hard = swing(PRECISE_MAX_CENTS, PRECISE_MAX_CENTS_PER_S, 0.0);
    println!("default Vibrato 0, Glide 25: output swing Fast {fast:.1}, Precise {precise:.1}, Precise at Glide 0 {hard:.1} cents of 60 sung");
    assert!(hard <= 0.1 * 60.0, "Precise at Glide 0 {hard}");
    assert!(fast <= 0.3 * 60.0, "Fast {fast}");
    assert!(precise <= 0.5 * 60.0, "Precise {precise}");
}

#[test]
fn vibrato_100_keeps_the_singers_vibrato_and_0_flattens_it() {
    let (kept, half, flat) = (output_swing(100.0), output_swing(50.0), output_swing(0.0));
    println!(
        "vibrato 100 / 50 / 0: output swing {kept:.1} / {half:.1} / {flat:.1} cents of 60 sung"
    );
    assert!(kept >= 0.8 * 60.0, "kept {kept}");
    assert!(half < kept && half > flat);
    assert!(flat <= 0.2 * 60.0, "flattened to {flat}");
}

#[test]
fn hold_dead_zone_leaves_small_errors_alone() {
    let settled = |hold: f32, sharp: f64| {
        let k = Knobs { hold, ..DEFAULTS };
        run(3.0, ONLY_A, k, |_| A3 + sharp / 100.0)
            .last()
            .unwrap()
            .applied
    };
    // Hold 100 % is a dead zone of 25 cents.
    assert_eq!(settled(100.0, 15.0), 0.0);
    assert_eq!(ratio_of(settled(100.0, -24.0)), 1.0);
    assert!(
        (settled(100.0, 51.0) + 51.0).abs() < 0.5,
        "from twice the zone it is whole"
    );
    let knee = settled(100.0, 37.5);
    assert!(
        knee < -37.5 * 0.4 && knee > -37.5 * 0.6,
        "half way up the knee: {knee}"
    );
    // Hold 0 has none, and the default 30 % is 7.5 cents (whole from 15).
    assert!((settled(0.0, 15.0) + 15.0).abs() < 0.3);
    assert_eq!(settled(30.0, 5.0), 0.0);
    assert!((settled(30.0, 16.0) + 16.0).abs() < 0.3);
}

#[test]
fn humanize_slows_long_notes_only() {
    // The voice drifts 30 cents flat after `held` seconds on a note: how long until the
    // correction has covered half of it, Glide 100. (Half, so a short note's answer is over
    // before the note is 150 ms old.)
    let reaction = |humanize: f32, held: f64| {
        let k = Knobs {
            speed: 100.0,
            humanize,
            vibrato: 100.0,
            hold: 0.0,
            ..DEFAULTS
        };
        let hops = run(
            held + 2.0,
            ONLY_A,
            k,
            |t| if t < held { A3 } else { A3 - 0.3 },
        );
        settle_time(&hops, held, 0.0, 30.0, 0.5)
    };
    let (plain, short, long, half) = (
        reaction(0.0, 2.0),
        reaction(100.0, 0.02),
        reaction(100.0, 2.0),
        reaction(50.0, 2.0),
    );
    println!(
        "50 % in: Humanize 0 {:.0} ms, 100 on a short note {:.0}, 100 on a long note {:.0}, 50 {:.0}",
        plain * 1e3, short * 1e3, long * 1e3, half * 1e3
    );
    assert!((short - plain).abs() < 0.003, "a short note is untouched");
    assert!(long > 1.5 * plain, "a long note is slower");
    assert!(half > plain && half < long, "monotonic in Humanize");
}

#[test]
fn the_fast_clamp_holds_at_400_cents_and_precise_has_none() {
    // The voice is 550 cents above A (nearest in the set); Glide 0 asks for -550.
    let sharp = |max| {
        run_at(
            48_000,
            1.0,
            ONLY_A,
            Knobs {
                speed: 0.0,
                ..DEFAULTS
            },
            max,
            |_| A3 + 5.5,
        )
    };
    let fast = sharp(FAST_MAX_CENTS);
    assert!(fast.iter().all(|h| h.applied == -400.0));
    assert!((ratio_of(fast[0].applied) - 2f32.powf(-400.0 / 1200.0)).abs() < 1e-6);
    let precise = sharp(PRECISE_MAX_CENTS);
    assert!(
        precise.iter().all(|h| (h.applied + 550.0).abs() < 0.01),
        "{:?}",
        precise[0]
    );
    // And the clamp is symmetric.
    let flat = run_at(
        48_000,
        1.0,
        ONLY_A,
        Knobs {
            speed: 0.0,
            ..DEFAULTS
        },
        FAST_MAX_CENTS,
        |_| A3 - 5.5,
    );
    assert!(flat.iter().all(|h| h.applied == 400.0));
}

#[test]
fn the_correction_is_the_same_at_44100_48000_and_96000() {
    let sung = |t: f64| move_pitch(t, A3 - 0.25, B3 + 0.15, 1.0, 0.04) + vibrato(t, 25.0);
    let k = Knobs {
        vibrato: 100.0,
        ..DEFAULTS
    };
    let by_rate: Vec<Vec<Hop>> = [44_100, 48_000, 96_000]
        .iter()
        .map(|&rate| run_at(rate, 2.0, A_AND_B, k, FAST_MAX_CENTS, sung))
        .collect();
    // Compare each rate's applied correction with the 48 kHz one at the same instants.
    let at = |hops: &[Hop], t: f64| {
        let i = hops.iter().rposition(|h| h.t <= t).unwrap();
        let (a, b) = (&hops[i], &hops[i + 1]);
        let x = ((t - a.t) / (b.t - a.t)) as f32;
        a.applied + (b.applied - a.applied) * x
    };
    let mut worst = 0.0f32;
    for t in (1..199).map(|i| f64::from(i) * 0.01) {
        for other in [&by_rate[0], &by_rate[2]] {
            worst = worst.max((at(other, t) - at(&by_rate[1], t)).abs());
        }
    }
    println!("44.1 / 96 kHz against 48 kHz: worst difference {worst:.3} cents");
    // While the 40 ms move is sampled (5 cents per ms, estimates 2.7 ms apart at three
    // different instants) the arrival's first estimate differs by what the voice did between.
    assert!(worst < 8.0, "{worst}");
    let mut settled = 0.0f32;
    for t in (150..199).map(|i| f64::from(i) * 0.01) {
        for other in [&by_rate[0], &by_rate[2]] {
            settled = settled.max((at(other, t) - at(&by_rate[1], t)).abs());
        }
    }
    println!("44.1 / 96 kHz against 48 kHz, 0.5 s after the move: worst {settled:.3} cents");
    assert!(settled < 1.5, "{settled}");
}

/// Steps one note with the voice `cents` off it from the first estimate, one per 128 frames,
/// at Glide 0 and Precise's limit; the applied correction after each.
fn onset_run(cents: f32, estimates: u64) -> Vec<f32> {
    onset_run_at(cents, estimates, 10.0)
}

/// A note first heard `cents` off, Precise's limits, at `glide_ms`.
fn onset_run_at(cents: f32, estimates: u64, glide_ms: f32) -> Vec<f32> {
    let p = params(
        ONLY_A,
        Knobs {
            speed: glide_ms,
            ..DEFAULTS
        },
    );
    let mut c = Correction::default();
    (0..estimates)
        .map(|i| {
            c.step(
                i * 128,
                48_000.0,
                &followed(57, cents, i == 0),
                &p,
                PRECISE_MAX_CENTS,
                PRECISE_MAX_CENTS_PER_S,
            )
        })
        .collect()
}

#[test]
fn a_note_onset_in_precise_ramps_from_zero() {
    let applied = onset_run(100.0, 100);
    assert_eq!(applied[0], 0.0);
    // 128 frames at 48 kHz is 2.667 ms: 3.2 cents per estimate at 1200 cents/s.
    let per_estimate = PRECISE_MAX_CENTS_PER_S * 128.0 / 48_000.0;
    assert!((applied[1] + per_estimate).abs() < 1e-3, "{}", applied[1]);
    assert!(applied[99] < -100.0 + 1e-3 && applied[99] > -100.0 - 1e-3);
    let arrived = applied.iter().position(|a| *a <= -99.99).unwrap();
    println!(
        "100 cents reached at estimate {arrived} ({:.0} ms)",
        arrived as f32 * 2.667
    );
    assert!((31..=36).contains(&arrived), "{arrived}");
}

#[test]
fn precise_moves_its_applied_correction_at_most_its_limit_per_estimate() {
    let applied = onset_run(-100.0, 100);
    let per_estimate = PRECISE_MAX_CENTS_PER_S * 128.0 / 48_000.0;
    for pair in applied.windows(2) {
        assert!((pair[1] - pair[0]).abs() <= per_estimate + 1e-3);
    }
}

#[test]
fn hostile_deviations_and_parameters_give_no_correction() {
    let p = params(ONLY_A, DEFAULTS);
    let mut c = Correction::default();
    for (i, cents) in [f32::NAN, f32::INFINITY, -f32::INFINITY, 1e30]
        .into_iter()
        .enumerate()
    {
        let applied = c.step(
            i as u64 * 128 + 128,
            48_000.0,
            &followed(57, cents, false),
            &p,
            400.0,
            f32::INFINITY,
        );
        assert!(
            applied.is_finite() && applied.abs() <= 400.0,
            "{cents}: {applied}"
        );
    }
    let none = Followed {
        current_note: None,
        cents_from_note: 0.0,
        note_changed: true,
        voicing_ended: true,
    };
    assert_eq!(
        c.step(10_000, 48_000.0, &none, &p, 400.0, f32::INFINITY),
        0.0
    );
    // A non-finite knob is its safe value: Vibrato 100, the rest 0.
    let bad = CorrectionParams::new(u32::MAX, f32::NAN, f32::NAN, f32::NAN, f32::NAN, f32::NAN);
    assert_eq!(
        (
            bad.notes,
            bad.glide_ms,
            bad.amount,
            bad.humanize,
            bad.vibrato,
            bad.hold
        ),
        (0xFFF, 0.0, 0.0, 0.0, 1.0, 0.0)
    );
}

#[test]
fn a_note_starting_after_silence_glides_over_speed() {
    // A voice enters 40 cents flat on A3 after a second of silence (and again after a gap):
    // the correction climbs to +40, 95 % of the way in Glide, and the first estimate of the
    // note moves it by less than a tenth of a Glide's worth of the glide.
    for speed in [25.0, 100.0, 400.0] {
        let k = Knobs {
            speed,
            hold: 0.0,
            ..DEFAULTS
        };
        let hops = run_gapped(48_000, 4.0, ONLY_A, k, FAST_MAX_CENTS, f32::INFINITY, |t| {
            ((1.0..2.5).contains(&t) || t >= 3.0).then_some(A3 - 0.4)
        });
        for onset in [1.0, 3.0] {
            let first = hops.iter().find(|h| h.t >= onset).unwrap();
            let share = first.applied / 40.0;
            println!(
                "speed {speed}: the first estimate of the note at {onset} s applies {:.1} % of 40",
                share * 100.0
            );
            assert!(share < 0.2, "speed {speed}: {share} of the way at once");
            let voiced: Vec<Hop> = hops
                .iter()
                .filter(|h| h.t > onset - 0.001)
                .copied()
                .collect();
            let t95 = settle_time(&voiced, onset, 0.0, 40.0, 0.95);
            let want = f64::from(speed) / 1000.0;
            assert!(
                t95 >= want * 0.9 && t95 <= want + 0.0045,
                "speed {speed}: 95 % in {t95}"
            );
        }
    }
}

/// The corrected pitch's distance from B3 in cents, after a slide A3 -> B3 + `off` cents of
/// `over` seconds from 1.5 s: (the worst in the 300 ms after the slide ends, the largest
/// excursion past B3 away from A3, seconds after the slide until within 2 cents and staying).
fn arrival(off: f64, over: f64, speed: f32) -> (f64, f64, f64) {
    let k = Knobs {
        speed,
        hold: 0.0,
        ..DEFAULTS
    };
    let hops = run(3.0, A_AND_B, k, |t| {
        move_pitch(t, A3, B3 + off / 100.0, 1.5, over)
    });
    let end = 1.5 + over;
    let after: Vec<&Hop> = hops.iter().filter(|h| h.t >= end).collect();
    let worst = after
        .iter()
        .filter(|h| h.t < end + 0.3)
        .map(|h| ((h.out() - B3) * 100.0).abs())
        .fold(0.0, f64::max);
    let past = after
        .iter()
        .map(|h| (h.out() - B3) * 100.0)
        .fold(f64::MIN, f64::max);
    let settled = after
        .iter()
        .rposition(|h| ((h.out() - B3) * 100.0).abs() > 2.0)
        .map_or(0.0, |i| after[i + 1].t - end);
    (worst, past, settled)
}

#[test]
fn a_singer_arriving_off_centre_is_corrected_over_speed_from_the_start() {
    let mut bad = false;
    for over in [0.0, 0.1, 0.4] {
        for off in [0.0, -40.0, 40.0] {
            let (worst, past, settled) = arrival(off, over, 25.0);
            println!(
                "{over} s slide, arriving {off:+} cents: worst {worst:.1} c in 300 ms, past B3 {past:.1} c, within 2 c after {:.0} ms",
                settled * 1e3
            );
            bad |= past >= 30.0 || settled >= 0.15;
        }
    }
    assert!(!bad, "overshoot or settling out of bounds");
}

#[test]
fn hold_edge_hovering_does_not_step_the_correction() {
    // The centre hovers +-3 cents around the 25-cent edge of Hold 100's zone, once a second.
    let k = Knobs {
        hold: 100.0,
        speed: 25.0,
        vibrato: 100.0,
        ..DEFAULTS
    };
    let hops = run(3.0, ONLY_A, k, |t| {
        A3 + (25.0 + 3.0 * (TAU * t).sin()) / 100.0
    });
    let step = hops
        .windows(2)
        .skip(100)
        .map(|w| (w[1].applied - w[0].applied).abs())
        .fold(0.0, f32::max);
    println!("hovering at the zone's edge: largest hop-to-hop step {step:.2} cents");
    assert!(step < 3.0, "{step}");
}

#[test]
fn a_glide_does_not_wind_up_past_the_fast_clamp() {
    // 550 cents sharp for a second at Glide 400 (the clamp is 400), then on pitch: how long
    // until the applied correction has dropped below 399 and below 200 cents.
    let k = Knobs {
        speed: 400.0,
        hold: 0.0,
        ..DEFAULTS
    };
    let hops = run(2.0, ONLY_A, k, |t| if t < 1.0 { A3 + 5.5 } else { A3 });
    let leave = |below: f32| {
        hops.iter()
            .filter(|h| h.t >= 1.0)
            .find(|h| h.applied.abs() < below)
            .map(|h| h.t - 1.0)
            .unwrap()
    };
    println!(
        "release: below 399 after {:.0} ms, below 200 after {:.0} ms",
        leave(399.0) * 1e3,
        leave(200.0) * 1e3
    );
    // The 3 Hz centre alone takes 17 ms to fall from 550 to 400; wound up, the glide took 88.
    assert!(leave(399.0) < 0.03, "{}", leave(399.0));
    assert!(leave(200.0) < 0.18, "{}", leave(200.0));
}

/// The estimate at which a 100 cent onset has been reached, at `glide_ms`.
fn estimates_to_reach(glide_ms: f32) -> usize {
    onset_run_at(100.0, 200, glide_ms)
        .iter()
        .position(|a| *a <= -99.99)
        .expect("reached")
}

#[test]
fn precise_has_no_rate_limit_at_glide_zero() {
    let applied = onset_run_at(100.0, 3, 0.0);
    // The note's first estimate is already all of it: nothing to ramp.
    assert!((applied[0] + 100.0).abs() < 1e-3, "{}", applied[0]);
    assert!((applied[1] + 100.0).abs() < 1e-3, "{}", applied[1]);
}

#[test]
fn precise_limits_to_1200_cents_per_second_from_glide_10_ms() {
    for glide in [10.0, 25.0, 100.0] {
        let applied = onset_run_at(100.0, 100, glide);
        let per_estimate = 1200.0 * 128.0 / 48_000.0;
        let steps: Vec<f32> = applied.windows(2).map(|p| (p[1] - p[0]).abs()).collect();
        let fastest = steps.iter().cloned().fold(0.0, f32::max);
        assert!(fastest <= per_estimate + 1e-3, "glide {glide}: {fastest}");
        if glide == 10.0 {
            assert!(fastest > per_estimate - 1e-3, "never ramped: {fastest}");
        }
    }
}

#[test]
fn the_limit_fades_between_glide_0_and_10_ms() {
    let times: Vec<usize> = (0..=20)
        .map(|i| estimates_to_reach(i as f32 * 0.5))
        .collect();
    println!("estimates to reach 100 cents, Glide 0..10 ms in 0.5 steps: {times:?}");
    println!(
        "a semitone takes {} estimates at Glide 25 ms ({:.0} ms)",
        estimates_to_reach(25.0),
        estimates_to_reach(25.0) as f32 * 2.667
    );
    assert_eq!(times[0], 0);
    assert!(times.windows(2).all(|w| w[1] >= w[0]), "{times:?}");
    assert!(times[20] >= 31, "{times:?}");
    // No step of more than a few estimates between neighbouring knob positions.
    assert!(times.windows(2).all(|w| w[1] - w[0] <= 6), "{times:?}");
}
