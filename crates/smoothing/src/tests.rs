use super::*;

const SR: f32 = 48_000.0;

#[test]
fn the_coefficient_is_the_decay_per_sample_of_the_time_constant() {
    // After one time constant of samples the step response has covered 1 - 1/e.
    let coeff = one_pole_coeff(10.0, SR);
    let remaining = coeff.powi(480);
    assert!((remaining - (-1.0f32).exp()).abs() < 1e-4, "{remaining}");
}

#[test]
fn one_pole_smoother_moves_toward_target_without_overshoot() {
    let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
    smoother.set_target(1.0);
    let mut prev = smoother.value();
    // ~10.4 time constants: exp(-10.4) is negligible.
    for _ in 0..5000 {
        let v = smoother.tick();
        assert!(v >= prev, "a one-pole smoother moving toward a higher target must never step backward, went from {prev} to {v}");
        assert!(
            v <= 1.0 + 1e-6,
            "a one-pole smoother must never overshoot its own target, got {v} for a target of 1.0"
        );
        prev = v;
    }
    assert!(prev > 0.999, "expected the smoother to have essentially reached its target after 5000 samples, got {prev}");
}

#[test]
fn one_pole_smoother_snap_has_no_glide() {
    let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
    smoother.snap(5.0);
    assert_eq!(smoother.value(), 5.0);
    assert_eq!(
        smoother.tick(),
        5.0,
        "a snapped smoother must not glide away from the value it was just snapped to"
    );
}

#[test]
fn tick_arriving_reaches_a_target_that_is_not_zero_and_stays_exactly_on_it() {
    let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
    smoother.set_target(4.0);
    let mut last = 0.0;
    for _ in 0..20_000 {
        last = smoother.tick_arriving();
    }
    assert_eq!(last, 4.0);
    assert_eq!(smoother.tick_arriving(), 4.0);
}

#[test]
fn tick_arriving_reaches_a_target_of_zero_and_stays_exactly_on_it() {
    let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
    smoother.set_target(0.0);
    let mut last = 1.0;
    for _ in 0..20_000 {
        last = smoother.tick_arriving();
    }
    assert_eq!(last, 0.0);
    assert_eq!(smoother.tick_arriving(), 0.0);
}

#[test]
fn the_first_value_after_rearm_is_taken_at_once_and_later_ones_glide() {
    let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
    smoother.follow(0.5);
    assert!(smoother.tick() > 0.99, "without a rearm it glides");
    smoother.rearm();
    smoother.follow(0.25);
    assert_eq!(smoother.tick(), 0.25);
    smoother.follow(1.0);
    let next = smoother.tick();
    assert!(next > 0.25 && next < 0.26, "later ones glide: {next}");
    smoother.snap(1e-5);
    smoother.follow(0.0);
    smoother.cut_below(1e-4);
    assert_eq!(smoother.value(), 0.0);
}

#[test]
fn rate_limited_tick_never_steps_more_than_max_step_per_sample() {
    // A huge jump: `tick_rate_limited` must never exceed `max_step`.
    let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
    smoother.set_target(10_000.0);
    let max_step = 2.0_f32;
    let mut prev = smoother.value();
    for _ in 0..20_000 {
        let v = smoother.tick_rate_limited(max_step);
        let step = (v - prev).abs();
        assert!(
            step <= max_step + 1e-4,
            "step {step} exceeded max_step {max_step}"
        );
        prev = v;
    }
    assert!((prev - 10_000.0).abs() < 1.0, "expected the rate-limited smoother to still reach essentially its target eventually, got {prev}");
}

#[test]
fn rate_limited_tick_matches_plain_tick_for_small_steps() {
    // Once the natural step is under `max_step`, rate limiting is a
    // no-op.
    let mut a = OnePoleSmoother::new(0.0, 10.0, SR);
    let mut b = OnePoleSmoother::new(0.0, 10.0, SR);
    a.set_target(0.01);
    b.set_target(0.01);
    for _ in 0..100 {
        let va = a.tick();
        let vb = b.tick_rate_limited(1000.0); // a cap far above any step this tiny target could ever produce
        assert!((va - vb).abs() < 1e-6, "expected rate limiting to be a no-op for a step already under max_step, got {va} vs {vb}");
    }
}

#[test]
fn a_ramp_lands_exactly_on_its_target() {
    let mut ramp = LinearRamp::new(0.3);
    ramp.set_target(0.7, 7);
    let mut last = 0.0;
    for _ in 0..7 {
        last = ramp.tick();
    }
    assert_eq!(last, 0.7);
    assert!(ramp.settled());
}

#[test]
fn a_ramp_of_length_zero_jumps() {
    let mut ramp = LinearRamp::new(1.0);
    ramp.set_target(-2.0, 0);
    assert_eq!(ramp.value(), -2.0);
    assert!(ramp.settled());
}

#[test]
fn a_retarget_mid_ramp_starts_from_the_current_value() {
    let mut ramp = LinearRamp::new(0.0);
    ramp.set_target(1.0, 4);
    ramp.tick();
    ramp.tick();
    let mid = ramp.value();
    assert_eq!(mid, 0.5);
    ramp.set_target(0.0, 4);
    assert_eq!(ramp.value(), mid);
    assert_eq!(ramp.left(), 4);
    assert_eq!(ramp.tick(), 0.375);
}

#[test]
fn retargeting_the_same_target_keeps_the_ramp_running() {
    let mut ramp = LinearRamp::at_rest(0.0, 4);
    ramp.retarget(1.0);
    ramp.tick();
    ramp.retarget(1.0);
    assert_eq!(ramp.left(), 3);
    ramp.retarget(0.0);
    assert_eq!(ramp.left(), 4);
}

#[test]
fn a_settled_ramp_holds_bit_exactly() {
    let mut ramp = LinearRamp::new(0.1);
    ramp.set_target(0.2, 3);
    ramp.advance(100);
    for _ in 0..10 {
        assert_eq!(ramp.tick().to_bits(), 0.2f32.to_bits());
    }
}
