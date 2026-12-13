//! A note's pan, tuning, pressure and brightness on a voice, through the real C ABI: neutral
//! values change nothing, each kind lands on its own frame, tuning moves the whole pitch,
//! brightness is a cutoff move (and nothing with the filter off), a value holds through the
//! release tail, and block cuts do not matter.

use super::plugin_tests::{new_synth, param};
use super::*;
use clap_abi::{
    CLAP_NOTE_EXPRESSION_BRIGHTNESS as BRIGHTNESS, CLAP_NOTE_EXPRESSION_PAN as PAN,
    CLAP_NOTE_EXPRESSION_PRESSURE as PRESSURE, CLAP_NOTE_EXPRESSION_TUNING as TUNING,
};
use clap_test_host::TimedEvent::{Expression, Off, On};
use clap_test_host::{whole_and_split, EventList, TestPlugin, TimedEvent};

const BLOCK: usize = 4096;
const KEY: i16 = 60;
/// The expression frame of the "from here on" tests.
const AT: u32 = 1500;
const LOW_PASS: f64 = 1.0;

fn run(plugin: &TestPlugin, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l, &mut r, events);
    (l, r)
}

/// One block of `patch` with a note on at frame 0 and `events` after it.
fn render(patch: &[TimedEvent], key: i16, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let mut all = patch.to_vec();
    all.push(On(0, key, 1.0));
    all.extend_from_slice(events);
    run(&new_synth(), &all)
}

/// A saw through a low-pass at 1 kHz that follows the key, held.
fn low_pass() -> Vec<TimedEvent> {
    vec![
        param(PARAM_FILTER_TYPE, LOW_PASS),
        param(PARAM_FILTER_CUTOFF, 1000.0),
        param(PARAM_FILTER_KEYTRACK, 100.0),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
    ]
}

const NEUTRAL: [(i32, f64); 4] = [
    (PAN, 0.5),
    (TUNING, 0.0),
    (PRESSURE, 0.0),
    (BRIGHTNESS, 0.5),
];

