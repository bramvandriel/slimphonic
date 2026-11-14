//! A track's MIDI effects stage (`midi_stage.rs`) inside `render_track`: the
//! notes run through the chain before the instrument and the note log hear
//! them, slots pass them through when they cannot change them, and the stage
//! costs no allocation and keeps the parallel graph equal to the serial mix.
//! 120 BPM at 48 kHz: one beat is 24 000 samples.

use super::*;
use crate::clap_host::fake_plugin::{fake_effect_sized, FakeState};
use crate::effects::{EffectSlot, NoopEffect};
use crate::note_log::{TapEvent, TapKind};
use clap_abi::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_NOTE_DIALECT_CLAP};

const BLOCK: usize = 256;

fn placed(pitch: u8, start_frame: u32, length_frames: u32) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: start_frame as f32 / 24_000.0,
        length_beats: length_frames as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
    }
}

fn slot_of(
    name: &str,
    processor: Box<dyn crate::effects::Effect>,
    controls: Vec<crate::effects::EffectControl>,
) -> Arc<EffectSlot> {
    EffectSlot::new(
        name.to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    )
}

/// The fake CLAP plugin as a MIDI effect: a note input and output, every
/// note sent back `semitones` higher. `note_output` false: it takes notes
/// but declares no output.
fn fake_midi_fx(semitones: i32, note_output: bool) -> (Arc<FakeState>, Arc<EffectSlot>) {
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        answers.push(c"clap.note-ports");
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    *state.ports_in.lock_ignore_poison() = vec![(2, CLAP_AUDIO_PORT_IS_MAIN)];
    *state.ports_out.lock_ignore_poison() = vec![(2, CLAP_AUDIO_PORT_IS_MAIN)];
    state.note_output.store(note_output, Ordering::Relaxed);
    state.echo_notes.store(true, Ordering::Relaxed);
    state.echo_transpose.store(semitones, Ordering::Relaxed);
    let (processor, controls) = fake_effect_sized(state.clone(), "Fake MIDI FX", BLOCK);
    (state, slot_of("Fake MIDI FX", processor, controls))
}

fn transposer(semitones: i32) -> Arc<EffectSlot> {
    fake_midi_fx(semitones, true).1
}

/// `(key, on, offset, live)` of every note the instrument got, in order.
type Heard = Arc<Mutex<Vec<(u8, bool, u32, bool)>>>;

struct LiveTrackingInstrument {
    heard: Heard,
}

impl Instrument for LiveTrackingInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, _: u8, _: u8, offset_frames: u32, live: bool) {
        self.heard
            .lock_ignore_poison()
            .push((note, true, offset_frames, live));
    }
    fn note_off_at(&mut self, note: u8, _: u8, _: u8, offset_frames: u32, live: bool) {
        self.heard
            .lock_ignore_poison()
            .push((note, false, offset_frames, live));
    }
    fn render(
        &mut self,
        _: &mut [f32],
        _: usize,
        _: u32,
        _: f32,
        _: f32,
        _: &crate::instrument::TransportInfo,
    ) {
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn tracked_track(id: u64) -> (Arc<TrackHandle>, Heard) {
    let heard = Heard::default();
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(LiveTrackingInstrument {
        heard: heard.clone(),
    })));
    (track, heard)
}

fn playing(tracks: Vec<Arc<TrackHandle>>) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// `(key, on, offset)` of the notes in the track's log.
fn logged(track: &TrackHandle) -> Vec<(u8, bool, u32)> {
    track
        .note_out
        .contents()
        .iter()
        .filter_map(|e| match e.kind {
            TapKind::NoteOn => Some((e.key, true, e.offset_frames)),
            TapKind::NoteOff => Some((e.key, false, e.offset_frames)),
            _ => None,
        })
        .collect()
}

fn heard(heard: &Heard) -> Vec<(u8, bool, u32)> {
    heard
        .lock_ignore_poison()
        .iter()
        .map(|&(key, on, offset, _)| (key, on, offset))
        .collect()
}

/// A level per held pitch from each note's own frame: what it plays depends
/// on which notes arrive and when, and it allocates nothing.
struct PitchTone {
    level: f32,
    changes: [(u32, f32); 64],
    count: usize,
}

