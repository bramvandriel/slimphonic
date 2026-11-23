//! A note's own pan, tuning, pressure and brightness on the engine: neutral values change
//! nothing (bit for bit), each kind lands on its frame, reaches every voice of the note it
//! addresses (a blend pair's, the unison's) and only the newest note of a key, holds through the
//! release, and no block cut shows. The pan tests read the right channel with Resonance and
//! Mechanics at their default 0 and Width at its default 1, so only the voices sound and the
//! side stage leaves a hard-left note exactly left.

use crate::test_support::{load_layers, partials, render, ToneSet};
use crate::{Caps, Engine, SetKind, SoundSet};
use note_expression::Kind;
use std::sync::Arc;

const RATE: u32 = 48_000;
/// The expression frame of the "from here on" tests.
const AT: usize = 1500;
/// A hard-left pan has settled this many frames after its event (5 ms is 240).
const RAMP: usize = 300;
const TOTAL: usize = 12_000;

/// A stereo set like the grand's shape: roots a minor third apart, two layers centred at 30 and
/// 60, every file the same 220 Hz tone, so a note between the layers blends two voices and a
/// grand note gets its unison.
fn grand() -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, 2, 4, 2);
    tones.hz = Some(220.0);
    tones.load(|m| {
        for (r, root) in m.roots.iter_mut().enumerate() {
            root.midi = 36 + 3 * r as u8;
        }
    })
}

fn mono() -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, 1, 4, 2);
    tones.hz = Some(220.0);
    tones.load(|_| {})
}

fn electric() -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, 1, 4, 2);
    tones.hz = Some(220.0);
    tones.load(|m| m.kind = SetKind::Electric)
}

fn engine(set: &Arc<SoundSet>) -> Engine {
    let caps = Caps {
        polyphony: 16,
        unison: true,
        variation: false,
    };
    Engine::new(set.clone(), caps, f64::from(RATE))
}

#[derive(Clone, Copy)]
enum Ev {
    On(u8, f64),
    Off(u8),
    Pedal(f64),
    Express(u8, Kind, f64),
    /// Width, set at the start of the block that holds the frame.
    Width(f64),
}

/// `events` at their frames, rendered in blocks cut at `cuts` (the rest in one last block): each
/// block's events are given to the engine, at their offsets, before it renders.
fn play(set: &Arc<SoundSet>, events: &[(usize, Ev)], cuts: &[usize]) -> (Vec<f32>, Vec<f32>) {
    let mut engine = engine(set);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let mut start = 0;
    for end in cuts.iter().copied().chain([TOTAL]) {
        for &(frame, ev) in events.iter().filter(|(f, _)| (start..end).contains(f)) {
            let at = frame - start;
            match ev {
                Ev::On(key, velocity) => engine.note_on(key, velocity, at),
                Ev::Off(key) => engine.note_off(key, 0.0, at),
                Ev::Pedal(value) => engine.set_pedal(value, at),
                Ev::Express(key, kind, value) => engine.express(key, kind, value, at),
                Ev::Width(width) => engine.set_width(width),
            }
        }
        let (l, r) = render(&mut engine, end - start);
        left.extend(l);
        right.extend(r);
        start = end;
    }
    (left, right)
}

fn on_pan_off(key: u8, velocity: f64, extra: &[(usize, Ev)]) -> Vec<(usize, Ev)> {
    let mut events = vec![(0, Ev::On(key, velocity))];
    events.extend_from_slice(extra);
    events
}

const NEUTRAL: [(Kind, f64); 4] = [
    (Kind::Pan, 0.5),
    (Kind::Tuning, 0.0),
    (Kind::Pressure, 0.0),
    (Kind::Brightness, 0.5),
];

const KINDS: [(Kind, f64); 4] = [
    (Kind::Pan, 0.0),
    (Kind::Tuning, 5.0),
    (Kind::Pressure, 1.0),
    (Kind::Brightness, 1.0),
];

