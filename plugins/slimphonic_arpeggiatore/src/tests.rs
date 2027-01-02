//! Arpeggiatore through its C ABI: `clap_test_host` creates and activates it (its host
//! offering the song's swing or not), and [`Rig`] runs blocks with a transport of the test's
//! choosing (stopped, looping, ramping) and collects the events the plugin sends, at absolute
//! frames.

use super::*;
use arp_patterns::{Tone, MAX_STEP_TONES};
use clap_test_host::TestPlugin;

const FS: f64 = 48_000.0;
/// At 120 BPM a beat is 24,000 frames and a step of 1/4 is 6,000.
const STEP: u64 = 6_000;

/// One input event at an absolute frame.
#[derive(Clone, Copy, Debug)]
enum In {
    On(u64, i16),
    /// `(frame, key, channel, velocity)`.
    OnWith(u64, i16, i16, f64),
    Off(u64, i16),
    Param(u64, u32, f64),
    Midi(u64, [u8; 3]),
    Expression(u64, i16, i32, f64),
}

impl In {
    fn frame(&self) -> u64 {
        match *self {
            Self::On(f, _)
            | Self::OnWith(f, ..)
            | Self::Off(f, _)
            | Self::Param(f, ..)
            | Self::Midi(f, _)
            | Self::Expression(f, ..) => f,
        }
    }
}

/// One event the plugin sent, at an absolute frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Out {
    /// `(frame, key, channel, velocity)`.
    On(u64, i16, i16, f64),
    Off(u64, i16),
    Midi(u64, [u8; 3]),
    Expression(u64, i16, i32, f64),
}

/// The song under one block: `None` is no transport at all.
#[derive(Clone, Copy, Debug)]
struct Song {
    playing: bool,
    beat: f64,
    tempo: f64,
    tempo_inc: f64,
    loop_beats: Option<(f64, f64)>,
}

/// The song playing from beat 0 at a steady `bpm`, as it stands at `frame`.
fn steady(bpm: f64) -> impl Fn(u64) -> Option<Song> + Copy {
    move |frame| {
        Some(Song {
            playing: true,
            beat: frame as f64 * bpm / (60.0 * FS),
            tempo: bpm,
            tempo_inc: 0.0,
            loop_beats: None,
        })
    }
}

/// The song stopped, its transport reporting `bpm`.
fn stopped(bpm: f64) -> impl Fn(u64) -> Option<Song> + Copy {
    move |_| {
        Some(Song {
            playing: false,
            beat: 0.0,
            tempo: bpm,
            tempo_inc: 0.0,
            loop_beats: None,
        })
    }
}

/// One input event as the ABI struct the plugin reads.
enum Stored {
    Note(ClapEventNote),
    Param(ClapEventParamValue),
    Midi(ClapEventMidi),
    Expression(ClapEventNoteExpression),
}

impl Stored {
    fn new(event: In, time: u32) -> Self {
        let header = |size: usize, event_type: u16| ClapEventHeader {
            size: size as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        };
        let note = |event_type: u16, key: i16, channel: i16, velocity: f64| {
            Self::Note(ClapEventNote {
                header: header(std::mem::size_of::<ClapEventNote>(), event_type),
                note_id: -1,
                port_index: 0,
                channel,
                key,
                velocity,
            })
        };
        match event {
            In::On(_, key) => note(CLAP_EVENT_NOTE_ON, key, 0, 0.75),
            In::OnWith(_, key, channel, velocity) => {
                note(CLAP_EVENT_NOTE_ON, key, channel, velocity)
            }
            In::Off(_, key) => note(CLAP_EVENT_NOTE_OFF, key, -1, 0.0),
            In::Param(_, id, value) => Self::Param(clap_test_host::param_event(time, id, value)),
            In::Midi(_, data) => Self::Midi(ClapEventMidi {
                header: header(std::mem::size_of::<ClapEventMidi>(), CLAP_EVENT_MIDI),
                port_index: 0,
                data,
            }),
            In::Expression(_, key, expression_id, value) => {
                Self::Expression(ClapEventNoteExpression {
                    header: header(
                        std::mem::size_of::<ClapEventNoteExpression>(),
                        CLAP_EVENT_NOTE_EXPRESSION,
                    ),
                    expression_id,
                    note_id: -1,
                    port_index: 0,
                    channel: 0,
                    key,
                    value,
                })
            }
        }
    }

    fn header(&self) -> *const ClapEventHeader {
        match self {
            Self::Note(e) => &e.header,
            Self::Param(e) => &e.header,
            Self::Midi(e) => &e.header,
            Self::Expression(e) => &e.header,
        }
    }
}

unsafe extern "C" fn list_size(list: *const ClapInputEvents) -> u32 {
    (*((*list).ctx as *const Vec<*const ClapEventHeader>)).len() as u32
}

unsafe extern "C" fn list_get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
    (&(*((*list).ctx as *const Vec<*const ClapEventHeader>)))[i as usize]
}

/// Where the output list writes: the events and the block's first absolute frame.
struct Collected {
    events: Vec<Out>,
    block_start: u64,
}

