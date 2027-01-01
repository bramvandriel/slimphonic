//! V6: CC and pitch bend as parameter points through the `IMidiMapping`
//! table, notes with their channel, release velocity and `kIsLive`, the
//! queues' bounds, and the hidden MIDI proxies; against the fake VST3
//! plugin, through its real interfaces.

use super::fake_plugin::{BlockSeen, EventSeen, FakeState, PARAM_IDS};
use super::lifecycle_tests::{config, fake_instrument};
use super::*;
use std::sync::atomic::Ordering;

const BLOCK: usize = 256;

/// A fake instrument recording what each block carries, `mapping` its
/// `IMidiMapping` ((channel, controller) to `ParamID`).
fn synth(mapping: &[((i16, i16), u32)]) -> (Arc<FakeState>, Vst3Instrument, Box<Vst3Gui>) {
    let state = FakeState::new(config(false));
    *state.midi_mapping.lock().unwrap() = mapping.to_vec();
    state.record_midi.store(true, Ordering::SeqCst);
    let (instrument, gui) = fake_instrument(&state);
    (state, instrument, gui)
}

/// One block through the instrument, as the audio thread; what the plugin
/// saw.
fn block(state: &FakeState, instrument: &mut Vst3Instrument) -> BlockSeen {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| {
        instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &TransportInfo::default());
    });
    state.blocks_seen.lock().unwrap().pop().expect("processed")
}

const BEND: (i16, i16) = (0, CTRL_NUMBER_PITCH_BEND);

/// Two pitch bends in one block are two points on the mapped parameter, at
/// their own offsets; a host value on another parameter is its own queue.
#[test]
fn two_pitch_bends_in_one_block_arrive_as_two_points() {
    let (state, mut instrument, gui) = synth(&[(BEND, PARAM_IDS[1])]);
    gui.controls[0].value.set(0.6);
    instrument.pitch_bend_at(0, 0, 10, true);
    instrument.pitch_bend_at(0x3FFF, 0, 100, false);
    let seen = block(&state, &mut instrument);
    assert_eq!(
        seen.points(PARAM_IDS[1]),
        Some(&[(10, 0.0), (100, 1.0)][..])
    );
    assert_eq!(seen.points(PARAM_IDS[0]), Some(&[(0, 0.6f32 as f64)][..]));
    assert!(
        block(&state, &mut instrument).params.is_empty(),
        "sent once"
    );
}

/// A CC goes where the table maps its own channel: CC 1 on channel 3
/// (index 2) to one parameter, the same CC on channel 1 to another; an
/// unmapped CC goes nowhere.
#[test]
fn a_cc_on_channel_3_maps_through_the_table() {
    let (state, mut instrument, _gui) = synth(&[((2, 1), PARAM_IDS[0]), ((0, 1), PARAM_IDS[1])]);
    instrument.control_change_at(1, 127, 2, 5, false);
    instrument.control_change_at(7, 64, 2, 6, false);
    let seen = block(&state, &mut instrument);
    assert_eq!(seen.points(PARAM_IDS[0]), Some(&[(5, 1.0)][..]));
    assert_eq!(seen.points(PARAM_IDS[1]), None);
    assert_eq!(seen.params.len(), 1);
}

/// A host value and a MIDI point at the same offset: one point, the MIDI
/// one (pushed after the host's values).
#[test]
fn at_one_offset_the_midi_point_follows_the_host_value() {
    let (state, mut instrument, gui) = synth(&[(BEND, PARAM_IDS[0])]);
    gui.controls[0].value.set(0.9);
    instrument.pitch_bend_at(0, 0, 0, false);
    instrument.pitch_bend_at(0x3FFF, 0, 3, false);
    let seen = block(&state, &mut instrument);
    assert_eq!(seen.points(PARAM_IDS[0]), Some(&[(0, 0.0), (3, 1.0)][..]));
}

/// Offsets past the block are clamped onto its last frame.
#[test]
fn a_late_point_lands_on_the_last_frame() {
    let (state, mut instrument, _gui) = synth(&[(BEND, PARAM_IDS[0])]);
    instrument.pitch_bend_at(0x3FFF, 0, 10_000, false);
    let seen = block(&state, &mut instrument);
    assert_eq!(
        seen.points(PARAM_IDS[0]),
        Some(&[(BLOCK as i32 - 1, 1.0)][..])
    );
}