#[test]
fn neutral_values_sent_explicitly_render_bit_for_bit_as_none() {
    let plain = render(&low_pass(), KEY, &[]);
    for at in [0, AT] {
        let events: Vec<_> = NEUTRAL
            .iter()
            .map(|&(id, value)| Expression(at, KEY, id, value))
            .collect();
        assert_eq!(render(&low_pass(), KEY, &events), plain, "at frame {at}");
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before() {
    let plain = render(&low_pass(), KEY, &[]);
    for (id, value) in [
        (PAN, 0.0),
        (TUNING, 5.0),
        (PRESSURE, 1.0),
        (BRIGHTNESS, 1.0),
    ] {
        let got = render(&low_pass(), KEY, &[Expression(AT, KEY, id, value)]);
        let at = AT as usize;
        assert_eq!(got.0[..at], plain.0[..at], "kind {id} before, left");
        assert_eq!(got.1[..at], plain.1[..at], "kind {id} before, right");
        assert!(
            got.0[at..] != plain.0[at..] || got.1[at..] != plain.1[at..],
            "kind {id} after"
        );
    }
}

#[test]
fn pan_hard_left_silences_the_right_after_its_ramp_and_leaves_the_left() {
    let plain = render(&low_pass(), KEY, &[]);
    let got = render(&low_pass(), KEY, &[Expression(AT, KEY, PAN, 0.0)]);
    let ramp_end = AT as usize + 240;
    assert!(got.1[ramp_end..].iter().all(|&s| s == 0.0));
    assert!(plain.1[ramp_end..].iter().any(|&s| s != 0.0));
    assert_eq!(got.0, plain.0, "the left side is untouched");
}

#[test]
fn tuning_an_octave_up_at_the_note_on_is_the_key_an_octave_higher() {
    let up = render(&low_pass(), KEY + 12, &[]);
    let tuned = render(&low_pass(), KEY, &[Expression(0, KEY, TUNING, 12.0)]);
    assert_eq!(
        tuned, up,
        "the oscillator, the key-tracked filter, all of it"
    );
    assert_ne!(tuned, render(&low_pass(), KEY, &[]));
}

#[test]
fn brightness_moves_the_cutoff_and_does_nothing_with_the_filter_off() {
    let off = [param(osc_env(0, ENV_SUSTAIN), 1.0)];
    let plain = render(&off, KEY, &[]);
    for value in [0.0, 1.0] {
        let got = render(&off, KEY, &[Expression(0, KEY, BRIGHTNESS, value)]);
        assert_eq!(got, plain, "Filter Type Off, brightness {value}");
    }
    let plain = render(&low_pass(), KEY, &[]);
    let energy = |x: &(Vec<f32>, Vec<f32>)| x.0[BLOCK / 2..].iter().map(|s| s * s).sum::<f32>();
    let bright = render(&low_pass(), KEY, &[Expression(0, KEY, BRIGHTNESS, 1.0)]);
    let dark = render(&low_pass(), KEY, &[Expression(0, KEY, BRIGHTNESS, 0.0)]);
    assert!(
        energy(&dark) < energy(&plain) && energy(&plain) < energy(&bright),
        "{} < {} < {}",
        energy(&dark),
        energy(&plain),
        energy(&bright)
    );
}

#[test]
fn a_block_cut_at_an_expression_frame_renders_as_the_whole_block() {
    let mut setup = low_pass();
    setup.push(On(0, KEY, 1.0));
    let events = [
        Expression(70, KEY, PAN, 0.2),
        Expression(90, KEY, BRIGHTNESS, 0.9),
        Expression(111, KEY, PRESSURE, 0.5),
        Expression(130, KEY, TUNING, -3.0),
    ];
    let (whole, split) = whole_and_split(new_synth, &setup, &events);
    assert_eq!(whole, split);
}

#[test]
fn dense_expression_events_allocate_nothing() {
    let plugin = new_synth();
    let events: Vec<TimedEvent> = (0..256)
        .map(|i| {
            let time = (i * 256 / 256) as u32;
            match i % 6 {
                0 => On(time, KEY, 0.8),
                1 => Expression(time, KEY, PAN, (i % 10) as f64 / 10.0),
                2 => Expression(time, KEY, TUNING, (i % 7) as f64 - 3.0),
                3 => Expression(time, KEY, PRESSURE, (i % 5) as f64 / 5.0),
                4 => Expression(time, KEY, BRIGHTNESS, (i % 9) as f64 / 9.0),
                _ => Off(time, KEY),
            }
        })
        .collect();
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let patch = EventList::new(&low_pass());
    plugin.process_events(None, &mut l, &mut r, &patch);
    for _ in 0..4 {
        plugin.process_events(None, &mut l, &mut r, &list);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for _ in 0..8 {
        plugin.process_events(None, &mut l, &mut r, &list);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}

#[test]
fn pressure_swells_by_six_decibels_and_holds_through_the_release_tail() {
    let patch = [
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(osc_env(0, ENV_RELEASE), 60.0),
        param(PARAM_FILTER_TYPE, 0.0),
    ];
    let plain = render(&patch, KEY, &[Off(2000, KEY)]);
    let swelled = render(
        &patch,
        KEY,
        &[Expression(500, KEY, PRESSURE, 1.0), Off(2000, KEY)],
    );
    let swell = 10f32.powf(6.0 / 20.0);
    // Compare the peaks of a window, a saw crossing zero would make a sample ratio noisy.
    let peak = |x: &(Vec<f32>, Vec<f32>), from: usize| {
        x.0[from..from + 200]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    for from in [1500, 2100, 2500] {
        let ratio = peak(&swelled, from) / peak(&plain, from);
        assert!((ratio - swell).abs() < 0.02, "window {from}: {ratio}");
    }
    assert!(
        peak(&plain, 2500) < peak(&plain, 1500) * 0.9,
        "the tail falls"
    );
}

#[test]
fn a_key_only_expression_reaches_the_newest_voice_of_the_key_and_not_one_in_its_release() {
    let patch = [
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(osc_env(0, ENV_RELEASE), 400.0),
    ];
    let first = [On(0, KEY, 1.0), Off(300, KEY)];
    let mut events = patch.to_vec();
    events.extend_from_slice(&first);
    let plain = run(&new_synth(), &events);
    events.extend([On(600, KEY, 1.0), Expression(600, KEY, PAN, 0.0)]);
    let both = run(&new_synth(), &events);
    let after = 600 + 240;
    assert!(plain.1[after..].iter().any(|&s| s.abs() > 0.01), "it rings");
    assert!(both.0[after..]
        .iter()
        .zip(&plain.0[after..])
        .any(|(a, b)| a != b));
    // The new voice's right side is silent, so the right is the old tail alone (plus the same
    // sum with zeros): had the older voice been panned too, it would differ.
    assert_eq!(both.1[after..], plain.1[after..]);
}

#[test]
fn an_expression_sent_after_the_note_off_still_reaches_a_lone_releasing_voice() {
    let patch = [
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(osc_env(0, ENV_RELEASE), 200.0),
    ];
    let plain = render(&patch, KEY, &[Off(500, KEY)]);
    let swelled = render(
        &patch,
        KEY,
        &[Off(500, KEY), Expression(1000, KEY, PRESSURE, 1.0)],
    );
    let peak =
        |x: &(Vec<f32>, Vec<f32>)| x.0[2000..2200].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let ratio = peak(&swelled) / peak(&plain);
    assert!((ratio - 10f32.powf(6.0 / 20.0)).abs() < 0.02, "{ratio}");
}

/// Sign changes of `x`, a stand-in for pitch.
fn crossings(x: &[f32]) -> usize {
    x.windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count()
}

const RAMP: usize = 240;
const B_KEY: i16 = 64;
const B_AT: u32 = 1000;
const LEGATO: f64 = 2.0;
const MONO: f64 = 1.0;

/// Key A held, key B over it at `B_AT`, in `mode`, with `first` as A's own expressions.
fn overlap(mode: f64, first: &[(i32, f64)]) -> (Vec<f32>, Vec<f32>) {
    let mut events = vec![
        param(PARAM_VOICE_MODE, mode),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
    ];
    events.push(On(0, KEY, 1.0));
    events.extend(first.iter().map(|&(id, v)| Expression(0, KEY, id, v)));
    events.push(On(B_AT, B_KEY, 1.0));
    run(&new_synth(), &events)
}

#[test]
fn a_legato_note_over_a_panned_one_sounds_neutral_after_the_ramp() {
    let plain = overlap(LEGATO, &[]);
    let panned = overlap(LEGATO, &[(PAN, 0.0), (PRESSURE, 1.0)]);
    let from = B_AT as usize + RAMP + 1;
    assert_ne!(
        panned.1[B_AT as usize - 100..B_AT as usize],
        plain.1[B_AT as usize - 100..B_AT as usize]
    );
    assert_eq!(panned.0[from..], plain.0[from..]);
    assert_eq!(panned.1[from..], plain.1[from..]);
}

#[test]
fn a_legato_note_over_a_tuned_one_loses_the_tuning_at_once() {
    let plain = overlap(LEGATO, &[]);
    let tuned = overlap(LEGATO, &[(TUNING, 12.0), (PAN, 0.0)]);
    let window = B_AT as usize + RAMP..B_AT as usize + RAMP + 2000;
    let (a, b) = (
        crossings(&tuned.0[window.clone()]),
        crossings(&plain.0[window]),
    );
    assert!(
        a.abs_diff(b) * 20 < b,
        "tuned {a} against plain {b}: an octave up would double"
    );
}

#[test]
fn mono_gliding_back_to_a_held_key_plays_it_neutral() {
    // A, then B over it (mono), then B off at 2200: the voice returns to A, which plays neutral
    // whatever its own note-on said.
    let run_back = |first: &[(i32, f64)]| {
        let mut events = vec![
            param(PARAM_VOICE_MODE, MONO),
            param(osc_env(0, ENV_SUSTAIN), 1.0),
        ];
        events.push(On(0, KEY, 1.0));
        events.push(On(B_AT, B_KEY, 1.0));
        events.extend(first.iter().map(|&(id, v)| Expression(B_AT, B_KEY, id, v)));
        events.push(Off(2200, B_KEY));
        run(&new_synth(), &events)
    };
    let plain = run_back(&[]);
    let from = 2200 + RAMP + 1;
    let panned = run_back(&[(PAN, 0.0), (PRESSURE, 1.0)]);
    assert!(panned.1[1900..2200] != plain.1[1900..2200], "B was panned");
    assert!(panned.0[from..] == plain.0[from..] && panned.1[from..] == plain.1[from..]);
    // A tuned B shifts the phase, so the pitch is compared by its zero crossings.
    let tuned = run_back(&[(TUNING, 12.0)]);
    let window = from..from + 1500;
    let (a, b) = (
        crossings(&tuned.0[window.clone()]),
        crossings(&plain.0[window]),
    );
    assert!(a.abs_diff(b) * 20 < b, "tuned {a} against plain {b}");
}