unsafe extern "C" fn collect(list: *const ClapOutputEvents, h: *const ClapEventHeader) -> bool {
    let seen = &mut *((*list).ctx as *mut Collected);
    let frame = seen.block_start + u64::from((*h).time);
    let event = match (*h).event_type {
        CLAP_EVENT_NOTE_ON => {
            let n = &*(h as *const ClapEventNote);
            Out::On(frame, n.key, n.channel, n.velocity)
        }
        CLAP_EVENT_NOTE_OFF => Out::Off(frame, (*(h as *const ClapEventNote)).key),
        CLAP_EVENT_MIDI => Out::Midi(frame, (*(h as *const ClapEventMidi)).data),
        CLAP_EVENT_NOTE_EXPRESSION => {
            let e = &*(h as *const ClapEventNoteExpression);
            Out::Expression(frame, e.key, e.expression_id, e.value)
        }
        other => panic!("unexpected output event type {other}"),
    };
    seen.events.push(event);
    true
}

fn transport_event(song: &Song) -> ClapEventTransport {
    let fixed = |b: f64| (b * CLAP_BEATTIME_FACTOR).round() as i64;
    let mut flags = CLAP_TRANSPORT_HAS_TEMPO
        | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
        | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    if song.playing {
        flags |= CLAP_TRANSPORT_IS_PLAYING;
    }
    if song.loop_beats.is_some() {
        flags |= CLAP_TRANSPORT_IS_LOOP_ACTIVE;
    }
    let (loop_start, loop_end) = song.loop_beats.unwrap_or((0.0, 0.0));
    ClapEventTransport {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventTransport>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        flags,
        song_pos_beats: fixed(song.beat),
        song_pos_seconds: 0,
        tempo: song.tempo,
        tempo_inc: song.tempo_inc,
        loop_start_beats: fixed(loop_start),
        loop_end_beats: fixed(loop_end),
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: 0,
        bar_number: 0,
        tsig_num: 4,
        tsig_denom: 4,
    }
}

/// A fresh, activated plugin and the absolute frame its next block starts on.
struct Rig {
    plugin: TestPlugin,
    frame: u64,
    collected: Collected,
}

impl Rig {
    /// Its host offers no swing.
    fn new() -> Self {
        Self::with(TestPlugin::new(&clap_entry, PLUGIN_ID))
    }

    /// Its host offers the song's swing, `amount` percent and `feel_ms`.
    fn swung(amount: f32, feel_ms: f32) -> Self {
        let swing = ClapSwing { amount, feel_ms };
        Self::with(TestPlugin::with_host_swing(&clap_entry, PLUGIN_ID, swing))
    }

    fn with(plugin: TestPlugin) -> Self {
        Self {
            plugin,
            frame: 0,
            collected: Collected {
                events: Vec::with_capacity(4096),
                block_start: 0,
            },
        }
    }

    /// One block of `frames` with the events given (absolute frames inside it). Allocates
    /// nothing itself while `headers` and the collected list have room.
    fn block(
        &mut self,
        frames: u32,
        song: Option<Song>,
        events: &[Stored],
        headers: &mut Vec<*const ClapEventHeader>,
    ) {
        headers.clear();
        headers.extend(events.iter().map(Stored::header));
        let in_events = ClapInputEvents {
            ctx: headers as *mut Vec<*const ClapEventHeader> as *mut c_void,
            size: list_size,
            get: list_get,
        };
        self.collected.block_start = self.frame;
        let out_events = ClapOutputEvents {
            ctx: &mut self.collected as *mut Collected as *mut c_void,
            try_push: collect,
        };
        let transport = song.as_ref().map(transport_event);
        let process = ClapProcess {
            steady_time: self.frame as i64,
            frames_count: frames,
            transport: transport
                .as_ref()
                .map_or(std::ptr::null(), |t| t as *const _ as *const c_void),
            audio_inputs: std::ptr::null(),
            audio_outputs: std::ptr::null_mut(),
            audio_inputs_count: 0,
            audio_outputs_count: 0,
            in_events: &in_events,
            out_events: &out_events,
        };
        let ptr = self.plugin.ptr();
        unsafe { ((*ptr).process)(ptr, &process) };
        self.frame += u64::from(frames);
    }

    /// `frames` in blocks of `block`, each with its share of `inputs` and the song `song` gives
    /// for its first frame; returns everything sent.
    fn run(
        &mut self,
        frames: u64,
        block: u64,
        inputs: &[In],
        song: impl Fn(u64) -> Option<Song>,
    ) -> Vec<Out> {
        let end = self.frame + frames;
        let mut headers = Vec::with_capacity(64);
        while self.frame < end {
            let len = block.min(end - self.frame);
            let start = self.frame;
            let events: Vec<Stored> = inputs
                .iter()
                .filter(|e| (start..start + len).contains(&e.frame()))
                .map(|&e| Stored::new(e, (e.frame() - start) as u32))
                .collect();
            self.block(len as u32, song(start), &events, &mut headers);
        }
        std::mem::take(&mut self.collected.events)
    }

    fn set(&self, id: u32, value: f64) {
        self.plugin.flush_values(&[(id, value)]);
    }
}

fn ons(out: &[Out]) -> Vec<(u64, i16)> {
    out.iter()
        .filter_map(|e| match *e {
            Out::On(f, key, ..) => Some((f, key)),
            _ => None,
        })
        .collect()
}

fn offs(out: &[Out]) -> Vec<(u64, i16)> {
    out.iter()
        .filter_map(|e| match *e {
            Out::Off(f, key) => Some((f, key)),
            _ => None,
        })
        .collect()
}

