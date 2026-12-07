//! The three modes: only the chosen mode's controls are heard.

use super::advanced::max_step;
use super::*;

/// The parameters each mode shows; Mode, Output and Listen work in all of them.
const SHOWN: [(f64, &[u32]); 3] = [
    (
        0.0,
        &[
            PARAM_WIDTH,
            PARAM_BALANCE_PAN,
            PARAM_SWAP,
            PARAM_MID_GAIN,
            PARAM_SIDE_GAIN,
            PARAM_LOW_WIDTH,
            PARAM_MID_WIDTH,
            PARAM_HIGH_WIDTH,
            PARAM_LOW_SPLIT,
            PARAM_HIGH_SPLIT,
            PARAM_STEREOIZE,
        ],
    ),
    (
        1.0,
        &[PARAM_PAN_L, PARAM_PAN_R, PARAM_POLARITY_L, PARAM_POLARITY_R],
    ),
    (
        2.0,
        &[PARAM_POSITION_PAN, PARAM_SPREAD, PARAM_TIME, PARAM_SHADOW],
    ),
];

fn sine(frames: usize, hz: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| 0.5 * (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin())
        .collect()
}

#[test]
fn each_mode_ignores_every_hidden_parameter() {
    let (l, r) = (noise(3000, 60), noise(3000, 61));
    for (mode, shown) in SHOWN {
        // Per channel stands off the edges, so a Time or Shadow that leaked in would be heard.
        let base = [
            set(PARAM_MODE, mode),
            set(PARAM_PAN_L, if mode == 1.0 { -40.0 } else { -100.0 }),
            set(PARAM_PAN_R, if mode == 1.0 { 50.0 } else { 100.0 }),
            // Off centre, so a Time or Shadow leaking into Balance or Position is heard.
            set(PARAM_BALANCE_PAN, if mode == 1.0 { 0.0 } else { 30.0 }),
            set(PARAM_POSITION_PAN, if mode == 1.0 { 0.0 } else { 30.0 }),
        ];
        let reference = render(&plugin(), (&l, &r), &base, 480);
        for id in (0..PARAM_COUNT).filter(|id| {
            !shown.contains(id) && ![PARAM_MODE, PARAM_OUTPUT, PARAM_LISTEN].contains(id)
        }) {
            let spec = &PARAM_SPECS[id as usize];
            let away = spec.min + (spec.max - spec.min) * 0.7;
            let events = [&base[..], &[set(id, away)]].concat();
            let out = render(&plugin(), (&l, &r), &events, 480);
            assert_eq!(
                (bits(&out.0), bits(&out.1)),
                (bits(&reference.0), bits(&reference.1)),
                "mode {mode} hears parameter {id}"
            );
        }
    }
}

#[test]
fn position_at_spread_90_pan_centre_and_shadow_0_is_the_input() {
    let (l, r) = (noise(3000, 62), noise(3000, 63));
    let events = [
        set(PARAM_MODE, 2.0),
        set(PARAM_SPREAD, 90.0),
        set(PARAM_TIME, 100.0),
    ];
    let out = render(&plugin(), (&l, &r), &events, 480);
    assert_eq!((bits(&out.0), bits(&out.1)), (bits(&l), bits(&r)));
}

#[test]
fn spread_0_at_pan_centre_gives_left_equal_right() {
    let (l, r) = (noise(9000, 64), noise(9000, 65));
    let events = [set(PARAM_MODE, 2.0), set(PARAM_SPREAD, 0.0)];
    let out = render(&plugin(), (&l, &r), &events, 480);
    // The gains have glided to the centre by 100 ms.
    // The two gains differ by a rounding in the last place.
    for i in 6000..9000 {
        assert!((out.0[i] - out.1[i]).abs() < 1e-6, "at {i}");
    }
}

#[test]
fn a_mode_switch_has_no_step() {
    let (l, r) = (sine(12_000, 220.0), sine(12_000, 330.0));
    let natural = max_step(&l).max(max_step(&r));
    // Every hidden control away from neutral, so the switch has the most to change.
    let setup = [
        set(PARAM_BALANCE_PAN, 30.0),
        set(PARAM_POSITION_PAN, 30.0),
        set(PARAM_PAN_L, 20.0),
        set(PARAM_PAN_R, 60.0),
        set(PARAM_TIME, 100.0),
        set(PARAM_SHADOW, 100.0),
        set(PARAM_WIDTH, 150.0),
    ];
    for (from, to) in [(0.0, 1.0), (0.0, 2.0), (1.0, 2.0), (2.0, 0.0)] {
        let mut events = setup.to_vec();
        events.extend([
            set(PARAM_MODE, from),
            TimedEvent::Param(6011, PARAM_MODE, to),
        ]);
        let out = render(&plugin(), (&l, &r), &events, 480);
        let step = max_step(&out.0).max(max_step(&out.1));
        assert!(
            step < 2.0 * std::f32::consts::SQRT_2 * natural,
            "{from} -> {to}: step {step}, input's own {natural}"
        );
    }
}
