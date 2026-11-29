//! Hardware Buses in the callback: an Audio Output Bus's sum in the backend's extra-output
//! buffers and not in Master, a MIDI Output Bus's forwarded notes with their due times, an
//! Input Bus monitoring its port, and none of it allocating.

use super::*;
use crate::audio_backend::{frames_to_ns, ExtraOutputs};
use crate::midi::note_sender::{NoteMessage, NoteOutQueue};

/// A constant level on both channels.
struct Level(f32);
impl Instrument for Level {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for frame in output.chunks_mut(out_channels) {
            frame[0] += self.0 * gain_l;
            frame[1] += self.0 * gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A source playing `level`, heard only through its rope into `bus`.
fn source_into(id: u64, level: f32, bus: &Arc<TrackHandle>) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(Level(level))));
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_routes_to_master(false);
    track.set_route_targets(vec![(bus.clone(), 100.0)]);
    track
}

fn output_bus(id: u64, fader: f32, slots: [Option<u32>; 2]) -> Arc<TrackHandle> {
    let bus = TrackHandle::new(id);
    bus.set_output_gain(fader);
    bus.set_pan(50.0);
    bus.set_routes_to_master(false);
    bus.set_hardware_out(Some(HardwareOut { slots }));
    bus
}

/// One 256-frame block with extra outputs 3 and 4 (and 5), returning Master and the slots.
fn render_with_slots(harness: &MixHarness) -> (Vec<f32>, Vec<Vec<f32>>) {
    let mut slots = vec![vec![9.0f32; 256]; 3];
    let mut extra = ExtraOutputs::empty();
    for (k, buffer) in slots.iter_mut().enumerate() {
        assert!(extra.push(3 + k as u32, buffer));
    }
    let mut hardware = HardwareBlock {
        extra_outputs: extra,
        heard_ns: 0,
        first_frame: 0,
    };
    let mut scratch = BlockScratch::new(256);
    let mut master = vec![0.0f32; 512];
    harness.mix_with_hardware(&mut master, &mut scratch, &mut hardware);
    (master, slots)
}

#[test]
fn an_output_bus_sends_its_in_to_its_port_without_effects() {
    let bus = output_bus(2, 100.0, [Some(3), Some(4)]);
    let source = source_into(1, 0.5, &bus);
    let harness = MixHarness::new(vec![source, bus.clone()]);
    // Gains ramp in over the first blocks.
    for _ in 0..4 {
        render_with_slots(&harness);
    }
    let (master, slots) = render_with_slots(&harness);

    // The same graph with the Bus on Master is the reference for the level.
    let reference_bus = TrackHandle::new(2);
    reference_bus.set_output_gain(100.0);
    reference_bus.set_pan(50.0);
    reference_bus.set_routes_to_master(true);
    let reference = MixHarness::new(vec![source_into(1, 0.5, &reference_bus), reference_bus]);
    for _ in 0..4 {
        reference.render_block();
    }
    let wanted = reference.render_block();
    assert!(wanted[0] > 0.1, "the reference is audible: {}", wanted[0]);
    assert!(
        slots[0].iter().all(|&s| (s - wanted[0]).abs() < 1e-5),
        "left port holds the roped signal"
    );
    assert!(
        slots[1].iter().all(|&s| (s - wanted[1]).abs() < 1e-5),
        "right port"
    );
    assert!(
        slots[2].iter().all(|&s| s == 0.0),
        "an unused slot stays zeroed"
    );
    assert!(master.iter().all(|&s| s == 0.0), "Master hears none of it");

    // A second track cabled into the same Bus is mixed into the port too (a track that feeds
    // nothing else is silent offline: the Export dialog says so).
    let both = MixHarness::new(vec![
        source_into(1, 0.5, &bus),
        source_into(3, 0.25, &bus),
        bus.clone(),
    ]);
    for _ in 0..4 {
        render_with_slots(&both);
    }
    let (master, slots) = render_with_slots(&both);
    assert!(
        slots[0].iter().all(|&s| (s - 1.5 * wanted[0]).abs() < 1e-5),
        "the port holds the sum of both cabled tracks"
    );
    assert!(master.iter().all(|&s| s == 0.0), "Master still hears none");

    // The Bus's fader is the only thing between its IN and its port.
    bus.set_output_gain(0.0);
    for _ in 0..4 {
        render_with_slots(&harness);
    }
    let (_, slots) = render_with_slots(&harness);
    assert!(
        slots[0].iter().all(|&s| s.abs() < 1e-6),
        "a pulled fader silences the port"
    );
}