/// Every note on is ended, and every key's off comes before its next on.
fn assert_paired(out: &[Out]) {
    let mut on = std::collections::HashSet::new();
    for e in out {
        match *e {
            Out::On(f, key, ..) => assert!(on.insert(key), "{key} on twice, at {f}: {out:?}"),
            Out::Off(f, key) => assert!(on.remove(&key), "{key} off while off, at {f}"),
            _ => {}
        }
    }
}

fn c_e_g(frame: u64) -> [In; 3] {
    [In::On(frame, 60), In::On(frame, 64), In::On(frame, 67)]
}

fn descriptor_features(plugin: &TestPlugin) -> Vec<String> {
    unsafe {
        let desc = &*(*plugin.ptr()).desc;
        let mut features = Vec::new();
        let mut at = desc.features;
        while !(*at).is_null() {
            features.push(CStr::from_ptr(*at).to_string_lossy().into_owned());
            at = at.add(1);
        }
        features
    }
}

#[test]
fn it_declares_one_note_input_and_one_note_output_port_no_audio_ports_and_the_note_effect_feature()
{
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert_eq!(
        descriptor_features(&plugin),
        vec!["note-effect".to_string()]
    );
    unsafe {
        let audio = plugin
            .extension::<ClapPluginAudioPorts>(CLAP_EXT_AUDIO_PORTS)
            .expect("audio ports");
        assert_eq!((audio.count)(plugin.ptr(), true), 0);
        assert_eq!((audio.count)(plugin.ptr(), false), 0);
        let notes = plugin
            .extension::<ClapPluginNotePorts>(CLAP_EXT_NOTE_PORTS)
            .expect("note ports");
        for is_input in [true, false] {
            assert_eq!((notes.count)(plugin.ptr(), is_input), 1);
            let mut info: ClapNotePortInfo = std::mem::zeroed();
            assert!((notes.get)(plugin.ptr(), 0, is_input, &mut info));
            assert_eq!(info.supported_dialects, CLAP_NOTE_DIALECT_CLAP);
            assert_eq!(info.preferred_dialect, CLAP_NOTE_DIALECT_CLAP);
        }
    }
}

#[test]
fn the_four_params_show_in_the_grids_words() {
    let text = |id, value| Shared::value_to_text(id, value).unwrap();
    assert_eq!(text(PARAM_PATTERN, 0.0), "Up");
    assert_eq!(text(PARAM_PATTERN, 8.0), "Octave bass");
    let rates: Vec<String> = (0..7).map(|i| text(PARAM_RATE, f64::from(i))).collect();
    assert_eq!(rates, ["1/1", "1/2", "1/3", "1/4", "1/6", "1/8", "1/12"]);
    assert_eq!(text(PARAM_RANGE, 1.0), "1 octave");
    assert_eq!(text(PARAM_RANGE, 3.0), "3 octaves");
    assert_eq!(text(PARAM_GATE, 80.0), "80%");
    assert_eq!(Shared::text_to_value(PARAM_RATE, "1/12"), Some(6.0));
    assert_eq!(Shared::text_to_value(PARAM_RATE, "1/5"), None);
    assert_eq!(Shared::text_to_value(PARAM_PATTERN, "up-down"), Some(2.0));
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let defaults: Vec<f64> = (0..PARAM_COUNT)
        .map(|id| plugin.get_value(id).unwrap())
        .collect();
    assert_eq!(defaults, [0.0, DEFAULT_RATE_INDEX, 1.0, 80.0]);
    assert_eq!(text(PARAM_RATE, DEFAULT_RATE_INDEX), "1/4");
}

#[test]
fn with_c_e_g_held_at_120_bpm_up_at_1_4_the_steps_are_c_e_g_c_on_the_step_lines() {
    let mut rig = Rig::new();
    let out = rig.run(4 * STEP, 512, &c_e_g(0), steady(120.0));
    assert_eq!(
        ons(&out),
        [(0, 60), (STEP, 64), (2 * STEP, 67), (3 * STEP, 60)]
    );
    let gate = STEP * 8 / 10;
    assert_eq!(
        offs(&out),
        [
            (gate, 60),
            (STEP + gate, 64),
            (2 * STEP + gate, 67),
            (3 * STEP + gate, 60)
        ]
    );
    assert!(out
        .iter()
        .all(|e| !matches!(e, Out::On(_, _, ch, v) if *ch != 0 || *v != 0.75)));
}

#[test]
fn the_steps_fall_on_the_songs_grid_whatever_frame_the_keys_go_down() {
    for press in [1, 1_000, 2_999, 5_999] {
        let mut rig = Rig::new();
        let out = rig.run(3 * STEP, 512, &c_e_g(press), steady(120.0));
        assert_eq!(
            ons(&out),
            [(STEP, 60), (2 * STEP, 64)],
            "keys down at {press}"
        );
    }
}

/// What `arp_patterns` says the first eight steps of `pattern` play over C, E and G, with
/// Random's numbers drawn as the plugin draws them.
fn expected_steps(pattern: Pattern) -> Vec<Vec<i16>> {
    let keys = [60, 64, 67];
    let mut rng = xorshift::XorShift64Star::new(engine::RANDOM_SEED);
    (0..8)
        .map(|step| {
            let random = (rng.next_u64() >> 32) as u32;
            let mut tones = [Tone::default(); MAX_STEP_TONES];
            let n = arp_patterns::step(pattern, step, &keys, 1, random, &mut tones);
            let mut step: Vec<i16> = tones[..n]
                .iter()
                .map(|t| i16::from(keys[t.index]) + t.semitones)
                .collect();
            step.sort();
            step
        })
        .collect()
}

