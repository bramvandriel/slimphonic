use super::*;
use clap_test_host::{TestPlugin, TimedEvent};

const STATE_HEADER_BYTES: usize = 12 + 8 * PARAM_COUNT as usize;

fn probe() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// `(dropped, records)` from a `clap.state` blob.
fn decode_log(state: &[u8]) -> (u32, Vec<Record>) {
    let (dropped, records, _) = decode_state(state);
    (dropped, records)
}

/// `(dropped, records, lifecycle codes)` from a `clap.state` blob.
fn decode_state(state: &[u8]) -> (u32, Vec<Record>, Vec<u8>) {
    let tail = &state[STATE_HEADER_BYTES..];
    let dropped = u32::from_le_bytes(tail[0..4].try_into().unwrap());
    let count = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
    let records_end = 8 + count * RECORD_BYTES;
    let records = tail[8..records_end]
        .chunks(RECORD_BYTES)
        .map(Record::from_bytes)
        .collect();
    let calls_at = records_end + 4;
    let calls = u32::from_le_bytes(tail[records_end..calls_at].try_into().unwrap()) as usize;
    assert_eq!(tail.len(), calls_at + calls, "no stray bytes");
    (dropped, records, tail[calls_at..].to_vec())
}

fn log_of(plugin: &TestPlugin) -> (u32, Vec<Record>) {
    decode_log(&plugin.save().expect("state"))
}

/// Records that are host events, not the probe's own block/flush marks.
fn events(records: &[Record]) -> Vec<Record> {
    records
        .iter()
        .filter(|r| r.event_type != RECORD_BLOCK && r.event_type != RECORD_FLUSH)
        .copied()
        .collect()
}

fn process_blocks(plugin: &TestPlugin, events: &[TimedEvent]) {
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    plugin.process_timed(None, &mut l, &mut r, events);
}

#[test]
fn process_neither_allocates_nor_frees() {
    clap_test_host::assert_process_never_allocates(&clap_entry, PLUGIN_ID, false);
}

#[test]
fn process_runs_safely_while_state_is_loaded_and_read() {
    clap_test_host::process_while_loading_states(
        &clap_entry,
        PLUGIN_ID,
        false,
        std::time::Duration::from_secs(1),
    );
}

#[test]
fn a_note_on_and_off_are_recorded_in_order_with_their_fields() {
    let plugin = probe();
    process_blocks(
        &plugin,
        &[
            TimedEvent::On(10, 60, 0.75),
            TimedEvent::Param(50, PARAM_PLAIN, 0.3),
            TimedEvent::Off(100, 60),
            TimedEvent::Midi(120, 0xB0, 1, 90),
        ],
    );
    let (dropped, records) = log_of(&plugin);
    assert_eq!(dropped, 0);
    assert_eq!(records[0].event_type, RECORD_BLOCK, "the block mark leads");
    assert_eq!(records[0].time, 64, "its frame count");
    assert_eq!(records[0].note_id, 0, "no audio input given");
    assert_eq!(records[0].key, 1, "one output given");
    let seen = events(&records);
    assert_eq!(
        seen.iter().map(|r| r.event_type).collect::<Vec<_>>(),
        [
            CLAP_EVENT_NOTE_ON,
            CLAP_EVENT_PARAM_VALUE,
            CLAP_EVENT_NOTE_OFF,
            CLAP_EVENT_MIDI
        ]
    );
    let on = seen[0];
    assert_eq!((on.time, on.key, on.velocity), (10, 60, 0.75));
    assert_eq!(
        (on.note_id, on.port_index, on.channel, on.flags),
        (-1, 0, 0, 0)
    );
    let param = seen[1];
    assert_eq!(
        (param.time, param.param_id, param.value),
        (50, PARAM_PLAIN, 0.3)
    );
    assert_eq!(seen[2].time, 100);
    assert_eq!((seen[3].time, seen[3].midi), (120, [0xB0, 1, 90]));
    assert_eq!(plugin.get_value(PARAM_PLAIN), Some(0.3), "and applied");
}

#[test]
fn a_flush_is_marked_and_its_events_recorded() {
    let plugin = probe();
    plugin.flush_values(&[(PARAM_SHAPE, 2.0)]);
    let (_, records) = log_of(&plugin);
    assert_eq!(records[0].event_type, RECORD_FLUSH);
    assert_eq!(records[1].event_type, CLAP_EVENT_PARAM_VALUE);
    assert_eq!((records[1].param_id, records[1].value), (PARAM_SHAPE, 2.0));
    assert_eq!(plugin.get_value(PARAM_SHAPE), Some(2.0));
}

