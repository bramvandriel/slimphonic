//! Notes into an effect, on the effect's own clock (`note_input.rs`): a
//! vocoder-shaped fake behind a latent effect takes audio, a sidechain and
//! the notes of a source track that itself carries latency, and all three
//! must reach it in the same frame however long the chains are. 120 BPM at
//! 48 kHz: one beat is 24 000 frames.

use super::sync_latency_tests::{chain_track, latency_slot, slot_of};
use super::*;
use crate::effects::{Effect, EffectSlot};
use crate::instrument::TransportInfo;
use crate::note_log::{TapEvent, TapKind};

const BLOCK: usize = 256;
/// Where the first note starts in the song (an exact fraction of a beat).
const FIRST: u64 = 3000;
/// The source's own effect latency.
const SOURCE_LATENCY: u32 = 256;

/// What the vocoder saw, at the engine's output frame.
#[derive(Default)]
struct Seen {
    ons: Vec<u64>,
    offs: Vec<u64>,
    audio_onset: Option<u64>,
    sidechain_onset: Option<u64>,
    /// Blocks `process` ran in.
    processed: u64,
}

struct Vocoder {
    seen: Arc<Mutex<Seen>>,
    pending: Vec<TapEvent>,
    /// The engine's output frame at this block's start.
    block_start: u64,
}

