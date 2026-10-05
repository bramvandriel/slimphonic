//! Key spread and the Strings voice mode (plan 19.13, phase 3 unit 5):
//! tests 25 and 33.

use physmod_core::instrument::Instrument;
use physmod_core::params::{self, sym};

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn render(inst: &mut Instrument, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

/// Test 25 (plan 19.13): each note sits (note - 69) x Key spread along the
/// bridge — 1 cm per semitone by default, bass left, treble right, 0 with
/// the spread at 0 (the violin's) — and a sympathetic string placed on the
/// treble side couples over a shorter run to a treble note than to a bass
/// one (its segment distance follows the latest note).
#[test]
fn test_25_key_spread() {
    let mut inst = Instrument::new();
    for (key, expected) in [(69u8, 0.0), (81, 0.12), (45, -0.24)] {
        let x = inst.note_spec(key, V100).1.bridge_x;
        assert!((x - expected).abs() < 1e-12, "{key}: {x}");
    }
    inst.set_param_now(params::KEY_SPREAD, 0.0);
    assert_eq!(inst.note_spec(40, V100).1.bridge_x, 0.0);

    let coupling_run = |key: u8| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::SYMPATHETIC_COUNT, 1.0);
        // The place that puts it 0.3 m along the bridge on the Init's
        // 1 m Rounded board.
        let room = physmod_core::canvas::sym_offset_m(inst.outline(), 1.0, 1.0);
        inst.set_param_now(params::sym_param(0, sym::PLACE), 0.3 / room);
        inst.activate(FS, 256);
        inst.note_on(key, V100, 0);
        render(&mut inst, 4_800);
        inst.sympathetic_distance(0).unwrap()
    };
    let (treble, bass) = (coupling_run(93), coupling_run(33));
    println!(
        "sympathetic 0.3 m to the treble side: run {treble:.2} m from A7, {bass:.2} m from A1"
    );
    assert!((treble - 0.08).abs() < 1e-9 && (bass - 0.66).abs() < 1e-9);
}

/// Test 33 (plan 19.13): in Strings mode each excited string owns the keys
/// from its open pitch (Root, Root + its Tuning) up to the next string's;
/// a note plays on that one string only; a new note on a busy string damps
/// the old one (a re-fret) while other strings ring on; the matching
/// sympathetic string is quiet while its string is played and rings when
/// it isn't.
#[test]
fn test_33_strings_voice_mode() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::VOICE_MODE, 1.0);
    inst.set_param_now(params::STRINGS, 2.0);
    inst.set_param_now(params::ROOT, 40.0);
    inst.set_param_now(params::slot_param(params::STEP, 1), 5.0);
    inst.set_param_now(params::slot_param(params::STEP, 2), 10.0);
    for (key, slot) in [
        (38u8, 0),
        (40, 0),
        (44, 0),
        (45, 1),
        (49, 1),
        (50, 2),
        (70, 2),
    ] {
        assert_eq!(inst.string_for(key), slot, "key {key}");
    }
    let (spec, extras) = inst.note_spec(47, V100);
    assert_eq!((spec.strings, extras.slot), (1, 1));
    // Stopped on string 2: its own String row at the key's pitch.
    let f = spec.overrides[0].unwrap().f0;
    assert!((f - physmod_core::units::midi_to_hz(47.0)).abs() < 1e-9);

    inst.set_param_now(params::SYMPATHETIC_COUNT, 3.0);
    inst.activate(FS, 256);
    inst.note_on(41, V100, 0); // the first string (open at E2)
    inst.note_on(46, V100, 0); // the second (open at A2)
    render(&mut inst, 4_800);
    assert_eq!(inst.readouts().voices, 2);
    assert!(inst.sympathetic_muted(0) && inst.sympathetic_muted(1));
    assert!(!inst.sympathetic_muted(2));
    inst.note_on(43, V100, 0); // the first string again: 41 is damped
    render(&mut inst, 3 * 48_000);
    assert_eq!(inst.readouts().voices, 2, "41 retired, 46 and 43 ring");
    inst.note_off(43, 0);
    inst.note_off(46, 0);
    render(&mut inst, 4_800);
    assert!(!inst.sympathetic_muted(0) && !inst.sympathetic_muted(1));
}