/// The keys each step played, by step line.
fn played_steps(out: &[Out], steps: u64) -> Vec<Vec<i16>> {
    (0..steps)
        .map(|i| {
            let mut keys: Vec<i16> = ons(out)
                .into_iter()
                .filter(|&(f, _)| f == i * STEP)
                .map(|(_, k)| k)
                .collect();
            keys.sort();
            keys
        })
        .collect()
}

#[test]
fn every_patterns_first_eight_steps_match_arp_patterns_for_three_held_notes() {
    for (i, pattern) in Pattern::ALL.into_iter().enumerate() {
        let mut rig = Rig::new();
        rig.set(PARAM_PATTERN, i as f64);
        // The release ends what a guitar pattern leaves ringing.
        let mut inputs = c_e_g(0).to_vec();
        inputs.extend([60, 64, 67].map(|key| In::Off(8 * STEP, key)));
        let out = rig.run(9 * STEP, 512, &inputs, steady(120.0));
        assert_eq!(
            played_steps(&out, 8),
            expected_steps(pattern),
            "{}",
            pattern.name()
        );
        assert_paired(&out);
        assert_eq!(ons(&out).len(), offs(&out).len(), "{}", pattern.name());
    }
}

#[test]
fn a_picked_string_rings_until_its_next_turn_or_the_release_of_its_key() {
    let mut rig = Rig::new();
    rig.set(PARAM_PATTERN, 9.0);
    let mut inputs = c_e_g(0).to_vec();
    inputs.extend([60, 64, 67].map(|key| In::Off(8 * STEP, key)));
    let out = rig.run(9 * STEP, 512, &inputs, steady(120.0));
    let gate = STEP * 8 / 10;
    assert_eq!(
        offs(&out),
        [
            (2 * STEP + gate, 67),
            (4 * STEP + gate, 67),
            (5 * STEP + gate, 72),
            (6 * STEP + gate, 67),
            // The bass rings the whole figure.
            (7 * STEP + gate, 60),
            (8 * STEP, 72),
            (8 * STEP, 76),
            (8 * STEP, 67)
        ]
    );
}

#[test]
fn a_released_key_is_no_longer_drawn_from_and_its_step_note_ends_at_the_release() {
    let mut rig = Rig::new();
    let inputs = [
        In::On(0, 60),
        In::On(0, 64),
        In::On(0, 67),
        // E sounds from 6,000 (step 1); released at 7,000.
        In::Off(7_000, 64),
        // Every key up before the gate of step 2 ends.
        In::Off(13_000, 60),
        In::Off(13_000, 67),
        // A fresh press mid-step: the next line plays step 0 of the new chord.
        In::On(20_000, 62),
    ];
    let out = rig.run(5 * STEP, 512, &inputs, steady(120.0));
    // Step 2 over C and G is Up's third entry of two tones: C.
    assert_eq!(
        ons(&out),
        [(0, 60), (STEP, 64), (2 * STEP, 60), (4 * STEP, 62)]
    );
    assert_eq!(
        offs(&out),
        [
            (4_800, 60),
            (7_000, 64),
            (13_000, 60),
            (4 * STEP + 4_800, 62)
        ]
    );
}

#[test]
fn range_2_adds_the_octave_and_a_step_above_key_127_is_dropped() {
    let mut rig = Rig::new();
    rig.set(PARAM_RANGE, 2.0);
    let out = rig.run(6 * STEP, 512, &c_e_g(0), steady(120.0));
    let keys: Vec<i16> = ons(&out).into_iter().map(|(_, k)| k).collect();
    assert_eq!(keys, [60, 64, 67, 72, 76, 79]);

    let mut rig = Rig::new();
    rig.set(PARAM_RANGE, 2.0);
    let out = rig.run(
        5 * STEP,
        512,
        &[In::On(0, 120), In::On(0, 124)],
        steady(120.0),
    );
    // 132 and 136 are past the top: their steps stay silent, the counter goes on.
    assert_eq!(ons(&out), [(0, 120), (STEP, 124), (4 * STEP, 120)]);
    assert_paired(&out);
}

#[test]
fn a_rate_change_mid_block_takes_effect_at_its_frame() {
    let mut rig = Rig::new();
    // 1/8 from frame 7,000: its lines are every 3,000 frames, so the next is 9,000.
    let inputs = [In::On(0, 60), In::Param(7_000, PARAM_RATE, 5.0)];
    let out = rig.run(16_384, 8_192, &inputs, steady(120.0));
    assert_eq!(
        ons(&out).iter().map(|&(f, _)| f).collect::<Vec<_>>(),
        [0, 6_000, 9_000, 12_000, 15_000]
    );
    // The note of 6,000 had a 1/4 gate (to 10,800); the step at 9,000 ends it first.
    assert_eq!(
        offs(&out).iter().map(|&(f, _)| f).collect::<Vec<_>>(),
        [4_800, 9_000, 9_000 + 2_400, 12_000 + 2_400]
    );
    assert_paired(&out);
}

