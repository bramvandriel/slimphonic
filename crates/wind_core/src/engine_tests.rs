//! The wind engine on a synthetic set: two roots, two takes of one 2 kHz tone (whole periods in
//! the loop; the loud take with an overtone in phase when asked), centred on velocities 40 and
//! 127. The roots have different levels (soft, loud) so a law shared by all roots shows. 2 kHz
//! is the tilt's corner, where its shelf power terms are exactly 0.5.

use crate::life::Drift;
use crate::{Engine, DRIFT_CENTS, DRIFT_DB};
use alloc_counter::{thread_alloc_count, thread_free_count};
use note_expression::Kind;
use piano_core::manifest::{Layer, LoopPoints};
use piano_core::{Audio, SetKind, SetRoot, SetSample, SoundSet};
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const RATE: u32 = 48_000;
/// Frames of one period of the tone.
const PERIOD: usize = 24;
/// A level measuring window: twenty periods.
const WINDOW: usize = 480;
const SETTLED: u64 = 4_800;
/// The attack's rise: steady well before the settling frame.
const RAMP: usize = 2_400;
const LOOP: (u64, u64) = (9_600, 14_400);
const CENTRES: [u8; 2] = [40, 127];
const ROOTS: [u8; 2] = [48, 72];
/// Each root's soft and loud level in dB.
const LEVELS: [[f64; 2]; 2] = [[-30.0, -14.0], [-24.0, -12.0]];

/// A mono take: the tone rising over the attack, then steady; its gain sets the steady rms.
fn take(overtone: f32, level_db: f64) -> SetSample {
    let tone = |i: usize| {
        let t = std::f32::consts::TAU * (i % PERIOD) as f32 / PERIOD as f32;
        (t.sin() + overtone * (2.0 * t).sin()) * (i as f32 / RAMP as f32).min(1.0) * 0.5
    };
    let x: Vec<f32> = (0..LOOP.1 as usize).map(tone).collect();
    let steady = &x[LOOP.0 as usize..];
    let rms = (steady.iter().map(|v| v * v).sum::<f32>() / steady.len() as f32).sqrt();
    SetSample {
        audio: Arc::new(Audio {
            channels: 1,
            frames: x.len(),
            samples: x.iter().map(|v| (v * 32768.0).round() as i16).collect(),
        }),
        gain: decibel::db_to_gain_f64(level_db) as f32 / rms,
        loop_points: Some(LoopPoints {
            start: LOOP.0,
            end: LOOP.1,
            seam_mismatch: 0.0,
        }),
        decay: None,
        shelf_power: [0.5; 2],
    }
}

fn set(overtone: f32) -> Arc<SoundSet> {
    let root = |(midi, levels): (u8, [f64; 2])| SetRoot {
        midi,
        cents: 0.0,
        settled: Some(SETTLED),
        samples: vec![take(0.0, levels[0]), take(overtone, levels[1])],
        gaps: [6.0].into(),
        coherence: [0.5].into(),
    };
    Arc::new(SoundSet {
        name: "synthetic".into(),
        kind: SetKind::Wind,
        sample_rate: RATE,
        channels: 1,
        pre_roll_frames: 0,
        layers: (0..2)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: 0.0,
                velocity_centre: CENTRES[i],
            })
            .collect(),
        roots: [(ROOTS[0], LEVELS[0]), (ROOTS[1], LEVELS[1])]
            .map(root)
            .into(),
        noises: None,
        files_decoded: 4,
        bytes: 0,
    })
}

fn engine(overtone: f32) -> Engine {
    Engine::new(set(overtone), f64::from(RATE))
}

#[derive(Clone, Copy)]
enum Ev {
    On(u8, f64),
    Off(u8),
    Choke(u8),
    AllOff,
    Breath(f64),
    Express(u8, Kind, f64),
    Bend(f64),
}

/// Renders `frames` in blocks of the `cuts` sizes (cycled), each event on its absolute frame.
fn play(e: &mut Engine, events: &[(usize, Ev)], frames: usize, cuts: &[usize]) -> [Vec<f32>; 2] {
    let mut out = [vec![0.0; frames], vec![0.0; frames]];
    let (mut at, mut cut) = (0, 0);
    while at < frames {
        let n = cuts[cut % cuts.len()].min(frames - at);
        cut += 1;
        for &(frame, ev) in events.iter().filter(|(f, _)| (at..at + n).contains(f)) {
            let f = frame - at;
            match ev {
                Ev::On(key, velocity) => e.note_on(key, velocity, f),
                Ev::Off(key) => e.note_off(key, f),
                Ev::Choke(key) => e.choke(key, f),
                Ev::AllOff => e.all_off(f),
                Ev::Breath(b) => e.set_breath(b, f),
                Ev::Express(key, kind, v) => e.express(key, kind, v, f),
                Ev::Bend(s) => e.set_bend(s, f),
            }
        }
        let [l, r] = &mut out;
        e.render(&mut l[at..at + n], &mut r[at..at + n]);
        at += n;
    }
    out
}

