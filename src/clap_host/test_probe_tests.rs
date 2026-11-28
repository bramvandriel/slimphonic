//! The test plugin `plugins/slimphonic_test_probe`, hosted through the
//! real path: later host work (port counts, param metadata, gestures,
//! `clap_host_params`) is proven against what it declares and records.
//! The probe's own tests cover the plugin; these cover what the app's
//! host does with it. Its log layout is `plugins/slimphonic_test_probe/
//! src/lib.rs`'s top-of-file comment.

use super::*;

const PROBE_ID: &str = "com.slimphonic.test-probe";
const RECORD_BLOCK: u16 = 0xF001;
const RECORD_BYTES: usize = 60;
const RECORD_TRANSPORT: u16 = 0xF003;
/// The f64-per-parameter state header: magic, version, every parameter.
const STATE_HEADER_BYTES: usize = 12 + 17 * 8;

pub(crate) fn probe_info() -> ClapPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_test_probe", "test_probe.clap");
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} must load (it is committed)", path.display()))
}

/// One logged input event, the fields a test compares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Logged {
    pub event_type: u16,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub time: u32,
    pub flags: u32,
    pub note_id: i32,
    pub param_id: u32,
    pub velocity: f64,
    pub value: f64,
    pub loop_range: [i64; 2],
}

/// The lifecycle calls a probe `clap.state` blob logged, in order
/// (`CALL_*` codes in the probe's `lib.rs`).
pub(crate) fn decode_probe_calls(state: &[u8]) -> Vec<u8> {
    let tail = &state[STATE_HEADER_BYTES..];
    let count = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
    let calls_at = 8 + count * RECORD_BYTES + 4;
    let calls = u32::from_le_bytes(tail[calls_at - 4..calls_at].try_into().unwrap()) as usize;
    assert_eq!(tail.len(), calls_at + calls, "no stray bytes");
    tail[calls_at..].to_vec()
}

/// The records of a probe `clap.state` blob (block and flush marks
/// included, `event_type` 0xF001/0xF002), and how many it dropped.
pub(crate) fn decode_probe_log(state: &[u8]) -> (u32, Vec<Logged>) {
    decode_probe_calls(state); // checks the layout
    let tail = &state[STATE_HEADER_BYTES..];
    let dropped = u32::from_le_bytes(tail[0..4].try_into().unwrap());
    let count = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
    let records = tail[8..8 + count * RECORD_BYTES]
        .chunks(RECORD_BYTES)
        .map(|b| {
            let u16_at = |i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap());
            let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let f64_at = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
            let i64_at = |i: usize| i64::from_le_bytes(b[i..i + 8].try_into().unwrap());
            Logged {
                event_type: u16_at(0),
                port_index: u16_at(2) as i16,
                channel: u16_at(4) as i16,
                key: u16_at(6) as i16,
                time: u32_at(8),
                flags: u32_at(12),
                note_id: u32_at(16) as i32,
                param_id: u32_at(20),
                velocity: f64_at(28),
                value: f64_at(36),
                loop_range: [i64_at(44), i64_at(52)],
            }
        })
        .collect();
    (dropped, records)
}

/// The host events among `records`, without the probe's block and flush marks.
pub(super) fn host_events(records: &[Logged]) -> Vec<Logged> {
    records
        .iter()
        .filter(|r| r.event_type < 0xF000)
        .copied()
        .collect()
}

#[test]
fn the_host_loads_the_probe_by_path_as_an_effect_and_as_an_instrument() {
    let info = probe_info();
    assert_eq!(info.plugin_id, PROBE_ID);
    assert_eq!(
        info.kind(),
        crate::HostedKind::Effect,
        "declared as an effect"
    );
    let (effect, controls) = instantiate(&info, 48_000, 512).expect("loads as an effect");
    assert_eq!(controls.len(), 17);
    drop(effect);
    let (_instrument, controls) =
        instantiate_instrument(&info, 48_000, 512).expect("loads as an instrument too");
    assert_eq!(controls.len(), 17);
}

#[test]
fn the_probe_s_second_input_and_second_output_port_are_visible_to_the_host() {
    let info = probe_info();
    let (mut effect, _) = instantiate(&info, 48_000, 512).expect("loads");
    assert!(
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .has_sidechain_port(),
        "the effect host sees the sidechain input"
    );
    let core = unsafe {
        load_and_activate(&info.path, &info.plugin_id, &info.name, 48_000, 512).expect("loads")
    };
    unsafe {
        let p = core.plugin_ptr;
        let ports = query_ext::<ClapPluginAudioPorts>(&*p, p, CLAP_EXT_AUDIO_PORTS)
            .expect("clap.audio-ports");
        assert_eq!(((*ports).count)(p, true), 2, "main + sidechain in");
        assert_eq!(((*ports).count)(p, false), 2, "main + aux out");
        let mut aux: ClapAudioPortInfo = std::mem::zeroed();
        assert!(((*ports).get)(p, 1, false, &mut aux));
        assert_eq!(c_char_array_to_string(&aux.name), "Aux");
        assert_eq!(aux.flags & CLAP_AUDIO_PORT_IS_MAIN, 0, "not a main port");
    }
}

