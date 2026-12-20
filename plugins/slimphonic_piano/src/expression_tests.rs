//! A note's pan, tuning, pressure and brightness, and a note-off's release velocity, through the
//! real C ABI on all four sounds: neutral values change nothing, each kind lands on its own
//! frame, pan reaches every voice, block cuts do not matter, and the release noise follows the
//! key's release velocity.

use super::*;
use clap_abi::{
    CLAP_NOTE_EXPRESSION_BRIGHTNESS as BRIGHTNESS, CLAP_NOTE_EXPRESSION_PAN as PAN,
    CLAP_NOTE_EXPRESSION_PRESSURE as PRESSURE, CLAP_NOTE_EXPRESSION_TUNING as TUNING,
};
use clap_test_host::TimedEvent::{Expression, Midi, Off, On};
use clap_test_host::{whole_and_split, TestPlugin, TimedEvent};

const BLOCK: usize = 4096;
/// A root of the test sets, and the key of their release noise.
const KEY: i16 = 52;
const AT: u32 = 1500;

fn new_piano() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn param(id: usize, value: f64) -> TimedEvent {
    TimedEvent::Param(0, id as u32, value)
}

/// The patch: `sound` with the strings' ring and the mechanics off, so only the voices sound.
fn patch(sound: f64) -> Vec<TimedEvent> {
    vec![
        param(PARAM_SOUND, sound),
        param(PARAM_RESONANCE, 0.0),
        param(PARAM_MECHANICS, 0.0),
    ]
}

/// One block of `sound` with a note on at frame 0 and `events` after it.
fn render(sound: f64, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    // The patch gets a block of its own: the parameter glides settle before the note.
    piano.process_timed(None, &mut l, &mut r, &patch(sound));
    let mut all = vec![On(0, KEY, 0.8)];
    all.extend_from_slice(events);
    piano.process_timed(None, &mut l, &mut r, &all);
    (l, r)
}

const NEUTRAL: [(i32, f64); 4] = [
    (PAN, 0.5),
    (TUNING, 0.0),
    (PRESSURE, 0.0),
    (BRIGHTNESS, 0.5),
];

const KINDS: [(i32, f64); 4] = [
    (PAN, 0.0),
    (TUNING, 5.0),
    (PRESSURE, 1.0),
    (BRIGHTNESS, 1.0),
];