impl PitchTone {
    fn new() -> Self {
        Self {
            level: 0.0,
            changes: [(0, 0.0); 64],
            count: 0,
        }
    }

    fn change(&mut self, at: u32, level: f32) {
        if self.count < self.changes.len() {
            self.changes[self.count] = (at, level);
            self.count += 1;
        }
    }
}

impl Instrument for PitchTone {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, _: u8, _: u8, offset_frames: u32, _: bool) {
        self.change(offset_frames, note as f32 / 128.0);
    }
    fn note_off_at(&mut self, _: u8, _: u8, _: u8, offset_frames: u32, _: bool) {
        self.change(offset_frames, 0.0);
    }
    fn render(
        &mut self,
        output: &mut [f32],
        channels: usize,
        _: u32,
        _: f32,
        _: f32,
        _: &crate::instrument::TransportInfo,
    ) {
        let channels = channels.max(1);
        let frames = output.len() / channels;
        let mut from = 0;
        for i in 0..=self.count {
            let (at, next) = if i < self.count {
                let (at, level) = self.changes[i];
                ((at as usize).clamp(from, frames), level)
            } else {
                (frames, self.level)
            };
            for sample in &mut output[from * channels..at * channels] {
                *sample += self.level;
            }
            from = at;
            self.level = next;
        }
        self.count = 0;
    }
    fn reset(&mut self) {
        self.level = 0.0;
        self.count = 0;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// One track playing notes through `chain` (each slot built fresh), with a
/// listener, into a harness of its own.
fn tone_track(id: u64, notes: Vec<PlacedMidiNote>, chain: &[Arc<EffectSlot>]) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(PitchTone::new())));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    track.set_note_listeners(1);
    track.set_midi_notes(notes);
    track
        .midi_effects
        .edit(|slots| slots.extend(chain.iter().cloned()));
    track
}

#[test]
fn a_track_with_an_empty_or_a_switched_off_midi_chain_renders_bit_identically_to_one_without() {
    let notes = || vec![placed(60, 100, 300), placed(67, 500, 200)];
    let render = |chain: &[Arc<EffectSlot>], off: bool| {
        let track = tone_track(1, notes(), chain);
        track.midi_effects.set_enabled(!off);
        track.note_on(64, 90);
        let harness = playing(vec![track.clone()]);
        let mut blocks = Vec::new();
        for _ in 0..4 {
            blocks.push((harness.render_block(), logged(&track)));
        }
        blocks
    };
    let without = render(&[], false);
    assert!(without.iter().any(|(out, _)| out.iter().any(|s| *s != 0.0)));
    assert_eq!(render(&[], false), without, "an empty chain");
    assert_eq!(
        render(&[transposer(12)], true),
        without,
        "a chain switched off"
    );
}

#[test]
fn one_transposing_slot_plays_the_transposed_notes_at_the_written_offsets_and_not_the_written_ones()
{
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![track]).render_block();
    assert_eq!(heard(&notes), [(72, true, 100), (72, false, 180)]);
}

#[test]
fn two_slots_apply_in_order() {
    let (first_state, first) = fake_midi_fx(12, true);
    let (second_state, second) = fake_midi_fx(7, true);
    first_state.record_events.store(true, Ordering::Relaxed);
    second_state.record_events.store(true, Ordering::Relaxed);
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.extend([first, second]));
    playing(vec![track]).render_block();
    let keys = |state: &FakeState| {
        state
            .events_seen
            .lock_ignore_poison()
            .iter()
            .map(|e| e.key)
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&first_state), [60, 60]);
    assert_eq!(keys(&second_state), [72, 72], "the first slot's output");
    assert_eq!(heard(&notes), [(79, true, 100), (79, false, 180)]);
}