#[test]
fn the_log_is_bounded_and_counts_what_it_drops() {
    let plugin = probe();
    let burst = [TimedEvent::On(0, 60, 1.0); 15];
    // 20 blocks of one block mark + 15 events.
    for _ in 0..20 {
        process_blocks(&plugin, &burst);
    }
    let (dropped, records) = log_of(&plugin);
    assert_eq!(records.len(), LOG_CAPACITY);
    assert_eq!(dropped as usize, 20 * 16 - LOG_CAPACITY);
}

/// Two input and two output ports, as the probe declares them.
#[test]
fn the_aux_output_gets_the_ramp_and_the_sidechain_is_measured() {
    let plugin = probe();
    const N: usize = 8;
    let mut main_in = [[0.5f32; N]; 2];
    let mut side_in = [[-0.25f32; N]; 2];
    let mut main_out = [[9.0f32; N]; 2];
    let mut aux_out = [[9.0f32; N]; 2];
    let pointers = |bufs: &mut [[f32; N]; 2]| [bufs[0].as_mut_ptr(), bufs[1].as_mut_ptr()];
    let (mut mi, mut si) = (pointers(&mut main_in), pointers(&mut side_in));
    let (mut mo, mut ao) = (pointers(&mut main_out), pointers(&mut aux_out));
    let buffer = |channels: &mut [*mut f32; 2]| ClapAudioBuffer {
        data32: channels.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let inputs = [buffer(&mut mi), buffer(&mut si)];
    let mut outputs = [buffer(&mut mo), buffer(&mut ao)];

    // One note, so the block record is written.
    let note = ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_NOTE_ON,
            flags: CLAP_EVENT_IS_LIVE,
        },
        note_id: 7,
        port_index: 0,
        channel: 3,
        key: 64,
        velocity: 0.5,
    };
    struct One(*const ClapEventHeader);
    unsafe extern "C" fn size(_: *const ClapInputEvents) -> u32 {
        1
    }
    unsafe extern "C" fn get(list: *const ClapInputEvents, _: u32) -> *const ClapEventHeader {
        (*((*list).ctx as *const One)).0
    }
    unsafe extern "C" fn try_push(_: *const ClapOutputEvents, _: *const ClapEventHeader) -> bool {
        true
    }
    let one = One(&note.header);
    let in_events = ClapInputEvents {
        ctx: &one as *const One as *mut c_void,
        size,
        get,
    };
    let out_events = ClapOutputEvents {
        ctx: std::ptr::null_mut(),
        try_push,
    };
    let process = ClapProcess {
        steady_time: -1,
        frames_count: N as u32,
        transport: std::ptr::null(),
        audio_inputs: inputs.as_ptr(),
        audio_outputs: outputs.as_mut_ptr(),
        audio_inputs_count: 2,
        audio_outputs_count: 2,
        in_events: &in_events,
        out_events: &out_events,
    };
    let status = unsafe { ((*plugin.ptr()).process)(plugin.ptr(), &process) };
    assert_eq!(status, CLAP_PROCESS_CONTINUE);

    assert_eq!(main_out, main_in, "main passes through");
    for channel in aux_out {
        for (i, s) in channel.iter().enumerate() {
            assert_eq!(*s, i as f32 / N as f32, "aux ramp");
        }
    }
    let (_, records) = log_of(&plugin);
    let block = records[0];
    assert_eq!(block.event_type, RECORD_BLOCK);
    assert_eq!((block.note_id, block.key), (2, 2), "port counts seen");
    assert_eq!(block.value, 0.25, "sidechain peak");
    let on = events(&records)[0];
    assert_eq!(
        (on.note_id, on.channel, on.key, on.flags),
        (7, 3, 64, CLAP_EVENT_IS_LIVE)
    );
}

#[test]
fn one_output_buffer_is_written_without_touching_a_second() {
    // `TestPlugin::process` passes a single output; the aux write must
    // not happen (it would go past that array).
    let plugin = probe();
    let input = vec![0.5f32; 32];
    let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
    plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
    assert!(l.iter().chain(&r).all(|&s| s == 0.5));
}

