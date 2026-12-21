use super::*;
use crate::process::engine_velocity;
use clap_test_host::{whole_and_split, EventList, TestPlugin, TimedEvent};

fn new_piano() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn param(id: usize, value: f64) -> TimedEvent {
    TimedEvent::Param(0, id as u32, value)
}

/// CC `controller` at `frame`.
fn cc(frame: u32, controller: u8, value: u8) -> TimedEvent {
    TimedEvent::Midi(frame, 0xB0, controller, value)
}

fn pedal(frame: u32, value: u8) -> TimedEvent {
    cc(frame, 64, value)
}

const FRAMES: usize = 256;

/// One block of `frames` with `events`, from a fresh instance after `setup` (one block of its
/// own).
fn play(setup: &[TimedEvent], events: &[TimedEvent], frames: usize) -> (Vec<f32>, Vec<f32>) {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    piano.process_events(None, &mut l, &mut r, &EventList::new(setup));
    piano.process_events(None, &mut l, &mut r, &EventList::new(events));
    (l, r)
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

#[test]
fn a_note_starts_on_its_own_frame() {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    piano.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[TimedEvent::On(100, 60, 1.0)]),
    );
    assert!(
        l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
        "silent before frame 100"
    );
    assert!(
        l[100..].iter().any(|s| s.abs() > 0.001),
        "sounds from frame 100"
    );
}

/// Notes, both pedals, a release and parameter steps mid-block render exactly as the block cut at
/// their frames: the same audio, bit for bit.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    let setup = [TimedEvent::On(0, 52, 0.8), pedal(0, 127)];
    let events = [
        TimedEvent::On(20, 64, 0.5),
        param(PARAM_RESONANCE, 1.0).at(40),
        cc(50, 66, 127),
        TimedEvent::Off(70, 52),
        param(PARAM_WIDTH, 0.4).at(90),
        param(PARAM_LEVEL, -12.0).at(110),
        pedal(130, 0),
        cc(150, 67, 127),
        TimedEvent::On(170, 76, 1.0),
        param(PARAM_TONE, 0.9).at(190),
        TimedEvent::Choke(210, 64),
    ];
    let (whole, split) = whole_and_split(new_piano, &setup, &events);
    assert!(whole.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(whole, split);
}

/// The sustain pedal coming up at frame k damps the released note from frame k, not before.
#[test]
fn a_sustain_pedal_up_at_frame_k_damps_from_frame_k() {
    const BLOCK: usize = 9600;
    const K: usize = 2400;
    let setup = [
        pedal(0, 127),
        TimedEvent::On(0, 52, 0.8),
        TimedEvent::Off(100, 52),
    ];
    let held = play(&setup, &[], BLOCK);
    let lifted = play(&setup, &[pedal(K as u32, 0)], BLOCK);
    assert!(
        held.0[..K] == lifted.0[..K],
        "nothing changes before frame k"
    );
    assert!(
        held.0[K..K + 64] != lifted.0[K..K + 64],
        "damping starts at k"
    );
    let tail = BLOCK - 480..;
    assert!(
        rms(&lifted.0[tail.clone()]) < 0.5 * rms(&held.0[tail]),
        "the lifted pedal's tail is damped"
    );
}

/// CC66 and CC67 take effect on their own frame: the audio before it is unchanged, after it not.
#[test]
fn sostenuto_and_soft_pedal_reach_the_engine_on_their_frames() {
    let setup = [TimedEvent::On(0, 52, 0.8)];
    let sostenuto = [
        param(PARAM_RESONANCE, 1.0),
        cc(1000, 66, 127),
        TimedEvent::Off(1500, 52),
        TimedEvent::On(2000, 64, 0.8),
    ];
    let without = play(
        &setup,
        &sostenuto.map(|e| if e.frame() == 1000 { e.at(47_000) } else { e }),
        48_000,
    );
    let with = play(&setup, &sostenuto, 48_000);
    assert!(
        with.0[..1500] == without.0[..1500],
        "unchanged until the key lets go"
    );
    assert!(
        with.0[30_000..] != without.0[30_000..],
        "the caught string rings on"
    );

    let soft = [TimedEvent::On(50, 52, 0.8), TimedEvent::On(300, 64, 0.8)];
    let soft_at = |frame| {
        let mut events = soft.to_vec();
        events.push(cc(frame, 67, 127));
        events.sort_by_key(TimedEvent::frame);
        play(&[], &events, 600)
    };
    let (early, late) = (soft_at(100), soft_at(500));
    let plain = play(&[], &soft, 600);
    assert!(early.0[..100] == plain.0[..100]);
    assert!(
        early.0[300..] != plain.0[300..],
        "a note struck after the pedal is softer"
    );
    assert!(
        late.0[..500] == plain.0[..500],
        "a pedal after the note leaves it alone"
    );
}

