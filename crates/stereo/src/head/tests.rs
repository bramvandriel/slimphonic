use super::*;
use crate::{image_gains, moved_position};

const FS: f32 = 48_000.0;

/// Gain in dB of the shelf's digital response at `hz`.
fn shelf_db(position: f32, hz: f32) -> f32 {
    let [b0, b1, a1] = shelf(position, FS);
    let w = 2.0 * std::f32::consts::PI * hz / FS;
    let (c, s) = (w.cos(), w.sin());
    let (nr, ni) = (b0 + b1 * c, -b1 * s);
    let (dr, di) = (1.0 + a1 * c, -a1 * s);
    20.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt().log10()
}

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

#[test]
fn time_difference_is_zero_at_the_centre_and_woodworth_at_the_edge() {
    assert_eq!(time_difference(0.0), 0.0);
    assert!((time_difference(1.0) - 0.000656).abs() < 0.000002);
    assert_eq!(time_difference(-0.6), time_difference(0.6));
    let mut last = 0.0;
    for i in 1..=20 {
        let t = time_difference(i as f32 / 20.0);
        assert!(t > last);
        last = t;
    }
}

#[test]
fn alphas_are_the_published_values_and_the_shelf_follows_them() {
    let (n, f) = alphas(0.0);
    assert!((n - 0.756).abs() < 0.002 && (f - 0.756).abs() < 0.002);
    for p in [0.25, 0.5, 1.0] {
        let (n, f) = alphas(p);
        assert!((shelf_db(p, 20.0) - db(0.5)).abs() < 0.05);
        let top = db(n / (n + f));
        assert!((shelf_db(p, 23_900.0) - top).abs() < 0.8, "p {p}");
    }
    assert!((shelf_db(0.5, 5.0) - db(0.5)).abs() < 0.01);
}

#[test]
fn shelf_is_exactly_a_half_at_the_centre() {
    // A pole and a zero that cancel: b1 = a1 / 2 exactly, so the section is a flat 0.5.
    let [b0, b1, a1] = shelf(0.0, FS);
    assert_eq!((b0, b1), (0.5, 0.5 * a1));
    for hz in [20.0, 1000.0, 15_000.0] {
        assert!((shelf_db(0.0, hz) - db(0.5)).abs() < 1e-4, "{hz} Hz");
    }
}

#[test]
fn far_to_near_treble_ratio_follows_the_head_shadow() {
    let mut last = 0.0;
    for (p, want) in [(0.25, -10.0), (0.5, -20.8), (0.75, -25.6), (1.0, -26.0)] {
        let (an, af) = alphas(p);
        let ratio = db(af / an);
        assert!((ratio - want).abs() < 0.3, "p {p}: {ratio}");
        assert!(ratio < last);
        last = ratio;
    }
}

type Cell = Option<(f32, f32)>;

fn c(db: f32, hz: f32) -> Cell {
    Some((db, hz))
}

/// The plan's table: (position, [(shadow, time, dB, Hz)]); the other channel sits at the
/// centre, where it has no dip, so the pair's worst is this channel's.
#[test]
fn mono_dip_matches_the_plans_table() {
    let rows: [(f32, [Cell; 4]); 4] = [
        (
            0.25,
            [
                c(-17.9, 2530.0),
                c(-12.5, 2290.0),
                c(-10.1, 1990.0),
                c(-6.9, 4200.0),
            ],
        ),
        (
            0.5,
            [
                c(-11.4, 1310.0),
                c(-10.9, 1100.0),
                c(-12.3, 947.0),
                c(-7.0, 1610.0),
            ],
        ),
        (
            0.75,
            [
                c(-6.9, 932.0),
                c(-9.2, 773.0),
                c(-14.0, 688.0),
                c(-8.1, 1160.0),
            ],
        ),
        (1.0, [None, c(-4.7, 599.0), c(-15.6, 579.0), c(-9.2, 984.0)]),
    ];
    for (p, cells) in rows {
        for (cell, (shadow, time)) in
            cells
                .iter()
                .zip([(0.0, 1.0), (0.5, 1.0), (1.0, 1.0), (1.0, 0.5)])
        {
            let got = mono_dip(p, 0.0, shadow, time);
            match (cell, got) {
                (None, None) => {}
                (Some((d, hz)), Some((gd, ghz))) => {
                    assert!(
                        (gd - d).abs() < 0.7,
                        "p {p} s {shadow} t {time}: {gd} dB vs {d}"
                    );
                    // The p 1, Shadow 50 dip is flat (0.1 dB over 520..600 Hz); the plan's 599 Hz is
                    // 11% above its true minimum (540 Hz), so that one cell gets 12%.
                    let tolerance = if p == 1.0 && shadow == 0.5 {
                        0.12
                    } else {
                        0.08
                    };
                    assert!(
                        (ghz / hz - 1.0).abs() < tolerance,
                        "p {p} s {shadow} t {time}: {ghz} Hz vs {hz}"
                    );
                }
                _ => panic!("p {p} s {shadow} t {time}: {got:?} vs {cell:?}"),
            }
        }
    }
}

#[test]
fn mono_dip_is_none_at_time_zero_and_for_a_hard_pan_without_shadow() {
    for p in [0.0, 0.25, 0.5, 0.75, 1.0, -0.6] {
        for shadow in [0.0, 0.3, 1.0] {
            assert_eq!(mono_dip(p, -p, shadow, 0.0), None, "p {p} shadow {shadow}");
        }
    }
    assert_eq!(mono_dip(1.0, -1.0, 0.0, 1.0), None);
}

#[test]
fn moved_position_feeds_image_gains() {
    let (l, r) = crate::constant_power((moved_position(0.5, -1.0) + 1.0) * 0.5);
    let (a, b, _, _) = image_gains(0.5, -1.0, 1.0);
    assert_eq!((l, r), (a, b));
}