#[test]
fn a_bypassed_slot_a_missing_slot_and_a_slot_without_a_note_output_each_pass_the_notes_through() {
    let bypassed = transposer(12);
    bypassed.set_bypassed(true);
    let missing = slot_of("Missing", Box::new(NoopEffect), Vec::new());
    let (silent_state, silent) = fake_midi_fx(12, false);
    let loaded = silent_state.processes.load(Ordering::SeqCst);
    for (what, slot) in [
        ("bypassed", bypassed),
        ("missing", missing),
        ("without a note output", silent),
    ] {
        let (track, notes) = tracked_track(1);
        track.set_midi_notes(vec![placed(60, 100, 80)]);
        // A transposer after it shows the notes went on down the chain.
        track.midi_effects.edit(|s| s.extend([slot, transposer(1)]));
        playing(vec![track]).render_block();
        assert_eq!(heard(&notes), [(61, true, 100), (61, false, 180)], "{what}");
    }
    assert_eq!(
        silent_state.processes.load(Ordering::SeqCst),
        loaded,
        "a slot without a note output is not called"
    );
}

#[test]
fn a_slot_whose_lock_is_held_elsewhere_passes_the_notes_through_and_counts_one_lost_effect_lock() {
    let slot = transposer(12);
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(slot.clone()));
    let harness = playing(vec![track]);
    {
        let _busy = slot.processor.lock_for_test();
        harness.render_block();
    }
    assert_eq!(heard(&notes), [(60, true, 100), (60, false, 180)]);
    assert_eq!(harness.dropouts.lost_effect_lock.load(Ordering::Relaxed), 1);
}

#[test]
fn events_flagged_bypass_skip_the_chain_reach_the_instrument_and_merge_in_time_order_with_its_output(
) {
    let chain = EffectChain::with_role(crate::effects::EffectRole::Midi);
    chain.edit(|s| s.push(transposer(12)));
    let mut scratch = midi_stage::MidiStageScratch::new();
    let event = |kind, key, offset| TapEvent::new(kind, key, 0, 100.0, offset);
    scratch.collected_mut().extend([
        event(TapKind::NoteOn, 60, 10),
        event(TapKind::NoteOn, 62, 20).with_flag(TapEvent::BYPASS),
        event(TapKind::NoteOff, 60, 30),
        event(TapKind::NoteOff, 62, 30).with_flag(TapEvent::BYPASS),
    ]);
    let heard_by = Heard::default();
    let mut instrument = LiveTrackingInstrument {
        heard: heard_by.clone(),
    };
    let mut log = Vec::with_capacity(crate::note_log::NOTE_LOG_ROOM);
    let transport = crate::instrument::TransportInfo::default();
    let block = midi_stage::StageBlock {
        chain: crate::effects::ChainBlock {
            frames: BLOCK,
            sample_rate: 48_000,
            map: &FLAT_120,
            transport: &transport,
            playhead_samples: 0,
            lateness: crate::effects::InputLateness::NONE,
        },
        channels: 2,
        panic_generation: 0,
    };
    let dropouts = DropoutCounters::default();
    crate::lock::as_audio_thread(|| {
        midi_stage::process_collected(
            &chain,
            &mut scratch,
            Some(&mut instrument),
            Some(&mut log),
            &block,
            &dropouts,
        )
    });
    let expected = [
        (72, true, 10),
        (62, true, 20),
        (72, false, 30),
        (62, false, 30),
    ];
    assert_eq!(heard(&heard_by), expected);
    let in_log: Vec<_> = log
        .iter()
        .map(|e| (e.key, e.kind == TapKind::NoteOn, e.offset_frames))
        .collect();
    assert_eq!(in_log, expected, "the log holds the same merge");
}

#[test]
fn live_keys_go_through_the_chain_and_are_replayed_as_live_and_clip_notes_as_not_live() {
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    track.note_on(64, 90);
    playing(vec![track]).render_block();
    let heard = notes.lock_ignore_poison().clone();
    let live: Vec<_> = heard
        .iter()
        .map(|&(key, on, _, live)| (key, on, live))
        .collect();
    assert_eq!(
        live,
        [(76, true, true), (72, true, false), (72, false, false)]
    );
}

