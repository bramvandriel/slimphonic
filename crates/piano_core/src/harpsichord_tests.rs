use crate::damper::damper_t60;
use crate::manifest::SetKind;
use crate::test_support::{centroid, level_db, render, NoiseSpec, ToneSet};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
const KEY: u8 = 64;

/// A set of one layer on four roots and release sounds on all of them, with no pedal noises.
fn set(kind: SetKind, also_hz: Option<f32>) -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, 1, 4, 1);
    tones.secs = 1.0;
    tones.hz = Some(500.0);
    tones.also_hz = also_hz;
    let mut noises = NoiseSpec::new(RATE, &[40, 52, 64, 76]);
    noises.takes = 0;
    tones.noises = Some(noises);
    tones.load(|m| m.kind = kind)
}

fn engine(set: &Arc<SoundSet>, unison: bool) -> Engine {
    let caps = Caps {
        polyphony: 8,
        unison,
        variation: false,
    };
    Engine::new(set.clone(), caps, f64::from(RATE))
}

/// 8192 frames of a note on `KEY` at `velocity`, Dynamics (Touch) and Tone as given.
fn note(set: &Arc<SoundSet>, velocity: f64, touch: f64, tone: f64) -> Vec<f32> {
    let mut e = engine(set, false);
    e.set_touch(touch);
    e.set_tone(tone);
    e.note_on(KEY, velocity, 0);
    render(&mut e, 8_192).0
}

/// A note held 0.1 s and let go, 0.2 s more, Mechanics at 1.
fn strike(set: &Arc<SoundSet>, soft: f64, release: f64) -> Vec<f32> {
    let mut e = engine(set, false);
    e.set_mechanics(1.0);
    e.set_soft(soft);
    e.note_on(KEY, 100.0, 0);
    let (mut out, _) = render(&mut e, 4_800);
    e.note_off(KEY, release, 0);
    out.extend(render(&mut e, 9_600).0);
    out
}

/// The release sound alone: a key held without a note and let go.
fn release_sound(set: &Arc<SoundSet>, release: f64) -> Vec<f32> {
    let mut e = engine(set, false);
    e.set_mechanics(1.0);
    e.hold_silently(KEY, 0);
    e.note_off(KEY, release, 0);
    render(&mut e, 2_400).0
}

#[test]
fn a_harpsichords_soft_pedal_and_release_velocity_change_nothing_and_its_release_is_full() {
    let (harp, grand) = (set(SetKind::Harpsichord, None), set(SetKind::Grand, None));
    assert!(harp.noises.as_ref().unwrap().pedal_down.is_empty());
    let plain = strike(&harp, 0.0, 64.0);
    assert!(level_db(&plain) > -40.0);
    for (soft, release) in [(1.0, 64.0), (0.0, 1.0), (0.0, 127.0)] {
        assert!(
            plain == strike(&harp, soft, release),
            "soft {soft} release {release}"
        );
    }
    assert!(release_sound(&harp, 1.0) == release_sound(&grand, 127.0));
}

#[test]
fn a_harpsichord_is_a_grand_at_velocity_100_and_gains_up_to_8_db_and_some_brightness_with_velocity()
{
    let harp = set(SetKind::Harpsichord, Some(6_000.0));
    let grand = set(SetKind::Grand, Some(6_000.0));
    assert!(note(&harp, 100.0, 0.5, 0.0) == note(&grand, 100.0, 0.5, 0.0));
    for touch in [0.0, 0.5, 1.0] {
        let (soft, hard) = (note(&harp, 1.0, touch, 0.0), note(&harp, 127.0, touch, 0.0));
        let base = level_db(&note(&harp, 100.0, touch, 0.0));
        for (x, v) in [(&soft, 1.0), (&hard, 127.0)] {
            let want = 8.0 * touch * (v - 100.0) / 126.0;
            assert!(
                (level_db(x) - base - want).abs() < 1.0,
                "v{v} touch {touch}"
            );
        }
        assert_eq!(soft == hard, touch == 0.0, "touch {touch}");
        assert!(touch == 0.0 || centroid(&soft, RATE) < centroid(&hard, RATE));
    }
}

