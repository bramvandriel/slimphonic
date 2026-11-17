//! Tests: every way a slice stops in Slicer mode is a fade with no step larger than the fade's
//! own slope (B23: Mono's cut, a choke, a wildcard note-off, a steal, a lowered Polyphony, a
//! Mode change; the end and a Gate note-off are in `slice_play_tests`); `reset` and a sample
//! swap still cut; `clap.note-name`.

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slice_play_tests::{
    audio_of, divisions, fade_out_frames, fade_slope, largest_step, level_pcm, ramp_at, ramp_pcm,
    render, sampler, slicer, BASE,
};
use crate::slices_tests::set_settings;
use clap_test_host::TestPlugin;
use clap_test_host::TimedEvent::{Choke, Off, On, Param};

/// 0.5 for the first half second, then silence: with two Divisions, key `BASE` sounds and
/// `BASE + 1` is silent, so what is heard is the first slice stopping.
fn loud_then_silent_pcm() -> Vec<u8> {
    shaped_pcm(48_000, |i| if i < 24_000 { 0.5 } else { 0.0 })
}

/// A Slicer of `loud_then_silent_pcm` in two slices with `params`.
fn two_slices(params: &[(u32, f64)]) -> TestPlugin {
    slicer(&loud_then_silent_pcm(), &divisions(2), params)
}

/// The note-on at frame 1024 that stops the first slice.
const STOP: usize = 1024;

/// Asserts the first slice sounded until `STOP`, fell to silence within `frames` with no step
/// larger than a fade of 0.5 over `frames`, and stays silent.
fn assert_faded(l: &[f32], frames: usize) {
    assert!((l[STOP - 1] - 0.5).abs() < 1e-4, "sounding up to the stop");
    let slope = 0.5 / frames as f32 * 1.01;
    let step = largest_step(l, STOP - 100..STOP + frames + 100);
    assert!(step <= slope, "a step of {step} against the fade's {slope}");
    assert!(
        l[STOP + frames..].iter().all(|&s| s == 0.0),
        "silent after the fade"
    );
}

#[test]
fn mono_fades_the_sounding_slice_and_poly_cuts_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let events = |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![On(0, BASE + 1, 1.0)],
        _ => vec![],
    };
    let mono = two_slices(&[(PARAM_SLICE_VOICES, 1.0)]);
    let (l, _) = render(&mono, 12, events);
    assert_faded(&l, fade_out_frames());
    let poly = two_slices(&[]);
    let (l, _) = render(&poly, 12, events);
    assert!(
        l[STOP..].iter().all(|s| (s - 0.5).abs() < 1e-4),
        "Poly keeps it"
    );
}

#[test]
fn a_choke_fades_a_slice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = two_slices(&[]);
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Choke(0, BASE)],
        _ => vec![],
    });
    assert_faded(&l, fade_out_frames());
}

#[test]
fn a_wildcard_note_off_fades_a_one_shot_slice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = two_slices(&[]);
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Off(0, -1)],
        _ => vec![],
    });
    assert_faded(&l, fade_out_frames());
}

#[test]
fn a_steal_fades_the_oldest_slice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = two_slices(&[(PARAM_POLYPHONY, 1.0)]);
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![On(0, BASE + 1, 1.0)],
        _ => vec![],
    });
    assert_faded(&l, fade_out_frames());
}

/// Two voices of the first slice (1.0); Polyphony lowered to 1 takes effect at the next
/// block's start and fades the older one, down to 0.5.
#[test]
fn a_lowered_polyphony_fades_the_oldest_slice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = two_slices(&[(PARAM_POLYPHONY, 2.0)]);
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, BASE, 1.0), On(0, BASE, 1.0)],
        3 => vec![Param(0, PARAM_POLYPHONY, 1.0)],
        _ => vec![],
    });
    assert!((l[STOP - 1] - 1.0).abs() < 1e-4, "two voices");
    let step = largest_step(&l, STOP - 100..STOP + 300);
    assert!(step <= fade_slope(), "a step of {step}");
    assert!(l[STOP + fade_out_frames()..]
        .iter()
        .all(|s| (s - 0.5).abs() < 1e-4));
}

/// A Mode change fades every sounding voice over 5 ms, from Slicer mode and into it.
#[test]
fn a_mode_change_fades_every_voice_both_ways() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mode_fade = (notes::MODE_FADE_SECS * 48_000.0).round() as usize;
    let plugin = two_slices(&[]);
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Param(0, PARAM_MODE, 0.0)],
        _ => vec![],
    });
    assert_faded(&l, mode_fade);

    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&level_pcm()));
    let (l, _) = render(&plugin, 12, |b| match b {
        0 => vec![On(0, 60, 1.0)],
        4 => vec![Param(0, PARAM_MODE, 1.0)],
        _ => vec![],
    });
    assert_faded(&l, mode_fade);
}