#[test]
fn gate_100_percent_ends_each_note_exactly_where_the_next_begins_off_before_on() {
    let mut rig = Rig::new();
    rig.set(PARAM_GATE, 100.0);
    let out = rig.run(4 * STEP - 1, 512, &c_e_g(0), steady(120.0));
    let expected = [
        Out::On(0, 60, 0, 0.75),
        Out::Off(STEP, 60),
        Out::On(STEP, 64, 0, 0.75),
        Out::Off(2 * STEP, 64),
        Out::On(2 * STEP, 67, 0, 0.75),
        Out::Off(3 * STEP, 67),
        Out::On(3 * STEP, 60, 0, 0.75),
    ];
    assert_eq!(out, expected);
}

/// A long mixed input: presses and releases off the grid, param moves, pass-through events,
/// at an odd tempo and Rate, so step lines and gates fall between frames.
fn busy_input() -> Vec<In> {
    vec![
        In::Param(0, PARAM_RATE, 4.0),
        In::Param(0, PARAM_GATE, 37.0),
        In::OnWith(101, 48, 0, 0.5),
        In::OnWith(101, 55, 1, 0.9),
        In::OnWith(2_345, 63, 0, 0.3),
        In::Midi(3_000, [0xB0, 1, 64]),
        In::Param(4_444, PARAM_PATTERN, 3.0),
        In::Expression(5_000, 55, 3, 0.25),
        In::Off(7_777, 48),
        In::Param(9_001, PARAM_RANGE, 3.0),
        In::OnWith(9_500, 72, 0, 1.0),
        In::Midi(10_240, [0xE0, 0, 80]),
        In::Param(12_000, PARAM_RATE, 6.0),
        In::Param(12_000, PARAM_PATTERN, 7.0),
        In::Off(14_000, 55),
        In::Off(14_000, 63),
        In::Param(15_100, PARAM_GATE, 100.0),
        In::Off(17_003, 72),
        In::On(17_500, 50),
        In::On(17_500, 57),
        In::On(17_501, 61),
        In::Param(19_000, PARAM_PATTERN, 4.0),
    ]
}

fn song_133() -> impl Fn(u64) -> Option<Song> + Copy {
    steady(133.0)
}

#[test]
fn one_512_frame_block_and_32_frame_blocks_give_identical_events_at_identical_frames() {
    let inputs = busy_input();
    let whole = Rig::new().run(24_576, 512, &inputs, song_133());
    let split = Rig::new().run(24_576, 32, &inputs, song_133());
    assert!(ons(&whole).len() > 8, "{whole:?}");
    assert!(whole.iter().any(|e| matches!(e, Out::Midi(..))));
    assert_eq!(whole, split);
    assert_paired(&whole);
}

#[test]
fn reset_returns_to_the_start_up_state() {
    assert_reset_returns_to_the_start_up_state(Rig::new, song_133());
}

/// After something else and a `reset`, `busy_input` plays as on a fresh rig from `make`.
fn assert_reset_returns_to_the_start_up_state(
    make: impl Fn() -> Rig,
    song: impl Fn(u64) -> Option<Song> + Copy,
) {
    let inputs = busy_input();
    let fresh = make().run(24_576, 512, &inputs, song);
    let mut rig = make();
    // Something else first: held keys, Random drawn from, a gate open at the reset.
    let other = [
        In::On(0, 40),
        In::On(0, 52),
        In::Param(0, PARAM_PATTERN, 3.0),
    ];
    rig.run(10_000, 512, &other, song);
    rig.plugin.reset();
    rig.set(PARAM_PATTERN, 0.0);
    rig.set(PARAM_RATE, DEFAULT_RATE_INDEX);
    rig.set(PARAM_RANGE, 1.0);
    rig.set(PARAM_GATE, 80.0);
    let start = rig.frame;
    let shifted: Vec<In> = inputs
        .iter()
        .map(|&e| match e {
            In::On(f, k) => In::On(f + start, k),
            In::OnWith(f, k, c, v) => In::OnWith(f + start, k, c, v),
            In::Off(f, k) => In::Off(f + start, k),
            In::Param(f, id, v) => In::Param(f + start, id, v),
            In::Midi(f, d) => In::Midi(f + start, d),
            In::Expression(f, k, id, v) => In::Expression(f + start, k, id, v),
        })
        .collect();
    // The same song position as the fresh run had at its frame 0.
    let after = rig.run(24_576, 512, &shifted, |f| song(f - start));
    let unshifted: Vec<Out> = after
        .into_iter()
        .map(|e| match e {
            Out::On(f, k, c, v) => Out::On(f - start, k, c, v),
            Out::Off(f, k) => Out::Off(f - start, k),
            Out::Midi(f, d) => Out::Midi(f - start, d),
            Out::Expression(f, k, id, v) => Out::Expression(f - start, k, id, v),
        })
        .collect();
    assert_eq!(unshifted, fresh);
}

#[test]
fn random_after_a_reset_plays_what_a_fresh_instance_plays() {
    let run = |rig: &mut Rig| {
        rig.set(PARAM_PATTERN, 3.0);
        rig.set(PARAM_RANGE, 3.0);
        rig.run(8 * STEP, 512, &c_e_g(0), steady(120.0))
    };
    let fresh = run(&mut Rig::new());
    let mut rig = Rig::new();
    run(&mut rig);
    rig.plugin.reset();
    rig.frame = 0;
    assert_eq!(run(&mut rig), fresh);
    // And Random differs from Up.
    assert_ne!(played_steps(&fresh, 8), expected_steps(Pattern::Up));
}