#[test]
fn a_note_on_and_off_reach_the_probe_and_a_state_save_reads_them_back_in_order() {
    let info = probe_info();
    let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512).expect("loads");
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    instrument.note_on_at(60, 100, 0, 17, false);
    instrument.note_off_at(60, 0, 0, 90, false);
    let mut buffer = vec![0.0f32; 128 * 2];
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);

    let state = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let (dropped, records) = decode_probe_log(&state);
    assert_eq!(dropped, 0);
    let block = records
        .iter()
        .find(|r| r.event_type == RECORD_BLOCK)
        .expect("a block mark");
    assert_eq!(block.time, 128, "frames in the block");
    let events = host_events(&records);
    let kinds: Vec<(u16, u32, i16)> = events
        .iter()
        .map(|e| (e.event_type, e.time, e.key))
        .collect();
    assert_eq!(
        kinds,
        [(CLAP_EVENT_NOTE_ON, 17, 60), (CLAP_EVENT_NOTE_OFF, 90, 60)],
        "exactly the two notes, in order, on their own frames"
    );
    assert!((events[0].velocity - 100.0 / 127.0).abs() < 0.01);
}

fn block_mark(records: &[Logged]) -> Logged {
    *records
        .iter()
        .find(|r| r.event_type == RECORD_BLOCK)
        .expect("a block mark")
}

fn transport() -> crate::instrument::TransportInfo {
    crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: 0.0,
        ..Default::default()
    }
}

/// Processes one block through the probe as an effect with `sidechain`
/// (a param change makes the probe log the block), returning the effect.
fn probe_effect_after_one_block(sidechain: Option<&[f32]>) -> Box<dyn Effect> {
    const FRAMES: usize = 128;
    let (mut effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    let control = &controls[0];
    control
        .value
        .set(control.min() + (control.max() - control.min()) * 0.37);
    let mut buffer = vec![0.5f32; FRAMES * 2];
    effect.set_transport(&transport(), 0);
    effect.process_with_sidechain(&mut buffer, sidechain, 2, 48_000);
    effect
}

#[test]
fn an_effect_is_handed_every_declared_port_and_the_sidechain_stays_on_port_one() {
    const FRAMES: usize = 128;
    let sidechain = vec![0.25f32; FRAMES * 2];
    let mut effect = probe_effect_after_one_block(Some(&sidechain));
    let concrete = effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap();

    let ports = concrete.ports();
    assert_eq!((ports.input_count(), ports.output_count()), (2, 2));
    // The aux ramp landed in the host's scratch, on both channels.
    for channel in 0..2 {
        let aux = ports.output_channel(1, channel);
        assert_eq!(aux.len(), 512, "sized by max_block, never written past");
        for (i, s) in aux.iter().take(FRAMES).enumerate() {
            assert_eq!(*s, i as f32 / FRAMES as f32, "aux ramp");
        }
    }

    let state = concrete
        .main_thread_mut()
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let (_, records) = decode_probe_log(&state);
    let block = block_mark(&records);
    assert_eq!(
        (block.note_id, block.key),
        (2, 2),
        "the probe saw 2 in / 2 out"
    );
    assert_eq!(block.value, 0.25, "sidechain peak, on input port 1");
}

#[test]
fn an_instrument_is_handed_its_input_and_output_ports_as_scratch() {
    let (mut instrument, _) = instantiate_instrument(&probe_info(), 48_000, 512).expect("loads");
    instrument.note_on_at(60, 100, 0, 0, false);
    let mut buffer = vec![0.0f32; 128 * 2];
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport());
    let concrete = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .unwrap();
    assert_eq!(
        concrete.ports().output_channel(1, 0)[127],
        127.0 / 128.0,
        "aux ramp"
    );
    let state = concrete
        .main_thread_mut()
        .unwrap()
        .save_state()
        .expect("clap.state");
    let block = block_mark(&decode_probe_log(&state).1);
    assert_eq!((block.note_id, block.key), (2, 2), "2 in / 2 out declared");
    assert_eq!(block.value, 0.0, "scratch inputs stay silent");
}

#[test]
fn the_probe_processed_through_the_host_never_allocates_after_the_first_block() {
    const FRAMES: usize = 128;
    let sidechain = vec![0.25f32; FRAMES * 2];
    let mut effect = probe_effect_after_one_block(Some(&sidechain));
    let mut buffer = vec![0.5f32; FRAMES * 2];
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    effect.process_with_sidechain(&mut buffer, Some(&sidechain), 2, 48_000);
    effect.process_with_sidechain(&mut buffer, None, 2, 48_000);
    assert_eq!(counts(), before, "(allocations, frees) per block");

    let (mut instrument, _) = instantiate_instrument(&probe_info(), 48_000, 512).expect("loads");
    instrument.note_on_at(60, 100, 0, 3, false);
    let before = counts();
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport());
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) in an instrument block"
    );
}

