//! The advanced stages: skipping at the defaults, the bands' engage / hold / release, the
//! delays, Dual pan, Rotation, Stereoize, Solo.

#![allow(clippy::needless_range_loop)]

use super::*;
use clap_abi::{ClapPluginRender, CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE};
use stereo::{image_gains, mid_side};

const RATE: usize = 48_000;

fn sine(frames: usize, hz: f32, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| amp * (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin())
        .collect()
}

/// The amplitude of `hz` in `x` (a single-bin DFT; `x` should hold whole cycles).
fn amplitude(x: &[f32], hz: f32) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let a = std::f64::consts::TAU * hz as f64 * i as f64 / RATE as f64;
        (re, im) = (re + *v as f64 * a.cos(), im + *v as f64 * a.sin());
    }
    (re * re + im * im).sqrt() * 2.0 / x.len() as f64
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// Every advanced parameter away from its default.
fn moved_away(frame: u32) -> Vec<TimedEvent> {
    (PARAM_MID_GAIN..PARAM_COUNT)
        .map(|id| {
            let spec = &PARAM_SPECS[id as usize];
            let v = spec.min + (spec.max - spec.min) * 0.7;
            TimedEvent::Param(frame, id, if spec.is_stepped() { v.round() } else { v })
        })
        .collect()
}

fn back_at_defaults(frame: u32) -> Vec<TimedEvent> {
    (PARAM_MID_GAIN..PARAM_COUNT)
        .map(|id| TimedEvent::Param(frame, id, PARAM_SPECS[id as usize].default))
        .collect()
}

/// The first frame from which every output frame equals the input bit for bit.
fn exact_from(out: &(Vec<f32>, Vec<f32>), input: (&[f32], &[f32])) -> usize {
    (0..input.0.len())
        .rev()
        .find(|&i| {
            out.0[i].to_bits() != input.0[i].to_bits() || out.1[i].to_bits() != input.1[i].to_bits()
        })
        .map_or(0, |i| i + 1)
}

#[test]
fn every_stage_is_skipped_at_its_default_and_the_output_is_the_input() {
    let mut events = moved_away(100);
    events.extend(back_at_defaults(6000));
    let frames = 6000 + 2 * RATE + 4000;
    for (l, r) in [
        (noise(frames, 20), noise(frames, 21)),
        (vec![1.0f32; frames], vec![1e-8f32; frames]),
    ] {
        let out = render(&plugin(), (&l, &r), &events, 480);
        // The bands release one second after the return; their fade and the crossfades
        // end within 20 ms of that.
        let from = exact_from(&out, (&l, &r));
        assert!(from <= 6000 + RATE + 1000, "exact from frame {from}");
        assert!(
            from > 6000 + RATE,
            "not before the hold has run out: {from}"
        );
    }
}

/// The bands release on exactly `return frame + sample rate`, however the host cuts blocks.
#[test]
fn a_block_cut_does_not_move_the_release_frame() {
    let frames = 60_000;
    let (l, r) = (noise(frames, 22), noise(frames, 23));
    let events = [
        set(PARAM_LOW_WIDTH, 50.0),
        TimedEvent::Param(1000, PARAM_LOW_WIDTH, 100.0),
    ];
    let whole = render(&plugin(), (&l, &r), &events, frames);
    let release = 1000 + RATE;
    let from = exact_from(&whole, (&l, &r));
    // The 20 ms fade (960 frames) starts on the release frame; one more frame runs the
    // last, unity step through the side stage.
    assert!(
        (release + 960..=release + 962).contains(&from),
        "exact from {from}"
    );
    for block in [4096, 53, 1, release, release - 1, release + 1] {
        let cut = render(&plugin(), (&l, &r), &events, block);
        assert_eq!(bits(&whole.0), bits(&cut.0), "left, blocks of {block}");
        assert_eq!(bits(&whole.1), bits(&cut.1), "right, blocks of {block}");
    }
}