#[test]
fn stopped_the_first_step_sounds_at_the_key_press_and_the_next_ones_every_1_rate_beat_at_the_reported_tempo(
) {
    // 100 BPM: a beat is 28,800 frames, a step of 1/4 is 7,200 and its gate 5,760.
    let mut rig = Rig::new();
    let out = rig.run(24_000, 512, &c_e_g(1_234), stopped(100.0));
    let at = |n: u64| 1_234 + n * 7_200;
    assert_eq!(
        ons(&out),
        [(at(0), 60), (at(1), 64), (at(2), 67), (at(3), 60)]
    );
    assert_eq!(
        offs(&out),
        [
            (at(0) + 5_760, 60),
            (at(1) + 5_760, 64),
            (at(2) + 5_760, 67)
        ]
    );
    // A Rate change runs from the last step: 1/8 is 3,600 frames.
    rig.set(PARAM_RATE, 5.0);
    let out = rig.run(10_000, 512, &[], stopped(100.0));
    let frames: Vec<u64> = ons(&out).iter().map(|&(f, _)| f).collect();
    assert_eq!(frames, [at(3) + 3_600, at(3) + 7_200, at(3) + 10_800]);
}

#[test]
fn stopped_with_no_tempo_reported_it_runs_at_120_bpm() {
    let mut rig = Rig::new();
    let out = rig.run(4 * STEP, 512, &c_e_g(500), |_| None);
    assert_eq!(
        ons(&out),
        [
            (500, 60),
            (500 + STEP, 64),
            (500 + 2 * STEP, 67),
            (500 + 3 * STEP, 60)
        ]
    );
}

/// Stopped at 120 BPM until `start`, then playing from `beat` there.
fn starting_at(start: u64, beat: f64) -> impl Fn(u64) -> Option<Song> + Copy {
    move |frame| {
        Some(Song {
            playing: frame >= start,
            beat: beat + frame.saturating_sub(start) as f64 / 24_000.0,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_beats: None,
        })
    }
}

#[test]
fn starting_the_transport_with_keys_held_moves_the_steps_onto_the_grid_without_a_doubled_or_lost_step(
) {
    // Free steps at 0 and 6,000; the song starts at 9,000 on beat 0, a grid line.
    let out = Rig::new().run(22_000, 500, &c_e_g(0), starting_at(9_000, 0.0));
    assert_eq!(
        ons(&out),
        [
            (0, 60),
            (6_000, 64),
            (9_000, 67),
            (15_000, 60),
            (21_000, 64)
        ]
    );
    assert_paired(&out);
    // Started between lines (beat 0.1): the next step waits for the line at 0.25.
    let out = Rig::new().run(20_000, 500, &c_e_g(0), starting_at(9_000, 0.1));
    assert_eq!(
        ons(&out),
        [(0, 60), (6_000, 64), (12_600, 67), (18_600, 60)]
    );
    assert_paired(&out);
}

#[test]
fn stopping_it_continues_in_free_run() {
    let mut rig = Rig::new();
    let playing = rig.run(8_000, 500, &c_e_g(0), steady(120.0));
    assert_eq!(ons(&playing), [(0, 60), (6_000, 64)]);
    // The stop at 8,000: free run goes on a step after the last one, E's gate untouched.
    let out = rig.run(16_000, 500, &[], stopped(120.0));
    assert_eq!(ons(&out), [(12_000, 67), (18_000, 60)]);
    assert_eq!(offs(&out), [(10_800, 64), (16_800, 67), (22_800, 60)]);
    // Releasing every key ends what sounds, and nothing follows.
    let out = rig.run(
        8_000,
        500,
        &[
            In::Off(24_100, 60),
            In::Off(24_100, 64),
            In::Off(24_100, 67),
        ],
        stopped(120.0),
    );
    assert_eq!(out, [Out::On(24_000, 64, 0, 0.75), Out::Off(24_100, 64)]);
    // No transport at all is stopped too: a fresh press runs free again from its frame.
    let out = rig.run(7_000, 500, &[In::On(33_000, 72)], |_| None);
    assert_eq!(ons(&out), [(33_000, 72)]);
}

/// The frame a step plays on: the first at or past `beat` at 120 BPM.
fn frame_of(beat: f64) -> u64 {
    (beat * 24_000.0 - 1e-6).ceil() as u64
}

/// Where the song plays a note written at `beat`, at 120 BPM in 4/4.
fn warped(amount: f32, feel_ms: f32, beat: f64) -> f64 {
    swing::Swing { amount, feel_ms }.warp(beat, 4.0, |_| 120.0)
}