#[test]
fn neutral_values_sent_explicitly_render_bit_for_bit_as_none() {
    for set in [grand(), mono(), electric()] {
        // Velocity 45 sits between the layers: a blend pair (and a unison on the stereo set).
        let plain = play(&set, &on_pan_off(37, 45.0, &[]), &[]);
        for at in [0, AT] {
            let sent: Vec<_> = NEUTRAL
                .iter()
                .map(|&(kind, value)| (at, Ev::Express(37, kind, value)))
                .collect();
            let got = play(&set, &on_pan_off(37, 45.0, &sent), &[]);
            assert!(
                got == plain,
                "neutral values at frame {at} changed the output"
            );
        }
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before() {
    let set = grand();
    let plain = play(&set, &on_pan_off(37, 45.0, &[]), &[]);
    for (kind, value) in KINDS {
        let got = play(
            &set,
            &on_pan_off(37, 45.0, &[(AT, Ev::Express(37, kind, value))]),
            &[],
        );
        assert!(
            got.0[..AT] == plain.0[..AT] && got.1[..AT] == plain.1[..AT],
            "{kind:?} before its frame"
        );
        assert!(
            got.0[AT..] != plain.0[AT..] || got.1[AT..] != plain.1[AT..],
            "{kind:?} after its frame"
        );
    }
}

#[test]
fn pan_hard_left_silences_the_right_after_its_ramp_and_leaves_the_left() {
    let set = grand();
    let plain = play(&set, &on_pan_off(40, 100.0, &[]), &[]);
    let got = play(
        &set,
        &on_pan_off(40, 100.0, &[(AT, Ev::Express(40, Kind::Pan, 0.0))]),
        &[],
    );
    assert!(plain.1[AT + RAMP..].iter().any(|&s| s != 0.0));
    assert!(got.1[AT + RAMP..].iter().all(|&s| s == 0.0));
    let worst = got.0[AT + RAMP..]
        .iter()
        .zip(&plain.0[AT + RAMP..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "the left moved by {worst}");
}

#[test]
fn a_notes_blend_partner_and_unison_voice_take_the_expression_too() {
    let set = grand();
    let mut e = engine(&set);
    e.note_on(37, 45.0, 0);
    assert_eq!(e.blend_pairs(), 1);
    assert_eq!(e.unisons_of(37), 1);
    assert_eq!(e.voices_of(37), 2);
    // Right silent after the ramp means no voice of the note was missed: the partner is
    // sounding through the blend (0.3 s) and the unison reads the channels swapped.
    let got = play(
        &set,
        &on_pan_off(37, 45.0, &[(0, Ev::Express(37, Kind::Pan, 0.0))]),
        &[],
    );
    assert!(got.1[RAMP..].iter().all(|&s| s == 0.0));
    assert!(got.0[RAMP..].iter().any(|&s| s != 0.0));
}

#[test]
fn the_newest_note_on_a_key_takes_the_expression_and_an_older_one_in_its_release_does_not() {
    let set = grand();
    let held = [
        (0, Ev::Pedal(1.0)),
        (0, Ev::On(40, 100.0)),
        (1000, Ev::Off(40)),
    ];
    let both = |extra: &[(usize, Ev)]| {
        let mut events = held.to_vec();
        events.push((2000, Ev::On(40, 100.0)));
        events.extend_from_slice(extra);
        play(&set, &events, &[])
    };
    // The first note rings on under the pedal. Alone, its right channel is the reference.
    let old_alone = play(&set, &held, &[]);
    let panned = both(&[(2000, Ev::Express(40, Kind::Pan, 0.0))]);
    let from = 2000 + RAMP;
    assert!(old_alone.1[from..].iter().any(|&s| s != 0.0));
    let worst = panned.1[from..]
        .iter()
        .zip(&old_alone.1[from..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(
        worst < 1e-5,
        "the right is the old note's alone, differing by {worst}"
    );
}

#[test]
fn an_expression_for_a_key_with_no_note_does_nothing() {
    let set = grand();
    let plain = play(&set, &on_pan_off(40, 100.0, &[]), &[]);
    let got = play(
        &set,
        &on_pan_off(40, 100.0, &[(AT, Ev::Express(41, Kind::Pan, 0.0))]),
        &[],
    );
    assert!(got == plain);
}

#[test]
fn a_value_holds_through_the_release_tail() {
    let set = grand();
    let got = play(
        &set,
        &on_pan_off(
            40,
            100.0,
            &[(AT, Ev::Express(40, Kind::Pan, 0.0)), (3000, Ev::Off(40))],
        ),
        &[],
    );
    assert!(got.0[3300..].iter().any(|&s| s != 0.0), "the tail sounds");
    assert!(got.1[AT + RAMP..].iter().all(|&s| s == 0.0));
}

#[test]
fn tuning_twelve_semitones_at_the_note_on_plays_an_octave_up() {
    let set = mono();
    let crossings = |x: &[f32]| x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    let plain = play(&set, &on_pan_off(40, 100.0, &[]), &[]);
    let up = play(
        &set,
        &on_pan_off(40, 100.0, &[(0, Ev::Express(40, Kind::Tuning, 12.0))]),
        &[],
    );
    // 0.1 s of a 220 Hz tone: 22 rising crossings; an octave up, 44.
    let (a, b) = (crossings(&plain.0[..4800]), crossings(&up.0[..4800]));
    assert!(matches!(a, 21..=23), "{a} crossings");
    assert!(matches!(b, 43..=45), "{b} crossings");
}

#[test]
fn blocks_cut_anywhere_render_the_same_samples_with_expressions_in_them() {
    let set = grand();
    let events = [
        (0, Ev::On(37, 45.0)),
        (AT, Ev::Express(37, Kind::Pan, 0.2)),
        (AT, Ev::Express(37, Kind::Brightness, 0.9)),
        (AT + 7, Ev::Express(37, Kind::Pressure, 0.6)),
        (2600, Ev::On(44, 90.0)),
        (2600, Ev::Express(44, Kind::Tuning, -3.0)),
        (2601, Ev::Express(44, Kind::Pan, 1.0)),
        (4000, Ev::Off(37)),
        (4100, Ev::Express(37, Kind::Brightness, 0.1)),
    ];
    let whole = play(&set, &events, &[]);
    for cuts in [
        vec![AT],
        vec![AT - 1, AT],
        vec![AT + 1, 2600, 2601],
        vec![1, 7, 333, 2599, 4100, 9999],
        vec![4001, 4100, 4101],
    ] {
        assert!(play(&set, &events, &cuts) == whole, "cuts {cuts:?} differ");
    }
}

#[test]
fn dense_expression_events_allocate_nothing() {
    let mut engine = engine(&grand());
    let (mut left, mut right) = (vec![0.0; 512], vec![0.0; 512]);
    engine.note_on(37, 45.0, 0);
    engine.render(&mut left, &mut right);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for round in 0..8 {
        // More than the engine's queue holds: the rest is dropped.
        for i in 0..2000 {
            let (kind, value) = KINDS[i % 4];
            engine.express(37, kind, value * (i % 7) as f64 / 7.0, i * 512 / 2000);
        }
        engine.note_on(40 + round, 70.0, 3);
        engine.render(&mut left, &mut right);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

#[test]
fn brightness_leaving_neutral_again_starts_from_a_clear_filter() {
    // Velocity 30 is a layer's centre, where the voice's own tilt is 0.
    let set = mono();
    let at = |frame, value| (frame, Ev::Express(40, Kind::Brightness, value));
    // Up, back to neutral (settled by 3300), up again; against up once at the second frame. From
    // the first excursion's landing on, the voice itself is untouched, so the two renders only
    // differ if the filter kept what it held.
    let twice = play(
        &set,
        &on_pan_off(40, 30.0, &[at(AT, 1.0), at(3000, 0.5), at(6000, 1.0)]),
        &[],
    );
    let once = play(&set, &on_pan_off(40, 30.0, &[at(6000, 1.0)]), &[]);
    assert!(twice.0[3400..] == once.0[3400..], "left");
    assert!(twice.1[3400..] == once.1[3400..], "right");
    assert!(
        twice.0[AT..3000] != once.0[AT..3000],
        "the first excursion sounds"
    );
}

#[test]
fn an_expression_does_not_land_on_a_note_stolen_and_fading() {
    let set = mono();
    let caps = Caps {
        polyphony: 3,
        unison: false,
        variation: false,
    };
    let run = |express: bool| {
        let mut engine = Engine::new(set.clone(), caps, f64::from(RATE));
        for (key, velocity) in [(40, 100.0), (41, 30.0), (42, 100.0)] {
            engine.note_on(key, velocity, 0);
        }
        render(&mut engine, 100);
        // The quietest note (41) is stolen and fades over the next frames.
        engine.note_on(43, 100.0, 0);
        if express {
            engine.express(41, Kind::Tuning, 12.0, 0);
        }
        render(&mut engine, 500)
    };
    assert!(
        run(true) == run(false),
        "the fading note kept its own pitch"
    );
}

#[test]
fn an_expression_for_a_stolen_newest_note_does_not_land_on_the_older_released_one() {
    let set = mono();
    let caps = Caps {
        polyphony: 3,
        unison: false,
        variation: false,
    };
    let run = |express: bool| {
        let mut engine = Engine::new(set.clone(), caps, f64::from(RATE));
        engine.set_pedal(1.0, 0);
        // Note A is held by the pedal after its key-up, note B (quiet) is the newest of the key.
        engine.note_on(40, 100.0, 0);
        render(&mut engine, 100);
        engine.note_off(40, 64.0, 0);
        render(&mut engine, 100);
        engine.note_on(40, 30.0, 0);
        engine.note_on(42, 100.0, 0);
        render(&mut engine, 100);
        // B, the quietest, is stolen and fades.
        engine.note_on(43, 100.0, 0);
        if express {
            engine.express(40, Kind::Pan, 0.0, 0);
        }
        render(&mut engine, 500)
    };
    assert!(run(true) == run(false), "the older note took the pan");
}

#[test]
fn a_tuning_change_in_the_middle_of_a_note_renders_the_same_whole_and_cut() {
    let set = mono();
    let events = [
        (0, Ev::On(40, 100.0)),
        (AT, Ev::Express(40, Kind::Tuning, 7.0)),
        (3000, Ev::Express(40, Kind::Tuning, -5.0)),
    ];
    let whole = play(&set, &events, &[]);
    for cuts in [
        vec![AT],
        vec![AT - 1, AT + 1],
        vec![1, 2999, 3000, 3001, 8000],
    ] {
        assert!(play(&set, &events, &cuts) == whole, "cuts {cuts:?} differ");
    }
    let plain = play(&set, &[(0, Ev::On(40, 100.0))], &[]);
    assert!(whole.0[AT..] != plain.0[AT..], "the tuning sounds");
}

#[test]
fn tuning_far_up_on_a_note_played_to_its_samples_end_stays_in_range() {
    // 16 times the speed reaches a 0.5 s file's end in about 31 ms and loops it many times
    // over the run.
    for looped in [true, false] {
        let mut tones = ToneSet::new(RATE, 1, 4, 2);
        tones.hz = Some(220.0);
        tones.looped = looped;
        let set = tones.load(|_| {});
        let events = [
            (0, Ev::On(40, 100.0)),
            (0, Ev::Express(40, Kind::Tuning, 48.0)),
        ];
        let (left, right) = play(&set, &events, &[4000, 4001]);
        assert!(
            left.iter().chain(&right).all(|s| s.is_finite()),
            "looped {looped}"
        );
        assert!(left.iter().any(|&s| s != 0.0), "looped {looped}: it sounds");
    }
}

#[test]
fn a_voice_tilt_and_brightness_multiply_in_the_high_frequency_gain() {
    // Two layers, the second 6 dB brighter at 8 kHz, centred at 30 and 90: a note at 30 has no
    // tilt of its own, one at 60 has some. 100 Hz is the reference (far under
    // the 2 kHz corner, so the shelf leaves it alone), 8 kHz the measure.
    let take = |top: f64, phase: f64| {
        partials(
            RATE as usize,
            RATE,
            &[(100.0, 0.1, phase), (8000.0, 0.1 * top, phase)],
        )
    };
    let set = load_layers(
        RATE,
        &[30, 90],
        &["l0.wav", "l1.wav"],
        vec![take(1.0, 0.0), take(2.0, 1.5)],
    );
    // The 8 kHz amplitude over the 100 Hz one, in dB, over whole cycles of both.
    let high = |velocity: f64, brightness: f64| {
        let events = [
            (0, Ev::On(40, velocity)),
            (0, Ev::Express(40, Kind::Brightness, brightness)),
        ];
        let x = &play(&set, &events, &[]).0[6000..10_800];
        let at = |hz: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, &v) in x.iter().enumerate() {
                let w = std::f64::consts::TAU * hz * n as f64 / f64::from(RATE);
                re += f64::from(v) * w.cos();
                im += f64::from(v) * w.sin();
            }
            re.hypot(im)
        };
        20.0 * (at(8000.0) / at(100.0)).log10()
    };
    let flat = high(30.0, 0.5);
    let tilt = high(60.0, 0.5) - flat;
    let bright = high(30.0, 1.0) - flat;
    let both = high(60.0, 1.0) - flat;
    assert!(
        tilt.abs() > 0.5 && bright > 3.0,
        "tilt {tilt} dB, brightness {bright} dB"
    );
    assert!(
        (both - (tilt + bright)).abs() < 1.0,
        "{both} dB against {tilt} + {bright}"
    );
}

/// Both channels after frame `from`, against another render's, the worst difference.
fn worst_after(a: &(Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>), from: usize) -> f32 {
    [(&a.0, &b.0), (&a.1, &b.1)]
        .iter()
        .flat_map(|(x, y)| x[from..].iter().zip(&y[from..]))
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

fn widest_step(x: &(Vec<f32>, Vec<f32>)) -> f32 {
    [&x.0, &x.1]
        .iter()
        .flat_map(|c| c.windows(2).map(|w| (w[1] - w[0]).abs()))
        .fold(0.0, f32::max)
}

#[test]
fn a_hard_left_note_is_hard_left_at_every_width() {
    let set = grand();
    for width in [0.0, 1.0, 1.3] {
        let got = play(
            &set,
            &[
                (0, Ev::Width(width)),
                (0, Ev::On(40, 100.0)),
                (AT, Ev::Express(40, Kind::Pan, 0.0)),
            ],
            &[],
        );
        assert!(
            got.1[AT + RAMP..].iter().all(|&s| s == 0.0),
            "the right is not silent at Width {width}"
        );
        assert!(
            got.0[AT + RAMP..].iter().any(|&s| s != 0.0),
            "the left is silent at Width {width}"
        );
    }
}

#[test]
fn a_panned_note_keeps_its_width_narrowing() {
    let set = grand();
    let events = |pan: f64| {
        vec![
            (0, Ev::Width(0.0)),
            (0, Ev::On(40, 100.0)),
            (AT, Ev::Express(40, Kind::Pan, pan)),
        ]
    };
    // Settled well after Width's 20 ms glide and the pan's ramp.
    let from = 6000;
    let centred = play(&set, &events(0.5), &[]);
    let left = play(&set, &events(0.0), &[]);
    // At Width 0 the note is its own mono (L = R = mid); hard left keeps that mid on the left.
    assert!(centred.0[from..] == centred.1[from..]);
    let worst = worst_after(
        &(left.0.clone(), vec![0.0; TOTAL]),
        &(centred.0, vec![0.0; TOTAL]),
        from,
    );
    assert!(worst < 1e-6, "the left is off the note's mid by {worst}");
    assert!(left.0[from..].iter().any(|&s| s != 0.0));
}

#[test]
fn pan_returning_to_centre_is_continuous() {
    let set = grand();
    let base = [(0, Ev::Width(1.3)), (0, Ev::On(40, 100.0))];
    let plain = play(&set, &base, &[]);
    let mut events = base.to_vec();
    events.push((AT, Ev::Express(40, Kind::Pan, 0.0)));
    events.push((4000, Ev::Express(40, Kind::Pan, 0.5)));
    let got = play(&set, &events, &[]);
    let (step, plain_step) = (widest_step(&got), widest_step(&plain));
    assert!(
        step < plain_step + 5e-3,
        "a jump of {step} against the unpanned note's {plain_step}"
    );
    let worst = worst_after(&got, &plain, 4000 + RAMP);
    assert!(worst < 1e-6, "{worst} off the never-panned render");
}

#[test]
fn a_panned_note_renders_the_same_under_block_cuts() {
    let set = grand();
    let events = [
        (0, Ev::Width(1.3)),
        (0, Ev::On(40, 100.0)),
        (AT, Ev::Express(40, Kind::Pan, 0.1)),
        (3001, Ev::Express(40, Kind::Pressure, 0.5)),
        (5000, Ev::Express(40, Kind::Pan, 0.5)),
    ];
    let whole = play(&set, &events, &[]);
    let cuts: Vec<usize> = (1..TOTAL / 53).map(|k| k * 53).collect();
    assert!(
        play(&set, &events, &cuts) == whole,
        "cut every 53 frames differs"
    );
}

#[test]
fn an_unpanned_note_beside_a_panned_one_is_unchanged() {
    let set = grand();
    let a = [(0, Ev::Width(1.3)), (0, Ev::On(40, 100.0))];
    let b = [(0, Ev::On(52, 80.0)), (AT, Ev::Express(52, Kind::Pan, 0.0))];
    let both: Vec<_> = a.iter().chain(&b).copied().collect();
    let only_a = play(&set, &a, &[]);
    let only_b = play(&set, &[a[0], b[0], b[1]], &[]);
    let unpanned = play(&set, &[a[0], a[1], b[0]], &[]);
    let got = play(&set, &both, &[]);
    // Before the pan both are on the summed bus: bit for bit the unpanned pair.
    assert!(got.0[..AT] == unpanned.0[..AT] && got.1[..AT] == unpanned.1[..AT]);
    // After it the neighbour is the pair minus the panned note alone, to float rounding of
    // the two sums (the panned note joins after the side stage, so not bit for bit).
    let sum = (
        only_a.0.iter().zip(&only_b.0).map(|(x, y)| x + y).collect(),
        only_a.1.iter().zip(&only_b.1).map(|(x, y)| x + y).collect(),
    );
    let worst = worst_after(&got, &sum, 0);
    assert!(worst < 1e-6, "the pair is {worst} off the two notes alone");
}

#[test]
fn a_pan_back_to_centre_renders_the_same_under_block_cuts() {
    let set = grand();
    for width in [None, Some(1.3)] {
        let mut events = vec![
            (0, Ev::On(40, 100.0)),
            (AT, Ev::Express(40, Kind::Pan, 0.0)),
            (4000, Ev::Express(40, Kind::Pan, 0.5)),
        ];
        if let Some(w) = width {
            events.insert(0, (0, Ev::Width(w)));
        }
        let whole = play(&set, &events, &[]);
        for step in [53, 1] {
            let cuts: Vec<usize> = (1..TOTAL / step).map(|k| k * step).collect();
            assert!(
                play(&set, &events, &cuts) == whole,
                "cuts of {step} differ at Width {width:?}"
            );
        }
    }
}

#[test]
fn a_restarted_voice_starts_in_the_bus_path_again() {
    use crate::voice::{Role, Start, Voice};
    use biquad::BiquadCoeffs;
    use note_expression::NoteExpressions;
    let neutral = NoteExpressions::new(RATE as f32);
    let mut voice = Voice::idle();
    voice.express(Kind::Pan, 0.0);
    voice.classify_cut(true);
    assert!(voice.renders_after_side());
    voice.start(Start {
        pos: 0.0,
        step: 1.0,
        start_in: 0,
        ageing: None,
        damper: 0.0,
        damper_strength: 0.0,
        pedal: 0.0,
        tilt: 0.0,
        high_pass: BiquadCoeffs::first_order(true, 2000.0, RATE as f32),
        pair: None,
        role: Role::Main,
        pan_x: 0.0,
        expressions: neutral,
    });
    assert!(!voice.renders_after_side());
    voice.classify_cut(true);
    assert!(!voice.renders_after_side());
}
