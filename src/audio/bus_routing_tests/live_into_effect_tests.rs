//! Notes played live into an effect slot (`EffectSlot::live_queue`, `NoteInput::take_live`):
//! the frame they land on, the merge with the cable's notes, the allocation-free drain, and the
//! bundled Zuiver taking a chord with no cable. 48 kHz, 256-frame blocks.

use super::sync_latency_tests::{chain_track, latency_slot, slot_of};
use super::*;
use crate::effects::{Effect, EffectSlot};
use crate::instrument::TransportInfo;
use crate::live_events::{LiveEvent, LiveSource, LiveTiming};
use crate::note_input::{NoteBlock, NoteInput};
use crate::note_log::{TapEvent, TapKind};

const BLOCK: usize = 256;
const KEY: u8 = 60;

/// What a slot's plugin was handed: `(output frame, kind, key)`.
type Seen = Arc<Mutex<Vec<(u64, TapKind, u8)>>>;

struct Probe {
    seen: Seen,
    pending: Vec<TapEvent>,
    block_start: u64,
}

impl Probe {
    fn slot(latency: u32) -> (Arc<EffectSlot>, Seen) {
        let seen = Seen::default();
        let probe = Probe {
            seen: seen.clone(),
            pending: Vec::with_capacity(64),
            block_start: 0,
        };
        (slot_of(Box::new(probe), latency, Vec::new()), seen)
    }
}

impl Effect for Probe {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        let mut seen = self.seen.lock_ignore_poison();
        for event in self.pending.drain(..) {
            seen.push((
                self.block_start + u64::from(event.offset_frames),
                event.kind,
                event.key,
            ));
        }
    }
    fn set_transport(&mut self, transport: &TransportInfo, _playhead_samples: u64) {
        self.block_start = transport.frame_clock;
    }
    fn set_notes(&mut self, notes: &[TapEvent]) {
        self.pending.clear();
        self.pending.extend_from_slice(notes);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn on(key: u8) -> LiveEvent {
    LiveEvent::note_on(key, 100, 0)
}

fn off(key: u8) -> LiveEvent {
    LiveEvent::note_off(key, 0)
}

/// Two tracks, each a probe slot behind `latency` frames of another effect; the transport
/// stays stopped. After one block the harness has a block to time live events against.
fn stopped_rig(latency: u32) -> (MixHarness, [(Arc<EffectSlot>, Seen); 2]) {
    let make = |id| {
        let (slot, seen) = Probe::slot(0);
        let mut chain = Vec::new();
        if latency > 0 {
            chain.push(latency_slot(latency));
        }
        chain.push(slot.clone());
        (chain_track(id, chain), slot, seen)
    };
    let ((a, slot_a, seen_a), (b, slot_b, seen_b)) = (make(1), make(2));
    let harness = MixHarness::new(vec![a, b]);
    harness.render_frames(BLOCK);
    (harness, [(slot_a, seen_a), (slot_b, seen_b)])
}

fn run_stopped(parallel: bool, latency: u32) -> Vec<Vec<(u64, TapKind, u8)>> {
    let (harness, slots) = stopped_rig(latency);
    if parallel {
        let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(2));
        harness.enable_graph_for_test(pool, 2, Some(2));
    }
    // Block 1: the first slot's note-on lands on the block's last frame, the second slot's on
    // its first; the first slot's note-off a block later, on frame 0.
    let [(first, _), (second, _)] = &slots;
    first
        .live_queue()
        .push_at(on(KEY), u64::MAX, LiveSource::NONE);
    second
        .live_queue()
        .push_at(on(KEY + 4), 1, LiveSource::NONE);
    harness.render_frames(BLOCK);
    first.live_queue().push_at(off(KEY), 1, LiveSource::NONE);
    for _ in 0..6 {
        harness.render_frames(BLOCK);
    }
    slots
        .map(|(_, seen)| seen.lock_ignore_poison().clone())
        .to_vec()
}