#[test]
fn with_the_songs_swing_at_66_percent_the_off_steps_at_rate_1_4_start_where_swing_warp_puts_them_and_the_on_steps_do_not_move(
) {
    let out = Rig::swung(66.0, 0.0).run(8 * STEP, 512, &c_e_g(0), steady(120.0));
    let frames: Vec<u64> = ons(&out).iter().map(|&(f, _)| f).collect();
    let expected: Vec<u64> = (0..8)
        .map(|k| frame_of(warped(66.0, 0.0, k as f64 * 0.25)))
        .collect();
    assert_eq!(frames, expected);
    for (k, frame) in frames.iter().enumerate() {
        if k % 2 == 0 {
            assert_eq!(*frame, k as u64 * STEP, "on step {k} stays on its line");
        } else {
            assert_eq!(
                *frame,
                (k as u64 - 1) * STEP + 7_920,
                "off step {k} at 66 %"
            );
        }
    }
    let keys: Vec<i16> = ons(&out).iter().map(|&(_, k)| k).collect();
    assert_eq!(keys, [60, 64, 67, 60, 64, 67, 60, 64]);
}

#[test]
fn gate_lengths_follow_the_swung_step() {
    for (amount, feel) in [(66.0, 0.0), (75.0, -12.0)] {
        let out = Rig::swung(amount, feel).run(8 * STEP, 512, &c_e_g(0), steady(120.0));
        let expected: Vec<u64> = (0..8)
            .map(|k| {
                let line = k as f64 * 0.25;
                let on = frame_of(warped(amount, feel, line)) as f64 / 24_000.0;
                let length = warped(amount, feel, line + 0.25) - warped(amount, feel, line);
                frame_of(on + 0.8 * length)
            })
            .collect();
        let ends: Vec<u64> = offs(&out).iter().map(|&(f, _)| f).collect();
        assert_eq!(ends, expected, "swing {amount} %, feel {feel} ms");
        // A long on step and a short off step.
        assert!(
            ends[0] > 4_800 && ends[1] - ons(&out)[1].0 < 4_800,
            "{ends:?}"
        );
    }
}

#[test]
fn with_the_extension_at_straight_the_output_is_bit_identical_to_without_it() {
    let loop_song = |frame: u64| {
        Some(Song {
            playing: true,
            beat: 0.5 + (frame as f64 / 24_000.0) % 0.6,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_beats: Some((0.5, 1.1)),
        })
    };
    for block in [32, 512] {
        let without = Rig::new().run(24_576, block, &busy_input(), song_133());
        let straight = Rig::swung(50.0, 0.0).run(24_576, block, &busy_input(), song_133());
        assert_eq!(straight, without);
        let without = Rig::new().run(30_000, block, &c_e_g(0), loop_song);
        let straight = Rig::swung(50.0, 0.0).run(30_000, block, &c_e_g(0), loop_song);
        assert_eq!(straight, without);
    }
    // And a swung host does differ.
    let swung = Rig::swung(66.0, 0.0).run(24_576, 512, &busy_input(), song_133());
    assert_ne!(
        swung,
        Rig::new().run(24_576, 512, &busy_input(), song_133())
    );
}

#[test]
fn without_the_extension_it_plays_straight() {
    let out = Rig::new().run(4 * STEP, 512, &c_e_g(0), steady(120.0));
    let frames: Vec<u64> = ons(&out).iter().map(|&(f, _)| f).collect();
    assert_eq!(frames, [0, STEP, 2 * STEP, 3 * STEP]);
}

#[test]
fn free_run_plays_straight_whatever_the_songs_swing() {
    let out = Rig::swung(66.0, 20.0).run(4 * STEP, 512, &c_e_g(0), stopped(120.0));
    let frames: Vec<u64> = ons(&out).iter().map(|&(f, _)| f).collect();
    assert_eq!(frames, [0, STEP, 2 * STEP, 3 * STEP]);
}

#[test]
fn one_512_frame_block_and_32_frame_blocks_match_with_swing_on_and_in_free_run() {
    let inputs = busy_input();
    let swung = || Rig::swung(66.0, 7.5);
    let whole = swung().run(24_576, 512, &inputs, song_133());
    let split = swung().run(24_576, 32, &inputs, song_133());
    assert!(ons(&whole).len() > 8, "{whole:?}");
    assert_eq!(whole, split);
    assert_paired(&whole);
    let whole = Rig::new().run(24_576, 512, &inputs, stopped(133.0));
    let split = Rig::new().run(24_576, 32, &inputs, stopped(133.0));
    assert!(ons(&whole).len() > 8, "{whole:?}");
    assert_eq!(whole, split);
    assert_paired(&whole);
}

#[test]
fn reset_returns_to_the_start_up_state_with_swing_on_and_in_free_run() {
    assert_reset_returns_to_the_start_up_state(|| Rig::swung(66.0, 7.5), song_133());
    assert_reset_returns_to_the_start_up_state(Rig::new, stopped(133.0));
}

#[test]
fn a_loop_wrap_mid_block_keeps_the_steps_on_the_grid() {
    // A loop of beats 0.5..1.1 from beat 0.5: lines at 0.5, 0.75 and 1.0, the wrap at 0.6
    // beats in (14,400 frames) lands on 0.5, a line again.
    let song = |frame: u64| {
        let travelled = frame as f64 / 24_000.0;
        Some(Song {
            playing: true,
            beat: 0.5 + travelled % 0.6,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_beats: Some((0.5, 1.1)),
        })
    };
    let mut rig = Rig::new();
    let out = rig.run(30_000, 4_096, &c_e_g(0), song);
    assert_eq!(
        ons(&out),
        [
            (0, 60),
            (6_000, 64),
            (12_000, 67),
            (14_400, 60),
            (20_400, 64),
            (26_400, 67),
            (28_800, 60),
        ]
    );
    // The note of 12,000 (gate to 16,800) ends at the wrap's step.
    assert!(offs(&out).contains(&(14_400, 67)));
    assert_paired(&out);
}