#[test]
fn clap_velocity_maps_onto_the_engines_one_to_127() {
    assert_eq!(engine_velocity(1.0), 127.0);
    assert_eq!(engine_velocity(f64::MIN_POSITIVE), 1.0);
    assert_eq!(engine_velocity(0.0), 1.0);
    assert_eq!(engine_velocity(0.5), 63.5);
    let strike = |velocity| play(&[], &[TimedEvent::On(0, 60, velocity)], FRAMES);
    assert_eq!(
        strike(1e-6),
        strike(1.0 / 127.0),
        "the smallest velocity is 1"
    );
    assert_eq!(strike(1.0), strike(127.0 / 127.0));
    assert_ne!(strike(1.0), strike(0.5));
}

/// A plain MIDI note-off and a CLAP one both release, and a MIDI switch pedal reads as on/off.
#[test]
fn the_pedal_switch_reads_cc64_as_on_or_off() {
    let notes = [TimedEvent::On(0, 52, 0.8), TimedEvent::Off(200, 52)];
    let run = |mode: f64, value: u8| {
        let mut events = vec![param(PARAM_PEDAL, mode), pedal(100, value)];
        events.extend(notes);
        events.sort_by_key(TimedEvent::frame);
        play(&[], &events, 9600)
    };
    // 70 is "down" for a switch and a continuous pedal 55 % down: with the pedal on, the note
    // rings on past its release, so the tail is louder than the half-pedal's.
    let (switched, continuous) = (run(1.0, 70), run(0.0, 70));
    assert!(rms(&switched.0[9000..]) > rms(&continuous.0[9000..]));
    assert_eq!(run(1.0, 70), run(1.0, 127), "any value from 64 up is down");
}