#[test]
fn on_a_missed_instrument_lock_the_live_keys_stay_queued_and_the_log_still_gets_the_chains_output()
{
    let (track, notes) = tracked_track(1);
    track.set_note_listeners(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    track.note_on(64, 90);
    let harness = playing(vec![track.clone()]);
    {
        let _busy = track.instrument_mutex_for_test().lock_for_test();
        harness.render_block();
    }
    assert_eq!(
        harness
            .dropouts
            .lost_instrument_lock
            .load(Ordering::Relaxed),
        1
    );
    assert_eq!(logged(&track), [(72, true, 100), (72, false, 180)]);
    assert!(heard(&notes).is_empty());
    harness.render_block();
    let heard = notes.lock_ignore_poison().clone();
    assert_eq!(
        heard
            .iter()
            .map(|&(k, on, _, live)| (k, on, live))
            .collect::<Vec<_>>(),
        [(76, true, true)],
        "the queued key, through the chain, the next block"
    );
}

#[test]
fn a_track_without_an_instrument_logs_its_notes_after_the_midi_chain() {
    let track = TrackHandle::new(1);
    track.set_note_listeners(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![track.clone()]).render_block();
    assert_eq!(logged(&track), [(72, true, 100), (72, false, 180)]);
}

#[test]
fn a_frozen_track_with_a_listener_logs_its_notes_after_the_midi_chain_and_plays_none() {
    let (track, notes) = tracked_track(1);
    track.set_note_listeners(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let frames = 4 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.25; frames * 2],
        frames,
    });
    track.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    playing(vec![track.clone()]).render_block();
    assert_eq!(logged(&track), [(72, true, 100), (72, false, 180)]);
    assert!(heard(&notes).is_empty());
}

#[test]
fn a_muted_track_runs_the_idle_housekeeping_and_no_stage() {
    let (state, slot) = fake_midi_fx(12, true);
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    track.midi_effects.edit(|s| s.push(slot.clone()));
    track.set_muted(true);
    let harness = playing(vec![track]);
    let (flushes, processes) = (
        state.flushes.load(Ordering::SeqCst),
        state.processes.load(Ordering::SeqCst),
    );
    for block in 0..3 {
        // An edit per block, which only idle_block delivers on a muted track.
        slot.controls[0]
            .value
            .set(if block % 2 == 0 { 0.25 } else { 0.75 });
        harness.render_block();
    }
    assert_eq!(
        state.processes.load(Ordering::SeqCst),
        processes,
        "no stage"
    );
    assert!(
        state.flushes.load(Ordering::SeqCst) >= flushes + 3,
        "idle_block every block"
    );
    assert!(heard(&notes).is_empty());
}

#[test]
fn the_midi_effects_stage_allocates_nothing_over_many_blocks_with_notes() {
    // A note in every block, on a track with an instrument and a listener,
    // through two slots.
    let notes = (0..300)
        .map(|b| placed(40 + (b % 40) as u8, (b * BLOCK + 10) as u32, 100))
        .collect();
    let track = tone_track(1, notes, &[transposer(12), transposer(-5)]);
    let harness = playing(vec![track.clone()]);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..200 {
        if block % 50 == 0 {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
    assert!(
        logged(&track).iter().any(|&(key, _, _)| key >= 47),
        "the notes did go through the chain"
    );
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_midi_chains_on_several_tracks() {
    let build = |seed: u64| {
        let tracks: Vec<_> = (0..5u64)
            .map(|i| {
                let notes = (0..12)
                    .map(|n| {
                        let pitch = 36 + ((seed * 7 + i * 5 + n * 3) % 48) as u8;
                        placed(pitch, (n * 97 + i * 31) as u32 % 600, 60 + (n * 13) as u32)
                    })
                    .collect();
                let chain: Vec<_> = (0..(seed + i) % 3)
                    .map(|s| transposer((seed + i + s) as i32 % 7 - 3))
                    .collect();
                let track = tone_track(i + 1, notes, &chain);
                track.set_output_gain(50.0 + 10.0 * i as f32);
                track
            })
            .collect();
        tracks[0].set_route_targets(vec![(tracks[3].clone(), 70.0)]);
        tracks[1].set_route_targets(vec![(tracks[3].clone(), 90.0)]);
        playing(tracks)
    };
    let digest = |harness: &MixHarness| {
        let mut out = Vec::new();
        for _ in 0..10 {
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..12 {
        let serial = digest(&build(seed));
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let harness = build(seed);
            harness.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&harness), serial, "seed {seed} k {k}");
        }
    }
}
