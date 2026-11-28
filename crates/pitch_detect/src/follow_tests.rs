use super::*;

const C: u16 = 1;
const A: u16 = 1 << 9;
const B: u16 = 1 << 11;
const ALL: u16 = 0xFFF;

fn hz(note: f64) -> f32 {
    (440.0 * 2f64.powf((note - 69.0) / 12.0)) as f32
}

fn voiced(note: f64) -> Estimate {
    Estimate {
        frame: 0,
        f0_hz: hz(note),
        confidence: 1.0,
        voiced: true,
        rms: 0.1,
    }
}

fn unvoiced() -> Estimate {
    Estimate {
        voiced: false,
        f0_hz: 0.0,
        ..voiced(60.0)
    }
}

fn once(note: f64, attract: u16, keep: u16, hold: f32) -> Followed {
    Follow::new().step(&voiced(note), attract, keep, hold)
}

#[test]
fn follow_has_no_plugin_dependency() {
    // The module names only the crate's own Estimate, and the crate depends on no plugin,
    // host or format crate.
    let source = include_str!("follow.rs");
    let uses: Vec<&str> = source.lines().filter(|l| l.starts_with("use ")).collect();
    assert_eq!(uses, ["use crate::Estimate;"]);
    let manifest = include_str!("../Cargo.toml");
    for name in ["clap", "psola", "stretch", "zuiver", "vst3"] {
        assert!(!manifest.contains(name), "{name} in the manifest");
    }
}

#[test]
fn the_nearest_note_is_found_in_every_octave() {
    for octave_note in (24..=96).step_by(12) {
        let a = octave_note + 9;
        let f = once(f64::from(a) + 0.2, A, 0, 0.0);
        assert_eq!(f.current_note, Some(a));
        assert!((f.cents_from_note - 20.0).abs() < 0.01, "{f:?}");
    }
    // The pitch class A is on offer; G#4 (68) is a semitone below A4, A3 is 11 away.
    assert_eq!(once(68.0, A, 0, 0.0).current_note, Some(69));
    assert_eq!(
        once(61.0, A, 0, 0.0).current_note,
        Some(57),
        "A3 is nearer C#4 than A4"
    );
}

#[test]
fn a_tie_takes_the_lower_note() {
    assert_eq!(once(70.0, A | B, 0, 0.0).current_note, Some(69));
}

#[test]
fn cents_are_positive_when_the_voice_is_above_the_note() {
    assert!(once(69.3, A, 0, 0.0).cents_from_note > 29.9);
    assert!(once(68.7, A, 0, 0.0).cents_from_note < -29.9);
}

#[test]
fn hysteresis_is_a_function_of_hold() {
    assert_eq!(hysteresis_cents(0.0), 0.0);
    assert_eq!(hysteresis_cents(0.5), 22.5);
    assert_eq!(hysteresis_cents(1.0), 45.0);
    assert_eq!(hysteresis_cents(7.0), 45.0);
    assert_eq!(hysteresis_cents(f32::NAN), 0.0);
}

fn changes_while_wobbling(hold: f32) -> usize {
    // Start nearer A, then wobble +-40 cents around the midpoint (A#4) at 6 Hz-ish steps.
    let mut follow = Follow::new();
    follow.step(&voiced(69.2), A | B, 0, hold);
    (0..200)
        .filter(|i| {
            let wobble = 0.4 * (f64::from(*i) * 0.9).sin();
            follow
                .step(&voiced(70.0 + wobble), A | B, 0, hold)
                .note_changed
        })
        .count()
}

#[test]
fn a_wobble_around_the_midpoint_changes_note_at_most_once() {
    assert_eq!(changes_while_wobbling(1.0), 0);
    assert!(changes_while_wobbling(0.9) <= 1);
    assert!(
        changes_while_wobbling(0.0) > 10,
        "no hysteresis flips freely"
    );
}

