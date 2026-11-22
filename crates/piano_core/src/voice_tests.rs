use crate::voice::{Blend, Pair, Role};

const RATES: [f64; 2] = [44_100.0, 48_000.0];

fn role(far: bool) -> Role {
    if far {
        Role::Far
    } else {
        Role::Main
    }
}

fn pair(angle: f32, coherence: f32, rate: f64) -> Pair {
    Pair {
        angle,
        coherence,
        wait: 0,
        fade_frames: (0.15 * rate).round() as usize,
    }
}

/// The largest difference in dB between the fade's weights and the exact curve, over a spread
/// of angles and coherences, at both host rates.
fn worst_deviation_db() -> f64 {
    let mut worst = 0.0f64;
    for rate in RATES {
        for angle in [0.05f32, 0.3, 0.6, std::f32::consts::FRAC_PI_4] {
            for coherence in [0.0f32, 0.3, 0.5, 0.9, 1.0] {
                for far in [false, true] {
                    let mut blend = Blend::new(pair(angle, coherence, rate), role(far));
                    let fade = (0.15 * rate).round() as usize;
                    for done in 1..fade {
                        let got = blend.next().expect("the fade runs");
                        let want = blend.exact(done);
                        // The far voice's weight reaches 0, where a ratio means nothing: its
                        // error counts against the full scale of 1.
                        let db = if far {
                            20.0 * (1.0 + f64::from((got - want).abs())).log10()
                        } else {
                            20.0 * f64::from(got / want).log10()
                        };
                        worst = worst.max(db.abs());
                    }
                }
            }
        }
    }
    worst
}

#[test]
fn the_fades_weights_follow_the_exact_curve_to_a_thousandth_of_a_db() {
    let worst = worst_deviation_db();
    assert!(worst < 1e-4, "worst deviation {worst} dB");
}

#[test]
fn the_fade_starts_on_the_waiting_weight_and_ends_with_the_near_voice_alone() {
    for far in [false, true] {
        let mut blend = Blend::new(pair(0.5, 0.5, 48_000.0), role(far));
        let steady = blend.exact(0);
        let first = blend.next().expect("a weight");
        assert!(
            (first / steady - 1.0).abs() < 1e-3,
            "no step at the fade's start"
        );
        let mut last = Some(first);
        for _ in 1..7_200 {
            last = blend.next();
        }
        assert_eq!(last, if far { None } else { Some(1.0) });
    }
}