/// After a reset (the host's Stop) a note sounds exactly as on a fresh instance.
#[test]
fn reset_returns_to_the_start_up_state() {
    let play_all = |piano: &TestPlugin| {
        let events = [
            TimedEvent::On(0, 60, 0.9),
            pedal(10, 127),
            cc(20, 66, 127),
            cc(30, 67, 127),
        ];
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut out = Vec::new();
        for n in 0..20 {
            let list = if n == 0 { &events[..] } else { &[] };
            piano.process_events(None, &mut l, &mut r, &EventList::new(list));
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        out
    };
    let fresh = play_all(&new_piano());
    let used = new_piano();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let busy = [
        TimedEvent::On(0, 40, 1.0),
        TimedEvent::On(5, 64, 0.5),
        pedal(10, 127),
        cc(15, 66, 127),
        cc(20, 67, 127),
        param(PARAM_WIDTH, 0.0).at(30),
    ];
    for n in 0..30 {
        let list = if n == 0 { &busy[..] } else { &[] };
        used.process_events(None, &mut l, &mut r, &EventList::new(list));
    }
    used.reset();
    // Parameters are settings a reset keeps.
    used.process_events(
        None,
        &mut l,
        &mut r,
        &EventList::new(&[param(PARAM_WIDTH, 1.0)]),
    );
    used.reset();
    assert_eq!(play_all(&used), fresh);
}

/// Level glides: the step is not heard, the end is the new level.
#[test]
fn a_level_step_glides_and_arrives() {
    let setup = [TimedEvent::On(0, 60, 1.0)];
    let step = play(&setup, &[param(PARAM_LEVEL, -24.0).at(2000)], 9600);
    let steady = play(&setup, &[], 9600);
    let ratio = |from: usize, to: usize| rms(&step.0[from..to]) / rms(&steady.0[from..to]);
    assert!(ratio(2000, 2010) > 0.9, "no step at the event");
    let end = ratio(8000, 9600);
    assert!(
        (end - 10f64.powf(-24.0 / 20.0)).abs() < 0.01,
        "arrives at -24 dB: {end}"
    );
}

#[test]
fn the_plugin_sleeps_once_its_notes_and_bank_have_rung_out_and_wakes_on_a_note() {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
    let run = |events: &[TimedEvent], l: &mut [f32], r: &mut [f32]| {
        piano.process_events(None, l, r, &EventList::new(events))
    };
    assert_eq!(
        run(&[], &mut l, &mut r),
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        "idle at start"
    );
    assert_eq!(
        run(&[TimedEvent::On(0, 60, 0.9)], &mut l, &mut r),
        CLAP_PROCESS_CONTINUE,
        "wakes on a note"
    );
    assert_eq!(
        run(&[], &mut l, &mut r),
        CLAP_PROCESS_CONTINUE,
        "a held note sounds on"
    );
    run(&[TimedEvent::Off(0, 60)], &mut l, &mut r);
    let mut status = CLAP_PROCESS_CONTINUE;
    for _ in 0..40 {
        status = run(&[], &mut l, &mut r);
    }
    assert_eq!(
        status, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        "idle after it rang out"
    );
    assert!(l.iter().all(|s| s.abs() <= 1e-6), "and quiet");
}

#[test]
fn with_no_sound_set_the_plugin_plays_silence_and_still_reports_its_parameters() {
    test_set::NO_SET.with(|n| n.set(true));
    let piano = new_piano();
    test_set::NO_SET.with(|n| n.set(false));
    let (mut l, mut r) = (vec![1.0f32; FRAMES], vec![1.0f32; FRAMES]);
    let events = [
        TimedEvent::On(10, 60, 1.0),
        pedal(20, 127),
        param(PARAM_LEVEL, 3.0).at(30),
    ];
    piano.process_events(None, &mut l, &mut r, &EventList::new(&events));
    assert!(l.iter().chain(&r).all(|&s| s == 0.0));
    assert_eq!(piano.params().len(), PARAM_COUNT);
    piano.reset();
}

/// The table: name, range and default of every parameter, as the plan lists them.
#[test]
fn every_parameter_exists_with_its_range_default_and_name_and_round_trips_through_state() {
    let table: [(&str, f64, f64, f64); PARAM_COUNT] = [
        ("Tone", 0.0, 1.0, 0.5),
        ("Dynamics", 0.0, 1.0, 0.5),
        ("Resonance", 0.0, 1.0, 0.5),
        ("Mechanics", 0.0, 1.0, 0.3),
        ("Width", 0.0, 1.3, 1.0),
        ("Level", -24.0, 6.0, 0.0),
        ("Tune", -50.0, 50.0, 0.0),
        ("Polyphony", 16.0, 128.0, 64.0),
        ("Pedal", 0.0, 1.0, 0.0),
        ("Sound", 0.0, 3.0, 0.0),
        ("Tremolo", 0.0, 1.0, 0.0),
        ("Chorus", 0.0, 1.0, 0.0),
        ("Drive", 0.0, 1.0, 0.0),
        ("Tremolo rate", 1.0, 10.0, 4.5),
    ];
    let piano = new_piano();
    let params = piano.params();
    assert_eq!(params.len(), table.len());
    for (&(id, min, max), (name, tmin, tmax, default)) in params.iter().zip(table) {
        assert_eq!((min, max), (tmin, tmax), "{name}");
        assert_eq!(PARAM_SPECS[id as usize].name, name);
        assert_eq!(piano.get_value(id), Some(default), "{name}");
    }
    let values: Vec<(u32, f64)> = params
        .iter()
        .map(|&(id, min, max)| (id, (min + (max - min) * 0.3).round()))
        .collect();
    piano.flush_values(&values);
    let bytes = piano.save().expect("save");
    let other = new_piano();
    assert!(other.load(&bytes));
    for (id, value) in values {
        assert_eq!(other.get_value(id), Some(value), "param {id}");
    }
}

/// The velocity law's knob is called Dynamics, at its old id.
#[test]
fn parameter_one_is_named_dynamics_and_nothing_is_named_touch() {
    assert_eq!(PARAM_SPECS[1].name, "Dynamics");
    assert!(PARAM_SPECS.iter().all(|p| p.name != "Touch"));
}

/// Polyphony sizes the engine, so a change asks the host to restart, once.
#[test]
fn a_polyphony_change_asks_the_host_for_one_restart() {
    let piano = new_piano();
    assert_eq!(piano.restart_requests(), 0);
    piano.flush_values(&[(PARAM_POLYPHONY as u32, 32.0)]);
    piano.flush_values(&[(PARAM_POLYPHONY as u32, 33.0)]);
    assert_eq!(piano.restart_requests(), 1);
}

/// The knobs that shape a note reach the engine: each changes what a note struck after it sounds
/// like (the set has no noises, so Mechanics has nothing to change here).
#[test]
fn tone_touch_width_and_tune_reach_the_engine() {
    let strike = |setting: &[TimedEvent]| {
        let mut events = setting.to_vec();
        events.push(TimedEvent::On(0, 60, 0.35));
        play(&[], &events, 4800)
    };
    let plain = strike(&[]);
    for (id, value) in [
        (PARAM_TONE, 1.0),
        (PARAM_TOUCH, 0.0),
        (PARAM_WIDTH, 0.0),
        (PARAM_TUNE, 50.0),
    ] {
        assert!(
            strike(&[param(id, value)]) != plain,
            "{}",
            PARAM_SPECS[id].name
        );
    }
}

/// `extra` after a Sound step to `sound`.
fn on_sound(sound: f64, extra: &[TimedEvent]) -> Vec<TimedEvent> {
    let mut v = vec![param(PARAM_SOUND, sound)];
    v.extend_from_slice(extra);
    v
}

fn electric(extra: &[TimedEvent]) -> Vec<TimedEvent> {
    on_sound(SOUND_ELECTRIC, extra)
}

fn differs(a: &(Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>)) -> bool {
    a != b
}

/// A note struck on one sound keeps playing on it after Sound moves to each other one: the
/// render is the one of a plugin that never switched, bit for bit.
#[test]
fn switching_sound_mid_note_lets_the_old_note_finish_on_its_set() {
    let held = [TimedEvent::On(0, 52, 0.8), TimedEvent::Off(3000, 52)];
    for from in SOUNDS {
        let never_switched = play(&on_sound(from, &[]), &held, 6000);
        assert!(never_switched.0.iter().any(|s| s.abs() > 0.001));
        // The release took effect on that sound (a note never released renders differently).
        let never_released = play(&on_sound(from, &[]), &held[..1], 6000);
        assert!(differs(&never_switched, &never_released), "sound {from}");
        for to in SOUNDS.into_iter().filter(|to| *to != from) {
            let mut switched = held.to_vec();
            switched.push(param(PARAM_SOUND, to).at(500));
            assert_eq!(
                never_switched,
                play(&on_sound(from, &[]), &switched, 6000),
                "from sound {from} to {to}"
            );
        }
    }
}

/// Each sound is its own set: one note on each of the four renders four different sounds.
#[test]
fn each_of_the_four_sounds_plays_its_own_set() {
    let strike = [TimedEvent::On(0, 60, 0.8)];
    let renders = SOUNDS.map(|sound| play(&on_sound(sound, &[]), &strike, 4800));
    for (i, a) in renders.iter().enumerate() {
        assert!(a.0.iter().any(|s| s.abs() > 0.001), "sound {i} sounds");
        for b in &renders[i + 1..] {
            assert!(differs(a, b));
        }
    }
}

/// The Sound value reads as four named steps, rounded to the nearest, and the parameter's
/// range holds all four.
#[test]
fn the_sound_parameter_has_four_named_steps_grand_upright_electric_harpsichord() {
    let names: Vec<String> = SOUNDS.iter().map(|&v| value_text(PARAM_SOUND, v)).collect();
    assert_eq!(names, ["Grand", "Upright", "Electric", "Harpsichord"]);
    assert_eq!(
        [-1.0, 0.4, 0.6, 1.4, 1.6, 2.6, 7.0, f64::NAN].map(sound_of),
        [0, 0, 1, 1, 2, 3, 3, 0]
    );
    let spec = &PARAM_SPECS[PARAM_SOUND];
    assert_eq!((spec.min, spec.max), (0.0, 3.0));
}

/// A new note after the switch plays on the new set while the old one rings on its own: the
/// output is the sum of the two renders each alone.
#[test]
fn a_note_after_the_switch_plays_on_the_new_set_beside_the_old_note() {
    let old = [TimedEvent::On(0, 52, 0.8), TimedEvent::Off(4000, 52)];
    let new = [TimedEvent::On(700, 64, 0.8)];
    let sum = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a + b).collect::<Vec<f32>>();
    for from in SOUNDS {
        for to in SOUNDS.into_iter().filter(|to| *to != from) {
            let old_alone = play(&on_sound(from, &[]), &old, 6000);
            let new_alone = play(&on_sound(to, &[]), &new, 6000);
            let both = [old[0], param(PARAM_SOUND, to).at(300), new[0], old[1]];
            let both = play(&on_sound(from, &[]), &both, 6000);
            assert_eq!(both.0, sum(&old_alone.0, &new_alone.0), "{from} to {to}");
            assert_eq!(both.1, sum(&old_alone.1, &new_alone.1), "{from} to {to}");
        }
    }
}

