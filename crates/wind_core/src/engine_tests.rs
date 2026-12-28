//! The wind engine on a synthetic set: two roots, two takes of one 2 kHz tone (whole periods in
//! the loop; the loud take with an overtone in phase when asked), centred on velocities 40 and
//! 127. The roots have different levels (soft, loud) so a law shared by all roots shows. 2 kHz
//! is the tilt's corner, where its shelf power terms are exactly 0.5.

use crate::engine::section_plan;
use crate::life::{Drift, Vibrato};
use crate::transition::Transition;
use crate::voice::{equal_power, Law, Voice};
use crate::{Engine, Family, Play, DRIFT_CENTS, DRIFT_DB};
use alloc_counter::{thread_alloc_count, thread_free_count};
use note_expression::Kind;
use piano_core::manifest::{Layer, LoopPoints};
use piano_core::{Audio, SetKind, SetRoot, SetSample, SoundSet};
use resampling::cubic_interpolate_at;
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

/// A mono take of a tone of `period` frames, `shift` frames late: the tone rising over the
/// attack, then steady; its gain sets the steady rms.
fn take(period: usize, shift: usize, overtone: f32, level_db: f64) -> SetSample {
    let tone = |i: usize| {
        let t = std::f32::consts::TAU * ((i + shift) % period) as f32 / period as f32;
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

/// A root: its key, the tone's period and shift in its files, its two takes' levels.
type Root = (u8, usize, usize, [f64; 2]);

pub(crate) fn set(overtone: f32) -> Arc<SoundSet> {
    set_of(
        overtone,
        [
            (ROOTS[0], PERIOD, 0, LEVELS[0]),
            (ROOTS[1], PERIOD, 0, LEVELS[1]),
        ],
    )
}

fn set_of(overtone: f32, roots: impl IntoIterator<Item = Root>) -> Arc<SoundSet> {
    set_at(RATE, overtone, roots)
}

/// A set whose files were recorded at `rate`.
fn set_at(rate: u32, overtone: f32, roots: impl IntoIterator<Item = Root>) -> Arc<SoundSet> {
    let root = |(midi, period, shift, levels): Root| SetRoot {
        midi,
        cents: 0.0,
        settled: Some(SETTLED),
        samples: vec![
            take(period, shift, 0.0, levels[0]),
            take(period, shift, overtone, levels[1]),
        ],
        gaps: [6.0].into(),
        coherence: [0.5].into(),
    };
    Arc::new(SoundSet {
        name: "synthetic".into(),
        kind: SetKind::Wind,
        sample_rate: rate,
        channels: 1,
        pre_roll_frames: 0,
        layers: (0..2)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: 0.0,
                velocity_centre: CENTRES[i],
            })
            .collect(),
        roots: roots.into_iter().map(root).collect(),
        noises: None,
        files_decoded: 4,
        bytes: 0,
    })
}

fn engine(overtone: f32) -> Engine {
    Engine::new(set(overtone), f64::from(RATE))
}

#[derive(Clone, Copy, Debug)]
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