#[test]
fn declared_ports_params_and_tail() {
    let plugin = probe();
    unsafe {
        let ports = plugin
            .extension::<ClapPluginAudioPorts>(CLAP_EXT_AUDIO_PORTS)
            .unwrap();
        for is_input in [true, false] {
            assert_eq!((ports.count)(plugin.ptr(), is_input), 2);
            let mut main: ClapAudioPortInfo = std::mem::zeroed();
            let mut other: ClapAudioPortInfo = std::mem::zeroed();
            assert!((ports.get)(plugin.ptr(), 0, is_input, &mut main));
            assert!((ports.get)(plugin.ptr(), 1, is_input, &mut other));
            assert_eq!(main.flags, CLAP_AUDIO_PORT_IS_MAIN);
            assert_eq!(other.flags, 0);
            assert_ne!(main.id, other.id);
            assert!(!(ports.get)(plugin.ptr(), 2, is_input, &mut other));
        }
        let tail = plugin.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap();
        assert_eq!((tail.get)(plugin.ptr()), TAIL_SAMPLES);

        let params = plugin
            .extension::<ClapPluginParams>(CLAP_EXT_PARAMS)
            .unwrap();
        let info = |index: u32| {
            let mut info: ClapParamInfo = std::mem::zeroed();
            assert!((params.get_info)(plugin.ptr(), index, &mut info));
            info
        };
        let text = |id: u32, value: f64| {
            let mut buf = [0 as c_char; 64];
            assert!((params.value_to_text)(
                plugin.ptr(),
                id,
                value,
                buf.as_mut_ptr(),
                64
            ));
            CStr::from_ptr(buf.as_ptr()).to_str().unwrap().to_string()
        };
        // One flag per parameter, each flag on exactly the parameter named for it.
        for (id, flag) in [
            (PARAM_HIDDEN, CLAP_PARAM_IS_HIDDEN),
            (PARAM_READ_ONLY, CLAP_PARAM_IS_READONLY),
            (PARAM_BYPASS, CLAP_PARAM_IS_BYPASS),
            (PARAM_PERIODIC, CLAP_PARAM_IS_PERIODIC),
            (PARAM_SHAPE, CLAP_PARAM_IS_ENUM),
        ] {
            for index in 0..PARAM_COUNT {
                assert_eq!(info(index).flags & flag != 0, index == id, "flag {flag:#x}");
            }
        }
        assert_ne!(info(PARAM_STEPPED).flags & CLAP_PARAM_IS_STEPPED, 0);
        assert_eq!(info(PARAM_READ_ONLY).flags & CLAP_PARAM_IS_AUTOMATABLE, 0);
        let module = |i: u32| {
            CStr::from_ptr(info(i).module.as_ptr())
                .to_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(module(PARAM_PLAIN), "Probe/Flags");
        assert_eq!(module(PARAM_SHAPE), "Probe/Enum");

        assert_eq!(
            (0..3)
                .map(|i| text(PARAM_SHAPE, i as f64))
                .collect::<Vec<_>>(),
            SHAPE_TEXTS
        );
        let mut value = f64::NAN;
        assert!((params.text_to_value)(
            plugin.ptr(),
            PARAM_SHAPE,
            c"square".as_ptr(),
            &mut value
        ));
        assert_eq!(value, 2.0);
        assert!((params.text_to_value)(
            plugin.ptr(),
            PARAM_PLAIN,
            c"0.75 x".as_ptr(),
            &mut value
        ));
        assert_eq!(value, 0.75);
    }
}

#[test]
fn the_rename_trigger_renames_shape_on_the_main_thread() {
    let plugin = probe();
    let name = |plugin: &TestPlugin| unsafe {
        let params = plugin
            .extension::<ClapPluginParams>(CLAP_EXT_PARAMS)
            .unwrap();
        let mut info: ClapParamInfo = std::mem::zeroed();
        assert!((params.get_info)(plugin.ptr(), PARAM_SHAPE, &mut info));
        CStr::from_ptr(info.name.as_ptr())
            .to_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(name(&plugin), SHAPE_NAME);
    plugin.flush_values(&[(PARAM_RENAME_TRIGGER, 1.0)]);
    assert_eq!(plugin.callback_requests(), 1, "the audio side only asks");
    assert_eq!(name(&plugin), SHAPE_NAME, "not renamed before the callback");
    plugin.on_main_thread(); // the test host offers no clap_host_params: no rescan, no crash
    assert_eq!(name(&plugin), SHAPE_NAME_RENAMED);
    plugin.on_main_thread();
    plugin.flush_values(&[(PARAM_RENAME_TRIGGER, 1.0)]);
    assert_eq!(plugin.callback_requests(), 1, "no change, no request");
    plugin.flush_values(&[(PARAM_RENAME_TRIGGER, 0.0)]);
    plugin.on_main_thread();
    assert_eq!(name(&plugin), SHAPE_NAME);
}

/// The Restart Trigger asks for a restart once per rising edge, from
/// `process` or a flush, never from a state load; the lifecycle log
/// records every call the host made, in order.
#[test]
fn the_restart_trigger_asks_once_per_rising_edge_and_calls_are_logged() {
    let plugin = probe();
    let trigger = |value| [TimedEvent::Param(0, PARAM_RESTART_TRIGGER, value)];
    process_blocks(&plugin, &trigger(1.0));
    assert_eq!(plugin.restart_requests(), 1, "from process");
    process_blocks(&plugin, &trigger(1.0));
    assert_eq!(plugin.restart_requests(), 1, "no edge");
    plugin.flush_values(&[(PARAM_RESTART_TRIGGER, 0.0)]);
    plugin.flush_values(&[(PARAM_RESTART_TRIGGER, 1.0)]);
    assert_eq!(plugin.restart_requests(), 2, "from a flush");
    plugin.flush_values(&[(PARAM_RESTART_TRIGGER, 0.0)]);
    let off = plugin.save().unwrap();
    plugin.flush_values(&[(PARAM_RESTART_TRIGGER, 1.0)]);
    let on = plugin.save().unwrap();
    plugin.flush_values(&[(PARAM_RESTART_TRIGGER, 0.0)]);
    assert!(plugin.load(&on));
    assert_eq!(
        plugin.restart_requests(),
        3,
        "a load moves the edge, never asks"
    );
    assert!(plugin.load(&off));

    let (_, _, calls) = decode_state(&plugin.save().unwrap());
    assert_eq!(calls, [CALL_ACTIVATE, CALL_START], "the test host's `new`");
}

#[test]
fn state_load_restores_parameters_and_leaves_the_log_alone() {
    let a = probe();
    a.flush_values(&[(PARAM_SHAPE, 1.0), (PARAM_STEPPED, 7.0)]);
    let state = a.save().unwrap();

    let b = probe();
    process_blocks(&b, &[TimedEvent::On(0, 40, 1.0)]);
    let before = log_of(&b).1;
    assert!(b.load(&state));
    assert_eq!(
        (b.get_value(PARAM_SHAPE), b.get_value(PARAM_STEPPED)),
        (Some(1.0), Some(7.0))
    );
    assert_eq!(
        log_of(&b).1,
        before,
        "the loaded state's log is not adopted"
    );
    assert!(!b.load(&state[..40]), "a truncated blob is refused");
    assert!(
        !b.load(b"garbage garbage garbage garbage"),
        "so is a wrong magic"
    );
}

#[test]
fn a_record_round_trips_through_its_bytes() {
    let record = Record {
        event_type: CLAP_EVENT_NOTE_ON,
        port_index: -1,
        channel: 15,
        key: 127,
        time: 0xDEAD,
        flags: 3,
        note_id: -5,
        param_id: 9,
        midi: [1, 2, 3],
        velocity: 0.5,
        value: -2.5,
        loop_range: [-4, 1 << 40],
    };
    assert_eq!(Record::from_bytes(&record.to_bytes()), record);
}

#[test]
fn clap_render_logs_each_mode_set_and_the_first_block_after_it() {
    let plugin = probe();
    let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.unwrap();
    let calls = |plugin: &TestPlugin| decode_state(&plugin.save().unwrap()).2;
    process_blocks(&plugin, &[]);
    let before = calls(&plugin);
    assert_eq!(
        before,
        [CALL_ACTIVATE, CALL_START],
        "no set, no process mark"
    );
    assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
    process_blocks(&plugin, &[]);
    process_blocks(&plugin, &[]);
    assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_REALTIME) });
    process_blocks(&plugin, &[]);
    assert_eq!(
        calls(&plugin)[before.len()..],
        [
            CALL_RENDER_OFFLINE,
            CALL_PROCESS,
            CALL_RENDER_REALTIME,
            CALL_PROCESS
        ]
    );
}

#[test]
fn the_hard_realtime_parameter_decides_the_render_extension_s_answer() {
    let plugin = probe();
    let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.unwrap();
    assert!(!unsafe { (render.has_hard_realtime_requirement)(plugin.ptr()) });
    plugin.flush_values(&[(PARAM_HARD_REALTIME, 1.0)]);
    assert!(unsafe { (render.has_hard_realtime_requirement)(plugin.ptr()) });
}