#[test]
fn the_main_port_is_the_flagged_one_and_the_first_other_input_is_the_sidechain() {
    let aux = PortSpec {
        channels: 1,
        flags: 0,
    };
    let main = PortSpec {
        channels: 2,
        flags: CLAP_AUDIO_PORT_IS_MAIN,
    };
    let mut ports = PortBuffers::from_specs(&[aux, main, aux], &[aux, main], 16);
    assert_eq!(ports.main_in().len(), 2, "flagged port 1, not port 0");
    assert_eq!(
        ports.sidechain_in().map(|s| s.len()),
        Some(1),
        "first non-main: port 0"
    );
    assert_eq!(ports.main_out().len(), 2);
    assert_eq!((ports.input_count(), ports.output_count()), (3, 2));

    let mut unflagged = PortBuffers::from_specs(&[aux, aux], &[aux], 16);
    assert_eq!(unflagged.main_in().len(), 1, "no flag: index 0 is main");
    assert!(unflagged.sidechain_in().is_some());
    let mut none = PortBuffers::from_specs(&[], &[], 16);
    assert!(none.main_in().is_empty() && none.sidechain_in().is_none());
    assert!(none.inputs_ptr().is_null() && none.outputs_ptr().is_null());
}

/// The transport record the probe logged for one instrument block at
/// `transport` (a note makes the probe log the block).
fn transport_record(transport: crate::instrument::TransportInfo) -> Logged {
    let (mut instrument, _) = instantiate_instrument(&probe_info(), 48_000, 512).expect("loads");
    instrument.note_on_at(60, 100, 0, 0, false);
    let mut buffer = vec![0.0f32; 128 * 2];
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
    let state = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    *decode_probe_log(&state)
        .1
        .iter()
        .find(|r| r.event_type == RECORD_TRANSPORT)
        .expect("a transport record")
}

fn beats(raw: i64) -> f64 {
    raw as f64 / CLAP_BEATTIME_FACTOR
}

/// Bars are true bars in quarters (`time_signature::quarters_per_bar`;
/// until 2026-10-15 a bar was `time_sig_num` quarters whatever the
/// denominator, so 6/8 counted six quarters a bar).
#[test]
fn bar_fields_count_true_bars_in_quarters() {
    let at = |num: u32, den: u32, pos: f64| {
        transport_record(crate::instrument::TransportInfo {
            time_sig_num: num,
            time_sig_den: den,
            song_pos_beats: pos,
            ..transport()
        })
    };
    // 3/4 at beat 7.5: bar 2 starts at beat 6.
    let r = at(3, 4, 7.5);
    assert_eq!((r.note_id, beats(r.value as i64)), (2, 6.0));
    assert_eq!(beats((r.velocity) as i64), 7.5, "song position unchanged");
    // 6/8 is three quarters a bar: quarter 13 is in bar 4 (from 0), from 12.
    let r = at(6, 8, 13.0);
    assert_eq!((r.note_id, beats(r.value as i64)), (4, 12.0));
    let r = at(6, 8, 5.99);
    assert_eq!((r.note_id, beats(r.value as i64)), (1, 3.0));
    // 7/8 is three and a half: quarter 13.99 is in bar 3, from 10.5.
    let r = at(7, 8, 13.99);
    assert_eq!((r.note_id, beats(r.value as i64)), (3, 10.5));
    let r = at(7, 8, 3.4);
    assert_eq!((r.note_id, beats(r.value as i64)), (0, 0.0));
}

#[test]
fn the_loop_flag_and_range_follow_the_engine_and_the_record_flag_follows_a_take() {
    let r = transport_record(crate::instrument::TransportInfo {
        loop_end_beats: 32.0,
        ..transport()
    });
    assert_ne!(r.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0);
    assert_eq!((r.loop_range[0], beats(r.loop_range[1])), (0, 32.0));
    assert_eq!(r.flags & CLAP_TRANSPORT_IS_RECORDING, 0);

    let r = transport_record(transport());
    assert_eq!(r.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0, "no loop");
    assert_eq!(r.loop_range, [0, 0]);

    let r = transport_record(crate::instrument::TransportInfo {
        recording: true,
        ..transport()
    });
    assert_ne!(r.flags & CLAP_TRANSPORT_IS_RECORDING, 0);
    assert_ne!(r.flags & CLAP_TRANSPORT_IS_PLAYING, 0);
}

/// With a loop range the probe gets the cycle the engine performs from
/// the block's position: the range while before its end, the range start
/// to the song end once seeked past it, and no active loop while a take
/// records (the engine plays on then), its range still carried.
#[test]
fn the_probe_sees_the_engines_cycle_and_no_active_loop_while_recording() {
    let in_range = transport_record(crate::audio::test_block_transport(
        32.0,
        (4.0, 8.0),
        5.0,
        false,
    ));
    assert_ne!(in_range.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0);
    assert_eq!(
        (beats(in_range.loop_range[0]), beats(in_range.loop_range[1])),
        (4.0, 8.0)
    );

    let past = transport_record(crate::audio::test_block_transport(
        32.0,
        (4.0, 8.0),
        12.0,
        false,
    ));
    assert_ne!(past.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0);
    assert_eq!(
        (beats(past.loop_range[0]), beats(past.loop_range[1])),
        (4.0, 32.0),
        "past the range: from its start to the song end"
    );

    let recording = transport_record(crate::audio::test_block_transport(
        32.0,
        (4.0, 8.0),
        5.0,
        true,
    ));
    assert_eq!(recording.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0);
    assert_ne!(recording.flags & CLAP_TRANSPORT_IS_RECORDING, 0);
    assert_eq!(
        (
            beats(recording.loop_range[0]),
            beats(recording.loop_range[1])
        ),
        (4.0, 8.0)
    );
}

