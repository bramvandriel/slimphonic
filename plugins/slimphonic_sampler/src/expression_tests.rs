//! A note's pan, tuning, pressure and brightness on a sample voice, through the real C ABI:
//! neutral values change nothing, each kind lands on its own frame, a value holds through the
//! release tail and reaches only the newest voice of a key, block cuts do not matter, and a
//! slice answers tuning on top of its own pitch.

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slice_play_tests::{level_pcm, noise_pcm, ramp_at, ramp_pcm, sampler, slicer, BASE};
use clap_abi::{
    CLAP_NOTE_EXPRESSION_BRIGHTNESS as BRIGHTNESS, CLAP_NOTE_EXPRESSION_PAN as PAN,
    CLAP_NOTE_EXPRESSION_PRESSURE as PRESSURE, CLAP_NOTE_EXPRESSION_TUNING as TUNING,
};
use clap_test_host::TimedEvent::{self, Expression, Off, On};
use clap_test_host::{EventList, TestPlugin};
use sample_asset::{SliceMethod, SliceTable};

const BLOCK: usize = 16_384;
const KEY: i16 = 60;
/// The expression frame of the "from here on" tests.
const AT: u32 = 1500;
const NO_ENVELOPE: &[(u32, f64)] = &[(PARAM_ENVELOPE_ACTIVE, 0.0)];

fn run(plugin: &TestPlugin, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l, &mut r, events);
    (l, r)
}

/// One block of noise with a note played at frame 0 and `events` after it.
fn render(events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let plugin = sampler(&noise_pcm(48_000), NO_ENVELOPE);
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
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plain = render(&[]);
    for at in [0, AT] {
        let events: Vec<_> = NEUTRAL
            .iter()
            .map(|&(id, value)| Expression(at, KEY, id, value))
            .collect();
        assert_eq!(render(&events), plain, "at frame {at}");
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plain = render(&[]);
    for (id, value) in [
        (PAN, 0.0),
        (TUNING, 5.0),
        (PRESSURE, 1.0),
        (BRIGHTNESS, 1.0),
    ] {
        let got = render(&[Expression(AT, KEY, id, value)]);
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
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plain = render(&[]);
    let got = render(&[Expression(AT, KEY, PAN, 0.0)]);
    let ramp_end = AT as usize + 240;
    assert!(got.1[ramp_end..].iter().all(|&s| s == 0.0));
    assert!(plain.1[ramp_end..].iter().any(|&s| s != 0.0));
    assert_eq!(got.0, plain.0, "the left side is untouched");
}

#[test]
fn tuning_an_octave_up_or_down_at_the_note_on_plays_at_twice_or_half_the_speed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (semitones, speed) in [(12.0, 2.0), (-12.0, 0.5)] {
        let plugin = sampler(&ramp_pcm(), NO_ENVELOPE);
        let (l, _) = run(
            &plugin,
            &[On(0, KEY, 1.0), Expression(0, KEY, TUNING, semitones)],
        );
        for n in [500usize, 1500, 3000] {
            let want = ramp_at((n as f32 * speed) as u32);
            assert!((l[n] - want).abs() < 2e-3, "{semitones}: {n}: {}", l[n]);
        }
    }
}

#[test]
fn a_block_cut_at_an_expression_frame_renders_as_the_whole_block() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let events = |expression_at: u32| {
        vec![
            On(0, KEY, 1.0),
            Expression(expression_at, KEY, PAN, 0.2),
            Expression(expression_at + 7, KEY, BRIGHTNESS, 0.9),
            Expression(expression_at + 11, KEY, PRESSURE, 0.5),
            Expression(expression_at + 13, KEY, TUNING, -3.0),
        ]
    };
    let whole = run(&sampler(&noise_pcm(48_000), NO_ENVELOPE), &events(AT));

    let plugin = sampler(&noise_pcm(48_000), NO_ENVELOPE);
    let cut = AT as usize;
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l[..cut], &mut r[..cut], &[On(0, KEY, 1.0)]);
    let rest: Vec<_> = events(0)[1..].to_vec();
    plugin.process_timed(None, &mut l[cut..], &mut r[cut..], &rest);
    assert_eq!((l, r), whole);
}

#[test]
fn dense_expression_events_allocate_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const EVENTS: usize = 2_048;
    let plugin = sampler(&noise_pcm(48_000), &[]);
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

const RELEASING: &[(u32, f64)] = &[
    (PARAM_ENVELOPE_ACTIVE, 1.0),
    (PARAM_ATTACK, 0.0),
    (PARAM_RELEASE, 60.0),
    (PARAM_POLYPHONY, 8.0),
];

#[test]
fn pressure_swells_by_six_decibels_and_holds_through_the_release_tail() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plain = run(
        &sampler(&level_pcm(), RELEASING),
        &[On(0, KEY, 1.0), Off(2000, KEY)],
    );
    let swelled = run(
        &sampler(&level_pcm(), RELEASING),
        &[
            On(0, KEY, 1.0),
            Expression(500, KEY, PRESSURE, 1.0),
            Off(2000, KEY),
        ],
    );
    let swell = 10f32.powf(6.0 / 20.0);
    for i in [1500, 2010, 2300, 2600] {
        assert!(plain.0[i] > 0.01, "frame {i} still sounds: {}", plain.0[i]);
        let ratio = swelled.0[i] / plain.0[i];
        assert!((ratio - swell).abs() < 2e-3, "frame {i}: {ratio}");
    }
    assert!(plain.0[2600] < plain.0[1500] * 0.9, "the tail does fall");
}

#[test]
fn a_key_only_expression_reaches_the_newest_voice_of_the_key_and_not_one_in_its_release() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let first = [On(0, KEY, 1.0), Off(300, KEY)];
    let plain = run(&sampler(&level_pcm(), RELEASING), &first);
    let both = run(
        &sampler(&level_pcm(), RELEASING),
        &[
            first[0],
            first[1],
            On(600, KEY, 1.0),
            Expression(600, KEY, PAN, 0.0),
        ],
    );
    let after = 600 + 240;
    assert!(plain.1[after] > 0.01, "the first voice still rings");
    assert_eq!(
        both.1[after..],
        plain.1[after..],
        "the right side is the first voice's tail alone"
    );
    assert!(both.0[after] > plain.0[after] + 0.1, "the new voice sounds");
}

#[test]
fn a_slice_answers_tuning_on_top_of_its_own_pitch() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Manual, &[]);
    table.add_point(0.5);
    table.set_base_key(Some(BASE as u8));
    let second = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[1];
    table.set_slice_pitch(&second, 12.0);
    let plugin = slicer(&shaped_pcm(48_000, |_| 0.5), &table.to_bytes(), &[]);
    let (l, _) = run(
        &plugin,
        &[On(0, BASE + 1, 1.0), Expression(0, BASE + 1, TUNING, 12.0)],
    );
    // 24 000 frames at four times the speed (the slice's octave, then the note's).
    assert!(l[1_000..5_000].iter().all(|s| (s - 0.5).abs() < 1e-3));
    assert!(l[7_000..].iter().all(|&s| s == 0.0), "{}", l[7_000]);
}