/// Tremolo, Chorus, Drive and the tremolo's rate change the electric sound and never the grand.
#[test]
fn the_electric_knobs_shape_the_electric_sound_and_leave_the_grand_alone() {
    let strike = [TimedEvent::On(0, 60, 0.8)];
    let on_grand = |knobs: &[TimedEvent]| play(&[], &[knobs, &strike].concat(), 6000);
    let on_electric = |knobs: &[TimedEvent]| play(&electric(knobs), &strike, 6000);
    let (grand, plain) = (on_grand(&[]), on_electric(&[]));
    for (id, value) in [
        (PARAM_TREMOLO, 0.8),
        (PARAM_CHORUS, 0.8),
        (PARAM_DRIVE, 0.8),
    ] {
        let name = &PARAM_SPECS[id].name;
        assert_eq!(on_grand(&[param(id, value)]), grand, "{name} on the grand");
        assert!(
            differs(&on_electric(&[param(id, value)]), &plain),
            "{name} on the electric"
        );
    }
    let slow = on_electric(&[param(PARAM_TREMOLO, 0.8), param(PARAM_TREMOLO_RATE, 2.0)]);
    let fast = on_electric(&[param(PARAM_TREMOLO, 0.8), param(PARAM_TREMOLO_RATE, 8.0)]);
    assert!(differs(&slow, &fast), "Tremolo rate");
    // Every effect at 0 is the plain electric, bit for bit, whatever was set before.
    let back = on_electric(&[param(PARAM_TREMOLO, 0.0), param(PARAM_CHORUS, 0.0)]);
    assert_eq!(back, plain);
}

