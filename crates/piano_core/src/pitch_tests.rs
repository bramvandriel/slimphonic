use crate::test_support::{render, ToneSet};
use crate::{Caps, Engine};

/// A key's pitch as cents above MIDI note 0, as YIN reads the left channel of its note.
fn heard_cents(set: &ToneSet, host_rate: u32, key: u8) -> f64 {
    let mut engine = Engine::new(set.load(|_| {}), Caps::default(), f64::from(host_rate));
    engine.note_on(key, 100.0, 0);
    let (left, _) = render(&mut engine, host_rate as usize);
    let found = pitch_detect::detect_root(&left, host_rate).expect("a pitch");
    f64::from(found.note) * 100.0 + f64::from(found.cents)
}

#[test]
fn a_key_re_pitched_from_its_root_reads_within_3_cents_of_where_the_stretch_puts_it() {
    // Roots at 40 and 52, the second recorded 20 ct sharp: a key between them takes the
    // stretch interpolated in key, a root itself plays as recorded.
    let mut tones = ToneSet::new(48_000, 2, 2, 2);
    tones.cents = vec![0.0, 20.0];
    for (key, stretch) in [
        (40, 0.0),
        (41, 20.0 / 12.0),
        (43, 5.0),
        (46, 10.0),
        (49, 15.0),
        (51, 20.0 * 11.0 / 12.0),
        (52, 20.0),
    ] {
        let expected = f64::from(key) * 100.0 + stretch;
        let heard = heard_cents(&tones, 48_000, key);
        assert!(
            (heard - expected).abs() < 3.0,
            "key {key}: {heard:.1} ct, expected {expected:.1}"
        );
    }
}

#[test]
fn a_mono_32_khz_set_and_a_48_khz_set_play_at_the_right_pitch_at_44_1_and_48_khz() {
    for (rate, channels) in [(32_000, 1), (48_000, 2)] {
        let tones = ToneSet::new(rate, channels, 2, 2);
        for host_rate in [44_100, 48_000] {
            for key in [40, 43, 52, 55] {
                let expected = f64::from(key) * 100.0;
                let heard = heard_cents(&tones, host_rate, key);
                assert!(
                    (heard - expected).abs() < 3.0,
                    "{rate} Hz x{channels} at {host_rate} Hz, key {key}: {heard:.1}"
                );
            }
        }
    }
}