/// A fresh engine's left channel for one render in one block.
fn render(overtone: f32, events: &[(usize, Ev)], frames: usize) -> Vec<f32> {
    let [left, _] = play(&mut engine(overtone), events, frames, &[frames]);
    left
}

fn db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).log10()
}

/// The magnitude of `x` at `k` times the tone's frequency.
fn harmonic(x: &[f32], k: usize) -> f64 {
    let w = std::f64::consts::TAU * k as f64 / PERIOD as f64;
    let sum = |f: fn(f64) -> f64| {
        x.iter()
            .enumerate()
            .map(|(i, &v)| f64::from(v) * f(w * i as f64))
            .sum::<f64>()
    };
    sum(f64::sin).hypot(sum(f64::cos)) * 2.0 / x.len() as f64
}

#[test]
fn the_dynamic_is_the_strike_pushed_up_by_the_breath() {
    for (strike, breath, expected) in [
        (0.5, 0.0, 0.5),
        (0.5, 1.0, 1.0),
        (1.0, 0.3, 1.0),
        (0.0, 0.4, 0.4),
    ] {
        assert!((crate::voice::dynamic(strike, breath) - expected).abs() < 1e-6);
    }
}

#[test]
fn the_level_runs_through_both_takes_levels_and_on_by_gain_beyond_them() {
    // (key, velocity, breath): the level is dB-linear in the layer coordinate of the dynamic,
    // through the levels of the root the key plays.
    for (key, velocity, breath) in [
        (48, 20.0, 0.0),
        (48, 40.0, 0.0),
        (48, 80.0, 0.0),
        (48, 127.0, 0.0),
        (48, 60.0, 0.5),
        (48, 40.0, 1.0),
        (72, 20.0, 0.0),
        (72, 80.0, 0.0),
        (72, 127.0, 0.0),
    ] {
        let dynamic = velocity / 127.0 + breath * (1.0 - velocity / 127.0);
        let x = (dynamic * 127.0 - 40.0) / (127.0 - 40.0);
        let levels = LEVELS[usize::from(key == 72)];
        let expected = levels[0] + (levels[1] - levels[0]) * x;
        let events = [(0, Ev::Breath(breath)), (0, Ev::On(key, velocity))];
        let out = render(0.0, &events, 60_000);
        let level = db(&out[50_000..]);
        // The drift's own 0.3 dB is allowed for.
        assert!(
            (level - expected).abs() < 0.45,
            "{key} {velocity} {breath}: {level} against {expected}"
        );
    }
}

#[test]
fn the_take_that_supplies_most_of_the_mix_attacks_alone_and_the_other_comes_in_by_the_dynamic() {
    let overtone = |velocity, from, to| {
        let out = render(0.5, &[(0, Ev::On(48, velocity))], 60_000);
        harmonic(&out[from..to], 2) / harmonic(&out[from..to], 1)
    };
    // The loud take's overtone is half its tone; the soft take has none.
    assert!(
        (overtone(127.0, 3_000, 4_600) - 0.5).abs() < 0.06,
        "loud alone"
    );
    assert!(overtone(20.0, 3_000, 4_600) < 0.05, "soft alone");
    // Velocity 80 is nearer the soft centre, but the loud take supplies most of that mix.
    assert!(
        overtone(80.0, 3_000, 4_600) > 0.35,
        "loud attacks (its tilt takes some of the overtone)"
    );
    assert!(
        (0.03..0.45).contains(&overtone(80.0, 50_000, 58_000)),
        "joined"
    );
}

#[test]
fn the_second_take_joins_after_the_settling_frame_over_a_tenth_of_a_second() {
    let out = render(0.5, &[(0, Ev::On(48, 80.0))], 30_000);
    // The loud take attacks with its whole overtone and the mix ends with a share of it.
    let ratio = |at: usize| harmonic(&out[at..at + 960], 2) / harmonic(&out[at..at + 960], 1);
    let (before, mid, after, last) = (ratio(3_800), ratio(7_000), ratio(12_000), ratio(24_000));
    assert!(before > 0.38 && before - last > 0.07, "{before} {last}");
    let fraction = (before - mid) / (before - last);
    assert!((0.3..0.8).contains(&fraction), "half way in: {fraction}");
    assert!(
        (after - last).abs() < 0.01,
        "all the way in: {after} {last}"
    );
}