/// A block with the electric chain on, Sound switched and the knobs moved mid-block renders as
/// the same block cut at those frames.
#[test]
fn mid_block_events_match_a_block_split_with_the_electric_chain_on() {
    let setup = electric(&[
        param(PARAM_TREMOLO, 0.8),
        param(PARAM_CHORUS, 0.9),
        param(PARAM_DRIVE, 0.6),
        TimedEvent::On(0, 52, 0.8),
    ]);
    let events = [
        TimedEvent::On(20, 64, 0.5),
        param(PARAM_CHORUS, 0.2).at(40),
        param(PARAM_TREMOLO_RATE, 7.0).at(60),
        param(PARAM_SOUND, 0.0).at(80),
        TimedEvent::On(100, 76, 0.9),
        param(PARAM_SOUND, SOUND_ELECTRIC).at(120),
        param(PARAM_DRIVE, 0.1).at(140),
        TimedEvent::Off(160, 52),
        param(PARAM_TREMOLO, 0.3).at(190),
    ];
    let (whole, split) = whole_and_split(new_piano, &setup, &events);
    assert!(whole.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(whole, split);
}

/// A block that strikes a note on each of the four sounds in turn renders as the same block cut
/// at its events.
#[test]
fn mid_block_events_match_a_block_split_across_all_four_sounds() {
    let events = [
        TimedEvent::On(10, 52, 0.8),
        param(PARAM_SOUND, SOUND_UPRIGHT).at(30),
        TimedEvent::On(50, 64, 0.5),
        pedal(70, 127),
        param(PARAM_SOUND, SOUND_ELECTRIC).at(90),
        TimedEvent::On(110, 76, 0.9),
        TimedEvent::Off(130, 52),
        param(PARAM_SOUND, SOUND_HARPSICHORD).at(140),
        TimedEvent::On(150, 57, 0.6),
        param(PARAM_SOUND, SOUND_GRAND).at(160),
        TimedEvent::On(170, 60, 0.7),
        pedal(200, 0),
    ];
    let (whole, split) = whole_and_split(new_piano, &[], &events);
    assert!(whole.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(whole, split);
}

/// Sound is a parameter like the others: it is saved, and a plugin that loads the state plays
/// the electric set, all four sets being present.
#[test]
fn a_project_saved_on_electric_reopens_on_electric() {
    let piano = new_piano();
    piano.flush_values(&[
        (PARAM_SOUND as u32, SOUND_ELECTRIC),
        (PARAM_CHORUS as u32, 0.4),
    ]);
    let bytes = piano.save().expect("save");
    let reopened = new_piano();
    assert!(reopened.load(&bytes));
    assert_eq!(reopened.get_value(PARAM_SOUND as u32), Some(SOUND_ELECTRIC));
    let strike = |plugin: &TestPlugin| {
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        plugin.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::On(0, 60, 0.8)]),
        );
        (l, r)
    };
    let direct = new_piano();
    direct.flush_values(&[
        (PARAM_SOUND as u32, SOUND_ELECTRIC),
        (PARAM_CHORUS as u32, 0.4),
    ]);
    assert_eq!(strike(&reopened), strike(&direct));
    assert!(differs(
        &strike(&reopened),
        &play(&[], &[TimedEvent::On(0, 60, 0.8)], 4800)
    ));
    // A state of the old layout (fewer parameters) is refused, not misread.
    assert!(!new_piano().load(&bytes[..bytes.len() - 8]));
}