#[test]
fn a_live_note_keeps_its_frame_into_the_effects_block() {
    let seen = run_stopped(false, 0);
    // Output frame of block 1 starts at BLOCK; offset 255 and 0 within it.
    assert_eq!(
        seen[0],
        vec![
            (2 * BLOCK as u64 - 1, TapKind::NoteOn, KEY),
            (2 * BLOCK as u64, TapKind::NoteOff, KEY),
        ]
    );
    assert_eq!(seen[1], vec![(BLOCK as u64, TapKind::NoteOn, KEY + 4)]);
}

#[test]
fn live_notes_wait_the_slots_lateness_like_its_audio_does() {
    let seen = run_stopped(false, 300);
    assert_eq!(
        seen[0][0],
        (2 * BLOCK as u64 - 1 + 300, TapKind::NoteOn, KEY),
        "the slot's audio is 300 frames behind the song"
    );
    assert_eq!(seen[1][0], (BLOCK as u64 + 300, TapKind::NoteOn, KEY + 4));
}

/// One consumer per queue: the slot's `note_input` is only ever `try_lock`ed, so whichever
/// worker renders the track is the only one to pop its queue; the result is the serial one.
#[test]
fn live_notes_reach_two_effects_the_same_serially_and_on_the_parallel_graph() {
    for latency in [0, 300] {
        let serial = run_stopped(false, latency);
        for round in 0..20 {
            assert_eq!(
                run_stopped(true, latency),
                serial,
                "latency {latency}, round {round}"
            );
        }
    }
}

fn block(frame_clock: u64, source: Option<u64>) -> NoteBlock {
    NoteBlock {
        source,
        pick_epoch: 0,
        slot_late: 0,
        frame_clock,
        frames: 512,
        playing: false,
        epoch: 0,
        seeked: false,
        bypassed: false,
    }
}

/// Block timing in which a live event stamped `ms` after the previous block's start lands
/// `48 * ms` frames into the block.
const PREV_NS: u64 = 1_000_000_000;
fn timing() -> LiveTiming {
    LiveTiming {
        prev_block_start_ns: PREV_NS,
        sample_rate: 48_000,
        frames: 512,
    }
}

fn ms(n: u64) -> u64 {
    PREV_NS + n * 1_000_000
}

fn cable(kind: TapKind, key: u8, offset: u32) -> TapEvent {
    TapEvent::new(kind, key, 0, 100.0, offset)
}

/// One block of `input` with the cable giving `events` and the live queue holding `live`.
fn merged(
    input: &mut NoteInput,
    events: &[TapEvent],
    live: &[(LiveEvent, u64)],
) -> Vec<(u32, TapKind, u8)> {
    let queue = crate::live_events::LiveEventQueue::new();
    for (event, t_ns) in live {
        queue.push_at(*event, *t_ns, LiveSource::NONE);
    }
    let dropped = AtomicU64::new(0);
    input.take_live(&queue, &timing(), 0, 0, &dropped);
    input
        .block(
            &block(0, Some(1)),
            &mut |_, scratch| {
                scratch.clear();
                scratch.extend_from_slice(events);
                Some(0)
            },
            &dropped,
            &AtomicU64::new(0),
        )
        .iter()
        .map(|e| (e.offset_frames, e.kind, e.key))
        .collect()
}

#[test]
fn cable_and_live_notes_merge_in_frame_order() {
    let mut input = NoteInput::new();
    let got = merged(
        &mut input,
        &[
            cable(TapKind::NoteOn, 60, 100),
            cable(TapKind::NoteOff, 60, 300),
        ],
        &[(on(64), ms(1)), (on(67), ms(5))],
    );
    assert_eq!(
        got,
        vec![
            (48, TapKind::NoteOn, 64),
            (100, TapKind::NoteOn, 60),
            (240, TapKind::NoteOn, 67),
            (300, TapKind::NoteOff, 60),
        ]
    );
}

#[test]
fn on_a_tie_the_cable_comes_first() {
    let mut input = NoteInput::new();
    let got = merged(
        &mut input,
        &[cable(TapKind::NoteOn, 60, 48)],
        &[(on(64), ms(1))],
    );
    assert_eq!(
        got,
        vec![(48, TapKind::NoteOn, 60), (48, TapKind::NoteOn, 64)]
    );
}