#[test]
fn neutral_values_sent_explicitly_render_bit_for_bit_as_none_on_all_four_sounds() {
    for sound in SOUNDS {
        let plain = render(sound, &[]);
        assert!(plain.0.iter().any(|s| s.abs() > 0.001));
        for at in [0, AT] {
            let sent: Vec<_> = NEUTRAL
                .iter()
                .map(|&(id, value)| Expression(at, KEY, id, value))
                .collect();
            assert!(
                render(sound, &sent) == plain,
                "sound {sound}, neutral at frame {at}"
            );
        }
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before_on_all_four_sounds() {
    for sound in SOUNDS {
        let plain = render(sound, &[]);
        for (id, value) in KINDS {
            let got = render(sound, &[Expression(AT, KEY, id, value)]);
            let at = AT as usize;
            assert!(
                got.0[..at] == plain.0[..at] && got.1[..at] == plain.1[..at],
                "sound {sound}, kind {id} before"
            );
            assert!(
                got.0[at..] != plain.0[at..] || got.1[at..] != plain.1[at..],
                "sound {sound}, kind {id} after"
            );
        }
    }
}

#[test]
fn pan_hard_left_silences_the_right_after_its_ramp_on_all_four_sounds() {
    for sound in SOUNDS {
        let plain = render(sound, &[]);
        let got = render(sound, &[Expression(AT, KEY, PAN, 0.0)]);
        let from = AT as usize + 300;
        assert!(plain.1[from..].iter().any(|&s| s != 0.0), "sound {sound}");
        assert!(got.1[from..].iter().all(|&s| s == 0.0), "sound {sound}");
        assert!(got.0[from..].iter().any(|&s| s != 0.0), "sound {sound}");
    }
}

#[test]
fn expressions_mid_block_match_a_block_split_at_their_frames_on_all_four_sounds() {
    let events = [
        On(10, KEY, 0.8),
        Expression(10, KEY, PAN, 0.2),
        Expression(11, KEY, BRIGHTNESS, 0.9),
        TimedEvent::Param(40, PARAM_SOUND as u32, SOUND_ELECTRIC),
        On(50, 64, 0.5),
        Expression(50, 64, TUNING, -3.0),
        Expression(90, KEY, PRESSURE, 0.7),
        Off(130, KEY),
        Expression(131, KEY, BRIGHTNESS, 0.1),
        Expression(170, 64, PAN, 1.0),
    ];
    let (whole, split) = whole_and_split(new_piano, &[], &events);
    assert!(whole.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(whole, split);
}

/// The right channel of a Grand note held by the pedal and released, ringing on while Sound
/// switches to the Electric and `then` plays on the same key.
fn tail_after_a_switch(then: &[TimedEvent]) -> Vec<f32> {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    piano.process_timed(None, &mut l, &mut r, &patch(SOUND_GRAND));
    let pedal_down = Midi(0, 0xB0, 64, 127);
    let held = [On(0, KEY, 0.8), pedal_down, Off(100, KEY)];
    piano.process_timed(None, &mut l, &mut r, &held);
    let mut all = vec![param(PARAM_SOUND, SOUND_ELECTRIC)];
    all.extend_from_slice(then);
    piano.process_timed(None, &mut l, &mut r, &all);
    r
}

#[test]
fn an_expression_reaches_only_the_sound_its_note_started_on() {
    // The new Electric note is panned hard left, so the right channel is the Grand's tail alone:
    // the same as without the new note, if the pan did not reach the old note.
    let tail = tail_after_a_switch(&[]);
    assert!(
        tail[600..].iter().any(|&s| s.abs() > 1e-4),
        "the tail rings"
    );
    let with_note = tail_after_a_switch(&[On(10, KEY, 0.8), Expression(10, KEY, PAN, 0.0)]);
    let worst = with_note[600..]
        .iter()
        .zip(&tail[600..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "the old note's tail moved by {worst}");
}

/// Sets with the release noise on, for the plugins this thread makes.
struct NoisySets;

impl NoisySets {
    fn on() -> Self {
        test_set::NOISES.with(|n| n.set(true));
        Self
    }
}

impl Drop for NoisySets {
    fn drop(&mut self) {
        test_set::NOISES.with(|n| n.set(false));
    }
}

/// The release noise of key `KEY` let go with `release` (a note-off at frame 1000): the render
/// with Mechanics 1 minus the one without.
fn release_noise(sound: f64, release: TimedEvent) -> Vec<f32> {
    let _noisy = NoisySets::on();
    let play = |mechanics: f64| {
        let mut all = patch(sound);
        all.push(param(PARAM_MECHANICS, mechanics));
        all.extend([On(0, KEY, 0.8), release]);
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        new_piano().process_timed(None, &mut l, &mut r, &all);
        l
    };
    let (quiet, loud) = (play(0.0), play(1.0));
    loud.iter().zip(&quiet).map(|(a, b)| a - b).collect()
}

fn note_off(byte: u8) -> TimedEvent {
    Midi(1000, 0x80, KEY as u8, byte)
}

fn power(x: &[f32]) -> f64 {
    x.iter().map(|&s| f64::from(s).powi(2)).sum()
}

#[test]
fn the_release_noise_follows_the_keys_release_velocity_except_on_the_harpsichord() {
    for sound in SOUNDS {
        let hard = release_noise(sound, note_off(127));
        let soft = release_noise(sound, note_off(13));
        let db = 10.0 * (power(&hard[1000..]) / power(&soft[1000..])).log10();
        // The level is linear in the velocity: 127 against 13 is 19.8 dB; a harpsichord's
        // release sound plays at full level however fast the key comes up.
        let expected = if sound == SOUND_HARPSICHORD {
            0.0
        } else {
            19.8
        };
        assert!((db - expected).abs() < 1.0, "sound {sound}: {db} dB");
    }
}

#[test]
fn a_note_off_without_a_release_velocity_plays_its_noise_as_it_did() {
    for sound in SOUNDS {
        // Velocity 0 is "not sensed" on a MIDI note-off, as it is on a CLAP one.
        let midi = release_noise(sound, note_off(0));
        let clap = release_noise(sound, Off(1000, KEY));
        assert!(midi == clap, "sound {sound}");
        // The engine plays "not sensed" as 64.
        let sixty_four = release_noise(sound, note_off(64));
        let db = 10.0 * (power(&midi[1000..]) / power(&sixty_four[1000..])).log10();
        assert!(
            db.abs() < 0.1,
            "sound {sound}: {db} dB from a velocity of 64"
        );
    }
}