/// Into Slicer mode, a Playback voice looping past its loop end fades on its loop: Slicer's
/// settings (no loop, no play end) would make it jump to the linear audio at its raw playhead
/// (block 160, raw frame 40 960 against the looped 16 960), or cut it once that raw playhead
/// is past the asset (block 200, raw frame 51 200).
#[test]
fn a_playback_voice_looping_past_its_loop_end_fades_on_its_loop_into_slicer_mode() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mode_fade = (notes::MODE_FADE_SECS * 48_000.0).round() as usize;
    // The ramp's peak falling over the Mode fade, plus the ramp's own rise per frame.
    let slope = 0.9 / mode_fade as f32 * 1.01 + 0.8 / 48_000.0;
    for switch_block in [160usize, 200] {
        let plugin = sampler(
            &ramp_pcm(),
            &[
                (PARAM_LOOP_MODE, 1.0),
                (PARAM_LOOP_START, 0.25),
                (PARAM_LOOP_END, 0.75),
            ],
        );
        let (l, _) = render(&plugin, switch_block + 12, |b| match b {
            0 => vec![On(0, 60, 1.0)],
            b if b == switch_block => vec![Param(0, PARAM_MODE, 1.0)],
            _ => vec![],
        });
        let switch = switch_block * 256;
        // The loop is 12 000..36 000: the raw playhead wraps once at 36 000.
        let looped = 12_000 + (switch - 1 - 36_000) as u32;
        assert!(
            (l[switch - 1] - ramp_at(looped)).abs() < 1e-3,
            "looping before the switch"
        );
        let step = largest_step(&l, switch - 100..switch + mode_fade + 100);
        assert!(step <= slope, "a step of {step} against the fade's {slope}");
        assert!(
            (l[switch] - ramp_at(looped + 1)).abs() < 0.01,
            "the first faded frame still reads the loop"
        );
        assert!(
            l[switch + mode_fade..].iter().all(|&s| s == 0.0),
            "silent after the fade"
        );
        assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
    }
}

#[test]
fn reset_and_a_sample_swap_still_cut() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = two_slices(&[]);
    render(&plugin, 2, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    plugin.reset();
    assert_eq!(
        audio_of(&plugin).voice_pool.active_voice_count(),
        0,
        "reset cut"
    );

    render(&plugin, 2, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    assert!(plugin.load(&level_pcm()));
    let (l, _) = render(&plugin, 1, |_| vec![]);
    assert_eq!(l[0], 0.0, "the swap cut at the block's start");
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
}

/// The names `clap.note-name` gives, as `(key, name)`.
pub(crate) fn note_names(plugin: &TestPlugin) -> Vec<(i16, String)> {
    // SAFETY: the Sampler answers this id with this struct.
    let ext = unsafe { plugin.extension::<ClapPluginNoteName>(CLAP_EXT_NOTE_NAME) }
        .expect("the Sampler offers clap.note-name");
    // SAFETY: main thread; `out` is a valid struct.
    let count = unsafe { (ext.count)(plugin.ptr()) };
    (0..count)
        .map(|i| {
            // SAFETY: as above.
            let mut out: ClapNoteName = unsafe { std::mem::zeroed() };
            assert!(unsafe { (ext.get)(plugin.ptr(), i, &mut out) });
            // SAFETY: `write_c_string` terminates it.
            let name = unsafe { std::ffi::CStr::from_ptr(out.name.as_ptr()) };
            (out.key, name.to_string_lossy().into_owned())
        })
        .collect()
}

#[test]
fn slicer_mode_names_each_key_with_a_slice_and_playback_mode_names_none() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&level_pcm()));
    assert!(set_settings(&plugin, &divisions(4)));
    assert!(note_names(&plugin).is_empty(), "Playback mode names none");
    assert_eq!(plugin.note_names_changed(), (0, 0));

    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    plugin.on_main_thread();
    let names: Vec<(i16, String)> = (0..4)
        .map(|i| (BASE + i, format!("Slice {}", i + 1)))
        .collect();
    assert_eq!(note_names(&plugin), names);
    assert_eq!(plugin.note_names_changed(), (1, 0), "told once");

    assert!(set_settings(&plugin, &divisions(4)));
    assert_eq!(
        plugin.note_names_changed().0,
        1,
        "the same keys: not told again"
    );
    assert!(set_settings(&plugin, &divisions(6)));
    assert_eq!(note_names(&plugin).len(), 6, "the count follows the table");
    assert_eq!(plugin.note_names_changed().0, 2);

    plugin.flush_values(&[(PARAM_MODE, 0.0)]);
    plugin.on_main_thread();
    assert!(note_names(&plugin).is_empty());
    assert_eq!(plugin.note_names_changed(), (3, 0));
}
