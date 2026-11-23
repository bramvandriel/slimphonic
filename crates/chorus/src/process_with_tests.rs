//! `process_with`: the wet closure, the exact rest frame, buffers of unequal length.

use super::tests::{bits_equal, chorus_with, noise, SR};
use super::*;

/// Mix targets and their lengths: up, down inside the ramp, up, down and rest (the ramp ends
/// 480 frames in, in the last chunk before the raise), up.
const SCHEDULE: [(f32, usize); 5] = [(0.5, 2000), (0.0, 200), (0.6, 1000), (0.0, 500), (0.8, 500)];

/// Runs the schedule over noise through `process_with` in blocks of `cut` frames, the wet
/// through a one-pole low-pass that clears on `woke`. Returns the output and how often it woke.
fn run_schedule(cut: usize) -> (Vec<f32>, Vec<f32>, usize) {
    let (mut l, mut r) = (noise(41, 4200, 0.5), noise(42, 4200, 0.5));
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let (mut state, mut wakes) = ([0.0f32; 2], 0);
    let mut at = 0;
    for (mix, len) in SCHEDULE {
        let (sl, sr) = (&mut l[at..at + len], &mut r[at..at + len]);
        for (bl, br) in sl.chunks_mut(cut).zip(sr.chunks_mut(cut)) {
            c.process_with(bl, br, mix, |wl, wr, woke| {
                if woke {
                    state = [0.0; 2];
                    wakes += 1;
                }
                for (side, wet) in [wl, wr].into_iter().enumerate() {
                    for s in wet {
                        state[side] += 0.1 * (*s - state[side]);
                        *s = state[side];
                    }
                }
            });
        }
        at += len;
    }
    (l, r, wakes)
}

#[test]
fn process_with_cuts_at_the_rest_frame_under_any_block_cut() {
    let (wl, wr, wakes) = run_schedule(4200);
    // Once at the start, once after the long rest (the short dip never settled at 0).
    assert_eq!(wakes, 2);
    for cut in [1, 15, 16, 17, 64, 700] {
        let (l, r, w) = run_schedule(cut);
        assert!(bits_equal(&l, &wl) && bits_equal(&r, &wr), "cut {cut}");
        assert_eq!(w, wakes, "cut {cut}");
    }
}

#[test]
fn the_piano_knob_from_zero_after_long_idle_blocks_matches_short_blocks() {
    let run = |cut: usize| {
        let (mut l, mut r) = (noise(51, 9000, 0.5), noise(52, 9000, 0.5));
        let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
        // The knob at 0 for 6000 frames, then raised.
        for (mix, from, to) in [(0.0, 0, 6000), (0.3, 6000, 9000)] {
            let (sl, sr) = (&mut l[from..to], &mut r[from..to]);
            for (bl, br) in sl.chunks_mut(cut).zip(sr.chunks_mut(cut)) {
                c.process_stereo(bl, br, mix);
            }
        }
        (l, r)
    };
    let whole = run(9000);
    for cut in [1, 64, 700, 6000] {
        let (l, r) = run(cut);
        assert!(
            bits_equal(&l, &whole.0) && bits_equal(&r, &whole.1),
            "cut {cut}"
        );
    }
}

#[test]
fn mismatched_buffer_lengths_do_not_panic() {
    let mut c = chorus_with(SR, &ChorusSettings::ensemble());
    for mix in [0.5, 0.0] {
        let (l0, r0) = (noise(61, 100, 0.5), noise(62, 60, 0.5));
        let (mut l, mut r) = (l0.clone(), r0.clone());
        c.process_stereo(&mut l, &mut r, mix);
        // Only the shared length is processed; the rest of the longer one is left alone.
        assert!(bits_equal(&l[60..], &l0[60..]));
        c.process_stereo(&mut r[..60], &mut l, mix);
    }
}

#[test]
fn a_clock_under_idle_frames_keeps_the_phase() {
    let clock = |f: usize| Clock {
        cycles: 0.37 + 0.002 * f as f64,
        cycles_per_frame: 0.002,
    };
    let x = noise(71, 4096, 0.5);
    let mut states = Vec::new();
    // Mix 0 (idle after its ramp) and mix 0.5 see the same phase after every segment.
    for mix in [0.0, 0.5] {
        let mut c = chorus_with(SR, &ChorusSettings::classic());
        let mut state = Vec::new();
        for (i, seg) in x.chunks(256).enumerate() {
            c.set_clock(Some(clock(i * 256)));
            let (mut l, mut r) = (seg.to_vec(), seg.to_vec());
            c.process_stereo(&mut l, &mut r, mix);
            state.push(c.sweep.clock_state());
        }
        states.push(state);
    }
    assert_eq!(states[0], states[1]);
}