impl Effect for Vocoder {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.process_with_sidechain(buffer, None, channels, sample_rate);
    }
    fn set_transport(&mut self, transport: &TransportInfo, _playhead_samples: u64) {
        self.block_start = transport.frame_clock;
    }
    fn set_notes(&mut self, notes: &[TapEvent]) {
        self.pending.clear();
        self.pending.extend_from_slice(notes);
    }
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        _sample_rate: u32,
    ) {
        let mut seen = self.seen.lock_ignore_poison();
        let first = |s: &[f32]| s.chunks(channels).position(|f| f[0].abs() > 0.01);
        if seen.audio_onset.is_none() {
            seen.audio_onset = first(buffer).map(|f| self.block_start + f as u64);
        }
        if seen.sidechain_onset.is_none() {
            seen.sidechain_onset = sidechain
                .and_then(first)
                .map(|f| self.block_start + f as u64);
        }
        for event in self.pending.drain(..) {
            let at = self.block_start + event.offset_frames as u64;
            match event.kind {
                TapKind::NoteOn => seen.ons.push(at),
                TapKind::NoteOff => seen.offs.push(at),
                _ => {}
            }
        }
        seen.processed += 1;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Sounds an impulse on every note-on's frame.
struct NoteImpulse {
    on_frames: Vec<u32>,
}

impl Instrument for NoteImpulse {
    fn note_on(&mut self, _: u8, _: u8) {}
    fn note_off(&mut self, _: u8) {}
    fn note_on_at(&mut self, _: u8, _: u8, _: u8, offset: u32, _: bool) {
        self.on_frames.push(offset);
    }
    fn render(
        &mut self,
        out: &mut [f32],
        channels: usize,
        _: u32,
        _: f32,
        _: f32,
        _: &TransportInfo,
    ) {
        for frame in self.on_frames.drain(..) {
            out[frame as usize * channels..][..channels].fill(0.5);
        }
    }
    fn reset(&mut self) {
        self.on_frames.clear();
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn placed(start_frame: u64, length_frames: u64) -> PlacedMidiNote {
    PlacedMidiNote {
        note: 60,
        start_beat: start_frame as f32 / 24_000.0,
        length_beats: length_frames as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

struct Rig {
    harness: MixHarness,
    source: Arc<TrackHandle>,
    receiver: Arc<TrackHandle>,
    /// The latent effect before the vocoder.
    before: Arc<EffectSlot>,
    vocoder: Arc<EffectSlot>,
    seen: Arc<Mutex<Seen>>,
    blocks: std::cell::Cell<u64>,
}

/// The source (id 1) plays `notes` through an effect of `SOURCE_LATENCY`
/// frames and routes into the receiver (id 2) at full gain, which has an
/// effect of `before_latency` frames and then the vocoder; the vocoder
/// takes the source as its sidechain and its MIDI.
fn rig(before_latency: u32, notes: Vec<PlacedMidiNote>) -> Rig {
    let source = chain_track(1, vec![latency_slot(SOURCE_LATENCY)]);
    source.set_instrument(Some(Box::new(NoteImpulse {
        on_frames: Vec::with_capacity(16),
    })));
    source.set_midi_notes(notes);
    source.set_note_listeners(1);
    let before = latency_slot(before_latency);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let vocoder = slot_of(
        Box::new(Vocoder {
            seen: seen.clone(),
            pending: Vec::with_capacity(2048),
            block_start: 0,
        }),
        0,
        Vec::new(),
    );
    vocoder.set_sidechain_source(Some(1));
    vocoder.set_midi_source(Some(1));
    let receiver = chain_track(2, vec![before.clone(), vocoder.clone()]);
    source.set_route_targets(vec![(receiver.clone(), 100.0)]);
    source.set_routes_to_master(false);
    let harness = MixHarness::new(vec![source.clone(), receiver.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    Rig {
        harness,
        source,
        receiver,
        before,
        vocoder,
        seen,
        blocks: Default::default(),
    }
}

impl Rig {
    fn run(&self, blocks: usize) {
        for _ in 0..blocks {
            self.harness.render_frames(BLOCK);
            self.blocks.set(self.blocks.get() + 1);
        }
    }

    /// The output frame the next block starts at.
    fn frames(&self) -> u64 {
        self.blocks.get() * BLOCK as u64
    }
}

/// The acceptance test of the plan: a vocoder behind 1024 frames of
/// latency, fed from a source behind 256: the note-on, the sidechain
/// audio's onset and the audio's onset land in the same frame.
#[test]
fn a_vocoders_note_sidechain_and_audio_arrive_in_the_same_frame() {
    let rig = rig(1024, vec![placed(FIRST, 6000)]);
    rig.run(60);
    let seen = rig.seen.lock_ignore_poison();
    // 256 of the source's chain, then the receiver's 1024.
    let late = (SOURCE_LATENCY + 1024) as u64;
    assert_eq!(seen.audio_onset, Some(FIRST + late), "the audio");
    assert_eq!(seen.sidechain_onset, seen.audio_onset, "the sidechain");
    assert_eq!(seen.ons, vec![FIRST + late], "the note-on");
    assert_eq!(seen.offs, vec![FIRST + 6000 + late], "the note-off");
}

/// A `slot_late` of several blocks (3000 frames) still lines up: the delay
/// queue spans blocks.
#[test]
fn a_slot_late_of_several_blocks_still_aligns() {
    let rig = rig(3000 - SOURCE_LATENCY, vec![placed(FIRST, 6000)]);
    rig.run(60);
    let seen = rig.seen.lock_ignore_poison();
    assert_eq!(seen.audio_onset, Some(FIRST + 3000));
    assert_eq!(seen.sidechain_onset, Some(FIRST + 3000));
    assert_eq!(seen.ons, vec![FIRST + 3000]);
    assert_eq!(seen.offs, vec![FIRST + 6000 + 3000]);
}

/// The latency changing under a held note ends it at the block of the
/// change and drops what was queued; the next note arrives at the new
/// lateness.
#[test]
fn a_latency_change_mid_note_ends_the_note_and_realigns_the_next_one() {
    let rig = rig(1024, vec![placed(FIRST, 6000), placed(12_000, 3000)]);
    // The first note is delivered at 4280 and would end at 10 280.
    rig.run(24);
    assert_eq!(rig.seen.lock_ignore_poison().ons, vec![FIRST + 1280]);
    let change_at = rig.frames();
    rig.before.latency.store(1280, Ordering::Relaxed);
    rig.run(50);
    let seen = rig.seen.lock_ignore_poison();
    assert_eq!(seen.offs.first(), Some(&change_at), "ended at the change");
    assert_eq!(
        seen.offs.len(),
        2,
        "the first note's own end was dropped: {:?}",
        seen.offs
    );
    let late = (SOURCE_LATENCY + 1280) as u64;
    assert_eq!(seen.ons, vec![FIRST + 1280, 12_000 + late]);
    assert_eq!(seen.offs[1], 12_000 + 3000 + late);
}

/// Stop empties the queue (a note not yet due never arrives) and ends the
/// note the plugin holds.
#[test]
fn stop_flushes_the_queue_and_ends_the_held_note() {
    let rig = rig(1024, vec![placed(FIRST, 6000), placed(12_000, 3000)]);
    // 3328: the first note is scheduled, due 4280, and still queued.
    rig.run(13);
    assert!(rig.seen.lock_ignore_poison().ons.is_empty());
    let stop = |rig: &Rig| {
        rig.harness.playing.store(false, Ordering::Relaxed);
        rig.harness.reset_generation.fetch_add(1, Ordering::Release);
    };
    stop(&rig);
    rig.run(40);
    {
        let seen = rig.seen.lock_ignore_poison();
        assert!(seen.ons.is_empty(), "a queued note does not outlive Stop");
        assert!(seen.offs.is_empty(), "and nothing was held");
    }

    // A note that was delivered is ended at the stop.
    let rig = rig_playing_until_held();
    let held_since = rig.seen.lock_ignore_poison().ons.len();
    assert_eq!(held_since, 1);
    let at = rig.frames();
    stop(&rig);
    rig.run(10);
    let seen = rig.seen.lock_ignore_poison();
    assert_eq!(seen.offs, vec![at], "ended on the first block after Stop");
}

fn rig_playing_until_held() -> Rig {
    let rig = rig(1024, vec![placed(FIRST, 6000)]);
    // Delivered at 4280, ends at 10 280: block 20 is in between.
    rig.run(20);
    rig
}

#[test]
fn muting_the_source_ends_the_held_note() {
    let rig = rig_playing_until_held();
    let at = rig.frames();
    rig.source.set_muted(true);
    rig.run(40);
    let seen = rig.seen.lock_ignore_poison();
    assert_eq!(seen.offs, vec![at]);
}

#[test]
fn removing_the_route_ends_the_held_note() {
    let rig = rig_playing_until_held();
    let at = rig.frames();
    rig.source.set_route_targets(Vec::new());
    rig.harness
        .publish_tracks(vec![rig.source.clone(), rig.receiver.clone()]);
    rig.run(40);
    let seen = rig.seen.lock_ignore_poison();
    assert_eq!(
        seen.offs,
        vec![at],
        "the notes are only for a routed receiver"
    );
}

#[test]
fn an_unlistened_source_and_a_cleared_pick_end_the_held_note() {
    let rig = rig_playing_until_held();
    let at = rig.frames();
    rig.source.set_note_listeners(0);
    rig.run(40);
    assert_eq!(rig.seen.lock_ignore_poison().offs, vec![at], "unlistened");

    let rig = rig_playing_until_held();
    let at = rig.frames();
    rig.vocoder.set_midi_source(None);
    rig.run(40);
    assert_eq!(rig.seen.lock_ignore_poison().offs, vec![at], "cleared");
}

/// A bypassed slot is not called; its held note ends with the first call
/// after, before anything else, and nothing queued while it was away
/// arrives.
#[test]
fn bypassing_the_slot_ends_the_held_note_at_the_next_call() {
    let rig = rig(1024, vec![placed(FIRST, 6000), placed(6000, 500)]);
    rig.run(20);
    rig.vocoder.set_bypassed(true);
    rig.run(10);
    let away = rig.frames();
    let processed = rig.seen.lock_ignore_poison().processed;
    rig.vocoder.set_bypassed(false);
    rig.run(40);
    let seen = rig.seen.lock_ignore_poison();
    assert!(processed > 0 && seen.processed > processed);
    assert_eq!(seen.offs, vec![away], "ended on the first call, once");
    assert_eq!(
        seen.ons,
        vec![FIRST + 1280],
        "the note due while away is gone"
    );
}

#[test]
fn a_slot_without_a_pick_receives_nothing() {
    let rig = rig(1024, vec![placed(FIRST, 6000)]);
    rig.vocoder.set_midi_source(None);
    rig.run(40);
    let seen = rig.seen.lock_ignore_poison();
    assert!(seen.ons.is_empty() && seen.offs.is_empty());
    assert_eq!(
        seen.audio_onset,
        Some(FIRST + 1280),
        "the audio still arrives"
    );
}

/// Delivering notes to a slot allocates and frees nothing once the
/// scratch has grown.
#[test]
fn delivering_notes_to_a_slot_allocates_nothing() {
    let rig = rig(1024, vec![placed(FIRST, 6000), placed(12_000, 3000)]);
    // The fake records into vectors: reserve them past this test.
    {
        let mut seen = rig.seen.lock_ignore_poison();
        seen.ons.reserve(16);
        seen.offs.reserve(16);
    }
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..4 {
        rig.harness.render_into(&mut scratch);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..60 {
        rig.harness.render_into(&mut scratch);
    }
    assert_eq!(counts(), before, "(allocations, frees) over 60 blocks");
    assert_eq!(
        rig.seen.lock_ignore_poison().ons.len(),
        2,
        "both notes arrived"
    );
}

/// The delay queue holds `NOTE_DELAY_CAPACITY` notes; one more is dropped
/// and counted, the queue never grows.
#[test]
fn a_full_delay_queue_drops_and_counts() {
    use crate::note_input::{NoteBlock, NoteInput, NOTE_DELAY_CAPACITY};
    let mut input = NoteInput::new();
    let dropped = AtomicU64::new(0);
    let event = |offset_frames| TapEvent {
        kind: TapKind::NoteOn,
        key: 60,
        channel: 0,
        note_id: -1,
        a: 100.0,
        b: 0.0,
        offset_frames,
        flags: 0,
    };
    let block = NoteBlock {
        source: Some(1),
        pick_epoch: 0,
        slot_late: 1_000_000,
        frame_clock: 0,
        frames: 256,
        playing: true,
        epoch: 0,
        seeked: false,
        bypassed: false,
    };
    let mut fill = |count: usize| {
        input.block(
            &block,
            &mut |_, scratch| {
                scratch.clear();
                scratch.extend((0..count).map(|i| event(i as u32 % 256)));
                true
            },
            &dropped,
        );
    };
    fill(2000);
    fill(2000);
    assert_eq!(dropped.load(Ordering::Relaxed), 0);
    fill(2000);
    assert_eq!(
        dropped.load(Ordering::Relaxed),
        (6000 - NOTE_DELAY_CAPACITY) as u64
    );
}

/// A delay queue full of expressions still takes note-ons up to the
/// capacity and every note-off, and never grows.
#[test]
fn a_delay_queue_full_of_expressions_still_takes_note_ons_and_every_note_off() {
    use crate::note_input::{
        NoteBlock, NoteInput, HELD_NOTE_SLOTS, NOTE_DELAY_CAPACITY, NOTE_RESERVE,
    };
    let mut input = NoteInput::new();
    let dropped = AtomicU64::new(0);
    let event = |kind, key: u8, offset_frames| TapEvent {
        kind,
        key,
        channel: 0,
        note_id: -1,
        a: 0.0,
        b: 0.0,
        offset_frames,
        flags: 0,
    };
    let block = NoteBlock {
        source: Some(1),
        pick_epoch: 0,
        slot_late: 1_000_000,
        frame_clock: 0,
        frames: 256,
        playing: true,
        epoch: 0,
        seeked: false,
        bypassed: false,
    };
    let mut feed = |events: Vec<TapEvent>| {
        input.block(
            &block,
            &mut |_, scratch| {
                scratch.clear();
                scratch.extend(events.iter().copied());
                true
            },
            &dropped,
        );
        dropped.load(Ordering::Relaxed)
    };
    let bend = event(TapKind::PitchBend, 0, 0);
    let mut refused = 0;
    for _ in 0..3 {
        refused = feed(vec![bend; 1500]);
    }
    assert_eq!(
        refused,
        (4500 - (NOTE_DELAY_CAPACITY - NOTE_RESERVE)) as u64,
        "expressions stop at the reserve"
    );
    let ons: Vec<_> = (0..NOTE_RESERVE)
        .map(|i| event(TapKind::NoteOn, (i % 128) as u8, 0))
        .collect();
    assert_eq!(feed(ons), refused, "the reserve took the note-ons");
    assert_eq!(feed(vec![event(TapKind::NoteOn, 1, 0)]), refused + 1);
    let offs: Vec<_> = (0..HELD_NOTE_SLOTS.min(1500))
        .map(|i| event(TapKind::NoteOff, (i % 128) as u8, 0))
        .collect();
    assert_eq!(feed(offs), refused + 1, "every note-off fit");
}