#[test]
fn a_slide_changes_note_once_and_only_past_the_midpoint_by_the_hysteresis() {
    let mut follow = Follow::new();
    let hold = 0.4; // 18 cents
    let mut changes = Vec::new();
    for i in 0..=200 {
        let pitch = 69.0 + f64::from(i) * 0.01;
        if follow.step(&voiced(pitch), A | B, 0, hold).note_changed && i > 0 {
            changes.push(pitch);
        }
    }
    assert_eq!(changes.len(), 1);
    assert!(
        changes[0] > 70.0 + 0.18 - 0.011 && changes[0] < 70.0 + 0.18 + 0.011,
        "{changes:?}"
    );
}

#[test]
fn a_keep_only_note_is_kept_but_never_chosen_fresh() {
    // C is only kept: a fresh pitch on C chooses nothing, a held C stays while sung near it.
    assert_eq!(once(60.0, 0, C, 0.3).current_note, None);
    let mut follow = Follow::new();
    follow.step(&voiced(60.0), C, C, 0.3);
    let f = follow.step(&voiced(60.3), 0, C, 0.3);
    assert_eq!(f.current_note, Some(60));
    assert!(!f.note_changed);
    // Beyond half a semitone plus the hysteresis (13.5 cents) it is dropped, never replaced.
    let far = follow.step(&voiced(60.7), 0, C, 0.3);
    assert_eq!(far.current_note, None);
    // With an attracting note near, the kept one loses to it past the midpoint plus 2 x h.
    let mut follow = Follow::new();
    follow.step(&voiced(60.0), C, C, 0.0);
    assert_eq!(
        follow.step(&voiced(61.4), A | 1 << 1, C, 0.0).current_note,
        Some(61)
    );
    // and a note nearer a kept one than an attracting one stays.
    let mut follow = Follow::new();
    follow.step(&voiced(60.0), C, C, 0.0);
    assert_eq!(
        follow.step(&voiced(60.4), 1 << 2, C, 0.0).current_note,
        Some(60)
    );
}

#[test]
fn an_empty_set_is_no_note() {
    let f = once(69.0, 0, 0, 0.3);
    assert_eq!(f.current_note, None);
    assert!(!f.note_changed);
    assert_eq!(f.cents_from_note, 0.0);
}

#[test]
fn voicing_ending_clears_the_note_once() {
    let mut follow = Follow::new();
    assert!(follow.step(&voiced(69.0), ALL, ALL, 0.3).note_changed);
    let end = follow.step(&unvoiced(), ALL, ALL, 0.3);
    assert!(end.voicing_ended);
    assert_eq!(end.current_note, None);
    assert!(!follow.step(&unvoiced(), ALL, ALL, 0.3).voicing_ended);
    // The same pitch again is a new note.
    let again = follow.step(&voiced(69.0), ALL, ALL, 0.3);
    assert!(again.note_changed && !again.voicing_ended);
}

#[test]
fn an_octave_jump_is_a_note_change() {
    let mut follow = Follow::new();
    follow.step(&voiced(57.1), A, A, 1.0);
    let up = follow.step(&voiced(69.1), A, A, 1.0);
    assert!(up.note_changed);
    assert_eq!(up.current_note, Some(69));
    assert!((up.cents_from_note - 10.0).abs() < 0.01);
}

#[test]
fn hostile_pitches_are_unvoiced() {
    for bad in [f32::NAN, 0.0, -5.0, f32::INFINITY] {
        let mut follow = Follow::new();
        follow.step(&voiced(69.0), ALL, ALL, 0.3);
        let e = Estimate {
            f0_hz: bad,
            ..voiced(69.0)
        };
        let f = follow.step(&e, ALL, ALL, f32::NAN);
        assert_eq!(f.current_note, None, "{bad}");
        assert!(f.cents_from_note == 0.0);
    }
    assert_eq!(once(69.0, 0xFFFF, 0xFFFF, f32::NAN).current_note, Some(69));
}