#[test]
fn a_band_width_swept_through_100_does_not_release_the_bands() {
    let frames = 100_000;
    let (l, r) = (noise(frames, 24), noise(frames, 25));
    let events = [
        set(PARAM_LOW_WIDTH, 60.0),
        TimedEvent::Param(20_000, PARAM_LOW_WIDTH, 100.0),
        TimedEvent::Param(30_000, PARAM_LOW_WIDTH, 140.0),
        TimedEvent::Param(60_000, PARAM_LOW_WIDTH, 100.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 480);
    // 20,000 + 48,000 = 68,000 passed with the width away at 30,000; the last return is
    // at 60,000, so the bands are still on at 100,000: the all-pass colour is there.
    let same = (90_000..frames)
        .filter(|&i| out.0[i] == l[i] && out.1[i] == r[i])
        .count();
    assert_eq!(
        same, 0,
        "frames equal to the input while the bands should run"
    );
}

#[test]
fn the_bands_release_one_second_after_all_three_are_back_at_100() {
    let frames = 60_000;
    let (l, r) = (noise(frames, 26), noise(frames, 27));
    let events = [
        set(PARAM_HIGH_WIDTH, 30.0),
        set(PARAM_LOW_WIDTH, 150.0),
        TimedEvent::Param(2000, PARAM_HIGH_WIDTH, 100.0),
        TimedEvent::Param(3000, PARAM_LOW_WIDTH, 100.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 1000);
    let release = 3000 + RATE;
    // Still on the frame before the release (all-passed, not the input) ...
    let before = (release - 3000..release)
        .filter(|&i| out.0[i] == l[i] && out.1[i] == r[i])
        .count();
    assert_eq!(before, 0, "still engaged before the release frame");
    // ... and off for good once the fade is over.
    assert_eq!(exact_from(&out, (&l, &r)), release + 961);
}

#[test]
fn engaging_the_bands_has_no_step() {
    // A constant, and a low sine: moving a band width must not step the signal.
    let frames = 8000;
    let constant = (vec![0.5f32; frames], vec![0.2f32; frames]);
    let engage = [TimedEvent::Param(3000, PARAM_LOW_WIDTH, 0.0)];
    let out = render(&plugin(), (&constant.0, &constant.1), &engage, 256);
    for ch in [&out.0, &out.1] {
        // Side 0.15 fades to 0 over 960 frames: 1.6e-4 a frame; the cold filters would
        // have stepped by the whole 0.5.
        assert!(
            max_step(&ch[2900..]) < 4e-4,
            "constant: {}",
            max_step(&ch[2900..])
        );
    }
    let (l, r) = (sine(frames, 100.0, 0.5), sine(frames, 100.0, 0.25));
    let natural = max_step(&l).max(max_step(&r));
    let out = render(&plugin(), (&l, &r), &engage, 256);
    for ch in [&out.0, &out.1] {
        let step = max_step(&ch[2900..]);
        assert!(
            step < natural * 1.2,
            "sine: {step} against its own {natural}"
        );
    }
}

#[test]
fn the_three_bands_at_equal_widths_equal_plain_width() {
    let frames = 20_000;
    let (l, r) = (noise(frames, 28), noise(frames, 29));
    let w = 1.5;
    let events = [
        set(PARAM_LOW_WIDTH, 150.0),
        set(PARAM_MID_WIDTH, 150.0),
        set(PARAM_HIGH_WIDTH, 150.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 480);
    // Width 150 % through the two all-passes on mid and on side.
    let mut ap = [(120.0, 3000.0); 2].map(|(a, b)| {
        (
            crossover::Lr4Allpass::new(a, RATE as f32),
            crossover::Lr4Allpass::new(b, RATE as f32),
        )
    });
    for i in 0..frames {
        let (m, s) = mid_side::encode(l[i], r[i]);
        let m = ap[0].1.tick(ap[0].0.tick(m));
        let s = ap[1].1.tick(ap[1].0.tick(s));
        let (el, er) = mid_side::decode(m, w * s);
        if i > 5000 {
            assert!((out.0[i] - el).abs() < 2e-5, "left at {i}");
            assert!((out.1[i] - er).abs() < 2e-5, "right at {i}");
        }
    }
}

#[test]
fn the_low_band_at_zero_makes_the_bass_mono() {
    let frames = 24_000;
    let bass = sine(frames, 50.0, 0.5);
    let high: Vec<f32> = sine(frames, 5000.0, 0.3);
    let high_shifted: Vec<f32> = (0..frames)
        .map(|i| 0.3 * (i as f32 * 5000.0 * std::f32::consts::TAU / RATE as f32 + 1.0).sin())
        .collect();
    let l: Vec<f32> = bass.iter().zip(&high).map(|(a, b)| a + b).collect();
    let r: Vec<f32> = bass
        .iter()
        .zip(&high_shifted)
        .map(|(a, b)| -a + b)
        .collect();
    let out = render(&plugin(), (&l, &r), &[set(PARAM_LOW_WIDTH, 0.0)], 480);
    let side = |l: &[f32], r: &[f32]| -> Vec<f32> {
        l[12_000..]
            .iter()
            .zip(&r[12_000..])
            .map(|(a, b)| (a - b) * 0.5)
            .collect()
    };
    let (before, after) = (side(&l, &r), side(&out.0, &out.1));
    // The LR4's high-pass leaks (50 / 120)^4, about 3 %, into the band above the split.
    let bass_left = amplitude(&after, 50.0) / amplitude(&before, 50.0);
    assert!(bass_left < 0.05, "bass left in the side: {bass_left}");
    let kept = amplitude(&after, 5000.0) / amplitude(&before, 5000.0);
    assert!(
        (kept - 1.0).abs() < 0.05,
        "the highs' image is kept: {kept}"
    );
}

#[test]
fn width_zero_is_mono_with_every_other_stage_set() {
    let frames = 8000;
    let (l, r) = (noise(frames, 30), noise(frames, 31));
    let mut events = moved_away(0);
    events.push(set(PARAM_WIDTH, 0.0));
    // Pan and Rotation place the point image, so they stay out; so does Solo.
    events.extend([
        set(PARAM_PAN, 0.0),
        set(PARAM_ROTATION, 0.0),
        set(PARAM_PAN_L, -100.0),
        set(PARAM_PAN_R, 100.0),
        set(PARAM_SOLO, 0.0),
        set(PARAM_DELAY_L, 0.0),
        set(PARAM_DELAY_R, 4.0),
    ]);
    let out = render(&plugin(), (&l, &r), &events, 480);
    // The width has glided to 0 after about 100 ms.
    assert_eq!(bits(&out.0[6000..]), bits(&out.1[6000..]), "left = right");
    assert!(out.0[6000..].iter().any(|x| x.abs() > 0.01), "not silence");
}

/// All stages away from their defaults, the width at 0 (so the output is one signal).
fn everything_away_at_width_zero() -> Settings {
    Settings {
        width: 0.0,
        mid_gain: 2.0,
        side_gain: 2.0,
        delay_ms: [0.0, 4.0],
        band_widths: [0.0, 1.5, 0.3],
        stereoize: 1.0,
        ..Settings::default()
    }
}

#[test]
fn width_zero_is_mono_while_the_bands_fade_and_stereoize_ramps() {
    let (l, r) = (noise(8000, 60), noise(8000, 61));
    let start = Settings {
        width: 0.0,
        ..Settings::default()
    };
    let mut chain = Chain::new(RATE as f32, &start);
    chain.set_targets(&everything_away_at_width_zero());
    for i in 0..8000 {
        let (a, b) = chain.tick(l[i], r[i]);
        assert_eq!(a.to_bits(), b.to_bits(), "left = right at {i}");
    }
}

#[test]
fn a_delay_of_n_samples_delays_that_channel_by_exactly_n() {
    let frames = 6000;
    let (l, r) = (noise(frames, 32), noise(frames, 33));
    // 0.5 ms = 24 samples; 1.25 ms = 60.
    let out = render(
        &plugin(),
        (&l, &r),
        &[set(PARAM_DELAY_L, 0.5), set(PARAM_DELAY_R, 1.25)],
        480,
    );
    for i in 600..frames {
        assert_eq!(out.0[i], l[i - 24], "left at {i}");
        assert_eq!(out.1[i], r[i - 60], "right at {i}");
    }
}

#[test]
fn a_delay_moved_off_zero_reads_no_stale_audio() {
    let frames = 100_000;
    let mut l = noise(frames, 34);
    l[2000..].fill(0.0);
    let r = l.clone();
    let out = render(
        &plugin(),
        (&l, &r),
        &[TimedEvent::Param(50_000, PARAM_DELAY_L, 5.0)],
        480,
    );
    assert!(
        out.0[50_000..].iter().all(|x| *x == 0.0),
        "no old audio appears"
    );
    // Fresh signal after the move comes through, delayed.
    let mut l = vec![0.0f32; frames];
    l[60_000..].copy_from_slice(&noise(frames - 60_000, 35));
    let out = render(
        &plugin(),
        (&l, &l),
        &[TimedEvent::Param(50_000, PARAM_DELAY_L, 5.0)],
        480,
    );
    assert_eq!(out.0[61_000], l[61_000 - 240]);
}

#[test]
fn a_delay_change_does_not_click() {
    let frames = 20_000;
    let x = sine(frames, 200.0, 0.5);
    // The middle ones land inside the first fade.
    let events = [
        TimedEvent::Param(5000, PARAM_DELAY_L, 3.0),
        TimedEvent::Param(5100, PARAM_DELAY_L, 0.4),
        TimedEvent::Param(5200, PARAM_DELAY_L, 2.0),
        TimedEvent::Param(12_000, PARAM_DELAY_L, 0.4),
    ];
    let out = render(&plugin(), (&x, &x), &events, 480);
    let natural = max_step(&x);
    let step = max_step(&out.0);
    // A hard tap change would step by up to 0.28.
    assert!(
        step < natural + 0.005,
        "step {step}, the sine's own {natural}"
    );
}

#[test]
fn a_delay_swept_by_automation_every_block_has_no_step_and_ends_on_its_target() {
    let frames = 24_000;
    let x = sine(frames, 1000.0, 0.5);
    let natural = max_step(&x);
    for block in [32, 64, 128, 256, 512, 4096] {
        // 0 -> 20 ms in 0.25 s, a new value at every block start.
        let targets: Vec<(usize, f64)> = (0..12_000 / block + 1)
            .map(|b| {
                (
                    b * block,
                    20.0 * (b as f64 * block as f64 / 12_000.0).min(1.0),
                )
            })
            .collect();
        let events: Vec<TimedEvent> = targets
            .iter()
            .map(|&(frame, ms)| TimedEvent::Param(frame as u32, PARAM_DELAY_L, ms))
            .collect();
        let out = render(&plugin(), (&x, &x), &events, block);
        let step = max_step(&out.0);
        assert!(
            step <= natural * 1.5,
            "blocks of {block}: step {step}, the sine's own {natural}"
        );
        let tap = (targets.last().unwrap().1 * 48.0).round() as usize;
        assert_eq!(out.0[20_000], x[20_000 - tap], "blocks of {block}");
    }
}

#[test]
fn pan_returning_to_centre_has_no_step() {
    let frames = 30_000;
    let l = sine(frames, 150.0, 0.5);
    let silent = vec![0.0f32; frames];
    let events = [
        set(PARAM_PAN, 100.0),
        TimedEvent::Param(12_000, PARAM_PAN, 0.0),
    ];
    let out = render(&plugin(), (&l, &silent), &events, 480);
    let natural = max_step(&l);
    for ch in [&out.0, &out.1] {
        assert!(max_step(ch) < natural * 1.2, "step {}", max_step(ch));
    }
    assert_eq!(
        out.0[frames - 1].to_bits(),
        l[frames - 1].to_bits(),
        "back at the input"
    );
}

#[test]
fn dual_pan_with_reversed_edges_equals_a_swap() {
    let (l, r) = (noise(9600, 36), noise(9600, 37));
    let out = render(
        &plugin(),
        (&l, &r),
        &[set(PARAM_PAN_L, 100.0), set(PARAM_PAN_R, -100.0)],
        480,
    );
    let swapped = render(&plugin(), (&l, &r), &[set(PARAM_SWAP, 1.0)], 480);
    assert_eq!(bits(&out.0[6000..]), bits(&swapped.0[6000..]));
    assert_eq!(bits(&out.1[6000..]), bits(&swapped.1[6000..]));
}

#[test]
fn pan_and_dual_pan_compose_as_the_formula_says() {
    let (l, r) = (noise(9600, 38), noise(9600, 39));
    let events = [
        set(PARAM_PAN, 40.0),
        set(PARAM_PAN_L, -50.0),
        set(PARAM_PAN_R, 80.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 480);
    let (ll, lr, rl, rr) = image_gains(0.4, -0.5, 0.8);
    for i in 6000..9600 {
        assert!(
            (out.0[i] - (l[i] * ll + r[i] * rl)).abs() < 1e-6,
            "left at {i}"
        );
        assert!(
            (out.1[i] - (l[i] * lr + r[i] * rr)).abs() < 1e-6,
            "right at {i}"
        );
    }
}

#[test]
fn rotation_keeps_the_power_and_turns_a_hard_right_source_anti_phase() {
    let (l, r) = (noise(9600, 40), noise(9600, 41));
    let out = render(&plugin(), (&l, &r), &[set(PARAM_ROTATION, 30.0)], 480);
    let power = |a: &[f32], b: &[f32]| -> f64 {
        a[6000..]
            .iter()
            .zip(&b[6000..])
            .map(|(x, y)| (*x as f64).powi(2) + (*y as f64).powi(2))
            .sum()
    };
    let ratio = power(&out.0, &out.1) / power(&l, &r);
    assert!((ratio - 1.0).abs() < 1e-4, "power ratio {ratio}");

    let silent = vec![0.0f32; 9600];
    let out = render(&plugin(), (&silent, &r), &[set(PARAM_ROTATION, 45.0)], 480);
    for i in 6000..9600 {
        assert!((out.0[i] + out.1[i]).abs() < 1e-6, "anti-phase at {i}");
        assert!(
            (out.1[i] - r[i] * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5,
            "at {i}"
        );
    }
}

#[test]
fn a_reset_leaves_no_pre_reset_audio_in_a_delay() {
    let settings = Settings {
        delay_ms: [5.0, 5.0],
        ..Settings::default()
    };
    let mut chain = Chain::new(RATE as f32, &settings);
    for x in noise(2000, 62) {
        chain.tick(x, x);
    }
    chain.snap();
    for i in 0..1000 {
        assert_eq!(chain.tick(0.0, 0.0), (0.0, 0.0), "frame {i}");
    }
}

#[test]
fn a_reset_applies_a_split_that_moved_while_the_bands_were_idle() {
    // A 200 Hz side tone: the Mid band at the old split (120 Hz), the Low band at 400 Hz.
    let tone = sine(RATE, 200.0, 0.5);
    let mut chain = Chain::new(RATE as f32, &Settings::default());
    let moved = Settings {
        splits_hz: [400.0, 3000.0],
        ..Settings::default()
    };
    chain.set_targets(&moved);
    for _ in 0..100 {
        chain.tick(0.0, 0.0);
    }
    chain.set_targets(&Settings {
        band_widths: [0.0, 1.0, 1.0],
        ..moved
    });
    chain.snap();
    let out: Vec<f32> = tone.iter().map(|&x| chain.tick(x, -x).0).collect();
    let side = amplitude(&out[RATE / 2..], 200.0);
    assert!(side < 0.05, "the tone sits in the muted Low band: {side}");
}

#[test]
fn engaging_the_bands_during_the_release_fade_reverses_it_without_a_step() {
    let frames = 56_000;
    let (l, r) = (vec![0.5f32; frames], vec![0.2f32; frames]);
    // Back at 100 % at 3000: the release fade runs from about 51,000 for 960 frames.
    let events = [
        set(PARAM_LOW_WIDTH, 0.0),
        TimedEvent::Param(3000, PARAM_LOW_WIDTH, 100.0),
        TimedEvent::Param(51_300, PARAM_LOW_WIDTH, 0.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 480);
    // The side fades 1.6e-4 a frame at most; a jump would be the whole 0.15.
    assert!(
        max_step(&out.0[50_000..]) < 4e-4,
        "step {}",
        max_step(&out.0[50_000..])
    );
    assert!((out.0[55_000] - 0.35).abs() < 1e-3, "engaged again");
}

#[test]
fn stereoize_returning_to_zero_has_no_step_at_the_arrival() {
    let frames = 30_000;
    let x = sine(frames, 1000.0, 0.5);
    let events = [
        set(PARAM_STEREOIZE, 100.0),
        TimedEvent::Param(10_000, PARAM_STEREOIZE, 0.0),
    ];
    let out = render(&plugin(), (&x, &x), &events, 480);
    let side: Vec<f32> = out.0.iter().zip(&out.1).map(|(l, r)| l - r).collect();
    // The glide arrives about 4,400 frames after 10,000; -80 dB is 1e-4.
    let step = max_step(&side[14_000..]);
    assert!(step < 1e-4, "step {step}");
}

#[test]
fn stereoize_that_went_idle_starts_clean_when_turned_on_again() {
    let m = noise(30_000, 63);
    let events = [
        set(PARAM_STEREOIZE, 100.0),
        TimedEvent::Param(6000, PARAM_STEREOIZE, 0.0),
        TimedEvent::Param(20_000, PARAM_STEREOIZE, 100.0),
    ];
    let again = render(&plugin(), (&m, &m), &events, 480);
    let fresh = render(
        &plugin(),
        (&m, &m),
        &[TimedEvent::Param(20_000, PARAM_STEREOIZE, 100.0)],
        480,
    );
    assert_eq!(bits(&again.0[20_000..]), bits(&fresh.0[20_000..]));
    assert_eq!(bits(&again.1[20_000..]), bits(&fresh.1[20_000..]));
}

#[test]
fn stereoize_through_the_plugin_keeps_the_mono_sum() {
    let m = noise(9600, 42);
    let out = render(&plugin(), (&m, &m), &[set(PARAM_STEREOIZE, 100.0)], 480);
    let mut side = 0.0f64;
    for i in 6000..9600 {
        assert!(
            (out.0[i] + out.1[i] - 2.0 * m[i]).abs() < 1e-5,
            "sum at {i}"
        );
        side += ((out.0[i] - out.1[i]) as f64).powi(2);
    }
    assert!(side > 1.0, "a side was made: {side}");
}

mod solo_tests {
    use super::*;

    #[test]
    fn each_mode_plays_its_signal_on_both_channels() {
        let (l, r) = (noise(4000, 43), noise(4000, 44));
        for (mode, pick) in [
            (
                1.0,
                (|l, r| mid_side::encode(l, r).0) as fn(f32, f32) -> f32,
            ),
            (2.0, |l, r| mid_side::encode(l, r).1),
            (3.0, |l, _| l),
            (4.0, |_, r| r),
        ] {
            let out = render(&plugin(), (&l, &r), &[set(PARAM_SOLO, mode)], 480);
            for i in 1000..4000 {
                let want = pick(l[i], r[i]).to_bits();
                assert_eq!(
                    (out.0[i].to_bits(), out.1[i].to_bits()),
                    (want, want),
                    "mode {mode} at {i}"
                );
            }
        }
    }

    #[test]
    fn an_offline_render_ignores_solo() {
        let (l, r) = (noise(4000, 45), noise(4000, 46));
        let p = plugin();
        let render_ext =
            unsafe { p.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
        assert!(unsafe { (render_ext.set)(p.ptr(), CLAP_RENDER_OFFLINE) });
        let out = render(&p, (&l, &r), &[set(PARAM_SOLO, 2.0)], 480);
        assert_eq!((bits(&out.0), bits(&out.1)), (bits(&l), bits(&r)));
    }

    #[test]
    fn switching_to_offline_with_the_solo_on_drops_it_at_once() {
        let (l, r) = (noise(4000, 49), noise(4000, 50));
        let p = plugin();
        let _ = render(&p, (&l, &r), &[set(PARAM_SOLO, 2.0)], 480);
        let render_ext =
            unsafe { p.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
        assert!(unsafe { (render_ext.set)(p.ptr(), CLAP_RENDER_OFFLINE) });
        let out = render(&p, (&l, &r), &[], 480);
        assert_eq!((bits(&out.0), bits(&out.1)), (bits(&l), bits(&r)));
    }

    #[test]
    fn a_change_crossfades_over_5_ms() {
        let (l, r) = (noise(4000, 47), noise(4000, 48));
        let out = render(
            &plugin(),
            (&l, &r),
            &[TimedEvent::Param(2000, PARAM_SOLO, 3.0)],
            480,
        );
        assert_eq!(out.1[1999], r[1999], "not before");
        for k in 0..239 {
            let w = (k + 1) as f32 / 240.0;
            let want = r[2000 + k] * (1.0 - w) + l[2000 + k] * w;
            assert!(
                (out.1[2000 + k] - want).abs() < 1e-5,
                "frame {k} of the fade"
            );
        }
        assert_eq!(out.1[2240], l[2240], "done after 240 frames");
    }
}

#[test]
fn latency_is_zero_in_every_state() {
    let p = plugin();
    assert_eq!(p.latency(), Some(0));
    let moved: Vec<(u32, f64)> = moved_away(0)
        .iter()
        .map(|e| match e {
            TimedEvent::Param(_, id, v) => (*id, *v),
            _ => unreachable!(),
        })
        .collect();
    p.flush_values(&moved);
    assert_eq!(p.latency(), Some(0));
    let (l, r) = (noise(2000, 49), noise(2000, 50));
    render(&p, (&l, &r), &[], 256);
    assert_eq!(p.latency(), Some(0));
}