#[test]
fn the_level_before_the_join_is_the_level_after_it() {
    // The tilt moves the attack's tone; `level_keep` takes that back out.
    for velocity in [20.0, 80.0, 100.0, 127.0] {
        let out = render(0.0, &[(0, Ev::On(48, velocity))], 30_000);
        let (before, after) = (db(&out[3_600..4_800]), db(&out[20_000..21_200]));
        assert!((before - after).abs() < 0.6, "{velocity}: {before} {after}");
    }
}

#[test]
fn a_held_note_drifts_and_each_strike_of_a_key_drifts_differently() {
    let strikes: Vec<_> = (0..5).map(|n| (n * 62_000, Ev::On(48, 40.0))).collect();
    let out = play(&mut engine(0.0), &strikes, 5 * 62_000, &[4_096])[0].clone();
    let levels: Vec<f64> = (0..5)
        .map(|n| db(&out[n * 62_000 + 50_000..][..10_080]))
        .collect();
    let (low, high) = levels
        .iter()
        .fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    assert!(high - low > 0.05 && high - low < 0.7, "{levels:?}");
}

#[test]
fn a_notes_own_pressure_is_breath_when_it_is_the_higher() {
    let level = |events: &[(usize, Ev)]| db(&render(0.0, events, 60_000)[50_000..]);
    let on = (0, Ev::On(48, 40.0));
    let channel = level(&[(0, Ev::Breath(0.5)), on]);
    let pressure = |v| (0, Ev::Express(48, Kind::Pressure, v));
    let lower = level(&[(0, Ev::Breath(0.5)), on, pressure(0.2)]);
    let higher = level(&[on, pressure(0.9)]);
    assert!((channel - lower).abs() < 0.01, "{channel} {lower}");
    assert!(higher > channel + 3.0, "{higher} {channel}");
}