#[test]
fn an_effect_gets_the_same_transport_fields_as_an_instrument() {
    let (mut effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    let control = &controls[0];
    control
        .value
        .set(control.min() + (control.max() - control.min()) * 0.37);
    let mut buffer = vec![0.5f32; 128 * 2];
    let t = crate::instrument::TransportInfo {
        time_sig_num: 3,
        song_pos_beats: 7.5,
        loop_end_beats: 24.0,
        recording: true,
        no_wrap: true,
        ..transport()
    };
    effect.set_transport(&t, 0);
    effect.process_with_sidechain(&mut buffer, None, 2, 48_000);
    let state = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .main_thread_mut()
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let r = *decode_probe_log(&state)
        .1
        .iter()
        .find(|r| r.event_type == RECORD_TRANSPORT)
        .expect("a transport record");
    assert_eq!((r.note_id, beats(r.value as i64)), (2, 6.0));
    // Recording: the loop is reported, but inactive (the engine never
    // wraps while a take runs).
    assert_ne!(r.flags & CLAP_TRANSPORT_IS_RECORDING, 0);
    assert_eq!(r.flags & CLAP_TRANSPORT_IS_LOOP_ACTIVE, 0);
    assert_eq!(beats(r.loop_range[1]), 24.0);
}

#[test]
fn notes_carry_the_note_port_s_index_not_its_id() {
    let info = probe_info();
    let core = unsafe {
        load_and_activate(&info.path, &info.plugin_id, &info.name, 48_000, 512).expect("loads")
    };
    unsafe {
        let p = core.plugin_ptr;
        let ports =
            query_ext::<ClapPluginNotePorts>(&*p, p, CLAP_EXT_NOTE_PORTS).expect("clap.note-ports");
        let mut port: ClapNotePortInfo = std::mem::zeroed();
        assert!(((*ports).get)(p, 0, true, &mut port));
        assert_eq!(
            port.id, 7,
            "the probe's first port has an id that is not its index"
        );
    }
    drop(core);

    let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512).expect("loads");
    instrument.note_on_at(60, 100, 0, 4, false);
    instrument.note_off_at(60, 0, 0, 40, false);
    let mut buffer = vec![0.0f32; 128 * 2];
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport());
    let state = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let events = host_events(&decode_probe_log(&state).1);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.port_index == 0), "{events:?}");
}

/// The `(event type, value)` of every host event the probe logged, in
/// arrival order.
fn param_events_logged(effect: &mut Box<dyn Effect>) -> Vec<(u16, f64)> {
    let state = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .main_thread_mut()
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let (dropped, records) = decode_probe_log(&state);
    assert_eq!(dropped, 0);
    host_events(&records)
        .iter()
        .map(|e| (e.event_type, e.value))
        .collect()
}

fn run_block(effect: &mut Box<dyn Effect>) {
    let mut buffer = vec![0.5f32; 128 * 2];
    effect.set_transport(&transport(), 0);
    effect.process_with_sidechain(&mut buffer, None, 2, 48_000);
}

fn event_types(effect: &mut Box<dyn Effect>) -> Vec<u16> {
    param_events_logged(effect).iter().map(|e| e.0).collect()
}

#[test]
fn a_gesture_held_across_blocks_logs_begin_values_and_end_in_order() {
    let (mut effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    let c = &controls[0];
    let at = |f: f32| c.min() + (c.max() - c.min()) * f;
    c.set_user_controlled(true);
    c.value.set(at(0.25));
    run_block(&mut effect);
    c.value.set(at(0.5));
    run_block(&mut effect);
    c.set_user_controlled(false);
    run_block(&mut effect);
    assert_eq!(
        event_types(&mut effect),
        [
            CLAP_EVENT_PARAM_GESTURE_BEGIN,
            CLAP_EVENT_PARAM_VALUE,
            CLAP_EVENT_PARAM_VALUE,
            CLAP_EVENT_PARAM_GESTURE_END
        ],
        "begin, the two values inside, end"
    );
}

#[test]
fn a_gesture_opened_and_closed_between_two_blocks_still_brackets_its_value() {
    let (mut effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    let c = &controls[0];
    c.set_user_controlled(true);
    c.value.set(c.min() + (c.max() - c.min()) * 0.4);
    c.set_user_controlled(false);
    run_block(&mut effect);
    run_block(&mut effect);
    assert_eq!(
        event_types(&mut effect),
        [
            CLAP_EVENT_PARAM_GESTURE_BEGIN,
            CLAP_EVENT_PARAM_VALUE,
            CLAP_EVENT_PARAM_GESTURE_END
        ],
        "all in the one block, nothing repeated in the next"
    );
}

#[test]
fn a_live_note_reaches_the_probe_flagged_is_live_and_a_scheduled_one_does_not() {
    let (mut instrument, _) = instantiate_instrument(&probe_info(), 48_000, 512).expect("loads");
    instrument.note_on_at(60, 100, 0, 5, true);
    instrument.note_off_at(60, 0, 0, 20, true);
    instrument.note_on_at(62, 100, 0, 30, false);
    instrument.note_off_at(62, 0, 0, 40, false);
    instrument.control_change_at(1, 64, 0, 50, true);
    let mut buffer = vec![0.0f32; 128 * 2];
    instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport());
    let state = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|i| i.main_thread_mut())
        .expect("main-thread half")
        .save_state()
        .expect("clap.state");
    let events = host_events(&decode_probe_log(&state).1);
    let live: Vec<(u16, u32, bool)> = events
        .iter()
        .map(|e| (e.event_type, e.time, e.flags & CLAP_EVENT_IS_LIVE != 0))
        .collect();
    assert_eq!(
        live,
        [
            (CLAP_EVENT_NOTE_ON, 5, true),
            (CLAP_EVENT_NOTE_OFF, 20, true),
            (CLAP_EVENT_NOTE_ON, 30, false),
            (CLAP_EVENT_NOTE_OFF, 40, false),
            (CLAP_EVENT_MIDI, 50, true),
        ]
    );
}