/// No sample steps away from the one before by more than 30 % of the peak around it.
fn assert_no_steps(x: &[f32], what: &str) {
    for i in 1..x.len() {
        let near = &x[i.saturating_sub(250)..(i + 250).min(x.len())];
        let peak = near.iter().fold(1e-4f32, |p, v| p.max(v.abs()));
        assert!(
            (x[i] - x[i - 1]).abs() < 0.3 * peak,
            "{what}: a step at {i}"
        );
    }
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
        assert_no_steps(&x, &format!("row {n}"));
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
fn a_key_let_go_falls_20_db_in_138_ms_and_is_gone_60_db_down() {
    let held = render(0.0, &[(0, Ev::On(48, 100.0))], 30_000);
    let events = [(0, Ev::On(48, 100.0)), (6_000, Ev::Off(48))];
    let out = render(0.0, &events, 30_000);
    let down = |i: usize| db(&held[i..i + WINDOW]) - db(&out[i..i + WINDOW]);
    let at = (6_000..).step_by(24).find(|&i| down(i) > 20.0).unwrap_or(0);
    let ms = (at + WINDOW / 2 - 6_000) as f64 / 48.0;
    assert!((ms - 138.0).abs() < 5.0, "-20 dB after {ms} ms");
    // -60 dB is 414.5 ms, 19,894 frames.
    let gone = out.iter().rposition(|&v| v != 0.0).unwrap_or(0);
    assert!((gone as i64 - 25_894).abs() < 100, "silent from {gone}");
}

#[test]
fn a_choke_and_all_off_end_a_note_in_80_ms_or_less_even_one_let_go() {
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
    assert!(out[0][8_000..].iter().any(|&v| v != 0.0));
    // 48 is still falling and counts; the choked 52 is gone.
    assert!(e.is_sounding(48) && !e.is_sounding(52) && e.is_sounding(56));
    play(&mut e, &[(0, Ev::AllOff)], 4_000, &[256]);
    assert!(e.is_silent());
    // (what ends a lone note, the frame it is silent from)
    let rows: [(&[(usize, Ev)], usize); 3] = [
        (&[(4_000, Ev::AllOff)], 7_840),
        (&[(4_000, Ev::Choke(48))], 4_090),
        (&[(4_000, Ev::Off(48)), (6_000, Ev::Choke(48))], 6_090),
    ];
    for (ends, silent) in rows {
        let events = [&on[..1], ends].concat();
        let out = play(&mut engine(0.5), &events, 9_000, &[256]);
        let gone = out[0].iter().rposition(|&v| v != 0.0).unwrap_or(0);
        assert!((gone as i64 - silent as i64).abs() < 100, "{gone} {silent}");
    }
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
fn rendering_and_events_allocate_nothing_in_every_play_mode() {
    for (play, family) in [
        (Play::Chords, Family::Plain),
        (Play::Mono, Family::Plain),
        (Play::MonoGlide, Family::Saxophone),
        (Play::MonoGlide, Family::Trumpet),
    ] {
        let mut e = section(6, play);
        e.set_glide_secs(0.06);
        e.set_family(family);
        e.set_vibrato(1.0, 5.0);
        let (mut l, mut r) = ([0.0; 256], [0.0; 256]);
        let before = (thread_alloc_count(), thread_free_count());
        for block in 0..200 {
            if block % 10 == 0 {
                for key in 48..66 {
                    e.note_on(key, 100.0, 3);
                    e.express(key, Kind::Pan, 0.3, 4);
                    e.note_off(key - 1, 8);
                }
                e.set_breath(f64::from(block) / 200.0, 5);
                e.set_bend(1.0, 6);
            }
            if block == 150 {
                e.all_off(10);
            }
            e.render(&mut l, &mut r);
        }
        assert_eq!(
            (thread_alloc_count(), thread_free_count()),
            before,
            "{play:?} {family:?}"
        );
    }
}

/// Three roots an octave apart whose tones are the pitch their keys say (500 Hz at 48), the
/// middle one a third of a period out of step, at equal levels, in Mono glide with no glide: the
/// slur alone (a glide is the formant set's, `colour_engine`).
fn pitched() -> Engine {
    let levels = [-24.0, -12.0];
    let roots = [
        (48, 96, 0, levels),
        (60, 48, 16, levels),
        (72, 24, 0, levels),
    ];
    let mut e = Engine::new(set_of(0.3, roots), f64::from(RATE));
    e.set_play(Play::MonoGlide);
    e
}

/// How far the level falls under the lower of the steady levels before and after frame `at`,
/// in 10 ms windows from just before it to 100 ms after (`k` times as many frames at `k` times
/// the sample rate).
fn dip(x: &[f32], at: usize, k: usize) -> f64 {
    let steady = db(&x[at - 4_800 * k..at - 480 * k]).min(db(&x[at + 9_600 * k..at + 14_400 * k]));
    let lowest = (at - 480 * k..at + 4_800 * k)
        .step_by(48 * k)
        .map(|i| db(&x[i..i + WINDOW * k]))
        .fold(f64::MAX, f64::min);
    steady - lowest
}

fn pitched_left(events: &[(usize, Ev)], frames: usize) -> Vec<f32> {
    play(&mut pitched(), events, frames, &[256])[0].clone()
}

/// Rising zero crossings in `x[from..to]`.
fn crossings(x: &[f32], from: usize, to: usize) -> f64 {
    x[from..to]
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count() as f64
}

#[test]
fn a_plain_slur_dips_at_most_2_5_db_and_never_clicks() {
    use Ev::On;
    // (from, to): a semitone, two, a fifth and an octave, up and down.
    for (from, to) in [(48, 49), (48, 50), (48, 55), (48, 60), (60, 59), (60, 48)] {
        let events = [(0, On(from, 100.0)), (30_000, On(to, 100.0))];
        let x = pitched_left(&events, 46_000);
        let dip = dip(&x, 30_000, 1);
        assert!(dip < 2.5, "{from} -> {to}: {dip} dB");
        assert_no_steps(&x[28_000..], &format!("{from} -> {to}"));
    }
}

#[test]
fn touching_notes_do_not_overlap_but_a_short_overlap_slurs() {
    use Ev::{Off, On};
    let (a, b) = (On(48, 100.0), On(50, 100.0));
    // Touching, whichever order the host lists the two events in, is a new note with its attack.
    // A 1/64 note (31 ms at 120 BPM) of overlap is a slur: no dip, and the old note's off then
    // changes nothing.
    for (events, slurs) in [
        (vec![(0, a), (30_000, Off(48)), (30_000, b)], false),
        (vec![(0, a), (30_000, b), (30_000, Off(48))], false),
        (vec![(0, a), (30_000, b), (31_500, Off(48))], true),
    ] {
        let x = pitched_left(&events, 46_000);
        let dip = dip(&x, 30_000, 1);
        assert_eq!(dip < 2.5, slurs, "{events:?}: {dip} dB");
    }
}

#[test]
fn a_drawn_chord_sounds_its_highest_key_and_the_line_returns_down_the_held_keys() {
    use Ev::{Off, On};
    let chord = [(0, On(55, 100.0)), (0, On(48, 100.0)), (0, On(52, 100.0))];
    let lone = pitched_left(&[(0, On(55, 100.0))], 20_000);
    assert!(pitched_left(&chord, 20_000) == lone, "the highest alone");
    // Letting go of it returns to the next highest key, 52, not to 48.
    let x = pitched_left(&[chord.to_vec(), vec![(20_000, Off(55))]].concat(), 46_000);
    let just_52 = pitched_left(&[(0, On(52, 100.0))], 46_000);
    let ratio = crossings(&x, 28_000, 46_000) / crossings(&just_52, 28_000, 46_000);
    assert!((ratio - 1.0).abs() < 0.01, "{ratio}");
}

/// Keys struck or let go together make one slur, from the note that sounds to the line's new
/// top, whatever order the host lists them in.
#[test]
fn keys_struck_or_let_go_on_one_frame_make_one_slur() {
    use Ev::{Off, On};
    let line = [
        (0, On(48, 100.0)),
        (12_000, On(52, 100.0)),
        (20_000, On(55, 100.0)),
    ];
    // 48 held, 60 and 64 together: a slur to 64 and nothing else, as if 64 came alone.
    let alone = [(0, On(48, 100.0)), (30_000, On(64, 100.0))];
    for (a, b) in [(60, 64), (64, 60)] {
        let events = [
            (0, On(48, 100.0)),
            (30_000, On(a, 100.0)),
            (30_000, On(b, 100.0)),
        ];
        let played = play(&mut pitched(), &events, 40_000, &[256]);
        assert!(
            played == play(&mut pitched(), &alone, 40_000, &[256]),
            "{a} {b}"
        );
    }
    // A key struck and let go on one frame, the On listed first, never sounds: after silence,
    // over a held line, and on the line's own key (which just falls).
    let nothing = |events: &[(usize, Ev)]| play(&mut pitched(), events, 40_000, &[256]);
    let both = |key| [(30_000, On(key, 100.0)), (30_000, Off(key))];
    assert!(
        nothing(&both(52)).iter().flatten().all(|&v| v == 0.0),
        "after silence"
    );
    let held = |extra: &[(usize, Ev)]| nothing(&[&[(0, On(48, 100.0))][..], extra].concat());
    assert!(held(&both(52)) == held(&[]), "over a held line");
    assert!(
        held(&both(48)) == held(&[(30_000, Off(48))]),
        "on the line's key"
    );
    // 48, 52 and 55 held in turn; 55 and 52 let go together: one slur from 55 to 48 whichever
    // goes first, and 48 sounds alone at its pitch.
    let release = |a, b| [&line[..], &[(30_000, Off(a)), (30_000, Off(b))]].concat();
    let x = pitched_left(&release(55, 52), 46_000);
    assert!(x == pitched_left(&release(52, 55), 46_000), "order");
    let long = pitched_left(&line[..1], 46_000);
    let ratio = crossings(&x, 36_000, 46_000) / crossings(&long, 36_000, 46_000);
    assert!((ratio - 1.0).abs() < 0.02, "{ratio}");
    assert!(dip(&x, 30_000, 1) < 2.5);
}

#[test]
fn the_phase_search_covers_a_whole_period_of_a_low_note_at_192_khz() {
    use Ev::On;
    // 44 kHz files whose tones are the pitch of their keys (110 Hz at 45, 220 at 57, the latter
    // 100 frames out of step), played at 192 kHz: 1,745 output frames to the lower note's period.
    let levels = [-24.0, -12.0];
    let roots = [(45, 400, 0, levels), (57, 200, 100, levels)];
    for at in [120_000, 122_800, 125_200, 128_400] {
        let mut e = Engine::new(set_at(44_000, 0.3, roots), 192_000.0);
        e.set_play(Play::MonoGlide);
        let events = [(0, On(45, 100.0)), (at, On(57, 100.0))];
        let x = play(&mut e, &events, at + 60_000, &[256])[0].clone();
        let dip = dip(&x, at, 4);
        assert!(dip < 2.5, "at {at}: {dip} dB");
    }
}

#[test]
fn a_short_note_inside_a_long_one_slurs_in_and_back_to_the_long_one() {
    use Ev::{Off, On};
    let events = [
        (0, On(48, 100.0)),
        (20_000, On(52, 100.0)),
        (26_000, Off(52)),
    ];
    let x = pitched_left(&events, 46_000);
    let long = pitched_left(&events[..1], 46_000);
    assert!(dip(&x, 26_000, 1) < 2.5);
    let ratio = crossings(&x, 28_000, 46_000) / crossings(&long, 28_000, 46_000);
    assert!((ratio - 1.0).abs() < 0.01, "{ratio}");
    // In between it was the short note's pitch.
    let between = crossings(&x, 22_000, 25_800) / crossings(&long, 22_000, 25_800);
    assert!((between - 2f64.powf(4.0 / 12.0)).abs() < 0.04, "{between}");
}

#[test]
fn each_held_key_keeps_its_own_expressions_for_the_return() {
    use Ev::{Express, Off, On};
    // 48 is panned hard left while 52 slurs over it; 52 itself stays in the middle.
    let events = [
        (0, On(48, 100.0)),
        (100, Express(48, Kind::Pan, 0.0)),
        (20_000, On(52, 100.0)),
        (26_000, Off(52)),
    ];
    let [l, r] = play(&mut pitched(), &events, 46_000, &[256]);
    let side = |from: usize, to: usize| db(&l[from..to]) - db(&r[from..to]);
    assert!(side(12_000, 18_000) > 20.0 && side(34_000, 44_000) > 20.0);
    assert!(side(24_000, 25_800).abs() < 1.0, "{}", side(24_000, 25_800));
}

#[test]
fn the_vibrato_enters_late_seeded_by_the_strike_and_a_slur_counts_as_one() {
    use Ev::{Breath, On};
    let wave = |events: &[(usize, Ev)], depth: f64| {
        let mut e = pitched();
        e.set_vibrato(depth, 5.0);
        play(&mut e, events, 100_000, &[256])[0].clone()
    };
    // The level's swing over a stretch, in dB.
    let swing = |x: &[f32]| {
        let levels: Vec<f64> = x.chunks(480).map(db).collect();
        levels.iter().fold(f64::MIN, |m, &v| m.max(v))
            - levels.iter().fold(f64::MAX, |m, &v| m.min(v))
    };
    let events = [(0, Breath(1.0)), (0, On(48, 100.0))];
    let vibrato = wave(&events, 1.0);
    assert!(swing(&vibrato[40_000..60_000]) > 1.5, "full by 0.8 s");
    assert!(
        swing(&vibrato[2_000..9_000]) < 0.7,
        "none in the first 0.2 s"
    );
    assert!(
        swing(&wave(&events, 0.0)[40_000..60_000]) < 0.7,
        "knob at 0"
    );
    // The wave is a function of the key and its strike count alone: the same strike repeats it,
    // another strike or another key does not.
    let walk = |key, strikes| {
        let mut v = Vibrato::new(key, strikes);
        (0..2_000)
            .map(|n| v.step(48_000 + n * 32, 5.0, 48_000.0))
            .collect::<Vec<_>>()
    };
    assert!(walk(48, 0) == walk(48, 0));
    assert!(walk(48, 0) != walk(48, 1) && walk(48, 0) != walk(50, 0));
}

/// A script of slurs and returns, with vibrato, that every block cut must render alike.
#[test]
fn slurs_and_vibrato_render_the_same_bits_however_the_block_is_cut() {
    use Ev::{AllOff, Express, Off, On};
    let script = [
        (100, On(48, 90.0)),
        (6_000, On(55, 70.0)),
        (9_000, Express(55, Kind::Pan, 0.2)),
        (9_500, On(52, 80.0)),
        (12_000, Off(52)),
        (15_000, On(60, 100.0)),
        (15_000, Off(55)),
        (16_000, Off(60)),
        (30_000, AllOff),
    ];
    for mode in [Play::MonoGlide, Play::Mono] {
        let run = |cuts: &[usize]| {
            let mut e = pitched();
            e.set_play(mode);
            e.set_vibrato(1.0, 6.0);
            play(&mut e, &script, 40_000, cuts)
        };
        let whole = run(&[40_000]);
        assert!(whole[0].iter().any(|&v| v != 0.0));
        for cuts in [&[1][..], &[32], &[31], &[7, 64, 33, 250, 31]] {
            assert!(run(cuts) == whole, "{mode:?} {cuts:?}");
        }
    }
}

/// Mono after the steal fade (2 ms, 96 frames): what `events` render from frame 31,000 on.
fn mono_after_the_fade(events: &[(usize, Ev)]) -> Vec<f32> {
    let mut e = pitched();
    e.set_play(Play::Mono);
    play(&mut e, events, 40_000, &[256])[0][31_000..].to_vec()
}

#[test]
fn mono_attacks_every_move_as_a_fresh_note_after_the_steal_fade() {
    use Ev::{Off, On};
    let (held, fresh_55) = ([(0, On(48, 100.0))], [(30_000, On(55, 100.0))]);
    let with_held = |events: &[(usize, Ev)]| [&held[..], events].concat();
    // (name, events, the same line without the old note): a key over a held one, two keys on one
    // frame in either order, and the return to a held key, which is struck again (its second
    // strike), so the line it matches struck it once before. After the fade nothing of the old
    // note is left, which the release would not give.
    let cases = [
        ("over a held key", with_held(&fresh_55), fresh_55.to_vec()),
        (
            "two keys on one frame",
            with_held(&[(30_000, On(52, 100.0)), (30_000, On(55, 100.0))]),
            fresh_55.to_vec(),
        ),
        (
            "two keys on one frame, the other way",
            with_held(&[(30_000, On(55, 100.0)), (30_000, On(52, 100.0))]),
            fresh_55.to_vec(),
        ),
        (
            "return to the held key",
            with_held(&[(12_000, On(52, 100.0)), (30_000, Off(52))]),
            with_held(&[(12_000, Off(48)), (30_000, On(48, 100.0))]),
        ),
    ];
    for (name, events, fresh) in cases {
        let line = mono_after_the_fade(&events);
        assert!(line.iter().any(|&v| v != 0.0), "{name}");
        assert!(line == mono_after_the_fade(&fresh), "{name}");
    }
}

/// A line through the pitched set, `from` struck at 0 and `to` at 30,000, in `family`.
fn family_line(family: Family, from: u8, to: u8, cuts: &[usize]) -> Vec<f32> {
    let mut e = pitched();
    e.set_family(family);
    let events = [(0, Ev::On(from, 100.0)), (30_000, Ev::On(to, 100.0))];
    play(&mut e, &events, 40_000, cuts)[0].clone()
}

/// The lowest 2 ms level from just before the slur at 30,000 to 100 ms after it.
fn trough(x: &[f32]) -> f64 {
    (30_000 - 480..30_000 + 4_800)
        .step_by(48)
        .map(|i| db(&x[i..i + 96]))
        .fold(f64::MAX, f64::min)
}

#[test]
fn a_family_transition_dips_by_its_figure_over_the_plain_slur_and_never_clicks() {
    use Family::{Saxophone as S, Trumpet as T};
    // The dip beyond the plain slur's is the one the transition draws for these keys (the key
    // change 0.8 + 0.4 per semitone up to 4, the flip 3, the break 4, a passing partial 6, each
    // times 0.85 to 1.15), within 0.8 dB, or 1.5 dB under a staircase of passing partials: no
    // glide runs here, so a transition has its shortest length and reads a little shallow.
    let law = Law::new(&set(0.0), f64::from(RATE));
    for (family, from, to) in [
        (S, 48, 49),
        (S, 48, 55),
        (S, 55, 48),
        (T, 55, 62),
        (T, 58, 59),
        (T, 55, 67),
    ] {
        let transition = Transition::new(family, from, to, 0, 0, &law);
        let (drawn, tolerance) = (
            transition.dip_db,
            if transition.steps() { 1.5 } else { 0.8 },
        );
        let plain = family_line(Family::Plain, from, to, &[256]);
        let x = family_line(family, from, to, &[256]);
        let extra = trough(&plain) - trough(&x);
        eprintln!("{family:?} {from} -> {to}: {extra:.2} dB of {drawn:.2}");
        assert!(
            (extra - drawn).abs() < tolerance,
            "{family:?} {from} -> {to}: {extra} dB of {drawn}"
        );
        assert_no_steps(&x[28_000..], &format!("{family:?} {from} -> {to}"));
    }
}

#[test]
fn a_detached_note_never_gets_a_transition() {
    // The first key is let go before the second is struck, so there is no slur.
    let events = [
        (0, Ev::On(55, 100.0)),
        (20_000, Ev::Off(55)),
        (30_000, Ev::On(67, 100.0)),
    ];
    let run = |family| {
        let mut e = pitched();
        e.set_family(family);
        play(&mut e, &events, 40_000, &[256])
    };
    let plain = run(Family::Plain);
    assert!(plain[0].iter().any(|&v| v != 0.0));
    for family in [Family::Saxophone, Family::Trumpet] {
        assert!(run(family) == plain, "{family:?}");
    }
}

#[test]
fn transitions_render_the_same_bits_however_the_block_is_cut() {
    for (family, from, to) in [
        (Family::Saxophone, 48, 55),
        (Family::Trumpet, 55, 67),
        (Family::Trumpet, 58, 59),
        (Family::Trombone, 48, 55),
    ] {
        let whole = family_line(family, from, to, &[40_000]);
        for cuts in [&[1][..], &[32], &[31], &[7, 64, 33, 250, 31]] {
            assert!(
                family_line(family, from, to, cuts) == whole,
                "{family:?} {cuts:?}"
            );
        }
    }
}

const COLOUR_RATE: u32 = 44_000;

/// Roots at 220, 440 and 880 Hz (periods of whole frames at 44 kHz) whose overtones follow one
/// fixed bump at 1.1 kHz, so where the energy sits in Hz is the colour a pitch move may not shift.
fn formant_set() -> Arc<SoundSet> {
    let periods = [(57u8, 200usize), (69, 100), (81, 50)];
    let roots = periods.map(|(midi, period)| (midi, period, 0, [-24.0, -12.0]));
    let mut set = Arc::into_inner(set_at(COLOUR_RATE, 0.0, roots)).expect("one owner");
    for (root, (_, period)) in set.roots.iter_mut().zip(periods) {
        let x: Vec<i16> = (0..LOOP.1 as usize)
            .map(|i| {
                let t = std::f32::consts::TAU * (i % period) as f32 / period as f32;
                let bump = |k: f32| {
                    let hz = k * COLOUR_RATE as f32 / period as f32;
                    (-((hz / 220.0 - 5.0) / 1.5).powi(2)).exp()
                };
                let tone: f32 = (1..=12)
                    .map(|k| bump(k as f32) * (k as f32 * t).sin())
                    .sum();
                (tone * (i as f32 / RAMP as f32).min(1.0) * 6_000.0) as i16
            })
            .collect();
        let audio = Arc::new(Audio {
            channels: 1,
            frames: x.len(),
            samples: x.into(),
        });
        root.samples
            .iter_mut()
            .for_each(|s| s.audio = audio.clone());
    }
    Arc::new(set)
}

fn colour_engine(family: Family) -> Engine {
    let mut e = Engine::new(formant_set(), f64::from(COLOUR_RATE));
    e.set_play(Play::MonoGlide);
    e.set_glide_secs(0.06);
    e.set_family(family);
    e
}

/// The power-weighted mean frequency of `x` (Hann window).
fn centroid(x: &[f32]) -> f64 {
    let n = x.len();
    let bin = |b: usize| {
        let at = |f: fn(f64) -> f64| {
            let w = |i: usize| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            (0..n)
                .map(|i| {
                    f64::from(x[i]) * w(i) * f(std::f64::consts::TAU * (b * i) as f64 / n as f64)
                })
                .sum::<f64>()
        };
        at(f64::sin).hypot(at(f64::cos)).powi(2)
    };
    let power: Vec<f64> = (1..n / 2).map(bin).collect();
    let total: f64 = power.iter().sum();
    let weighted: f64 = power
        .iter()
        .enumerate()
        .map(|(b, p)| (b + 1) as f64 * p)
        .sum();
    weighted / total * f64::from(COLOUR_RATE) / n as f64
}

#[test]
fn a_glide_dips_at_most_2_5_db_at_the_shipped_default_and_at_the_longest() {
    for (from, to, glide) in [
        (62, 69, 0.015),
        (69, 62, 0.015),
        (62, 69, 0.06),
        (69, 62, 0.06),
    ] {
        let mut e = colour_engine(Family::Plain);
        e.set_glide_secs(glide);
        let events = [(0, Ev::On(from, 100.0)), (20_000, Ev::On(to, 100.0))];
        let x = play(&mut e, &events, 36_000, &[256])[0].clone();
        let dip = dip(&x, 20_000, 1);
        assert!(dip < 2.5, "{from} -> {to} glide {glide}: {dip} dB");
    }
}

#[test]
fn a_glide_keeps_the_old_notes_centroid_through_a_fifth() {
    // The old note's last 10 ms of the glide against its steady 10 ms before the slur.
    for (from, to) in [(62, 69), (69, 62)] {
        let events = [(0, Ev::On(from, 100.0)), (20_000, Ev::On(to, 100.0))];
        let x = play(&mut colour_engine(Family::Plain), &events, 26_000, &[256])[0].clone();
        let moved = centroid(&x[22_100..22_540]) / centroid(&x[18_000..18_440]);
        assert!(
            (moved - 1.0).abs() < 0.1,
            "{from} -> {to}: coloured {moved}"
        );
        assert_no_steps(&x[19_000..], &format!("{from} -> {to}"));
    }
}

#[test]
fn colour_slurs_render_the_same_bits_however_the_block_is_cut_and_never_click() {
    // A slur, a return to the key still held and a slur to a third key struck mid-glide, with the
    // family transitions on top (one trumpet, one saxophone).
    for (family, from, to) in [(Family::Trumpet, 62, 69), (Family::Saxophone, 60, 67)] {
        let events = [
            (0, Ev::On(from, 100.0)),
            (12_000, Ev::On(to, 100.0)),
            (12_000, Ev::Off(from)),
            (20_000, Ev::On(from, 90.0)),
            (21_000, Ev::On(to + 2, 90.0)),
            (30_000, Ev::Off(to + 2)),
        ];
        let run =
            |cuts: &[usize]| play(&mut colour_engine(family), &events, 40_000, cuts)[0].clone();
        let whole = run(&[40_000]);
        assert_no_steps(&whole, &format!("{family:?}"));
        for cuts in [&[1][..], &[32], &[31], &[7, 64, 33, 250, 31]] {
            assert!(run(cuts) == whole, "{family:?} {cuts:?}");
        }
    }
}

#[test]
fn a_key_tapped_during_a_colour_glide_leaves_the_held_key_sounding() {
    // 62 held, 69 tapped for 1,000 frames (less than the 2,640-frame glide): the line returns.
    let events = [
        (0, Ev::On(62, 100.0)),
        (12_000, Ev::On(69, 100.0)),
        (13_000, Ev::Off(69)),
    ];
    let x = play(&mut colour_engine(Family::Plain), &events, 24_000, &[256])[0].clone();
    let (before, after) = (db(&x[10_000..11_000]), db(&x[20_000..22_000]));
    assert!(after > before - 6.0, "{before} dB then {after} dB");
}

#[test]
fn striking_the_old_key_again_mid_glide_attacks_and_the_glide_end_leaves_it_alone() {
    // 62 held, 69 struck at 12,000, 62 struck again at 12,500: the new attack runs on, so once the
    // old note is gone (88 frames) the glide's length, which sets when the glide would end, is
    // irrelevant to what sounds.
    let events = [
        (0, Ev::On(62, 100.0)),
        (12_000, Ev::On(69, 100.0)),
        (12_500, Ev::On(62, 100.0)),
    ];
    let run = |glide| {
        let mut e = colour_engine(Family::Plain);
        e.set_glide_secs(glide);
        play(&mut e, &events, 24_000, &[256])[0][12_800..].to_vec()
    };
    assert!(run(0.06) == run(0.05));
}

#[test]
fn letting_go_of_the_old_key_mid_glide_does_not_restart_the_slur() {
    // The glide ends at 14,640 whenever the old key is let go within it.
    let run = |off: usize| {
        let events = [
            (0, Ev::On(62, 100.0)),
            (12_000, Ev::On(69, 100.0)),
            (off, Ev::Off(62)),
        ];
        play(&mut colour_engine(Family::Plain), &events, 24_000, &[256])[0].clone()
    };
    assert!(run(12_500) == run(13_500));
}

#[test]
fn a_family_transition_still_shows_over_the_default_glide() {
    // Note for Bram's ear, not an assertion: at the shipped 15 ms glide on the formant set the
    // glide carries the old note, so a transition shows about half the dip it draws (here sax
    // 62 -> 63 0.16 of 1.03 dB, trumpet 64 -> 65 3.07 of 4.24); the reading moves by up to 1 dB
    // with where the slur lands.
    for (family, from, to) in [(Family::Saxophone, 62, 63), (Family::Trumpet, 64, 65)] {
        let line = |family| {
            let mut e = colour_engine(family);
            e.set_glide_secs(0.015);
            let events = [(0, Ev::On(from, 100.0)), (30_000, Ev::On(to, 100.0))];
            play(&mut e, &events, 40_000, &[256])[0].clone()
        };
        let extra = trough(&line(Family::Plain)) - trough(&line(family));
        assert!(extra > 0.0, "{family:?}: {extra} dB");
    }
}

#[test]
fn a_trombones_change_of_position_never_glides() {
    let run = |glide| {
        let mut e = colour_engine(Family::Trombone);
        e.set_glide_secs(glide);
        let events = [(0, Ev::On(62, 100.0)), (12_000, Ev::On(64, 100.0))];
        play(&mut e, &events, 24_000, &[256])[0].clone()
    };
    assert!(run(0.06) == run(0.0));
}

#[test]
fn a_slur_that_jumps_ends_the_glide_still_running_and_strikes_once() {
    // (family, the keys): a lip slur that glides, then before its end a third key the line
    // jumps to (a trombone's other position, a trumpet's passing partials).
    for (family, keys) in [
        (Family::Trombone, [58, 62, 64]),
        (Family::Trumpet, [58, 65, 74]),
    ] {
        let mut e = colour_engine(family);
        let events = [
            (0, Ev::On(keys[0], 100.0)),
            (12_000, Ev::On(keys[1], 100.0)),
            (13_000, Ev::On(keys[2], 100.0)),
        ];
        let x = play(&mut e, &events, 26_000, &[256])[0].clone();
        let steady = db(&x[22_000..24_000]);
        let lowest = (13_000..20_000)
            .step_by(96)
            .map(|i| db(&x[i..i + WINDOW]))
            .fold(f64::MAX, f64::min);
        assert!(
            lowest > steady - 10.0,
            "{family:?}: {lowest} of {steady} dB"
        );
    }
}

#[test]
fn the_equal_power_fade_ends_without_a_step_and_keeps_the_power() {
    // The first frame of a 40 ms fade at 44.1 kHz; the square root would be at 42 frames' worth.
    let step = 1.0 / 1_764.0;
    assert!(equal_power(step) < 5.0 * step, "{}", equal_power(step));
    for x in [0.0, 0.1, 0.25, 0.5] {
        let power = equal_power(x).powi(2) + equal_power(1.0 - x).powi(2);
        assert!((power - 1.0).abs() < 1e-6, "{x}: {power}");
    }
}

#[test]
fn the_phase_search_picks_the_place_that_reading_every_point_picks_on_every_set() {
    for dir in std::fs::read_dir("../../plugins/slimphonic_winds/sounds").expect("sets") {
        let set = SoundSet::load(&dir.expect("a set").path()).expect("the set loads");
        for (root, r) in set.roots.iter().enumerate() {
            let rate = f64::from(set.sample_rate) / 48_000.0;
            let period = 1.1 * 48_000.0 / (440.0 * ((f64::from(r.midi) - 69.0) / 12.0).exp2());
            let start = r.samples[0].loop_points.map_or(0.0, |l| l.start as f64);
            let read = |take: usize, x: f64| {
                let src = r.samples[take].source(0);
                cubic_interpolate_at(&src, x.floor() as i64, (x - x.floor()) as f32, None)
            };
            let reference = std::array::from_fn(|j| read(1, start + 17.3 + j as f64 * 3.0 * rate));
            let score = |k: f64| {
                let (mut dot, mut energy) = (0.0f32, 1e-9f32);
                for (j, x) in reference.iter().enumerate() {
                    let v = read(0, start + (k + j as f64 * 3.0) * rate);
                    (dot, energy) = (dot + x * v, energy + v * v);
                }
                dot / energy.sqrt()
            };
            let best = |a: f64, b: f64| if score(b) >= score(a) { b } else { a };
            let steps = (period / 4.0).ceil() as usize;
            let coarse = (0..steps).map(|i| i as f64 * 4.0).fold(0.0, best);
            let near = (-3..=3).map(|d| (coarse + f64::from(d)).max(0.0));
            let fine = near.reduce(best).expect("seven places");
            let picked = Voice::align(&reference, &set, root, rate, period).0;
            assert_eq!(picked, start + fine * rate, "{} {}", set.name, r.midi);
        }
    }
}

/// `pitched`'s tones on roots near enough to each other for a section, at step `players`.
fn section(players: usize, play: Play) -> Engine {
    let roots = [(48, 96), (51, 80), (55, 64), (60, 48), (67, 32)];
    let roots = roots.map(|(midi, period)| (midi, period, 0, [-24.0, -12.0]));
    let mut e = Engine::new(set_of(0.3, roots), f64::from(RATE));
    e.set_play(play);
    e.set_section(players);
    e
}

#[test]
fn a_section_plays_its_own_root_and_two_neighbours_then_a_double_of_each() {
    let roots = |midis: &[u8]| {
        let root = |&m: &u8| (m, PERIOD, 0, LEVELS[0]);
        set_of(0.0, midis.iter().map(root).collect::<Vec<_>>())
    };
    let four = roots(&[48, 52, 55, 60]);
    let pair = roots(&[48, 55]);
    // The horn's top: a neighbour more than 9 semitones from the key is left out.
    let horn = roots(&[57, 60, 74, 77]);
    // (.., the roots at step 3, the player beside the first at step 2: the nearer, the lower at a tie)
    for (set, key, expected, second) in [
        (&four, 56, [Some(2), Some(1), Some(3)], 1),
        (&four, 54, [Some(2), Some(1), Some(3)], 1),
        (&four, 57, [Some(2), Some(1), Some(3)], 2),
        (&four, 48, [Some(0), Some(1), Some(2)], 1),
        (&four, 60, [Some(3), Some(1), Some(2)], 2),
        (&pair, 48, [Some(0), Some(1), None], 1),
        (&pair, 55, [Some(1), Some(0), None], 1),
        (&horn, 65, [Some(1), Some(0), Some(2)], 1),
        (&horn, 77, [Some(3), Some(2), None], 1),
    ] {
        let players = [0, 1, 2, 3, 4, 5];
        let plan = section_plan(set, f64::from(RATE))[key].map(|p| p.map(|p| p.root));
        // A double plays its original's recording, and goes with it.
        assert_eq!(plan, players.map(|p| expected[p % 3]), "{key}");
        let mut e = Engine::new(set.clone(), f64::from(RATE));
        for step in 1..=6 {
            e.set_section(step);
            let played = players.map(|p| e.part(key as u8, p).map(|(root, _)| root));
            let plays = |p| {
                if step == 2 {
                    p == 0 || p == second
                } else {
                    p < step
                }
            };
            let wanted = players.map(|p| plan[p].filter(|_| plays(p)));
            assert_eq!(played, wanted, "{key} at step {step}");
        }
    }
}

#[test]
fn a_section_is_balanced_and_wider_at_every_step_and_balanced_with_a_neighbour_missing() {
    // The key's other neighbour lies too far, so steps 3 to 6 have two to four players there.
    let missing = [48, 55, 75].map(|m| (m, PERIOD, 0, LEVELS[0]));
    let mut width = f64::NEG_INFINITY;
    for step in 1..=6 {
        for (full, mut e) in [
            (true, section(1, Play::Chords)),
            (false, Engine::new(set_of(0.0, missing), f64::from(RATE))),
        ] {
            e.set_section(step);
            let [l, r] = play(&mut e, &[(0, Ev::On(55, 40.0))], 400_000, &[256]);
            // Over many beats: a side player with none opposite would lean 1.5 dB.
            let lean = db(&l[20_000..]) - db(&r[20_000..]);
            assert!(lean.abs() < 0.5, "step {step}: {lean} dB");
            if full && step > 1 {
                let side: Vec<_> = l.iter().zip(&r).map(|(l, r)| l - r).collect();
                let wider = db(&side[20_000..]);
                assert!(wider > width, "step {step}: {wider} after {width} dB");
                width = wider;
            }
        }
    }
}

#[test]
fn a_sections_added_players_enter_10_to_30_ms_after_the_first_the_same_in_every_render() {
    let events = [(777, Ev::On(60, 100.0))];
    let render = |step, cuts: &[usize]| {
        let mut e = section(step, Play::Chords);
        play(&mut e, &events, 9_000, cuts)
    };
    let one = render(1, &[256]);
    // (the step, the first player's left gain, its share of the power taken)
    for (step, gain) in [(2, 1.0776), (3, 1.0), (4, 1.0776), (5, 1.0), (6, 1.0617)] {
        let first = gain * (1.0 / step as f32).sqrt();
        let more = render(step, &[256]);
        assert!(more[0][..777].iter().all(|&v| v == 0.0) && more[0][778] != 0.0);
        // The first player alone until the next one enters.
        let added = |i: &usize| (more[0][*i] - one[0][*i] * first).abs() > 1e-6;
        let entry = (777..9_000).find(added).expect("an added player") - 777;
        assert!((480..=1_440).contains(&entry), "{step}: {entry} frames");
        assert!(render(step, &[7, 64, 33, 250, 31]) == more);
    }
}

#[test]
fn whatever_ends_or_moves_a_section_note_acts_on_every_player() {
    use Ev::{Choke, Off, On};
    let held = (0, On(48, 100.0));
    // (what ends it, the frame all is silent from): before the added players' entry too.
    for (end, silent) in [
        ((6_000, Off(48)), 25_894),
        ((300, Off(48)), 20_194),
        ((6_000, Choke(48)), 6_090),
    ] {
        let mut e = section(6, Play::Chords);
        play(&mut e, &[held, end], silent + 100, &[256]);
        assert!(e.is_silent(), "{end:?}");
    }
    for line in [Play::Mono, Play::MonoGlide] {
        let mut e = section(6, line);
        e.set_glide_secs(0.02);
        play(&mut e, &[held, (6_000, On(60, 100.0))], 12_000, &[256]);
        assert!(!e.is_sounding(48) && e.is_sounding(60), "{line:?}");
    }
    // A player the old note lacked slurs in with the rest at once; the first alone is centred.
    let mut e = section(1, Play::MonoGlide);
    play(&mut e, &[held], 6_000, &[256]);
    e.set_section(3);
    let [l, r] = play(&mut e, &[(0, On(60, 100.0))], 400, &[256]);
    assert!(l != r);
    // The seventeenth note takes one note, whole.
    let mut e = section(6, Play::Chords);
    let note = |k: u8| (0, On(k, 20.0 + 5.0 * f64::from(k - 48)));
    let notes: Vec<_> = (48..65).map(note).collect();
    play(&mut e, &notes, 3_000, &[256]);
    assert!(!e.is_sounding(48) && (49..65).all(|k| e.is_sounding(k)));
}

#[test]
fn a_section_note_is_as_loud_as_one_player_whatever_its_roots_levels() {
    // Equal roots, then two whose soft takes are 6 dB apart.
    let uneven = || [(48, PERIOD, 0, LEVELS[0]), (55, PERIOD, 0, LEVELS[1])];
    let sets: [&dyn Fn() -> Engine; 2] = [&|| section(1, Play::Chords), &|| {
        Engine::new(set_of(0.0, uneven()), f64::from(RATE))
    }];
    for (set, key) in [(0, 48), (0, 57), (0, 67), (1, 48), (1, 55)] {
        let [one, more @ ..] = [1, 2, 3, 4, 5, 6].map(|players| {
            let mut e = sets[set]();
            e.set_section(players);
            // A double beats slowly with its original: a long note.
            let [l, r] = play(&mut e, &[(0, Ev::On(key, 40.0))], 800_000, &[256]);
            db(&[&l[20_000..], &r[20_000..]].concat())
        });
        for more in more {
            assert!((more - one).abs() < 1.5, "{set} {key}: {more}, {one} dB");
        }
    }
}

#[test]
fn a_slur_whose_neighbour_changes_sides_goes_on_with_the_old_players_beat() {
    // Step 2's added player is the root above for 52 and the one below for 54. Low notes at about
    // their keys' pitch, so a beat takes a second or more.
    let roots = [(48, 400), (51, 300), (55, 240), (60, 200)];
    let roots = roots.map(|(midi, period)| (midi, period, 0, [-24.0, -12.0]));
    let set = set_of(0.0, roots);
    let level = |x: &[f32], at: usize| db(&x[at..at + 2_400]);
    for glide in [0.0, 0.02] {
        let render = |events: &[(usize, Ev)]| {
            let mut e = Engine::new(set.clone(), f64::from(RATE));
            e.set_play(Play::MonoGlide);
            e.set_section(2);
            e.set_glide_secs(glide);
            let [left, _] = play(&mut e, events, 150_000, &[256]);
            left
        };
        let on = (0, Ev::On(52, 100.0));
        let held = render(&[on]);
        let by_level = |a: &usize, b: &usize| level(&held, *a).total_cmp(&level(&held, *b));
        let windows = || (20_000..120_000).step_by(480);
        // Slurred where the two players cancel most: a pair entering in phase would be at its peak.
        let quiet = windows().min_by(by_level).expect("a beat");
        let peak = level(&held, windows().max_by(by_level).expect("a beat"));
        let slurred = render(&[on, (quiet, Ev::On(54, 100.0))]);
        let after = level(&slurred, quiet + 3_600);
        assert!(after < peak - 6.0, "glide {glide}: {after}, {peak} dB");
    }
}

#[test]
fn glide_is_capped_at_60_ms() {
    let mut law = Law::new(&set(0.0), f64::from(RATE));
    law.set_glide_secs(0.06);
    let cap = law.glide_cells_frames();
    law.set_glide_secs(0.5);
    assert_eq!((law.glide_cells_frames(), cap), (cap, 2_880));
}
