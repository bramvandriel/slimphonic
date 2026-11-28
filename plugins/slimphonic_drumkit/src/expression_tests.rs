//! A note's pan, tuning, pressure and brightness on a pad's hit, through the real C ABI: neutral
//! values change nothing, each kind lands on its own frame, a pan step ramps, a value holds
//! through the release tail, and block cuts do not matter.

use super::layer_tests::{kit, layer, load, shaped_wav, temp_dir};
use super::*;
use clap_abi::{
    CLAP_NOTE_EXPRESSION_BRIGHTNESS as BRIGHTNESS, CLAP_NOTE_EXPRESSION_PAN as PAN,
    CLAP_NOTE_EXPRESSION_PRESSURE as PRESSURE, CLAP_NOTE_EXPRESSION_TUNING as TUNING,
};
use clap_test_host::TimedEvent::{self, Expression, Off, On, Param};
use clap_test_host::{EventList, TestPlugin};

const BLOCK: usize = 4096;
const KEY: i16 = FIRST_PAD_NOTE as i16;
/// The expression frame of the "from here on" tests.
const AT: u32 = 1500;

/// A kit whose first pad plays `level`-scaled noise (or a steady level) for a second.
fn noise_kit(dir: &std::path::Path, gate: bool) -> TestPlugin {
    let wav = shaped_wav(dir, "noise.wav", |i| {
        let h = i.wrapping_mul(2_654_435_761) >> 16;
        (h & 0xffff) as f32 / 65_535.0 - 0.5
    });
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    if gate {
        let mut scratch = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process_timed(
            None,
            &mut scratch.0,
            &mut scratch.1,
            &[Param(0, MODE_BASE_ID, 1.0)],
        );
    }
    plugin
}

fn steady_kit(dir: &std::path::Path) -> TestPlugin {
    let wav = shaped_wav(dir, "steady.wav", |_| 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    plugin
}

fn run(plugin: &TestPlugin, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l, &mut r, events);
    (l, r)
}

/// One block of noise with a note played at frame 0 and `events` after it.
fn render(tag: &str, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let dir = temp_dir(tag);
    let plugin = noise_kit(&dir, false);
    let mut all = vec![On(0, KEY, 1.0)];
    all.extend_from_slice(events);
    run(&plugin, &all)
}

const NEUTRAL: [(i32, f64); 4] = [
    (PAN, 0.5),
    (TUNING, 0.0),
    (PRESSURE, 0.0),
    (BRIGHTNESS, 0.5),
];