#[test]
fn the_probe_s_flags_and_modules_reach_the_controls() {
    let (_effect, controls) = instantiate(&probe_info(), 48_000, 512).expect("loads");
    let flags = |i: usize| controls[i].flags();
    assert!(flags(0).automatable() && !flags(0).hidden());
    assert!(flags(1).hidden());
    assert!(flags(2).read_only() && !flags(2).automatable());
    assert!(flags(3).bypass() && flags(3).stepped());
    assert!(flags(4).periodic());
    assert!(flags(6).is_enum() && flags(6).stepped());
    assert_eq!(&*controls[0].meta().module, "Probe/Flags");
    assert_eq!(&*controls[6].meta().module, "Probe/Enum");
}

/// V8, CLAP side: the probe's `IS_BYPASS` param is the slot's Bypass. A
/// click sets it as a user edit and the probe keeps being processed (its
/// block marks continue), getting the value as a `PARAM_VALUE` event.
#[test]
fn the_slot_bypass_drives_the_probe_s_own_bypass_param() {
    let info = probe_info();
    let (effect, controls) = instantiate(&info, 48_000, 512).expect("loads");
    let slot = crate::effects::EffectSlot::new(
        "Probe".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: PROBE_ID.to_string(),
        },
        controls,
        effect,
        None,
    );
    let bypass = slot.own_bypass().expect("the probe declares one");
    assert!(std::ptr::eq(bypass, &slot.controls[3]));
    assert!(!slot.is_bypassed());
    let chain = crate::effects::EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let block = || {
        let mut buffer = vec![0.5f32; 128 * 2];
        let mut scratch = Vec::new();
        crate::lock::as_audio_thread(|| {
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport(),
                0,
                crate::effects::InputLateness::NONE,
                &mut scratch,
                &mut |_, _| None,
            );
        });
    };
    block();
    slot.toggle_bypass_by_user();
    assert!(slot.is_bypassed() && !slot.passes_dry());
    block();
    let state = slot
        .save_state(None)
        .and_then(crate::plugin_source::SavedPluginState::into_clap)
        .expect("clap.state");
    let (_, records) = decode_probe_log(&state);
    let on = slot.controls[3].on_value(true) as f64;
    let at = records
        .iter()
        .position(|e| e.event_type == CLAP_EVENT_PARAM_VALUE && e.value == on)
        .unwrap_or_else(|| panic!("the bypass value reached the probe: {records:?}"));
    // The mark of the call that carried it: a `process` block, not a flush.
    let mark = records[..at]
        .iter()
        .rev()
        .find(|r| matches!(r.event_type, 0xF001 | 0xF002));
    assert_eq!(mark.map(|r| r.event_type), Some(RECORD_BLOCK));
}

/// The probe's lifecycle codes (its `lib.rs`).
const CALL_ACTIVATE: u8 = 1;
const CALL_DEACTIVATE: u8 = 2;
const CALL_START: u8 = 3;
const CALL_STOP: u8 = 4;