#[test]
fn nothing_clicks_at_a_start_a_join_a_lap_a_breath_jump_or_a_release() {
    use Ev::{Breath, Off, On};
    // (events, frames, from where to hold the level's 10 ms jump to what dB).
    type Row = (&'static [(usize, Ev)], usize, Option<(usize, f64)>);
    let rows: [Row; 6] = [
        (&[(777, On(48, 80.0))], 30_000, Some((6_000, 0.5))),
        (&[(300, On(48, 127.0))], 30_000, Some((6_000, 0.5))),
        (&[(0, On(48, 20.0))], 30_000, Some((6_000, 0.5))),
        (
            &[(0, On(48, 40.0)), (16_000, Breath(1.0))],
            30_000,
            Some((6_000, 12.0)),
        ),
        (&[(0, On(48, 100.0)), (1_500, Off(48))], 12_000, None),
        (&[(0, On(48, 100.0)), (20_000, Off(48))], 30_000, None),
    ];
    for (n, (events, frames, level_limit)) in rows.into_iter().enumerate() {
        let x = render(0.0, events, frames);
        for i in 1..x.len() {
            let near = &x[i.saturating_sub(250)..(i + 250).min(x.len())];
            let peak = near.iter().fold(1e-4f32, |p, v| p.max(v.abs()));
            assert!(
                (x[i] - x[i - 1]).abs() < 0.3 * peak,
                "row {n}: a step at {i}"
            );
        }
        for i in
            (level_limit.map_or(usize::MAX, |l| l.0)..x.len().saturating_sub(1_000)).step_by(96)
        {
            let jump = (db(&x[i + WINDOW..i + 2 * WINDOW]) - db(&x[i..i + WINDOW])).abs();
            assert!(
                jump < level_limit.map_or(0.0, |l| l.1),
                "row {n}: {jump} dB at {i}"
            );
        }
    }
}

/// A script with every kind of event, for the cut and reset tests.
const SCRIPT: [(usize, Ev); 8] = [
    (100, Ev::On(48, 90.0)),
    (2_500, Ev::On(55, 60.0)),
    (3_000, Ev::Express(48, Kind::Pan, 0.2)),
    (4_000, Ev::Bend(1.5)),
    (7_000, Ev::Breath(0.7)),
    (9_000, Ev::Express(55, Kind::Pressure, 0.9)),
    (12_000, Ev::Off(48)),
    (17_000, Ev::AllOff),
];

#[test]
fn a_render_cut_anywhere_gives_the_same_bits() {
    let whole = play(&mut engine(0.5), &SCRIPT, 24_000, &[24_000]);
    assert!(whole[0].iter().any(|&v| v != 0.0));
    for cuts in [&[1][..], &[32], &[31], &[7, 64, 33, 250, 31]] {
        assert!(
            play(&mut engine(0.5), &SCRIPT, 24_000, cuts) == whole,
            "{cuts:?}"
        );
    }
}

#[test]
fn a_reset_engine_renders_the_same_bits_again() {
    let mut e = engine(0.5);
    let first = play(&mut e, &SCRIPT, 18_000, &[256]);
    e.reset();
    assert!(e.is_silent());
    assert!(play(&mut e, &SCRIPT, 18_000, &[256]) == first);
}

#[test]
fn a_key_outside_the_sets_range_is_silent_and_never_held() {
    let mut e = engine(0.5);
    let events = [
        (0, Ev::On(47, 100.0)),
        (0, Ev::On(73, 100.0)),
        (50, Ev::Off(47)),
    ];
    let out = play(&mut e, &events, 1_000, &[256]);
    assert!(out.iter().flatten().all(|&v| v == 0.0));
    assert!(!e.is_sounding(47) && !e.is_sounding(73) && e.is_silent());
}

#[test]
fn the_seventeenth_note_takes_the_quietest_and_a_struck_key_fades_its_older_note() {
    let mut e = engine(0.5);
    let held: Vec<_> = (48..64)
        .map(|k| (0, Ev::On(k, 20.0 + 5.0 * f64::from(k - 48))))
        .collect();
    play(&mut e, &held, 3_000, &[256]);
    assert!((48..64).all(|k| e.is_sounding(k)));
    play(&mut e, &[(0, Ev::On(64, 127.0))], 5_000, &[256]);
    assert!(!e.is_sounding(48) && (49..=64).all(|k| e.is_sounding(k)));
    // A note already letting go is taken before a quieter held one.
    let mut e = engine(0.5);
    play(&mut e, &held, 3_000, &[256]);
    play(&mut e, &[(0, Ev::Off(63))], 200, &[256]);
    play(&mut e, &[(0, Ev::On(64, 127.0))], 5_000, &[256]);
    assert!(!e.is_sounding(63) && e.is_sounding(48));
    // Struck again, a key sounds once: the older note is gone, not added to the new.
    let level = |events: &[(usize, Ev)]| db(&render(0.0, events, 60_000)[50_000..]);
    let again = level(&[(0, Ev::On(60, 100.0)), (2_000, Ev::On(60, 100.0))]);
    assert!((again - level(&[(2_000, Ev::On(60, 100.0))])).abs() < 1.0);
}

#[test]
fn a_note_off_a_choke_and_all_off_end_a_note_in_a_fall_of_about_80_ms() {
    let mut e = engine(0.5);
    let on = [
        (0, Ev::On(48, 100.0)),
        (0, Ev::On(52, 100.0)),
        (0, Ev::On(56, 100.0)),
    ];
    let events = [
        on[0],
        on[1],
        on[2],
        (4_000, Ev::Off(48)),
        (4_000, Ev::Choke(52)),
    ];
    let out = play(&mut e, &events, 9_000, &[256]);
    let last = out[0].iter().rposition(|&v| v != 0.0).unwrap_or(0);
    assert!(!e.is_sounding(48) && !e.is_sounding(52) && e.is_sounding(56));
    // The fall is 3,840 frames; the note on 56 goes on, so look at the quiet notes' own gap.
    assert!(last > 4_000 + 3_000);
    play(&mut e, &[(0, Ev::AllOff)], 4_000, &[256]);
    assert!(e.is_silent());
    let lone = play(
        &mut engine(0.5),
        &[on[0], (4_000, Ev::Off(48))],
        9_000,
        &[256],
    );
    let gone = lone[0].iter().rposition(|&v| v != 0.0).unwrap_or(0);
    assert!((gone as i64 - 7_840).abs() < 100, "silent from {gone}");
    let cut = play(
        &mut engine(0.5),
        &[on[0], (4_000, Ev::Choke(48))],
        9_000,
        &[256],
    );
    assert!(
        cut[0].iter().rposition(|&v| v != 0.0).unwrap_or(0) < 4_200,
        "a choke is the short fade"
    );
}

#[test]
fn tuning_tune_the_bend_pan_brightness_and_a_zero_velocity_do_what_they_say() {
    use Ev::{Bend, Express, On};
    let up = |e: &mut Engine, events: &[(usize, Ev)]| play(e, events, 24_000, &[24_000]);
    let crossings = |x: &[f32]| {
        x[200..10_200]
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count()
    };
    let base = up(&mut engine(0.0), &[(0, On(48, 20.0))]);
    let rest = crossings(&base[0]) as f64;
    // (Tune in cents, events, the pitch ratio they make): a note's own tuning, the Tune knob,
    // and a bend that was already there when the first note after silence starts, which must not
    // glide in.
    let tuning = (0, Express(48, Kind::Tuning, 12.0));
    let rows = [
        (0.0, vec![(0, On(48, 20.0)), tuning], 2.0),
        (50.0, vec![(0, On(48, 20.0))], (50.0f64 / 1200.0).exp2()),
        (
            0.0,
            vec![(0, Bend(2.0)), (0, On(48, 20.0))],
            (2.0f64 / 12.0).exp2(),
        ),
    ];
    for (n, (cents, events, ratio)) in rows.into_iter().enumerate() {
        let mut e = engine(0.0);
        e.set_tune_cents(cents);
        let x = up(&mut e, &events);
        assert!(
            (crossings(&x[0]) as f64 / rest - ratio).abs() < 0.004,
            "row {n}"
        );
    }
    let pan = up(
        &mut engine(0.0),
        &[(0, On(48, 20.0)), (0, Express(48, Kind::Pan, 0.0))],
    );
    assert!(
        db(&pan[0][8_000..]) - db(&pan[1][8_000..]) > 30.0,
        "all to the left"
    );
    let bright = up(
        &mut engine(0.0),
        &[(0, On(48, 20.0)), (0, Express(48, Kind::Brightness, 1.0))],
    );
    assert!(
        db(&bright[0][8_000..]) > db(&base[0][8_000..]) + 6.0,
        "brighter"
    );
    // Velocity 0 is a note-off: the note falls and the engine sleeps.
    let mut e = engine(0.0);
    up(&mut e, &[(0, On(48, 100.0)), (3_000, On(48, 0.0))]);
    assert!(e.is_silent());
}

#[test]
fn a_bend_moves_every_note_by_up_to_two_semitones() {
    let crossings = |bend: f64| {
        let events = [(0, Ev::Bend(bend)), (0, Ev::On(48, 20.0))];
        let x = render(0.0, &events, 60_000);
        x[20_000..44_000]
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count() as f64
    };
    let rest = crossings(0.0);
    for (bend, semitones) in [(2.0, 2.0), (5.0, 2.0), (-1.0, -1.0)] {
        let ratio = crossings(bend) / rest;
        assert!(
            (ratio - (semitones / 12.0f64).exp2()).abs() < 0.006,
            "{bend}: {ratio}"
        );
    }
}

#[test]
fn the_drift_stays_in_its_reach_is_smooth_and_differs_by_strike() {
    let walk = |strikes| {
        let mut d = Drift::new(60, strikes);
        (0..10 * RATE as u64 / 32)
            .map(|n| d.at(n * 32, f64::from(RATE)))
            .collect::<Vec<_>>()
    };
    let (a, b) = (walk(0), walk(1));
    assert!(a == walk(0) && a != b);
    for w in a.windows(2) {
        assert!(w[0].0.abs() <= DRIFT_CENTS && w[0].1.abs() <= DRIFT_DB);
        assert!((w[1].0 - w[0].0).abs() < 0.01 && (w[1].1 - w[0].1).abs() < 0.001);
    }
}

#[test]
fn rendering_and_events_allocate_nothing() {
    let mut e = engine(0.5);
    let (mut l, mut r) = ([0.0; 256], [0.0; 256]);
    let before = (thread_alloc_count(), thread_free_count());
    for block in 0..200 {
        if block % 10 == 0 {
            for key in 48..66 {
                e.note_on(key, 100.0, 3);
                e.express(key, Kind::Pan, 0.3, 4);
            }
            e.set_breath(f64::from(block) / 200.0, 5);
            e.set_bend(1.0, 6);
        }
        if block == 150 {
            e.all_off(10);
        }
        e.render(&mut l, &mut r);
    }
    assert_eq!((thread_alloc_count(), thread_free_count()), before);
}