#[test]
fn an_output_bus_on_one_port_sends_the_mean_of_left_and_right() {
    let bus = output_bus(2, 100.0, [Some(5), None]);
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(Level(0.5))));
    source.set_output_gain(100.0);
    source.set_pan(0.0);
    source.set_routes_to_master(false);
    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    let harness = MixHarness::new(vec![source, bus]);
    let (_, slots) = render_with_slots(&harness);
    let left_only = slots[2][0];
    assert!(left_only > 0.0 && left_only < 0.5 + 1e-6, "{left_only}");
    assert!(slots[0].iter().all(|&s| s == 0.0));
    assert!(slots[2].iter().all(|&s| (s - left_only).abs() < 1e-6));
}

fn placed(pitch: u8, start_frame: u32, length_frames: u32, pan: Option<f32>) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: start_frame as f32 / 24_000.0,
        length_beats: length_frames as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: crate::midi_clip::ExpressionValues {
            pan,
            ..Default::default()
        },
        bypass: false,
    }
}

#[test]
fn an_output_bus_forwards_roped_midi() {
    let queue = Arc::new(NoteOutQueue::new());
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(false);
    bus.set_midi_out(Some(Arc::new(MidiOutTarget {
        queue: queue.clone(),
        channel: 2,
    })));
    let source = source_into(1, 0.0, &bus);
    source.set_note_listeners(1);
    source.set_midi_notes(vec![
        placed(60, 100, 80, None),
        placed(64, 150, 40, Some(0.5)),
    ]);
    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    let heard_ns = 5_000_000_000;
    let mut scratch = BlockScratch::new(256);
    let mut out = vec![0.0f32; 512];
    let mut hardware = HardwareBlock::none();
    hardware.heard_ns = heard_ns;
    harness.mix_with_hardware(&mut out, &mut scratch, &mut hardware);

    let mut sent = Vec::new();
    while let Some(item) = queue.pop() {
        sent.push(item);
    }
    let at = |frames: u64| heard_ns + frames_to_ns(frames, 48_000) as u64;
    let note = |on: bool, key: u8| {
        if on {
            NoteMessage::NoteOn {
                channel: 2,
                key,
                velocity: 100,
            }
        } else {
            NoteMessage::NoteOff {
                channel: 2,
                key,
                velocity: 64,
            }
        }
    };
    assert_eq!(
        sent,
        [
            (at(100), note(true, 60)),
            (at(150), note(true, 64)),
            (at(180), note(false, 60)),
            (at(190), note(false, 64)),
        ],
        "notes on the Bus's channel, never before the block is heard; expressions are dropped"
    );
    assert!(sent.iter().all(|(due, _)| *due >= heard_ns));
}

/// A source whose MIDI chain delays its notes 64 frames logs them that late; the Bus sends each
/// when its song frame is heard, as for a source without the chain, even one the chain carried
/// into the next block (due before that block is heard).
#[test]
fn a_midi_output_bus_sends_a_note_from_behind_a_64_frame_midi_chain_when_its_song_frame_is_heard() {
    use super::midi_stage_tests::{note_delay_slot, NOTE_DELAY};
    let queue = Arc::new(NoteOutQueue::new());
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(false);
    bus.set_midi_out(Some(Arc::new(MidiOutTarget {
        queue: queue.clone(),
        channel: 0,
    })));
    let source = source_into(1, 0.0, &bus);
    source.set_note_listeners(1);
    source.set_midi_notes(vec![placed(60, 100, 80, None), placed(64, 230, 20, None)]);
    source
        .midi_effects
        .edit(|slots| slots.push(note_delay_slot()));
    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    let heard_ns = 5_000_000_000;
    let at = |frames: u64| heard_ns + frames_to_ns(frames, 48_000) as u64;
    let mut scratch = BlockScratch::new(256);
    let mut out = vec![0.0f32; 512];
    for block in 0..2 {
        let mut hardware = HardwareBlock::none();
        hardware.heard_ns = at(256 * block);
        harness.mix_with_hardware(&mut out, &mut scratch, &mut hardware);
    }
    // The frame each is due on: the block's heard time is whole nanoseconds, so a due computed
    // from the next block's may differ from `at` by one.
    let frame = |due: u64| ((due - heard_ns) as f64 * 48_000.0 / 1e9).round() as u64;
    let mut sent = Vec::new();
    while let Some((due, message)) = queue.pop() {
        if let NoteMessage::NoteOn { key, .. } | NoteMessage::NoteOff { key, .. } = message {
            sent.push((
                frame(due),
                key,
                matches!(message, NoteMessage::NoteOn { .. }),
            ));
        }
    }
    sent.sort();
    assert_eq!(
        sent,
        [
            (100, 60, true),
            (180, 60, false),
            (230, 64, true),
            (250, 64, false)
        ],
        "on the song's frames, not {NOTE_DELAY} frames after"
    );
}