/// A real `.clap` restarting through the whole host path while the engine
/// renders on the fake backend: an edit of the probe's Restart Trigger
/// reaches `process`, the probe calls `request_restart` from the audio
/// thread, and the GUI's next per-frame pass runs the suspend handshake:
/// the audio thread stops processing it, the main thread deactivates and
/// activates it, and processing starts again. One cycle, in the spec's
/// order, no lock lost, counted and reported once.
#[test]
fn the_probe_restarts_through_the_host_while_the_engine_renders() {
    use crate::audio::AudioEngine;
    use crate::audio_backend::fake::FakeBackend;
    use crate::plugin_restart::test_support::Pump;

    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    engine.set_oversampling_factor(1);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = app.tracks[idx].track.clone();
    let info = probe_info();
    let (effect, controls) = instantiate(&info, 48_000, 256).expect("loads");
    let trigger = controls
        .iter()
        .find(|c| c.has_name("Restart Trigger"))
        .expect("the probe's Restart Trigger")
        .clone();
    let slot = crate::effects::EffectSlot::new(
        "Probe".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: PROBE_ID.to_string(),
        },
        controls,
        effect,
        None,
    );
    track.effects.edit(|chain| chain.push(slot.clone()));
    let counter = |app: &crate::SlimphonicApp, name: &str| {
        let audio = app.audio.as_ref().unwrap();
        let snapshot = audio.dropouts().snapshot();
        snapshot.iter().find(|(n, _)| n.name == name).unwrap().1
    };
    let calls = || {
        decode_probe_calls(
            &slot
                .save_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("clap.state"),
        )
    };

    let pump = Pump::start(driver.clone());
    pump.wait_blocks(4);
    let loaded = calls();
    assert_eq!(loaded, [CALL_ACTIVATE, CALL_START], "at load");

    trigger.value.set(1.0);
    let asked = std::time::Instant::now();
    while slot.readouts.attention_pending() & crate::plugin_readouts::ATTENTION_RESTART == 0 {
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(5),
            "the probe asks to restart from process"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    app.service_plugin_callbacks();
    assert_eq!(
        calls()[loaded.len()..],
        [CALL_STOP, CALL_DEACTIVATE, CALL_ACTIVATE, CALL_START],
        "one cycle, in order"
    );
    pump.wait_blocks(4);
    pump.finish();
    app.service_plugin_callbacks();
    assert_eq!(calls().len(), loaded.len() + 4, "nothing more");
    assert_eq!(counter(&app, "plugin_restarts"), 1);
    assert_eq!(counter(&app, "lost_effect_lock"), 0);
    assert_eq!(app.status.text(), Some("Probe restarted."));
}

/// The probe's `clap.render` and `process` marks (its `lib.rs`).
const CALL_RENDER_REALTIME: u8 = 5;
const CALL_RENDER_OFFLINE: u8 = 6;
const CALL_PROCESS: u8 = 7;

/// An app on the fake backend with the probe on a bus track's effect chain;
/// the stream is never pumped, so only the render processes the probe.
struct ProbeRig {
    app: crate::SlimphonicApp,
    driver: crate::audio_backend::fake::FakeDriver,
    slot: Arc<crate::effects::EffectSlot>,
    hard_realtime: crate::effects::EffectControl,
    render_latency: crate::effects::EffectControl,
}

fn probe_rig() -> ProbeRig {
    use crate::audio::AudioEngine;
    use crate::audio_backend::fake::FakeBackend;

    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = app.tracks[idx].track.clone();
    let info = probe_info();
    let (effect, controls) = instantiate(&info, 48_000, 512).expect("loads");
    let hard_realtime = controls
        .iter()
        .find(|c| c.has_name("Hard Realtime"))
        .expect("the probe's Hard Realtime")
        .clone();
    let render_latency = controls
        .iter()
        .find(|c| c.has_name("Render Latency"))
        .expect("the probe's Render Latency")
        .clone();
    let slot = crate::effects::EffectSlot::new(
        "Probe".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: PROBE_ID.to_string(),
        },
        controls,
        effect,
        None,
    );
    track.effects.edit(|chain| chain.push(slot.clone()));
    ProbeRig {
        app,
        driver,
        slot,
        hard_realtime,
        render_latency,
    }
}

impl ProbeRig {
    fn calls(&self) -> Vec<u8> {
        decode_probe_calls(
            &self
                .slot
                .save_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("clap.state"),
        )
    }

    fn job(&self, name: &str, paced_by: Option<String>) -> crate::audio::RenderJob {
        crate::audio::RenderJob {
            start_beats: 0.0,
            end_beats: 0.5,
            tail: crate::audio::TailMode::Cut,
            temp_dir: std::env::temp_dir().join(format!(
                "slimphonic-probe-render-{name}-{}",
                std::process::id()
            )),
            master: true,
            stems: Vec::new(),
            stems_through_master: false,
            paced_by,
        }
    }
}

