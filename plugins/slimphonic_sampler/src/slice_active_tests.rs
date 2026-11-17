//! Tests: a slice switched off keeps its place in the sample but has no key: the keys close
//! up over it, no key plays it, `clap.note-name` skips it, and Play Through runs on through it.

use super::*;
use crate::handoff_tests::SERIAL;
use crate::slice_play_tests::{audio_of, divisions, ramp_at, ramp_pcm, render, slicer, BASE};
use crate::slice_stop_tests::note_names;
use crate::slicing_tests::get_slices;
use clap_test_host::TestPlugin;
use clap_test_host::TimedEvent::On;
use sample_asset::SliceTable;

/// Four Divisions of a second from key `BASE` (starts 0, 12 000, 24 000, 36 000), slice 2
/// switched off.
fn second_of_four_off() -> Vec<u8> {
    let (mut table, _) = SliceTable::from_bytes(&divisions(4));
    let second = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[1];
    assert!(table.set_slice_active(&second, false));
    table.to_bytes()
}

/// The first 2 000 frames of `key` alone; the slice is let end before this returns.
fn opening_of(plugin: &TestPlugin, key: i16) -> Vec<f32> {
    let (l, _) = render(plugin, 60, |b| {
        if b == 0 {
            vec![On(0, key, 1.0)]
        } else {
            vec![]
        }
    });
    l[..2_000].to_vec()
}

/// Whether `opening` is the ramp from frame `start` on (past the slice fade-in).
fn is_ramp_from(opening: &[f32], start: u32) -> bool {
    (100..2_000).all(|i| (opening[i] - ramp_at(start + i as u32)).abs() < 1e-3)
}

#[test]
fn the_key_that_played_slice_3_plays_it_one_key_lower_once_slice_2_is_off() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let on = slicer(&ramp_pcm(), &divisions(4), &[]);
    assert!(is_ramp_from(&opening_of(&on, BASE + 2), 24_000));
    let off = slicer(&ramp_pcm(), &second_of_four_off(), &[]);
    assert!(is_ramp_from(&opening_of(&off, BASE), 0));
    assert!(is_ramp_from(&opening_of(&off, BASE + 1), 24_000));
    assert!(is_ramp_from(&opening_of(&off, BASE + 2), 36_000));
}

#[test]
fn no_key_plays_a_slice_switched_off() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&ramp_pcm(), &second_of_four_off(), &[]);
    for key in 0..128 {
        let opening = opening_of(&plugin, key);
        assert!(
            !is_ramp_from(&opening, 12_000),
            "key {key} plays the slice switched off"
        );
    }
    assert!(opening_of(&plugin, BASE + 3).iter().all(|&s| s == 0.0));
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
    let (info, slices) = get_slices(&plugin);
    assert_eq!(info.count, 4);
    assert_eq!(
        slices.iter().map(|s| (s.key, s.active)).collect::<Vec<_>>(),
        [(48, true), (-1, false), (49, true), (50, true)]
    );
}

#[test]
fn the_note_names_skip_a_slice_switched_off_and_keep_the_others_numbers() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&ramp_pcm(), &second_of_four_off(), &[]);
    plugin.on_main_thread();
    let names: Vec<(i16, String)> = [(BASE, 1), (BASE + 1, 3), (BASE + 2, 4)]
        .into_iter()
        .map(|(key, number)| (key, format!("Slice {number}")))
        .collect();
    assert_eq!(note_names(&plugin), names);
}

/// Switched off means no key, not silence in the sample: the slice before still stops at its
/// point, and under Play Through it runs on through it to Play End.
#[test]
fn a_slice_switched_off_stays_a_cut_and_play_through_plays_on_through_it() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let first = |params: &[(u32, f64)]| {
        let plugin = slicer(&ramp_pcm(), &second_of_four_off(), params);
        render(&plugin, 200, |b| {
            if b == 0 {
                vec![On(0, BASE, 1.0)]
            } else {
                vec![]
            }
        })
        .0
    };
    let cut = first(&[]);
    assert!(cut[12_000..].iter().all(|&s| s == 0.0), "ends at slice 2");
    let through = first(&[(PARAM_PLAY_THROUGH, 1.0)]);
    for frame in [12_500, 20_000, 30_000, 45_000] {
        assert!(
            (through[frame] - ramp_at(frame as u32)).abs() < 1e-3,
            "at {frame}"
        );
    }
}
