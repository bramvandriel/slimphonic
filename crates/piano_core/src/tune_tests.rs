use crate::manifest::LoopPoints;
use crate::test_support::{partials, render, write_set, SampleSpec, ToneSet};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

/// A key's pitch as cents above MIDI note 0, as YIN reads the left channel of `secs` of it.
fn heard_cents(left: &[f32], host_rate: u32) -> f64 {
    let found = pitch_detect::detect_root(left, host_rate).expect("a pitch");
    f64::from(found.note) * 100.0 + f64::from(found.cents)
}

fn engine_of(tones: &ToneSet, host_rate: u32) -> Engine {
    // No variation, so two renders of one note differ by Tune alone.
    let caps = Caps {
        variation: false,
        ..Caps::default()
    };
    Engine::new(tones.load(|_| {}), caps, f64::from(host_rate))
}

#[test]
fn a_note_at_tune_plus_or_minus_50_reads_50_cents_off_in_every_kind_of_set() {
    for (rate, channels) in [(32_000, 1), (48_000, 2)] {
        let tones = ToneSet::new(rate, channels, 2, 2);
        for host_rate in [44_100, 48_000] {
            for key in [40u8, 43, 55] {
                let mut heard = [0.0; 3];
                for (i, tune) in [0.0, 50.0, -50.0].into_iter().enumerate() {
                    let mut e = engine_of(&tones, host_rate);
                    e.set_tune_cents(tune);
                    e.note_on(key, 100.0, 0);
                    heard[i] = heard_cents(&render(&mut e, host_rate as usize).0, host_rate);
                }
                assert!(
                    (heard[1] - heard[0] - 50.0).abs() < 1.5
                        && (heard[2] - heard[0] + 50.0).abs() < 1.5,
                    "{rate} Hz x{channels} at {host_rate} Hz, key {key}: {heard:?}"
                );
            }
        }
    }
}

#[test]
fn tune_is_clamped_to_50_cents_and_a_nan_changes_nothing() {
    let tones = ToneSet::new(48_000, 2, 1, 2);
    let note = |tune: f64| {
        let mut e = engine_of(&tones, 48_000);
        e.set_tune_cents(tune);
        e.note_on(40, 100.0, 0);
        render(&mut e, 4_000).0
    };
    assert!(note(80.0) == note(50.0));
    assert!(note(f64::NAN) == note(0.0));
    assert!(note(0.0) == note(-0.0));
}

#[test]
fn a_sounding_note_keeps_its_pitch_when_tune_moves() {
    let tones = ToneSet::new(48_000, 2, 2, 2);
    let mut e = engine_of(&tones, 48_000);
    e.note_on(40, 100.0, 0);
    let before = heard_cents(&render(&mut e, 24_000).0, 48_000);
    e.set_tune_cents(50.0);
    let after = heard_cents(&render(&mut e, 24_000).0, 48_000);
    assert!((after - before).abs() < 1.0, "{before:.1} then {after:.1}");
    // Once it is gone, the next note takes the new pitch.
    e.note_off(40, 64.0, 0);
    render(&mut e, 48_000);
    e.note_on(52, 100.0, 0);
    let next = heard_cents(&render(&mut e, 24_000).0, 48_000);
    assert!(
        (next - 5_250.0).abs() < 1.5,
        "a new note takes the new pitch: {next:.1}"
    );
}

/// One unlooped root (key 40) of partials sitting on the strings of keys 40, 52 and 59.
fn harmonic() -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-tune");
    let rate = 48_000;
    let hz = [82.406_889, 164.813_778, 246.941_651];
    let audio = partials(14_400, rate, &hz.map(|f| (f, 0.1, 0.0)));
    let spec = || SampleSpec {
        file: "a.wav",
        audio: audio.clone(),
        loop_points: None::<LoopPoints>,
    };
    write_set(dir.path(), rate, 1, vec![vec![spec(), spec()]]);
    Arc::new(SoundSet::load(dir.path()).expect("the harmonic set loads"))
}

/// The power of the ring left after the note has ended, with the pedal down.
fn ring_power(set: &Arc<SoundSet>, tune: f64) -> f64 {
    let caps = Caps {
        variation: false,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, 48_000.0);
    e.set_resonance(1.0);
    e.set_tune_cents(tune);
    e.set_pedal(1.0, 0);
    e.note_on(40, 100.0, 0);
    let (l, r) = render(&mut e, 72_000);
    l[40_000..]
        .iter()
        .chain(&r[40_000..])
        .map(|&s| f64::from(s).powi(2))
        .sum()
}

#[test]
fn the_banks_strings_follow_tune() {
    // A note at Tune +50 sits on the strings exactly as a note at Tune 0 does; with the strings
    // left at their own pitch it would miss them by 50 ct.
    let set = harmonic();
    let (flat, sharp) = (ring_power(&set, 0.0), ring_power(&set, 50.0));
    assert!(flat > 0.0);
    let db = 10.0 * (sharp / flat).log10();
    assert!(db.abs() < 1.0, "the ring differs by {db:.2} dB");
}
