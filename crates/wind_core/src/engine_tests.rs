//! The wind engine on a synthetic set: two roots, two takes of one 480 Hz tone (whole periods in
//! the loop; the loud take with an overtone in phase when asked), the soft one at -30 dB and
//! the loud one at -14 dB, centred on velocities 40 and 127.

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
const PERIOD: usize = 100;
const SETTLED: u64 = 4_800;
const LOOP: (u64, u64) = (9_600, 14_400);
const LEVELS: [f64; 2] = [-30.0, -14.0];
const CENTRES: [u8; 2] = [40, 127];
const ROOTS: [u8; 2] = [48, 72];

/// A mono take: the tone rising over the attack, then steady; its gain sets the steady rms.
fn take(overtone: f32, level_db: f64) -> SetSample {
    let tone = |i: usize| {
        let t = std::f32::consts::TAU * (i % PERIOD) as f32 / PERIOD as f32;
        (t.sin() + overtone * (2.0 * t).sin()) * (i as f32 / SETTLED as f32).min(1.0) * 0.5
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
        shelf_power: [0.0; 2],
    }
}

fn set(overtone: f32) -> Arc<SoundSet> {
    let root = |midi| SetRoot {
        midi,
        cents: 0.0,
        settled: Some(SETTLED),
        samples: vec![take(0.0, LEVELS[0]), take(overtone, LEVELS[1])],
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
                level_db: LEVELS[i] as f32,
                velocity_centre: CENTRES[i],
            })
            .collect(),
        roots: ROOTS.map(root).into(),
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
    Pressure(u8, f64),
    Pan(u8, f64),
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
                Ev::Pressure(key, v) => e.express(key, Kind::Pressure, v, f),
                Ev::Pan(key, v) => e.express(key, Kind::Pan, v, f),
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
    // (velocity, breath): the level is dB-linear in the layer coordinate of the dynamic.
    for (velocity, breath) in [
        (20.0, 0.0),
        (40.0, 0.0),
        (80.0, 0.0),
        (127.0, 0.0),
        (60.0, 0.5),
        (40.0, 1.0),
    ] {
        let dynamic = velocity / 127.0 + breath * (1.0 - velocity / 127.0);
        let x = (dynamic * 127.0 - 40.0) / (127.0 - 40.0);
        let expected = LEVELS[0] + (LEVELS[1] - LEVELS[0]) * x;
        let events = [(0, Ev::Breath(breath)), (0, Ev::On(48, velocity))];
        let out = render(0.0, &events, 60_000);
        let level = db(&out[50_000..]);
        // The drift's own 0.3 dB is allowed for.
        assert!(
            (level - expected).abs() < 0.45,
            "{velocity} {breath}: {level} against {expected}"
        );
    }
}

#[test]
fn the_nearer_take_plays_the_attack_alone_and_the_other_comes_in_by_the_dynamic() {
    let overtone = |velocity, from, to| {
        let out = render(0.5, &[(0, Ev::On(48, velocity))], 60_000);
        harmonic(&out[from..to], 2) / harmonic(&out[from..to], 1)
    };
    assert!(
        (overtone(127.0, 3_000, 4_600) - 0.5).abs() < 0.06,
        "the loud take alone"
    );
    assert!(overtone(20.0, 3_000, 4_600) < 0.05, "the soft take alone");
    // Joined: the loud take's share of the mix, between none and all of its overtone.
    assert!((0.03..0.4).contains(&overtone(80.0, 50_000, 58_000)));
}

#[test]
fn a_notes_own_pressure_is_breath_when_it_is_the_higher() {
    let level = |events: &[(usize, Ev)]| db(&render(0.0, events, 60_000)[50_000..]);
    let on = (0, Ev::On(48, 40.0));
    let channel = level(&[(0, Ev::Breath(0.5)), on]);
    let lower = level(&[(0, Ev::Breath(0.5)), on, (0, Ev::Pressure(48, 0.2))]);
    let higher = level(&[on, (0, Ev::Pressure(48, 0.9))]);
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
                (x[i] - x[i - 1]).abs() < 0.07 * peak,
                "row {n}: a step at {i}"
            );
        }
        for i in
            (level_limit.map_or(usize::MAX, |l| l.0)..x.len().saturating_sub(1_000)).step_by(100)
        {
            let jump = (db(&x[i + 500..i + 1_000]) - db(&x[i..i + 500])).abs();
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
    (3_000, Ev::Pan(48, 0.2)),
    (4_000, Ev::Bend(1.5)),
    (7_000, Ev::Breath(0.7)),
    (9_000, Ev::Pressure(55, 0.9)),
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
