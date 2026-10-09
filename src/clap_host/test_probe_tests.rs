//! The test plugin `plugins/slimphonic_test_probe`, hosted through the
//! real path: later host work (port counts, param metadata, gestures,
//! `clap_host_params`) is proven against what it declares and records.
//! The probe's own tests cover the plugin; these cover what the app's
//! host does with it. Its log layout is `plugins/slimphonic_test_probe/
//! src/lib.rs`'s top-of-file comment.

use super::*;

const PROBE_ID: &str = "com.slimphonic.test-probe";
const RECORD_BLOCK: u16 = 0xF001;
const RECORD_BYTES: usize = 44;
/// The f64-per-parameter state header: magic, version, 8 parameters.
const STATE_HEADER_BYTES: usize = 8 + 8 * 8;

pub(super) fn probe_info() -> ClapPluginInfo {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_test_probe/test_probe.clap");
    plugins_in_file(&path)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} must load (it is committed)", path.display()))
}

/// One logged input event, the fields a test compares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Logged {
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
}

/// The records of a probe `clap.state` blob (block and flush marks
/// included, `event_type` 0xF001/0xF002), and how many it dropped.
pub(super) fn decode_probe_log(state: &[u8]) -> (u32, Vec<Logged>) {
    let tail = &state[STATE_HEADER_BYTES..];
    let dropped = u32::from_le_bytes(tail[0..4].try_into().unwrap());
    let count = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
    assert_eq!(tail.len(), 8 + count * RECORD_BYTES, "no stray bytes");
    let records = tail[8..]
        .chunks(RECORD_BYTES)
        .map(|b| {
            let u16_at = |i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap());
            let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let f64_at = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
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
    assert!(!info.is_instrument, "declared as an effect");
    let (effect, controls) = instantiate(&info, 48_000, 512).expect("loads as an effect");
    assert_eq!(controls.len(), 8);
    drop(effect);
    let (_instrument, controls) =
        instantiate_instrument(&info, 48_000, 512).expect("loads as an instrument too");
    assert_eq!(controls.len(), 8);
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
    };
    instrument.note_on_at(60, 100, 17);
    instrument.note_off_at(60, 90);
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