/// Past `MAX_POINTS_PER_QUEUE` the last point takes the latest offset and
/// value; past `MIDI_POINT_CAPACITY` points are dropped. Both counted.
#[test]
fn a_queue_overflow_is_bounded_and_ends_on_the_latest_value() {
    let (state, mut instrument, _gui) = synth(&[(BEND, PARAM_IDS[0])]);
    for i in 0..100u16 {
        instrument.pitch_bend_at(i * 100, 0, i as u32, false);
    }
    let seen = block(&state, &mut instrument);
    let points = seen.points(PARAM_IDS[0]).unwrap();
    assert_eq!(points.len(), MAX_POINTS_PER_QUEUE);
    assert_eq!(points[62], (62, 6200.0 / 0x3FFF as f64));
    assert_eq!(points[63], (99, 9900.0 / 0x3FFF as f64), "the latest");
    assert_eq!(instrument.dropped_events(), 100 - 64);

    for i in 0..(MIDI_POINT_CAPACITY + 10) as u32 {
        instrument.pitch_bend_at(0x2000, 0, i % 200, false);
    }
    let seen = block(&state, &mut instrument);
    assert_eq!(
        seen.points(PARAM_IDS[0]).unwrap().len(),
        MAX_POINTS_PER_QUEUE
    );
    assert!(
        instrument.dropped_events() >= 36 + 10,
        "{}",
        instrument.dropped_events()
    );
}

/// Notes carry their channel, a note-off its release velocity, a live one
/// `kIsLive`; `noteId` stays -1 (not read back here, set in `getEvent`).
#[test]
fn notes_carry_channel_release_velocity_and_is_live() {
    let (state, mut instrument, _gui) = synth(&[]);
    instrument.note_on_at(60, 127, 5, 0, true);
    instrument.note_off_at(60, 64, 5, 10, false);
    let seen = block(&state, &mut instrument);
    assert_eq!(
        seen.events,
        [
            EventSeen {
                offset: 0,
                is_on: true,
                channel: 5,
                pitch: 60,
                velocity: 1.0,
                flags: EVENT_FLAG_IS_LIVE,
            },
            EventSeen {
                offset: 10,
                is_on: false,
                channel: 5,
                pitch: 60,
                velocity: 64.0 / 127.0,
                flags: 0,
            },
        ]
    );
}

/// Held notes are keyed by (channel, pitch): the same pitch on two
/// channels is two notes, and `reset` releases the one still held, on its
/// own channel.
#[test]
fn reset_releases_each_held_note_on_its_channel() {
    let (state, mut instrument, _gui) = synth(&[]);
    instrument.note_on_at(60, 100, 0, 0, false);
    instrument.note_on_at(60, 100, 1, 0, false);
    instrument.note_off_at(60, 0, 0, 0, false);
    block(&state, &mut instrument);
    let stops = state.count("processor.setProcessing(0)");
    instrument.reset();
    assert_eq!(
        state.count("processor.setProcessing(0)"),
        stops + 1,
        "processing cycled: the tail is gone"
    );
    let seen = block(&state, &mut instrument);
    let offs: Vec<(i16, i16)> = seen
        .events
        .iter()
        .filter(|e| !e.is_on)
        .map(|e| (e.channel, e.pitch))
        .collect();
    assert_eq!(offs, [(1, 60)]);
    instrument.reset();
    assert!(
        block(&state, &mut instrument).events.is_empty(),
        "nothing held"
    );
}

/// A block with notes, CCs, pitch bends and a new table taken over neither
/// allocates nor frees on the audio thread.
#[test]
fn a_render_with_midi_traffic_does_not_allocate() {
    let (state, mut instrument, gui) = synth(&[(BEND, PARAM_IDS[0]), ((0, 1), PARAM_IDS[1])]);
    state.quiet.store(true, Ordering::SeqCst);
    let core = gui.core.clone().unwrap();
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let transport = TransportInfo::default();
    let mut run = |instrument: &mut Vst3Instrument, value: f32| {
        crate::lock::as_audio_thread(|| {
            let (allocs, frees) = (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            );
            for i in 0..20u32 {
                instrument.note_on_at(40 + i as u8, 100, (i % 16) as u8, i, true);
                instrument.control_change_at(1, i as u8, 0, i * 3, false);
                instrument.pitch_bend_at(i as u16 * 500, 0, i * 5, false);
                instrument.note_off_at(40 + i as u8, 10, (i % 16) as u8, i + 50, false);
            }
            gui.controls[1].value.set(value);
            instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            instrument.reset();
            instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            (
                alloc_counter::thread_alloc_count() - allocs,
                alloc_counter::thread_free_count() - frees,
            )
        })
    };
    run(&mut instrument, 0.1);
    // A new table from the main thread, installed (and the old one
    // retired, not freed) by the next block.
    core.offer_midi_map(MidiMap::empty());
    assert_eq!(run(&mut instrument, 0.2), (0, 0));
    assert_eq!(run(&mut instrument, 0.3), (0, 0));
}