/// A project saved on a sound whose set is missing plays silence for it (the loader's report
/// names the missing folder), and the other sounds still play.
#[test]
fn a_sound_without_its_set_plays_silence_and_the_others_still_play() {
    let missing = test_set::missing_flags();
    // A fresh piano per sound: a note left ringing on one would sound under the next.
    let strike = |gone: usize, sound: f64| {
        missing[gone].with(|n| n.set(true));
        let piano = new_piano();
        missing[gone].with(|n| n.set(false));
        piano.flush_values(&[(PARAM_SOUND as u32, sound)]);
        let (mut l, mut r) = (vec![0.0f32; 2400], vec![0.0f32; 2400]);
        piano.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::On(0, 60, 0.8)]),
        );
        l.iter().chain(&r).any(|&s| s != 0.0)
    };
    for gone in 0..SOUND_COUNT {
        for (sound, value) in SOUNDS.into_iter().enumerate() {
            assert_eq!(
                strike(gone, value),
                sound != gone,
                "set {gone} gone, sound {sound}"
            );
        }
    }
    let sets = test_set::shared_sets();
    assert!(
        sets.sets.iter().all(|r| r.is_ok()),
        "the other tests still get every set"
    );
}

/// The host let the plugin sleep: the chain's LFOs catch up on the time, so the sound after the
/// sleep is the sound after that much silence (to the LFOs' rounding).
#[test]
fn the_electric_chain_catches_up_after_the_host_let_the_plugin_sleep() {
    const BLOCK: usize = 512;
    let setup = electric(&[
        param(PARAM_TREMOLO, 1.0),
        param(PARAM_CHORUS, 1.0),
        TimedEvent::On(0, 60, 0.8),
        TimedEvent::Off(100, 60),
    ]);
    let after_gap = |sleep: bool| {
        let piano = new_piano();
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let block = std::cell::Cell::new(0i64);
        let run = |events: &[TimedEvent], l: &mut Vec<f32>, r: &mut Vec<f32>| {
            piano.set_steady_time(block.get() * BLOCK as i64);
            piano.process_events(None, l, r, &EventList::new(events));
            block.set(block.get() + 1);
        };
        run(&setup, &mut l, &mut r);
        // Until everything has rung out.
        for _ in 0..200 {
            run(&[], &mut l, &mut r);
        }
        if sleep {
            block.set(block.get() + 30);
        } else {
            for _ in 0..30 {
                run(&[], &mut l, &mut r);
            }
        }
        run(&[TimedEvent::On(0, 64, 0.8)], &mut l, &mut r);
        (l, r)
    };
    let (ticked, slept) = (after_gap(false), after_gap(true));
    assert!(ticked.0.iter().any(|s| s.abs() > 0.001));
    let worst = ticked
        .0
        .iter()
        .zip(&slept.0)
        .chain(ticked.1.iter().zip(&slept.1))
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 0.01, "worst difference {worst}");
}

/// A piano on the noisy test sets, with every set but one removed when asked (`only`: the
/// sound that stays).
fn noisy_play(
    only: Option<f64>,
    setup: &[TimedEvent],
    events: &[TimedEvent],
) -> (Vec<f32>, Vec<f32>) {
    let flags = test_set::missing_flags();
    test_set::NOISES.with(|n| n.set(true));
    for (flag, sound) in flags.into_iter().zip(SOUNDS) {
        flag.with(|n| n.set(only.is_some_and(|only| only != sound)));
    }
    let out = play(setup, events, 4800);
    test_set::NOISES.with(|n| n.set(false));
    for flag in flags {
        flag.with(|n| n.set(false));
    }
    out
}

fn db_between(a: &[f32], b: &[f32]) -> f64 {
    20.0 * (rms(a) / rms(b)).log10()
}

