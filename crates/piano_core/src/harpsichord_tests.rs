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

/// A note held 0.1 s and let go, 0.2 s more: the settings as given, Mechanics at 1.
fn strike(set: &Arc<SoundSet>, velocity: f64, touch: f64, soft: f64, release: f64) -> Vec<f32> {
    let mut e = engine(set, false);
    e.set_mechanics(1.0);
    e.set_touch(touch);
    e.set_soft(soft);
    e.note_on(KEY, velocity, 0);
    let (mut out, _) = render(&mut e, 4_800);
    e.note_off(KEY, release, 0);
    out.extend(render(&mut e, 9_600).0);
    out
}

#[test]
fn a_harpsichord_note_is_the_same_whatever_the_velocity_touch_soft_pedal_and_release_velocity() {
    let set = set(SetKind::Harpsichord, None);
    assert!(set.noises.as_ref().unwrap().pedal_down.is_empty());
    let plain = strike(&set, 100.0, 0.5, 0.0, 64.0);
    assert!(level_db(&plain) > -40.0);
    for (velocity, touch, soft, release) in [
        (1.0, 0.5, 0.0, 64.0),
        (127.0, 0.5, 0.0, 64.0),
        (100.0, 0.0, 0.0, 64.0),
        (100.0, 1.0, 0.0, 64.0),
        (100.0, 0.5, 1.0, 64.0),
        (100.0, 0.5, 0.0, 1.0),
        (100.0, 0.5, 0.0, 127.0),
    ] {
        let same = plain == strike(&set, velocity, touch, soft, release);
        assert!(
            same,
            "differs at v{velocity} touch {touch} soft {soft} release {release}"
        );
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
        let note = |tone: f64| {
            let mut e = engine(&set, false);
            e.set_tone(tone);
            e.note_on(KEY, 100.0, 0);
            render(&mut e, 8_192).0
        };
        let (dark, plain, bright) = (note(-1.0), note(0.0), note(1.0));
        assert!(centroid(&dark, RATE) < centroid(&plain, RATE), "{kind:?}");
        assert!(centroid(&plain, RATE) < centroid(&bright, RATE), "{kind:?}");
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
