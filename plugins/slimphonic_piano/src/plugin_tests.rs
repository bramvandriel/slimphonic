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

/// A host may interleave its events out of order: they still apply in frame order.
#[test]
fn events_arriving_out_of_frame_order_apply_in_frame_order() {
    let in_order = [
        TimedEvent::On(0, 57, 0.8),
        pedal(30, 127),
        TimedEvent::Off(70, 57),
        param(PARAM_LEVEL, -6.0).at(120),
        pedal(200, 0),
    ];
    let shuffled = [
        in_order[4],
        in_order[2],
        in_order[0],
        in_order[3],
        in_order[1],
    ];
    let ordered = play(&[], &in_order, 4800);
    assert!(ordered.0.iter().any(|s| s.abs() > 0.001));
    assert_eq!(play(&[], &shuffled, 4800), ordered);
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
        ("Touch", 0.0, 1.0, 0.5),
        ("Resonance", 0.0, 1.0, 0.5),
        ("Mechanics", 0.0, 1.0, 0.3),
        ("Width", 0.0, 1.3, 1.0),
        ("Level", -24.0, 6.0, 0.0),
        ("Tune", -50.0, 50.0, 0.0),
        ("Polyphony", 16.0, 128.0, 64.0),
        ("Pedal", 0.0, 1.0, 0.0),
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