#[test]
fn neutral_values_sent_explicitly_render_bit_for_bit_as_none() {
    let plain = render("neutral_none", &[]);
    for at in [0, AT] {
        let events: Vec<_> = NEUTRAL
            .iter()
            .map(|&(id, value)| Expression(at, KEY, id, value))
            .collect();
        assert_eq!(render("neutral_sent", &events), plain, "at frame {at}");
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before() {
    let plain = render("kinds_plain", &[]);
    for (id, value) in [
        (PAN, 0.0),
        (TUNING, 5.0),
        (PRESSURE, 1.0),
        (BRIGHTNESS, 1.0),
    ] {
        let got = render("kinds", &[Expression(AT, KEY, id, value)]);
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
    let plain = render("pan_plain", &[]);
    let got = render("pan_left", &[Expression(AT, KEY, PAN, 0.0)]);
    let ramp_end = AT as usize + 240;
    assert!(got.1[ramp_end..].iter().all(|&s| s == 0.0));
    assert!(
        got.1[AT as usize..ramp_end].iter().any(|&s| s != 0.0),
        "ramped, not cut"
    );
    assert_eq!(got.0, plain.0, "the left side is untouched");
}

#[test]
fn a_note_ons_own_pan_is_its_starting_level_and_a_mid_note_pan_step_does_not_click() {
    let dir = temp_dir("pan_click");
    let plugin = steady_kit(&dir);
    let (_, right) = run(&plugin, &[On(0, KEY, 1.0), Expression(0, KEY, PAN, 0.0)]);
    assert!(right.iter().all(|&s| s == 0.0), "no ramp from the note-on");

    let plugin = steady_kit(&dir);
    let (_, right) = run(&plugin, &[On(0, KEY, 1.0), Expression(AT, KEY, PAN, 0.0)]);
    let level = right[AT as usize - 1];
    assert!(level > 0.1, "a steady level to start: {level}");
    let jump = right[600..]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        jump <= 1.5 * level / 240.0,
        "a step would jump {level}; the ramp's biggest is {jump}"
    );
    assert_eq!(right[AT as usize + 240], 0.0);
}

#[test]
fn pressure_swells_by_six_decibels_and_holds_through_the_release_tail() {
    let dir = temp_dir("pressure_tail");
    let plain = {
        let plugin = steady_kit(&dir);
        run(
            &plugin,
            &[Param(0, MODE_BASE_ID, 1.0), On(0, KEY, 1.0), Off(2000, KEY)],
        )
    };
    let plugin = steady_kit(&dir);
    let swelled = run(
        &plugin,
        &[
            Param(0, MODE_BASE_ID, 1.0),
            On(0, KEY, 1.0),
            Expression(500, KEY, PRESSURE, 1.0),
            Off(2000, KEY),
        ],
    );
    let swell = 10f32.powf(6.0 / 20.0);
    for i in [1500, 2010, 2040, 2080] {
        assert!(plain.0[i] > 0.01, "frame {i} still sounds: {}", plain.0[i]);
        let ratio = swelled.0[i] / plain.0[i];
        assert!((ratio - swell).abs() < 1e-3, "frame {i}: {ratio}");
    }
    assert!(plain.0[2080] < plain.0[1500] * 0.9, "the tail does fall");
}

#[test]
fn a_block_cut_at_an_expression_frame_renders_as_the_whole_block() {
    let events = |expression_at: u32| {
        vec![
            On(0, KEY, 1.0),
            Expression(expression_at, KEY, PAN, 0.2),
            Expression(expression_at + 7, KEY, BRIGHTNESS, 0.9),
            Expression(expression_at + 11, KEY, PRESSURE, 0.5),
        ]
    };
    let dir = temp_dir("split");
    let whole = run(&noise_kit(&dir, false), &events(AT));

    let plugin = noise_kit(&dir, false);
    let cut = AT as usize;
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l[..cut], &mut r[..cut], &[On(0, KEY, 1.0)]);
    let rest: Vec<_> = events(0)[1..].to_vec();
    plugin.process_timed(None, &mut l[cut..], &mut r[cut..], &rest);
    assert_eq!((l, r), whole);
}

#[test]
fn dense_expression_events_allocate_nothing() {
    const EVENTS: usize = 4_000;
    let dir = temp_dir("dense");
    let plugin = noise_kit(&dir, false);
    let events: Vec<TimedEvent> = (0..EVENTS)
        .map(|i| {
            let time = (i * 256 / EVENTS) as u32;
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
fn two_layers_of_one_hit_on_the_same_sample_both_take_the_pan() {
    let dir = temp_dir("pan_two_layers");
    let wav = shaped_wav(&dir, "steady.wav", |_| 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav), layer(&wav)]);
    let (left, right) = run(&plugin, &[On(0, KEY, 1.0), Expression(AT, KEY, PAN, 0.0)]);
    assert!(
        left[AT as usize + 240] > 0.5,
        "both layers sound on the left"
    );
    assert!(
        right[AT as usize + 240..].iter().all(|&s| s == 0.0),
        "the right is silent"
    );
}

#[test]
fn a_release_layer_takes_the_panned_notes_values() {
    let dir = temp_dir("pan_release");
    let (attack, release) = (
        shaped_wav(&dir, "attack.wav", |_| 0.1),
        shaped_wav(&dir, "release.wav", |_| 0.5),
    );
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            layer(&attack),
            ClapDrumkitLayer {
                trigger_release: 1,
                ..layer(&release)
            },
        ],
    );
    let (left, right) = run(
        &plugin,
        &[
            On(0, KEY, 1.0),
            Expression(0, KEY, PAN, 0.0),
            Expression(0, KEY, PRESSURE, 1.0),
            Off(1000, KEY),
        ],
    );
    let swell = 10f32.powf(6.0 / 20.0);
    assert!((left[1100] - 0.6 * swell).abs() < 1e-3, "{}", left[1100]);
    assert!(right.iter().all(|&s| s == 0.0), "the release is panned too");
}

#[test]
fn a_release_layer_takes_an_expression_sent_after_the_note_off() {
    let dir = temp_dir("pressure_after_off");
    let (attack, release) = (
        shaped_wav(&dir, "attack.wav", |_| 0.1),
        shaped_wav(&dir, "release.wav", |_| 0.5),
    );
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            layer(&attack),
            ClapDrumkitLayer {
                trigger_release: 1,
                ..layer(&release)
            },
        ],
    );
    let (left, _) = run(
        &plugin,
        &[
            On(0, KEY, 1.0),
            Off(1000, KEY),
            Expression(1500, KEY, PRESSURE, 1.0),
        ],
    );
    let swell = 10f32.powf(6.0 / 20.0);
    // Past the 5 ms ramp, both the attack and the release layer are swelled.
    assert!((left[2000] - 0.6 * swell).abs() < 1e-3, "{}", left[2000]);
}

#[test]
fn a_note_on_that_picks_no_layer_leaves_the_hit_still_ringing_alone() {
    let dir = temp_dir("no_pick");
    let wav = shaped_wav(&dir, "steady.wav", |_| 0.3);
    let loud_only = || {
        let plugin = kit();
        load(
            &plugin,
            0,
            &[ClapDrumkitLayer {
                lovel: 100,
                ..layer(&wav)
            }],
        );
        plugin
    };
    // The soft note-on (velocity 0.1 is below the layer's range) starts nothing.
    let soft = On(1000, KEY, 0.1);
    let alone = run(&loud_only(), &[On(0, KEY, 1.0), soft]);
    let panned = run(
        &loud_only(),
        &[On(0, KEY, 1.0), soft, Expression(1500, KEY, PAN, 0.0)],
    );
    assert_eq!(
        panned, alone,
        "the pan belongs to the note that started nothing"
    );
    let no_soft = run(
        &loud_only(),
        &[On(0, KEY, 1.0), Expression(1500, KEY, PAN, 0.0)],
    );
    assert!(
        no_soft.1[3000] == 0.0 && alone.1[3000] != 0.0,
        "a pan on the loud hit is heard"
    );
}