#[test]
fn every_key_of_a_harpsichord_has_a_quick_damper_and_a_release_sound() {
    let set = set(SetKind::Harpsichord, None);
    for key in [90, 108] {
        let mut e = engine(&set, false);
        e.note_on(key, 100.0, 0);
        render(&mut e, 4_800);
        e.note_off(key, 64.0, 0);
        let (x, _) = render(&mut e, 12_000);
        // T60 is 0.13 s here: 30 dB between 50 ms and 50 ms + 65 ms.
        let level = |from: usize| level_db(&x[from..from + 480]);
        let fall = level(2_400) - level(2_400 + 3_120);
        assert!((fall - 30.0).abs() < 4.0, "key {key} fell {fall} dB");
        let mut e = engine(&set, false);
        e.set_mechanics(1.0);
        e.note_on(key, 100.0, 0);
        e.note_off(key, 64.0, 0);
        render(&mut e, 480);
        assert_eq!(e.noise_voices(), 1, "key {key} has no release sound");
    }
}

#[test]
fn tone_tilts_a_one_layer_note_darker_and_brighter_and_keeps_its_level() {
    for kind in [SetKind::Harpsichord, SetKind::Grand] {
        let set = set(kind, Some(6_000.0));
        let tone = |tone| note(&set, 100.0, 0.5, tone);
        let (dark, plain, bright) = (tone(-1.0), tone(0.0), tone(1.0));
        // The tilt is 6 dB either way: about 1900 and 4700 Hz around 3250 (2 dB gives 2750, 3700).
        assert!(centroid(&dark, RATE) < 2_200.0, "{kind:?}");
        assert!(centroid(&bright, RATE) > 4_200.0, "{kind:?}");
        for x in [&dark, &bright] {
            assert!((level_db(x) - level_db(&plain)).abs() < 2.0, "{kind:?}");
        }
    }
}

#[test]
fn a_harpsichord_has_no_unison_voice_at_full_width_where_a_grand_has_one() {
    let mut tones = ToneSet::new(RATE, 2, 4, 1);
    tones.secs = 1.0;
    let set = |kind| {
        tones.load(|m| {
            m.kind = kind;
            for (r, root) in m.roots.iter_mut().enumerate() {
                root.midi = 36 + 3 * r as u8;
            }
        })
    };
    for (kind, unisons) in [(SetKind::Grand, true), (SetKind::Harpsichord, false)] {
        let mut e = engine(&set(kind), true);
        e.set_width(1.3);
        // Key 40 sits within three semitones of two roots, as a unison needs.
        e.note_on(40, 100.0, 0);
        render(&mut e, 480);
        assert_eq!(e.unisons_of(40) > 0, unisons, "{kind:?}");
    }
}

#[test]
fn a_harpsichords_dampers_run_from_f1_to_f6_with_the_end_values_beyond_and_a_grand_has_none_above()
{
    for (key, t60) in [(21, 0.5), (29, 0.5), (89, 0.13), (108, 0.13)] {
        let own = damper_t60(SetKind::Harpsichord, key).unwrap();
        assert!((own - t60).abs() < 1e-9, "key {key}: {own}");
    }
    assert_eq!(damper_t60(SetKind::Grand, 108), None);
}

#[test]
fn the_resonance_bank_leaves_no_string_above_f6_ringing_in_a_harpsichord() {
    let mut tones = ToneSet::new(RATE, 1, 4, 1);
    tones.secs = 1.0;
    // Every file plays the pitch of key 100's string, which key 76's own note excites.
    tones.hz = Some(2_637.0);
    let mut e = engine(&tones.load(|m| m.kind = SetKind::Harpsichord), false);
    e.set_resonance(1.0);
    e.note_on(76, 100.0, 0);
    render(&mut e, 4_800);
    e.note_off(76, 64.0, 0);
    render(&mut e, 12_000);
    let tail = level_db(&render(&mut e, 4_800).0);
    assert!(tail < -70.0, "the bank still rings at {tail} dB");
}
