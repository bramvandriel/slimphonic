use super::*;

/// The three arm/record/play tiers: once per bar while merely armed,
/// twice per bar once the DAW's Record button is also on, and once
/// per beat (whatever the time signature) once the transport is
/// actually playing too.
#[test]
fn armed_pulse_period_reflects_all_three_tiers() {
    assert_eq!(armed_pulse_period_beats(false, false, 4.0), 4.0);
    // Playing alone, with the DAW record button off, is still just
    // "armed" for pulse-rate purposes -- the literal three-tier rule
    // gates the fast/aligned tiers on the record button, not on
    // `playing` by itself.
    assert_eq!(armed_pulse_period_beats(false, true, 4.0), 4.0);
    assert_eq!(armed_pulse_period_beats(true, false, 4.0), 2.0);
    assert_eq!(armed_pulse_period_beats(true, true, 4.0), 1.0);
    // Beat-aligned means exactly one beat regardless of the time
    // signature's own beat count.
    assert_eq!(armed_pulse_period_beats(true, true, 3.0), 1.0);
}

/// Full tint at the start of every bar, fading to black by its end,
/// then snapping bright again at the next bar -- the sawtooth math
/// itself, independent of playing/stopped or whether it actually gets
/// drawn (see `row_background_tests` for that part). Once per bar,
/// not once per beat: a per-beat pulse read as too busy at any real
/// tempo.
#[test]
fn pulses_once_per_bar_while_playing() {
    // 4/4: a bar is 4 beats.
    assert_eq!(armed_pulse_fraction(true, 0.0, 0.0, 120.0, 4.0), 1.0);
    assert!((armed_pulse_fraction(true, 2.0, 0.0, 120.0, 4.0) - 0.5).abs() < 1e-6);
    assert!(
        armed_pulse_fraction(true, 3.99, 0.0, 120.0, 4.0) < 0.01,
        "expected the fade to be nearly black just before the next bar"
    );
    // Wrapping to a new bar snaps back to full tint, same as beat 0.
    assert_eq!(
        armed_pulse_fraction(true, 12.0, 0.0, 120.0, 4.0),
        armed_pulse_fraction(true, 0.0, 0.0, 120.0, 4.0)
    );
    // Partway through the *second* bar (not a fresh reset at beat 4).
    assert!((armed_pulse_fraction(true, 4.0, 0.0, 120.0, 4.0) - 1.0).abs() < 1e-6);
    assert!((armed_pulse_fraction(true, 5.0, 0.0, 120.0, 4.0) - 0.75).abs() < 1e-6);
}

/// A 3/4 bar is 3 beats, not 4 -- the pulse must follow the actual
/// time signature, not a hardcoded bar length.
#[test]
fn pulse_period_follows_the_real_time_signature() {
    assert!((armed_pulse_fraction(true, 1.5, 0.0, 120.0, 3.0) - 0.5).abs() < 1e-6);
    assert_eq!(
        armed_pulse_fraction(true, 3.0, 0.0, 120.0, 3.0),
        armed_pulse_fraction(true, 0.0, 0.0, 120.0, 3.0)
    );
}

/// While stopped, the pulse still runs off wall-clock UI time scaled
/// by tempo, so an armed track visibly waits instead of freezing.
#[test]
fn pulses_from_ui_time_while_stopped() {
    // At 120 BPM, one beat is 0.5s, so a 4-beat bar is 2s; 1s in is
    // exactly half a bar.
    assert!((armed_pulse_fraction(false, 0.0, 1.0, 120.0, 4.0) - 0.5).abs() < 1e-6);
}
