//! An effect that takes its own track's notes ("This track": the slot's MIDI source is the
//! track it sits on) or those of a routed track: from the note log, after the track's MIDI
//! effects, on the frame their audio has behind the effects before the slot, and live keys too,
//! with the transport stopped. 120 BPM at 48 kHz, 256-frame blocks.

use super::midi_stage_tests::group_chain_tests::group_of;
use super::midi_stage_tests::{note_delay_slot, transposer, NOTE_DELAY};
use super::sync_latency_tests::{chain_track, latency_slot, slot_of};
use super::*;
use crate::effects::{Effect, EffectSlot};
use crate::instrument::TransportInfo;
use crate::live_events::{LiveEvent, LiveSource};
use crate::note_log::{TapEvent, TapKind};

const BLOCK: usize = 256;
const KEY: u8 = 60;
/// Where the clip note starts in the song (an exact fraction of a beat).
const FIRST: u64 = 3000;

/// What a slot's plugin was handed, at the engine's output frame.
#[derive(Default)]
struct Seen {
    /// `(output frame, kind, key)`.
    notes: Vec<(u64, TapKind, u8)>,
    audio_onset: Option<u64>,
}

type Shared = Arc<Mutex<Seen>>;

struct Probe {
    seen: Shared,
    pending: Vec<TapEvent>,
    block_start: u64,
}

impl Probe {
    fn slot(seen: &Shared) -> Arc<EffectSlot> {
        let probe = Probe {
            seen: seen.clone(),
            pending: Vec::with_capacity(64),
            block_start: 0,
        };
        slot_of(Box::new(probe), 0, Vec::new())
    }
}