/// Export: the probe is told OFFLINE before the render's first `process`
/// and REALTIME once the render is over; the master clip is 8x in between.
#[test]
fn the_probe_is_offline_for_the_render_and_realtime_after() {
    let mut rig = probe_rig();
    let loaded = rig.calls();
    rig.app.audio.as_ref().unwrap().set_oversampling_factor(2);

    let prep = rig.app.prepare_render();
    assert_eq!(prep.paced_by, None);
    assert_eq!(rig.calls()[loaded.len()..], [CALL_RENDER_OFFLINE]);

    let job = rig.job("offline", prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    audio.begin_render(job).expect("the render starts");
    assert_eq!(audio.oversampling_factor(), 8);
    let end = audio.wait_render().expect("a render ran");
    end.result.expect("rendered").remove_files();
    assert_eq!(audio.oversampling_factor(), 2);
    assert_eq!(
        rig.calls()[loaded.len()..],
        [CALL_RENDER_OFFLINE, CALL_PROCESS],
        "the first block of the render came after OFFLINE"
    );

    rig.app.restore_after_render();
    assert_eq!(
        rig.calls()[loaded.len()..],
        [CALL_RENDER_OFFLINE, CALL_PROCESS, CALL_RENDER_REALTIME]
    );
    rig.app.restore_after_render();
    assert_eq!(
        rig.calls().len(),
        loaded.len() + 3,
        "a second restore asks nothing"
    );
}

/// A cancelled render still gets REALTIME back and the clip's old factor.
#[test]
fn a_cancelled_render_restores_realtime_and_the_clip_factor() {
    let mut rig = probe_rig();
    let loaded = rig.calls();
    rig.app.audio.as_ref().unwrap().set_oversampling_factor(4);
    let prep = rig.app.prepare_render();
    let job = rig.job("cancel", prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    let progress = audio.begin_render(job).expect("the render starts");
    progress.cancel();
    let end = audio.wait_render().expect("a render ran");
    assert_eq!(end.result.err(), Some(crate::audio::RenderError::Cancelled));
    assert_eq!(audio.oversampling_factor(), 4);
    rig.app.restore_after_render();
    assert_eq!(rig.calls().last(), Some(&CALL_RENDER_REALTIME));
    assert_eq!(
        rig.calls()[loaded.len()..]
            .iter()
            .filter(|&&c| c == CALL_RENDER_OFFLINE)
            .count(),
        1
    );
}

/// A plugin that can only run in real time makes the render run at 1x,
/// names the plugin, and is left in real-time mode.
#[test]
fn a_hard_realtime_plugin_paces_the_render_and_is_named() {
    let mut rig = probe_rig();
    rig.hard_realtime.value.set(1.0);
    // Delivers the edit to the plugin.
    let loaded = rig.calls();

    let prep = rig.app.prepare_render();
    assert_eq!(prep.paced_by.as_deref(), Some("Probe"));
    assert_eq!(rig.calls().len(), loaded.len(), "never set offline");

    let job = rig.job("paced", prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    let begun = std::time::Instant::now();
    let progress = audio.begin_render(job).expect("the render starts");
    assert_eq!(progress.paced_by(), Some("Probe"));
    let end = audio.wait_render().expect("a render ran");
    let audio_seconds = end.result.as_ref().expect("rendered").frames as f64 / 48_000.0;
    end.result.expect("rendered").remove_files();
    assert!(
        begun.elapsed().as_secs_f64() >= 0.9 * audio_seconds,
        "{:?} for {audio_seconds} s of audio",
        begun.elapsed()
    );
    rig.app.restore_after_render();
    assert_eq!(rig.calls().len(), loaded.len(), "nothing to restore");
}

/// One render of the rig's song: returns the latency trimmed off the file.
fn render_once(rig: &mut ProbeRig, name: &str) -> u32 {
    let prep = rig.app.prepare_render();
    let job = rig.job(name, prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    audio.begin_render(job).expect("the render starts");
    let end = audio.wait_render().expect("a render ran");
    let rendered = end.result.expect("rendered");
    let latency = rendered.latency_frames;
    rendered.remove_files();
    rig.app.restore_after_render();
    latency
}

/// A probe that changes its latency for the render is restarted inside
/// `prepare_render`, before the render's first block, so the trim already
/// includes it; `restore_after_render` restarts it back.
#[test]
fn a_plugin_that_changes_latency_for_the_render_is_restarted_before_it() {
    let mut rig = probe_rig();
    let plain = render_once(&mut rig, "latency-plain");
    rig.render_latency.value.set(300.0);
    let loaded = rig.calls();

    let prep = rig.app.prepare_render();
    assert_eq!(prep.note, None);
    // The cycle's warm-up block is the first `process` after the switch.
    let restart = [
        CALL_STOP,
        CALL_DEACTIVATE,
        CALL_ACTIVATE,
        CALL_START,
        CALL_PROCESS,
    ];
    let mut expected = vec![CALL_RENDER_OFFLINE];
    expected.extend(restart);
    assert_eq!(
        rig.calls()[loaded.len()..],
        expected[..],
        "restarted at once"
    );
    assert_eq!(
        rig.slot.latency.load(std::sync::atomic::Ordering::Relaxed),
        300
    );

    let job = rig.job("latency-restart", prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    audio.begin_render(job).expect("the render starts");
    let end = audio.wait_render().expect("a render ran");
    let rendered = end.result.expect("rendered");
    assert_eq!(rendered.latency_frames, plain + 300);
    rendered.remove_files();
    assert_eq!(
        rig.calls()[loaded.len()..],
        expected[..],
        "the render adds no restart of its own"
    );

    assert_eq!(rig.app.restore_after_render(), None);
    assert_eq!(
        rig.slot.latency.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the live latency is back"
    );
    let tail: Vec<u8> = rig.calls()[loaded.len() + expected.len()..].to_vec();
    let mut back = vec![CALL_RENDER_REALTIME];
    back.extend(restart);
    assert_eq!(tail, back);
}

/// With nothing to change in the plugin's latency it asks for no restart.
#[test]
fn a_plugin_that_keeps_its_latency_is_not_restarted_for_the_render() {
    let mut rig = probe_rig();
    let loaded = rig.calls();
    rig.app.prepare_render();
    assert_eq!(rig.calls()[loaded.len()..], [CALL_RENDER_OFFLINE]);
    rig.app.restore_after_render();
    assert_eq!(
        rig.calls()[loaded.len()..],
        [CALL_RENDER_OFFLINE, CALL_RENDER_REALTIME]
    );
}

/// A plugin whose restart cannot run (its audio lock stays busy) is named,
/// and the render goes ahead.
#[test]
fn a_plugin_that_cannot_finish_its_restart_is_named_and_the_render_runs() {
    let mut rig = probe_rig();
    rig.render_latency.value.set(300.0);
    rig.calls();

    let prep = {
        let _busy = rig.slot.processor.try_lock_audio().expect("free");
        rig.app.prepare_render()
    };
    assert_eq!(
        prep.note.as_deref(),
        Some("Probe did not finish restarting for the render.")
    );
    let job = rig.job("latency-stuck", prep.paced_by);
    let audio = rig.app.audio.as_mut().unwrap();
    audio.begin_render(job).expect("the render starts");
    let end = audio.wait_render().expect("a render ran");
    end.result.expect("rendered").remove_files();
    assert_eq!(rig.app.restore_after_render(), None);
}

/// What the probe had logged each time the device stream was opened.
type CallsAtOpen = Arc<std::sync::Mutex<Vec<Vec<u8>>>>;

impl ProbeRig {
    /// Records the probe's calls at every stream open from now on.
    fn watch_stream_opens(&self) -> CallsAtOpen {
        let seen = CallsAtOpen::default();
        let (slot, log) = (self.slot.clone(), seen.clone());
        self.driver.on_open(move || {
            let state = slot
                .save_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("clap.state");
            log.lock().unwrap().push(decode_probe_calls(&state));
        });
        seen
    }

    /// An export dialog rendering the probe's offline render into `out`.
    fn start_export_render(&mut self, out: &std::path::Path) {
        use crate::ui::export_ui::{ExportDialog, RenderRun, Stage};
        let prep = self.app.prepare_render();
        let mut job = self.job("export-order", prep.paced_by);
        job.temp_dir = crate::audio::render_temp_dir(out);
        let progress = self
            .app
            .audio
            .as_mut()
            .unwrap()
            .begin_render(job)
            .expect("the render starts");
        let mut dlg = ExportDialog::new(&Default::default(), &self.app.export_context());
        dlg.stage = Stage::Rendering(RenderRun {
            progress,
            start_beats: 0.0,
            request: crate::export_pipeline::ExportRequest {
                formats: Vec::new(),
                sample_rate: 48_000,
                dither: crate::export_pipeline::DitherMode::Off,
                normalise: crate::export_pipeline::Normalise::Off,
                tags: Default::default(),
                out_dir: out.to_path_buf(),
                name: "x".to_string(),
                master: true,
                stems: Vec::new(),
            },
            offline_plugins: true,
            cancelling: false,
            pass: None,
        });
        self.app.export_dialog = Some(dlg);
    }
}

/// Removes the folder a test rendered into, whatever the test's end.
struct RemoveOnDrop(std::path::PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The stream the render closed is reopened only after every plugin is back in real time: a
/// live callback on the first block would meet a plugin still waiting for builds offline.
fn assert_real_time_when_the_stream_opened(seen: &CallsAtOpen) {
    let opens = seen.lock().unwrap();
    assert_eq!(opens.len(), 1, "the stream reopened once");
    assert_eq!(
        opens[0].last(),
        Some(&CALL_RENDER_REALTIME),
        "the probe was still offline when the stream reopened: {:?}",
        opens[0]
    );
}

#[test]
fn the_plugins_are_back_in_real_time_before_the_stream_reopens_for_a_finished_export() {
    let out = RemoveOnDrop(std::env::temp_dir().join(format!(
        "slimphonic-probe-export-order-{}",
        std::process::id()
    )));
    let mut rig = probe_rig();
    let seen = rig.watch_stream_opens();
    rig.start_export_render(&out.0);
    let started = std::time::Instant::now();
    while matches!(
        rig.app.export_dialog.as_ref().map(|d| &d.stage),
        Some(crate::ui::export_ui::Stage::Rendering(_))
    ) {
        rig.app.poll_export();
        assert!(started.elapsed().as_secs() < 60, "the render never ended");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_real_time_when_the_stream_opened(&seen);
}

#[test]
fn the_plugins_are_back_in_real_time_before_the_stream_reopens_for_a_cancelled_export() {
    let out = RemoveOnDrop(std::env::temp_dir().join(format!(
        "slimphonic-probe-export-cancel-{}",
        std::process::id()
    )));
    let mut rig = probe_rig();
    let seen = rig.watch_stream_opens();
    rig.start_export_render(&out.0);
    assert!(rig.app.abandon_export());
    assert_real_time_when_the_stream_opened(&seen);
}