/// The sets carry the same pedal recording: with every engine alive, a pedal press makes one
/// noise (the current sound's), not several that add up (+6 dB for two, +9.5 for three).
#[test]
fn a_pedal_press_makes_one_noise_on_each_of_the_four_sounds() {
    for sound in SOUNDS {
        let events = [
            param(PARAM_MECHANICS, 1.0),
            param(PARAM_SOUND, sound),
            pedal(0, 127),
        ];
        let alone = noisy_play(Some(sound), &[], &events).0;
        let both = noisy_play(None, &[], &events).0;
        assert!(rms(&alone) > 0.01, "the noise must sound");
        let diff = db_between(&both, &alone);
        assert!(
            diff.abs() < 0.5,
            "sound {sound}: {diff} dB against one engine"
        );
    }
}

/// With the pedal down on the grand and the Sound switched to the electric, the release makes
/// one noise (four engines alive).
#[test]
fn a_sound_switch_with_the_pedal_down_releases_it_with_one_noise() {
    let setup = [param(PARAM_MECHANICS, 1.0), pedal(0, 127)];
    let events = [param(PARAM_SOUND, SOUND_ELECTRIC), pedal(0, 0)];
    let alone = noisy_play(Some(SOUND_ELECTRIC), &setup, &events).0;
    let both = noisy_play(None, &setup, &events).0;
    assert!(rms(&alone) > 0.01, "the noise must sound");
    let diff = db_between(&both, &alone);
    assert!(diff.abs() < 0.5, "{diff} dB against one engine");
}