#[test]
fn an_unlistened_source_forwards_nothing() {
    let queue = Arc::new(NoteOutQueue::new());
    let bus = TrackHandle::new(2);
    bus.set_midi_out(Some(Arc::new(MidiOutTarget {
        queue: queue.clone(),
        channel: 0,
    })));
    let source = source_into(1, 0.0, &bus);
    source.set_midi_notes(vec![placed(60, 100, 80, None)]);
    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!(queue.pop().is_none());
}

#[test]
fn an_input_bus_monitors_its_port_through_its_chain() {
    let bus = TrackHandle::new(1);
    bus.set_input_gain(100.0);
    bus.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus.set_routes_to_master(true);
    let harness = MixHarness::new(vec![bus.clone()]);
    let heard = harness.render_block();
    assert!(
        heard.iter().any(|&s| s.abs() > 0.01),
        "Master hears the port"
    );
    bus.set_output_gain(0.0);
    for _ in 0..4 {
        harness.render_block();
    }
    let pulled = harness.render_block();
    assert!(
        pulled.iter().all(|&s| s.abs() < 1e-6),
        "after the Bus's fader"
    );
}

#[test]
fn no_allocation_with_an_output_and_an_input_bus() {
    let out_bus = output_bus(2, 100.0, [Some(3), Some(4)]);
    let midi_queue = Arc::new(NoteOutQueue::new());
    let midi_bus = TrackHandle::new(3);
    midi_bus.set_routes_to_master(false);
    midi_bus.set_midi_out(Some(Arc::new(MidiOutTarget {
        queue: midi_queue.clone(),
        channel: 0,
    })));
    let in_bus = TrackHandle::new(4);
    in_bus.set_input_gain(100.0);
    in_bus.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    in_bus.set_routes_to_master(true);
    let source = source_into(1, 0.5, &out_bus);
    source.set_route_targets(vec![(out_bus.clone(), 100.0), (midi_bus.clone(), 100.0)]);
    source.set_note_listeners(2);
    source.set_midi_notes(
        (0..8)
            .map(|k| placed(60 + k, k as u32 * 20, 10, None))
            .collect(),
    );
    let harness = MixHarness::new(vec![source, out_bus, midi_bus, in_bus]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    let mut buffers = vec![vec![0.0f32; 256]; 2];
    let mut block = |harness: &MixHarness, scratch: &mut BlockScratch| {
        let mut extra = ExtraOutputs::empty();
        for (k, buffer) in buffers.iter_mut().enumerate() {
            extra.push(3 + k as u32, buffer);
        }
        let mut hardware = HardwareBlock {
            extra_outputs: extra,
            heard_ns: 1,
            first_frame: 0,
        };
        let mut out = std::mem::take(&mut scratch.output);
        out.fill(0.0);
        harness.mix_with_hardware(&mut out, scratch, &mut hardware);
        scratch.output = out;
        while midi_queue.pop().is_some() {}
    };
    block(&harness, &mut scratch);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..50 {
        block(&harness, &mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 50 blocks");
    assert!(
        scratch.output.iter().any(|&s| s != 0.0),
        "the Input Bus was heard"
    );
    assert!(buffers[0].iter().any(|&s| s != 0.0), "the Output Bus sent");
}

/// Plays one 256-frame block whose first frame is `first_frame`, with slots 3 and 4.
fn render_ping_block(
    harness: &MixHarness,
    first_frame: u64,
    heard_ns: u64,
) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![9.0f32; 256], vec![9.0f32; 256]);
    let mut extra = ExtraOutputs::empty();
    assert!(extra.push(3, &mut left));
    assert!(extra.push(4, &mut right));
    let mut hardware = HardwareBlock {
        extra_outputs: extra,
        heard_ns,
        first_frame,
    };
    let mut scratch = BlockScratch::new(256);
    let mut master = vec![0.0f32; 512];
    harness.mix_with_hardware(&mut master, &mut scratch, &mut hardware);
    (left, right)
}

#[test]
fn a_ping_writes_the_click_at_its_frame_and_silences_the_normal_send() {
    use crate::hardware_latency::{click, PingKind, PingPlan};
    let bus = output_bus(2, 100.0, [Some(3), Some(4)]);
    let source = source_into(1, 0.5, &bus);
    let harness = MixHarness::new(vec![source, bus.clone()]);
    for _ in 0..4 {
        render_with_slots(&harness);
    }
    let click = click(48_000);
    // The first ping starts mid-block 1 (frames 256..512), the second straddles blocks 2 and 3.
    let mut plan = PingPlan::new(PingKind::Audio, 300, 48_000);
    plan.at_frames[1] = 760;
    plan.at_frames[2] = 100_000;
    let ping = Arc::new(Ping::new(plan, click.clone()));
    bus.set_ping(Some(ping.clone()));
    let heard_ns = 5_000_000_000;

    let (left, right) = render_ping_block(&harness, 256, heard_ns);
    let rate = 48_000;
    assert!(
        left[..44].iter().all(|&s| s == 0.0),
        "the normal send is silenced"
    );
    assert_eq!(&left[44..92], &click[..], "the click starts at frame 300");
    assert_eq!(&right[44..92], &click[..], "on both ports");
    assert!(left[92..].iter().all(|&s| s == 0.0));
    let (left, _) = render_ping_block(&harness, 512, heard_ns);
    assert!(left[..248].iter().all(|&s| s == 0.0));
    assert_eq!(
        &left[248..],
        &click[..8],
        "the head of the click ends the block"
    );
    let (left, _) = render_ping_block(&harness, 768, heard_ns);
    assert_eq!(&left[..40], &click[8..], "and its tail starts the next");

    let started = ping.started_frames();
    assert_eq!(started[0], Some(300));
    assert_eq!(started[1], Some(760), "stamped in the block it began in");
    assert_eq!(started[2], None, "a ping not yet due is not stamped");
    assert_eq!(
        ping.sent_ns()[0],
        Some(heard_ns + frames_to_ns(300 - 256, rate) as u64)
    );

    // With the pings taken away the Bus sends its sum again.
    bus.set_ping(None);
    for _ in 0..4 {
        render_with_slots(&harness);
    }
    let (_, slots) = render_with_slots(&harness);
    assert!(slots[0].iter().any(|&s| s.abs() > 0.1), "the sum is back");
}

#[test]
fn a_midi_ping_queues_a_note_on_and_off() {
    use crate::hardware_latency::{PingKind, PingPlan};
    let queue = Arc::new(NoteOutQueue::new());
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(false);
    bus.set_midi_out(Some(Arc::new(MidiOutTarget {
        queue: queue.clone(),
        channel: 3,
    })));
    let harness = MixHarness::new(vec![bus.clone()]);
    let mut plan = PingPlan::new(PingKind::Midi, 100, 48_000);
    plan.at_frames[1] = 100_000;
    plan.at_frames[2] = 100_000;
    plan.at_frames[3] = 100_000;
    plan.at_frames[4] = 100_000;
    let ping = Arc::new(Ping::new(plan, Vec::new()));
    bus.set_ping(Some(ping.clone()));
    let heard_ns = 7_000_000_000;
    render_ping_block(&harness, 0, heard_ns);
    // A second block must not send the same ping again.
    render_ping_block(&harness, 256, heard_ns + 5_000_000);

    let mut sent = Vec::new();
    while let Some(item) = queue.pop() {
        sent.push(item);
    }
    let on = heard_ns + frames_to_ns(100, 48_000) as u64;
    assert_eq!(
        sent,
        [
            (
                on,
                NoteMessage::NoteOn {
                    channel: 3,
                    key: 60,
                    velocity: 100
                }
            ),
            (
                on + 50_000_000,
                NoteMessage::NoteOff {
                    channel: 3,
                    key: 60,
                    velocity: 64
                }
            ),
        ]
    );
    assert_eq!(ping.started_frames()[0], Some(100));
    assert_eq!(ping.sent_ns()[0], Some(on));
}

#[test]
fn a_ping_no_slot_had_a_buffer_for_is_not_stamped_as_sent() {
    use crate::hardware_latency::{click, PingKind, PingPlan};
    // The Bus names slots 8 and 9; the backend carries 3 and 4 only.
    let bus = output_bus(2, 100.0, [Some(8), Some(9)]);
    let harness = MixHarness::new(vec![bus.clone()]);
    let mut plan = PingPlan::new(PingKind::Audio, 300, 48_000);
    plan.at_frames[1] = 100_000;
    plan.at_frames[2] = 100_001;
    let ping = Arc::new(Ping::new(plan, click(48_000)));
    bus.set_ping(Some(ping.clone()));
    render_ping_block(&harness, 256, 5_000_000_000);
    assert_eq!(ping.started_frames()[0], None, "nothing was written");
    assert_eq!(ping.sent_ns()[0], None, "so nothing was sent");
}

#[test]
fn a_hardware_output_loss_counts_in_its_own_counter() {
    let bus = output_bus(2, 100.0, [Some(3), Some(4)]);
    let harness = MixHarness::new(vec![source_into(1, 0.5, &bus), bus]);
    let mut wrong_length = vec![0.0f32; 100];
    let mut extra = ExtraOutputs::empty();
    assert!(extra.push(3, &mut wrong_length));
    let mut hardware = HardwareBlock {
        extra_outputs: extra,
        heard_ns: 0,
        first_frame: 0,
    };
    let mut scratch = BlockScratch::new(256);
    let mut master = vec![0.0f32; 512];
    harness.mix_with_hardware(&mut master, &mut scratch, &mut hardware);
    assert_eq!(counter(&harness, "hardware_out_lost"), 1);
    assert_eq!(counter(&harness, "graph_buffer_miss"), 0);
}