/// A parameter the table targets that can't be automated is hidden (a
/// proxy by another name), and stays hidden when the plugin re-titles its
/// parameters; an automatable target stays visible.
#[test]
fn table_targets_that_cannot_be_automated_are_hidden() {
    let state = FakeState::new(config(false));
    *state.midi_mapping.lock().unwrap() = vec![((0, 1), PARAM_IDS[0])];
    let (_instrument, mut gui) = fake_instrument(&state);
    let hidden =
        |gui: &Vst3Gui| -> Vec<bool> { gui.controls.iter().map(|c| c.flags().hidden()).collect() };
    assert_eq!(hidden(&gui), [true, false]);
    *state.title_suffix.lock().unwrap() = " renamed".into();
    state.request_restart(RESTART_PARAM_TITLES_CHANGED);
    let with_audio_lock = |f: &mut dyn FnMut()| {
        f();
        true
    };
    let ctx = crate::plugin_gui::RestartContext {
        heartbeat: None,
        with_audio_lock: &with_audio_lock,
    };
    crate::plugin_gui::NativeGui::service_restart(gui.as_mut(), &ctx);
    assert!(gui.controls[0].name().ends_with(" renamed"));
    assert_eq!(hidden(&gui), [true, false], "after a re-read");

    let state = FakeState::new(config(false));
    state.param_flags.store(1, Ordering::SeqCst); // kCanAutomate
    *state.midi_mapping.lock().unwrap() = vec![((0, 1), PARAM_IDS[0])];
    let (_instrument, gui) = fake_instrument(&state);
    assert_eq!(hidden(&gui), [false, false]);
}

fn notes_seen(seen: &BlockSeen) -> (usize, usize) {
    let ons = seen.events.iter().filter(|e| e.is_on).count();
    (ons, seen.events.len() - ons)
}

/// More than a block's capacity of note-ons, then every note-off: the
/// ons past the capacity are dropped and counted, every off arrives.
#[test]
fn a_full_block_still_delivers_every_note_off() {
    let (state, mut instrument, _gui) = synth(&[]);
    let cap = crate::note_input::NOTE_BLOCK_CAPACITY;
    let total = cap + 76;
    for i in 0..total {
        instrument.note_on_at((i % 128) as u8, 100, (i / 128 % 16) as u8, 0, false);
    }
    for i in 0..total {
        instrument.note_off_at((i % 128) as u8, 0, (i / 128 % 16) as u8, 1, false);
    }
    let seen = block(&state, &mut instrument);
    assert_eq!(notes_seen(&seen), (cap, total));
    assert_eq!(instrument.dropped_events(), 76);
}

#[test]
fn a_note_on_past_capacity_is_dropped_and_counted() {
    let (state, mut instrument, _gui) = synth(&[]);
    let cap = crate::note_input::NOTE_BLOCK_CAPACITY;
    for i in 0..cap {
        instrument.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    assert_eq!(instrument.dropped_events(), 0);
    instrument.note_on_at(1, 100, 0, 0, false);
    assert_eq!(instrument.dropped_events(), 1);
    assert_eq!(notes_seen(&block(&state, &mut instrument)), (cap, 0));
}

/// The engine's dropout counter gets each refused event once.
#[test]
fn dropped_events_reach_the_dropout_counter_once() {
    use crate::instrument::Instrument;
    let (_state, mut instrument, _gui) = synth(&[]);
    let cap = crate::note_input::NOTE_BLOCK_CAPACITY;
    for i in 0..cap + 2 {
        instrument.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    assert_eq!(instrument.take_dropped_events(), 2);
    assert_eq!(instrument.take_dropped_events(), 0, "handed over once");
}

/// A full MIDI queue still takes sustain off (CC 64 below 64) and refuses
/// sustain on.
#[test]
fn sustain_off_gets_through_a_full_queue() {
    let (state, mut instrument, _gui) = synth(&[(BEND, PARAM_IDS[0]), ((0, 64), PARAM_IDS[1])]);
    for i in 0..MIDI_POINT_CAPACITY {
        instrument.pitch_bend_at(0x2000, 0, (i % 200) as u32, false);
    }
    let before = instrument.dropped_events();
    instrument.control_change_at(64, 127, 0, 250, false);
    assert_eq!(
        instrument.dropped_events(),
        before + 1,
        "sustain on refused"
    );
    instrument.control_change_at(64, 0, 0, 250, false);
    assert_eq!(instrument.dropped_events(), before + 1, "sustain off taken");
    let seen = block(&state, &mut instrument);
    assert_eq!(seen.points(PARAM_IDS[1]), Some(&[(250, 0.0)][..]));
}

/// 300 notes held across channels, released by `reset`: one note-off each.
#[test]
fn vst3_held_notes_are_a_bitset() {
    let (state, mut instrument, _gui) = synth(&[]);
    for i in 0..300usize {
        instrument.note_on_at((i % 128) as u8, 100, (i / 128) as u8, 0, false);
    }
    block(&state, &mut instrument);
    instrument.reset();
    let seen = block(&state, &mut instrument);
    assert_eq!(notes_seen(&seen), (0, 300));
    instrument.reset();
    assert!(block(&state, &mut instrument).events.is_empty());
}