#[test]
fn cable_and_live_notes_share_one_held_set() {
    let mut input = NoteInput::new();
    merged(
        &mut input,
        &[cable(TapKind::NoteOn, 60, 0)],
        &[(on(60), ms(1))],
    );
    // The first note-off, from either side, ends the key for both.
    let got = merged(&mut input, &[], &[(off(60), ms(1)), (off(60), ms(2))]);
    assert_eq!(got, vec![(48, TapKind::NoteOff, 60)]);
}

#[test]
fn a_cable_note_on_the_start_blocks_first_frame_on_a_held_live_key_sounds_after_the_live_end() {
    let mut input = NoteInput::new();
    // Stopped: the live key 60 is held.
    merged(&mut input, &[], &[(on(60), ms(1))]);
    // Play starts: the drain ends the live key (and the cable's note on the same entry), then
    // the cable's own note-on at frame 0 comes after that off and sounds.
    let dropped = AtomicU64::new(0);
    let queue = crate::live_events::LiveEventQueue::new();
    input.take_live(&queue, &timing(), 512, 0, &dropped);
    let playing = NoteBlock {
        playing: true,
        ..block(512, Some(1))
    };
    let got: Vec<_> = input
        .block(
            &playing,
            &mut |_, scratch| {
                scratch.clear();
                scratch.push(cable(TapKind::NoteOn, 60, 0));
                Some(0)
            },
            &dropped,
            &AtomicU64::new(0),
        )
        .iter()
        .map(|e| (e.offset_frames, e.kind, e.key))
        .collect();
    assert_eq!(
        got,
        vec![(0, TapKind::NoteOff, 60), (0, TapKind::NoteOn, 60)]
    );
}

#[test]
fn a_live_key_stays_held_with_no_cable_and_a_vanished_cable_ends_its_notes() {
    let mut input = NoteInput::new();
    let dropped = AtomicU64::new(0);
    let queue = crate::live_events::LiveEventQueue::new();
    let run = |input: &mut NoteInput, source: Option<u64>, frame_clock: u64| {
        input.take_live(&queue, &timing(), frame_clock, 0, &dropped);
        input
            .block(
                &block(frame_clock, source),
                &mut |_, scratch| {
                    scratch.clear();
                    scratch.push(cable(TapKind::NoteOn, 60, 0));
                    Some(0)
                },
                &dropped,
                &AtomicU64::new(0),
            )
            .iter()
            .map(|e| (e.kind, e.key))
            .collect::<Vec<_>>()
    };
    // A live key is held; no cable at all.
    queue.push_at(on(72), PREV_NS, LiveSource::NONE);
    assert_eq!(run(&mut input, None, 0), vec![(TapKind::NoteOn, 72)]);
    assert!(run(&mut input, None, 512).is_empty(), "nothing releases it");
    assert!(input.busy());
    // Picking a source is a break (as ever): it ends the live key too. The cable's note then
    // starts, and the cable going ends it.
    assert!(run(&mut input, Some(1), 1024).contains(&(TapKind::NoteOn, 60)));
    assert!(run(&mut input, None, 1536).contains(&(TapKind::NoteOff, 60)));
}

#[test]
fn the_merge_allocates_nothing() {
    let mut input = NoteInput::new();
    let queue = crate::live_events::LiveEventQueue::new();
    let dropped = AtomicU64::new(0);
    let misaligned = AtomicU64::new(0);
    let mut cable_events = vec![
        cable(TapKind::NoteOn, 60, 10),
        cable(TapKind::NoteOff, 60, 400),
    ];
    let step = |input: &mut NoteInput, n: u64| {
        queue.push_at(on(64), ms(1), LiveSource::NONE);
        queue.push_at(off(64), ms(3), LiveSource::NONE);
        input.take_live(&queue, &timing(), n * 512, 0, &dropped);
        let due = input
            .block(
                &block(n * 512, Some(1)),
                &mut |_, scratch| {
                    scratch.clear();
                    scratch.extend_from_slice(&cable_events);
                    Some(0)
                },
                &dropped,
                &misaligned,
            )
            .len();
        assert_eq!(due, 4);
    };
    step(&mut input, 0);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in 1..200 {
        step(&mut input, n);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "the merge touched the allocator");
    cable_events.clear();
}