#[test]
fn a_tempo_ramp_mid_block_keeps_the_steps_on_the_grid() {
    // 100 BPM rising 0.001 BPM per frame: 148 BPM after 48,000 frames.
    let (bpm, inc) = (100.0, 0.001);
    let beats = |f: f64| (bpm * f + inc * f * (f - 1.0).max(0.0) * 0.5) / (60.0 * FS);
    let song = move |frame: u64| {
        let f = frame as f64;
        Some(Song {
            playing: true,
            beat: beats(f),
            tempo: bpm + inc * f,
            tempo_inc: inc,
            loop_beats: None,
        })
    };
    // The first frame at or past each quarter-beat line, counted frame by frame (with the
    // plugin's allowance for rounding).
    let mut expected = Vec::new();
    let mut line = 0.0;
    for f in 0..48_000u64 {
        if beats(f as f64) * 4.0 + engine::GRID_EPSILON >= line {
            expected.push(f);
            line += 1.0;
        }
    }
    for block in [512, 1_000, 4_096] {
        let out = Rig::new().run(48_000, block, &[In::On(0, 60)], song);
        let frames: Vec<u64> = ons(&out).iter().map(|&(f, _)| f).collect();
        assert_eq!(frames, expected, "blocks of {block}");
    }
    assert!(expected.len() > 8);
}

#[test]
fn expressions_and_midi_controllers_pass_through_at_their_frame_and_input_notes_do_not() {
    let mut rig = Rig::new();
    let inputs = [
        In::On(100, 60),
        In::Midi(200, [0xB0, 1, 90]),
        In::Expression(300, 60, 3, 0.5),
        In::Midi(400, [0xE1, 0, 100]),
        // A MIDI note is a note: consumed like a CLAP one.
        In::Midi(500, [0x90, 64, 100]),
        In::Midi(600, [0x80, 64, 0]),
        In::Off(700, 60),
    ];
    let out = rig.run(1_024, 256, &inputs, steady(120.0));
    assert_eq!(
        out,
        [
            Out::Midi(200, [0xB0, 1, 90]),
            Out::Expression(300, 60, 3, 0.5),
            Out::Midi(400, [0xE1, 0, 100]),
        ]
    );
}

#[test]
fn a_step_takes_the_held_keys_channel_and_velocity() {
    let mut rig = Rig::new();
    let out = rig.run(STEP, 512, &[In::OnWith(0, 60, 3, 0.4)], steady(120.0));
    assert_eq!(out, [Out::On(0, 60, 3, 0.4), Out::Off(4_800, 60)]);
}

#[test]
fn state_save_and_restore_round_trips_the_four_params() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let values = [
        (PARAM_PATTERN, 7.0),
        (PARAM_RATE, 6.0),
        (PARAM_RANGE, 3.0),
        (PARAM_GATE, 42.0),
    ];
    plugin.flush_values(&values);
    let bytes = plugin.save().expect("save");
    let other = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(other.load(&bytes));
    for (id, value) in values {
        assert_eq!(other.get_value(id), Some(value), "param {id}");
    }
}

mod alloc_tests {
    use super::*;

    /// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
    #[global_allocator]
    static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

    // Notes, controllers and every param moving, with a tempo but no beat timeline (so no
    // steps).
    clap_test_host::standard_plugin_tests! {
        entry: &clap_entry, id: PLUGIN_ID, instrument: true,
        shared: Shared,
        tempo: 120.0,
    }

    /// Steps playing: presses, releases, Random, Waltz chords and param moves, on the song's
    /// grid.
    #[test]
    fn process_playing_steps_neither_allocates_nor_frees() {
        assert_steps_never_allocate(Rig::new(), song_133());
    }

    #[test]
    fn process_in_free_run_and_with_swing_neither_allocates_nor_frees() {
        assert_steps_never_allocate(Rig::new(), stopped(133.0));
        assert_steps_never_allocate(Rig::swung(66.0, 7.5), song_133());
    }

    /// Two passes of `busy_input` in blocks of 256 on `rig`, the second counted.
    fn assert_steps_never_allocate(mut rig: Rig, song: impl Fn(u64) -> Option<Song>) {
        const BLOCK: u64 = 256;
        let inputs = busy_input();
        // Every block's events built before counting.
        let blocks: Vec<(Vec<Stored>, Option<Song>)> = (0..2 * 24_576 / BLOCK)
            .map(|b| {
                let start = b * BLOCK;
                let events = inputs
                    .iter()
                    .map(|&e| (e, e.frame() % 24_576))
                    .filter(|&(_, f)| (start % 24_576..start % 24_576 + BLOCK).contains(&f))
                    .map(|(e, f)| Stored::new(e, (f - start % 24_576) as u32))
                    .collect();
                (events, song(start))
            })
            .collect();
        let mut headers = Vec::with_capacity(64);
        let (first, second) = blocks.split_at(blocks.len() / 2);
        for (events, song) in first {
            rig.block(BLOCK as u32, *song, events, &mut headers);
        }
        rig.collected.events.clear();
        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        for (events, song) in second {
            rig.block(BLOCK as u32, *song, events, &mut headers);
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
        assert!(ons(&rig.collected.events).len() > 10);
    }
}