impl Effect for Probe {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        let mut seen = self.seen.lock_ignore_poison();
        if seen.audio_onset.is_none() {
            let onset = buffer.chunks(channels).position(|f| f[0].abs() > 0.01);
            seen.audio_onset = onset.map(|f| self.block_start + f as u64);
        }
        for event in self.pending.drain(..) {
            let at = self.block_start + u64::from(event.offset_frames);
            seen.notes.push((at, event.kind, event.key));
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

fn placed(pitch: u8, start_frame: u64, length_frames: u64) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: start_frame as f32 / 24_000.0,
        length_beats: length_frames as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

fn instrument_track(id: u64, chain: Vec<Arc<EffectSlot>>) -> Arc<TrackHandle> {
    let track = chain_track(id, chain);
    track.set_instrument(Some(Box::new(NoteImpulse {
        on_frames: Vec::with_capacity(16),
    })));
    track
}

/// A track (id 1) whose chain is `latency` frames of delay and then a probe that takes the
/// track itself as its note source.
fn own_rig(latency: u32) -> (Arc<TrackHandle>, Shared, MixHarness) {
    let seen = Shared::default();
    let probe = Probe::slot(&seen);
    probe.set_live(crate::effects::SlotInput::Midi, Some(1));
    let chain = if latency > 0 {
        vec![latency_slot(latency), probe]
    } else {
        vec![probe]
    };
    let track = instrument_track(1, chain);
    track.set_note_listeners(1);
    (track.clone(), seen, MixHarness::new(vec![track]))
}

fn play(harness: &MixHarness, blocks: usize) {
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..blocks {
        harness.render_frames(BLOCK);
    }
}

#[test]
fn an_effect_hears_its_own_tracks_clip_notes_with_the_audio_they_start() {
    let (track, seen, harness) = own_rig(1024);
    track.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
    play(&harness, 60);
    let seen = seen.lock_ignore_poison();
    // The effect before the slot delays the audio 1024 frames; the note comes with it.
    assert_eq!(seen.audio_onset, Some(FIRST + 1024), "the audio");
    assert_eq!(
        seen.notes,
        vec![
            (FIRST + 1024, TapKind::NoteOn, KEY),
            (FIRST + 6000 + 1024, TapKind::NoteOff, KEY),
        ]
    );
}

#[test]
fn a_latent_midi_chain_on_the_own_track_is_allowed_for_like_the_audio_is() {
    let (track, seen, harness) = own_rig(1024);
    track.midi_effects.edit(|s| s.push(note_delay_slot()));
    track.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
    play(&harness, 60);
    let seen = seen.lock_ignore_poison();
    let late = u64::from(NOTE_DELAY) + 1024;
    assert_eq!(seen.audio_onset, Some(FIRST + late), "the audio");
    assert_eq!(seen.notes[0], (FIRST + late, TapKind::NoteOn, KEY));
    assert_eq!(seen.notes.len(), 2, "{:?}", seen.notes);
}

#[test]
fn a_group_members_own_track_effect_hears_the_groups_notes_after_the_groups_midi_chain() {
    for latency in [0, 300] {
        let seen = Shared::default();
        let probe = Probe::slot(&seen);
        probe.set_live(crate::effects::SlotInput::Midi, Some(1));
        let chain = if latency > 0 {
            vec![latency_slot(latency), probe]
        } else {
            vec![probe]
        };
        let member = instrument_track(1, chain);
        member.set_note_listeners(1);
        let group = group_of(&[&member]);
        group.midi_effects.edit(|s| s.push(note_delay_slot()));
        group.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
        let harness = MixHarness::new(vec![member, group]);
        play(&harness, 60);
        let seen = seen.lock_ignore_poison();
        // The Group's chain sends the note late, and the effect's note comes with the audio.
        let late = u64::from(NOTE_DELAY) + u64::from(latency);
        assert_eq!(
            seen.audio_onset,
            Some(FIRST + late),
            "latency {latency}: the audio"
        );
        assert_eq!(
            seen.notes[0],
            (FIRST + late, TapKind::NoteOn, KEY),
            "latency {latency}"
        );
        assert_eq!(seen.notes.len(), 2, "{:?}", seen.notes);
    }
}

#[test]
fn an_effect_hears_the_output_of_its_tracks_midi_effects_not_their_input() {
    let (track, seen, harness) = own_rig(0);
    track.midi_effects.edit(|s| s.push(transposer(2)));
    track.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
    play(&harness, 40);
    let keys: Vec<u8> = seen
        .lock_ignore_poison()
        .notes
        .iter()
        .map(|n| n.2)
        .collect();
    assert_eq!(
        keys,
        vec![KEY + 2, KEY + 2],
        "the transposed note, on and off"
    );
}

/// The frames of a live note-on on the last frame of the second block and its note-off on the
/// first frame of the third (pushed after the second block rendered), through `latency`.
fn live_expected(latency: u64) -> Vec<(u64, TapKind, u8)> {
    vec![
        (2 * BLOCK as u64 - 1 + latency, TapKind::NoteOn, KEY),
        (2 * BLOCK as u64 + latency, TapKind::NoteOff, KEY),
    ]
}

/// Plays one live key into `track` with the transport stopped.
fn play_live_key(track: &TrackHandle, harness: &MixHarness) {
    harness.render_frames(BLOCK);
    track
        .live_events
        .push_at(LiveEvent::note_on(KEY, 100, 0), u64::MAX, LiveSource::NONE);
    harness.render_frames(BLOCK);
    track
        .live_events
        .push_at(LiveEvent::note_off(KEY, 0), 1, LiveSource::NONE);
    for _ in 0..6 {
        harness.render_frames(BLOCK);
    }
}

/// The proof that dropping the open-editor override loses nothing: an effect on a stopped
/// track still gets the keys played into it, once, as the log carries them.
#[test]
fn live_keys_while_stopped_reach_an_effect_through_this_track_once() {
    for latency in [0, 300] {
        let (track, seen, harness) = own_rig(latency);
        play_live_key(&track, &harness);
        assert_eq!(
            seen.lock_ignore_poison().notes,
            live_expected(u64::from(latency)),
            "one note-on and one note-off, latency {latency}"
        );
    }
}

/// A routed track as the source (another track's keys): the way to hear a chord from a track
/// that is not the effect's own.
fn routed_run(parallel: bool, latency: u32) -> Vec<(u64, TapKind, u8)> {
    let seen = Shared::default();
    let probe = Probe::slot(&seen);
    probe.set_live(crate::effects::SlotInput::Midi, Some(1));
    let chain = if latency > 0 {
        vec![latency_slot(latency), probe]
    } else {
        vec![probe]
    };
    let source = instrument_track(1, Vec::new());
    source.set_note_listeners(1);
    let receiver = chain_track(2, chain);
    source.set_route_targets(vec![(receiver.clone(), 100.0)]);
    source.set_routes_to_master(false);
    let harness = MixHarness::new(vec![source.clone(), receiver]);
    if parallel {
        let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(2));
        harness.enable_graph_for_test(pool, 2, Some(2));
    }
    play_live_key(&source, &harness);
    let notes = seen.lock_ignore_poison().notes.clone();
    notes
}

#[test]
fn live_keys_while_stopped_reach_an_effect_through_a_routed_track() {
    for latency in [0, 300] {
        assert_eq!(
            routed_run(false, latency),
            live_expected(u64::from(latency)),
            "latency {latency}"
        );
    }
}

#[test]
fn the_serial_and_the_parallel_graph_give_an_effect_the_same_notes() {
    let (track, seen, harness) = own_rig(300);
    play_live_key(&track, &harness);
    let serial_own = seen.lock_ignore_poison().notes.clone();
    for latency in [0, 300] {
        let serial = routed_run(false, latency);
        for round in 0..20 {
            assert_eq!(routed_run(true, latency), serial, "{latency}, {round}");
        }
    }
    let (track, seen, harness) = own_rig(300);
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(2));
    harness.enable_graph_for_test(pool, 1, Some(2));
    play_live_key(&track, &harness);
    assert_eq!(seen.lock_ignore_poison().notes, serial_own);
}

#[test]
fn an_effect_with_no_pick_on_a_track_that_plays_notes_hears_nothing() {
    let (track, seen, harness) = own_rig(0);
    track
        .effects
        .with_slots(|slots| slots[0].set_live(crate::effects::SlotInput::Midi, None));
    track.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
    track.note_on(KEY + 1, 100);
    play(&harness, 40);
    let seen = seen.lock_ignore_poison();
    assert!(seen.notes.is_empty(), "{:?}", seen.notes);
    assert!(seen.audio_onset.is_some(), "the audio still arrives");
}

#[test]
fn a_track_nobody_listens_to_hands_its_own_effect_nothing() {
    let (track, seen, harness) = own_rig(0);
    track.set_note_listeners(0);
    track.set_midi_notes(vec![placed(KEY, FIRST, 6000)]);
    play(&harness, 40);
    assert!(seen.lock_ignore_poison().notes.is_empty());
}

#[test]
fn feeding_an_effect_its_own_tracks_notes_allocates_nothing() {
    let (track, seen, harness) = own_rig(300);
    track.set_midi_notes(vec![
        placed(KEY, FIRST, 6000),
        placed(KEY + 2, 12_000, 3000),
    ]);
    seen.lock_ignore_poison().notes.reserve(16);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..60 {
        harness.render_into(&mut scratch);
    }
    assert_eq!(counts(), before, "(allocations, frees) over 60 blocks");
    assert_eq!(seen.lock_ignore_poison().notes.len(), 4, "both notes came");
}