fn zuiver_slot() -> (Arc<EffectSlot>, std::path::PathBuf) {
    let path = crate::plugin_library::bundled_clap("slimphonic_zuiver", "zuiver.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled Zuiver scans")
        .remove(0);
    let (effect, controls) =
        crate::clap_host::instantiate(&info, 48_000, BLOCK).expect("Zuiver loads");
    let slot = EffectSlot::new(
        "Zuiver".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: path.clone(),
            plugin_id: info.plugin_id.clone(),
        },
        controls,
        effect,
        None,
    );
    (slot, path)
}

/// The hosted bundled Zuiver, no cable: a chord played live while stopped sets its held mask;
/// ending the notes (what the GUI sends when the window closes) empties it; the transport
/// starting clears what still lingers (the plugin's own start rule).
#[test]
fn a_chord_played_into_open_zuiver_while_stopped_sets_its_held_mask() {
    let (slot, _) = zuiver_slot();
    let harness = MixHarness::new(vec![chain_track(1, vec![slot.clone()])]);
    harness.render_frames(BLOCK);
    assert_eq!(slot.midi_source(), None, "no cable");
    let queue = slot.live_queue();
    let chord = [60u8, 64, 67];
    for key in chord {
        queue.push_at(on(key), 1, LiveSource::NONE);
    }
    harness.render_frames(BLOCK);
    harness.render_frames(BLOCK);
    let held = slot.readouts.zuiver().expect("the readout is polled").held;
    assert_eq!(held, chord.iter().fold(0, |m, k| m | 1 << (k % 12)));

    for key in chord {
        queue.push_at(off(key), 1, LiveSource::NONE);
    }
    harness.render_frames(BLOCK);
    harness.render_frames(BLOCK);
    let r = slot.readouts.zuiver().unwrap();
    assert_eq!(r.held, 0, "{r:?}");
    assert!(
        r.lingering.iter().any(|&l| l > 0),
        "released notes linger while stopped: {r:?}"
    );

    harness.playing.store(true, Ordering::Relaxed);
    harness.render_frames(BLOCK);
    harness.render_frames(BLOCK);
    let r = slot.readouts.zuiver().unwrap();
    assert!(r.lingering.iter().all(|&l| l == 0), "{r:?}");
}

/// The real order of a chord auditioned into an open effect and then the song started: the
/// transport flips, and the GUI's note-offs (its live override ends a frame later) reach the
/// slot blocks after the plugin's own start-clear. Nothing may linger or latch in the song.
fn chord_then_play_then_late_offs(linger: f32) {
    let (slot, _) = zuiver_slot();
    slot.controls[8].value.set(linger);
    let harness = MixHarness::new(vec![chain_track(1, vec![slot.clone()])]);
    harness.render_frames(BLOCK);
    let queue = slot.live_queue();
    let chord = [60u8, 64, 67];
    for key in chord {
        queue.push_at(on(key), 1, LiveSource::NONE);
    }
    harness.render_frames(BLOCK);
    harness.render_frames(BLOCK);
    let mask = chord.iter().fold(0, |m, k| m | 1 << (k % 12));
    assert_eq!(slot.readouts.zuiver().unwrap().held, mask);

    harness.playing.store(true, Ordering::Relaxed);
    for n in 0..8 {
        if n == 3 {
            for key in chord {
                queue.push_at(off(key), 1, LiveSource::NONE);
            }
        }
        harness.render_frames(BLOCK);
        let r = slot.readouts.zuiver().unwrap();
        assert!(
            r.held == 0 && r.latched == 0 && r.lingering.iter().all(|&l| l == 0),
            "linger {linger}, block {n} after the start: {r:?}"
        );
    }
}

#[test]
fn a_chord_held_into_play_start_does_not_carry_into_the_song() {
    chord_then_play_then_late_offs(2.0);
    chord_then_play_then_late_offs(16.0);
}