/// FNV-1a over the bits of every sample.
fn hash_bits(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, s| {
        (h ^ u64::from(s.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Notes, expressions, the three pedals and parameter changes at mixed frames (several on one
/// frame, some at frame 0) over three blocks render to exactly these bits: the event walk moved
/// no event to another frame or order.
#[test]
fn a_dense_block_of_notes_and_parameter_changes_renders_as_pinned() {
    let piano = new_piano();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let blocks = [
        vec![
            param(PARAM_RESONANCE, 0.6),
            param(PARAM_LEVEL, -3.0),
            TimedEvent::On(0, 60, 0.9),
            TimedEvent::On(0, 64, 0.5),
            pedal(0, 127),
            param(PARAM_WIDTH, 0.4).at(17),
            TimedEvent::On(17, 67, 0.8),
            TimedEvent::Expression(30, 60, 0, 0.2),
            param(PARAM_TONE, 0.9).at(40),
            param(PARAM_TOUCH, 0.3).at(40),
            cc(60, 66, 127),
            TimedEvent::Off(90, 64),
            TimedEvent::On(90, 72, 0.6),
            param(PARAM_SOUND, SOUND_ELECTRIC).at(150),
            TimedEvent::On(150, 55, 0.7),
            cc(180, 67, 127),
            TimedEvent::Expression(200, 67, 1, 3.0),
            TimedEvent::Off(255, 67),
        ],
        vec![
            TimedEvent::On(3, 48, 1.0),
            param(PARAM_TREMOLO, 0.7).at(3),
            TimedEvent::Off(50, 60),
            TimedEvent::On(50, 60, 0.6),
            param(PARAM_LEVEL, -9.0).at(130),
            TimedEvent::Off(130, 72),
            TimedEvent::Choke(131, 48),
            pedal(200, 0),
        ],
        vec![
            param(PARAM_SOUND, SOUND_UPRIGHT),
            TimedEvent::On(10, 62, 0.4),
            cc(100, 66, 0),
            TimedEvent::Off(120, 62),
            TimedEvent::Off(120, 60),
        ],
    ];
    let mut out = Vec::new();
    for events in &blocks {
        piano.process_events(None, &mut l, &mut r, &EventList::new(events));
        out.extend_from_slice(&l);
        out.extend_from_slice(&r);
    }
    assert!(out.iter().any(|s| s.abs() > 0.001), "the blocks sound");
    assert_eq!(hash_bits(&out), 0x164d_c559_028f_e4fb);
}

/// `events` (time-sorted, as CLAP delivers them) in one block that allocates nothing, then
/// blocks of nothing until the release has run out: whether the output is exactly silent.
/// Also the first block's left and right channels, to check the events sounded. (Keys above 88
/// have no damper and ring for seconds: a test that wants silence stays at or below key 88.)
fn silent_after(
    piano: &TestPlugin,
    events: &[TimedEvent],
    frames: usize,
) -> (bool, Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let list = EventList::new(events);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    assert_ne!(
        piano.process_events(None, &mut l, &mut r, &list),
        CLAP_PROCESS_ERROR
    );
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    let first = (l.clone(), r.clone());
    let quiet = EventList::new(&[]);
    for _ in 0..40 {
        piano.process_events(None, &mut l, &mut r, &quiet);
    }
    let silent = l.iter().chain(&r).all(|&s| s == 0.0);
    (silent, first.0, first.1)
}

/// Whether anything sounds in the 100 frames before `span_end`.
fn sounds_before(l: &[f32], r: &[f32], span_end: usize) -> bool {
    let from = span_end.saturating_sub(100);
    (from..span_end).any(|i| l[i].abs() > 1e-6 || r[i].abs() > 1e-6)
}

/// Every note-on of a dense block has its note-off in the same block: no event is dropped, so
/// once the release has run out nothing sounds.
#[test]
fn ten_thousand_events_in_one_block_lose_none() {
    let mut events = vec![param(PARAM_MECHANICS, 0.0), param(PARAM_RESONANCE, 0.0)];
    for i in 0..5_000u32 {
        let key = 40 + (i % 12) as i16;
        let frame = i * 3 / 10;
        events.push(TimedEvent::On(frame, key, 0.7));
        events.push(TimedEvent::Off(frame + 1, key));
    }
    events.sort_by_key(TimedEvent::frame);
    let span_end = events.last().unwrap().frame() as usize;
    let (silent, l, r) = silent_after(&new_piano(), &events, 4096);
    assert!(silent, "a note-off was lost: a voice still sounds");
    assert!(
        sounds_before(&l, &r, span_end),
        "the dense block sounds to its last events: a note-on was lost"
    );
}

/// 60 distinct keys, all with a damper, each struck and released at once: once the release has
/// run out the output is exactly silent, so a block of 60 or more keys hangs nothing.
#[test]
fn sixty_damped_keys_struck_at_once_end_silent() {
    let mut events = vec![param(PARAM_MECHANICS, 0.0), param(PARAM_RESONANCE, 0.0)];
    for key in 29..89i16 {
        events.push(TimedEvent::On(0, key, 0.7));
    }
    for key in 29..89i16 {
        events.push(TimedEvent::Off(200, key));
    }
    let (silent, l, r) = silent_after(&new_piano(), &events, 4096);
    assert!(silent, "a damped key still sounds after its release");
    assert!(sounds_before(&l, &r, 200), "the keys sounded");
}

/// A note-off after more events than the old event list held (5,120) still ends its note.
#[test]
fn a_note_off_past_the_old_capacity_still_ends_its_note() {
    let mut events = vec![
        param(PARAM_MECHANICS, 0.0),
        param(PARAM_RESONANCE, 0.0),
        TimedEvent::On(0, 60, 0.8),
    ];
    for i in 0..6_000u32 {
        let value = if i % 2 == 0 { -3.0 } else { -6.0 };
        events.push(param(PARAM_LEVEL, value).at(1 + i / 4));
    }
    events.push(TimedEvent::Off(2_000, 60));
    assert!(
        silent_after(&new_piano(), &events, 4096).0,
        "the note-off was dropped: the note hangs"
    );
}

/// The keys the plugin reports for the chosen sound, as a 128-bit mask.
fn playable(piano: &TestPlugin) -> u128 {
    let ext =
        unsafe { piano.extension::<ClapPluginKeyRange>(CLAP_EXT_KEY_RANGE) }.expect("offered");
    let mut words = [0u64; 2];
    unsafe { (ext.get)(piano.ptr(), &mut words) };
    u128::from(words[0]) | u128::from(words[1]) << 64
}

/// Each sound answers its own set's lowest to highest root; a set that failed to load sounds
/// no key.
#[test]
fn the_playable_keys_follow_the_chosen_sound_and_are_none_for_a_missing_set() {
    let missing = test_set::missing_flags();
    missing[3].with(|n| n.set(true));
    let piano = new_piano();
    missing[3].with(|n| n.set(false));
    let roots_40_to_76 = (40..=76).fold(0u128, |mask, key| mask | 1 << key);
    for sound in SOUNDS {
        piano.flush_values(&[(PARAM_SOUND as u32, sound)]);
        let expected = if sound == SOUND_HARPSICHORD {
            0
        } else {
            roots_40_to_76
        };
        assert_eq!(playable(&piano), expected, "sound {sound}");
    }
}
