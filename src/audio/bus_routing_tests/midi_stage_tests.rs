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

pub(super) fn placed(pitch: u8, start_frame: u32, length_frames: u32) -> PlacedMidiNote {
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

/// `placed`, its clip's "MIDI effects" box off.
fn bypassing(pitch: u8, start_frame: u32, length_frames: u32) -> PlacedMidiNote {
    PlacedMidiNote {
        bypass: true,
        ..placed(pitch, start_frame, length_frames)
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
    fake_midi_fx_out(semitones, note_output, 2)
}

/// `fake_midi_fx` with an audio output port of `out_channels`.
fn fake_midi_fx_out(
    semitones: i32,
    note_output: bool,
    out_channels: u32,
) -> (Arc<FakeState>, Arc<EffectSlot>) {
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
    *state.ports_out.lock_ignore_poison() = vec![(out_channels, CLAP_AUDIO_PORT_IS_MAIN)];
    state.note_output.store(note_output, Ordering::Relaxed);
    state.echo_notes.store(true, Ordering::Relaxed);
    state.echo_transpose.store(semitones, Ordering::Relaxed);
    let (processor, controls) = fake_effect_sized(state.clone(), "Fake MIDI FX", BLOCK);
    (state, slot_of("Fake MIDI FX", processor, controls))
}

pub(super) fn transposer(semitones: i32) -> Arc<EffectSlot> {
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

pub(super) fn playing(tracks: Vec<Arc<TrackHandle>>) -> MixHarness {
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
pub(super) fn tone_track(
    id: u64,
    notes: Vec<PlacedMidiNote>,
    chain: &[Arc<EffectSlot>],
) -> Arc<TrackHandle> {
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
        held: &midi_stage::StageKeys::new(),
        seeked: false,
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
    // Every third note bypasses the chain.
    let notes = (0..300usize)
        .map(|b| PlacedMidiNote {
            bypass: b.is_multiple_of(3),
            ..placed(40 + (b % 40) as u8, (b * BLOCK + 10) as u32, 100)
        })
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
                        PlacedMidiNote {
                            bypass: (seed + n).is_multiple_of(3),
                            ..placed(pitch, (n * 97 + i * 31) as u32 % 600, 60 + (n * 13) as u32)
                        }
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
        (playing(tracks.clone()), tracks)
    };
    // Halfway, every chain is switched off with notes held: the force-ends land alike.
    let digest = |(harness, tracks): &(MixHarness, Vec<Arc<TrackHandle>>)| {
        let mut out = Vec::new();
        for block in 0..10 {
            if block == 5 {
                tracks
                    .iter()
                    .for_each(|t| t.midi_effects.set_enabled(false));
            }
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..12 {
        let serial = digest(&build(seed));
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = build(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig), serial, "seed {seed} k {k}");
        }
    }
}

/// The keys the instrument still sounds after what it `heard`.
fn sounding(heard: &Heard) -> Vec<u8> {
    let mut keys = std::collections::BTreeSet::new();
    for &(key, on, _, _) in heard.lock_ignore_poison().iter() {
        if on {
            keys.insert(key);
        } else {
            keys.remove(&key);
        }
    }
    keys.into_iter().collect()
}

/// A track holding the written 60 as 72 through a transposer (the second
/// slot a pass-through, so removing the first leaves a running chain), one
/// block in, with the harness and the transposer's plugin.
fn holding_72() -> (
    Arc<TrackHandle>,
    Heard,
    MixHarness,
    Arc<EffectSlot>,
    Arc<FakeState>,
) {
    let (state, slot) = fake_midi_fx(12, true);
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 24_000)]);
    let missing = slot_of("Missing", Box::new(NoopEffect), Vec::new());
    track
        .midi_effects
        .edit(|s| s.extend([slot.clone(), missing]));
    let harness = playing(vec![track.clone()]);
    harness.render_block();
    assert_eq!(heard(&notes), [(72, true, 100)]);
    (track, notes, harness, slot, state)
}

#[test]
fn a_transposed_note_held_when_its_plugin_stops_being_called_or_is_reset_gets_its_off_on_the_transposed_key(
) {
    type Action = fn(&TrackHandle, &MixHarness, &EffectSlot, &FakeState);
    let actions: [(&str, Action); 8] = [
        ("chain switched off", |track, _, _, _| {
            track.midi_effects.set_enabled(false)
        }),
        ("slot bypassed", |_, _, slot, _| slot.set_bypassed(true)),
        ("slot removed", |track, _, slot, _| {
            track.midi_effects.edit(|s| s.retain(|x| x.id != slot.id))
        }),
        ("plugin restarted", |_, _, slot, state| {
            state.request_restart();
            assert!(slot.service_restart(None).is_some());
        }),
        ("Stop", |_, harness, _, _| {
            harness.playing.store(false, Ordering::Relaxed);
            harness.reset_generation.fetch_add(1, Ordering::Release);
        }),
        ("mute", |track, _, _, _| track.set_muted(true)),
        ("panic", |_, harness, _, _| {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }),
        ("freeze", |track, _, _, _| {
            let frames = 4 * BLOCK;
            let buffer = Arc::new(AudioBuffer {
                samples: vec![0.25; frames * 2],
                frames,
            });
            track.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
        }),
    ];
    for (what, action) in actions {
        let (track, notes, harness, slot, state) = holding_72();
        action(&track, &harness, &slot, &state);
        harness.render_block();
        harness.render_block();
        let offs: Vec<_> = heard(&notes)
            .into_iter()
            .filter(|&(key, on, _)| key == 72 && !on)
            .collect();
        assert_eq!(offs, [(72, false, 0)], "{what}: one forced off at frame 0");
        // A panic leaves the transport playing, so the scheduler chases the written note
        // again: a new 72 the stage holds, and will end, like any other.
        let chased = what == "panic";
        let expected: &[u8] = if chased { &[72] } else { &[] };
        assert_eq!(sounding(&notes), expected, "{what}: nothing hangs");
        assert_eq!(track.midi_held.chain_holds(0, 72), chased, "{what}");
    }
}

#[test]
fn an_instrument_swap_forgets_the_held_keys_and_the_written_off_later_passes_to_the_new_one() {
    let (track, old) = tracked_track(1);
    track.set_midi_notes(vec![placed(60, 100, 2 * BLOCK as u32)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![track.clone()]);
    harness.render_block();
    assert!(track.midi_held.chain_holds(0, 72));
    let new = Heard::default();
    track.set_instrument(Some(Box::new(LiveTrackingInstrument {
        heard: new.clone(),
    })));
    harness.render_block();
    assert!(
        heard(&new).is_empty(),
        "no forced off to an instrument that holds nothing"
    );
    assert!(!track.midi_held.chain_holds(0, 72));
    harness.render_block();
    assert_eq!(
        heard(&new),
        [(72, false, 100)],
        "the written off, through the chain"
    );
    assert_eq!(heard(&old), [(72, true, 100)]);
}

/// Runs `events` through an empty MIDI chain (which passes them through)
/// with `held`, and returns what the instrument heard.
fn through_the_stage(held: &midi_stage::StageKeys, events: &[TapEvent]) -> Vec<(u8, bool, u32)> {
    let chain = EffectChain::with_role(crate::effects::EffectRole::Midi);
    let mut scratch = midi_stage::MidiStageScratch::new();
    scratch.collected_mut().extend_from_slice(events);
    let heard_by = Heard::default();
    let mut instrument = LiveTrackingInstrument {
        heard: heard_by.clone(),
    };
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
        held,
        seeked: false,
    };
    crate::lock::as_audio_thread(|| {
        midi_stage::process_collected(
            &chain,
            &mut scratch,
            Some(&mut instrument),
            None,
            &block,
            &DropoutCounters::default(),
        )
    });
    heard(&heard_by)
}

fn note(kind: TapKind, offset: u32, bypass: bool) -> TapEvent {
    let event = TapEvent::new(kind, 60, 0, 100.0, offset);
    if bypass {
        event.with_flag(TapEvent::BYPASS)
    } else {
        event
    }
}

#[test]
fn an_arpeggiator_like_on_on_off_on_one_key_reaches_the_instrument_as_sent() {
    let held = midi_stage::StageKeys::new();
    let events = [
        note(TapKind::NoteOn, 10, false),
        note(TapKind::NoteOn, 20, false),
        note(TapKind::NoteOff, 30, false),
    ];
    assert_eq!(
        through_the_stage(&held, &events),
        [(60, true, 10), (60, true, 20), (60, false, 30)]
    );
}

#[test]
fn a_chain_note_and_a_bypassing_note_on_one_key_end_at_the_second_off_in_either_order() {
    for chain_off_first in [true, false] {
        let held = midi_stage::StageKeys::new();
        let events = [
            note(TapKind::NoteOn, 0, false),
            note(TapKind::NoteOn, 5, true),
            note(TapKind::NoteOff, 10, !chain_off_first),
            note(TapKind::NoteOff, 20, chain_off_first),
        ];
        assert_eq!(
            through_the_stage(&held, &events),
            [(60, true, 0), (60, true, 5), (60, false, 20)],
            "chain off first: {chain_off_first}"
        );
    }
}

#[test]
fn an_off_for_a_key_nothing_holds_passes_on_either_path() {
    let held = midi_stage::StageKeys::new();
    let events = [
        note(TapKind::NoteOff, 10, false),
        note(TapKind::NoteOff, 20, true),
    ];
    assert_eq!(
        through_the_stage(&held, &events),
        [(60, false, 10), (60, false, 20)]
    );
}

#[test]
fn a_forget_after_an_instrument_swap_keeps_a_stale_key_from_swallowing_a_later_off() {
    let held = midi_stage::StageKeys::new();
    through_the_stage(
        &held,
        &[
            note(TapKind::NoteOn, 0, false),
            note(TapKind::NoteOn, 5, true),
        ],
    );
    held.request_forget();
    assert_eq!(held.service(None, None), 0);
    assert_eq!(
        through_the_stage(&held, &[note(TapKind::NoteOff, 10, true)]),
        [(60, false, 10)]
    );
}

#[test]
fn nothing_is_forced_at_a_loop_wrap_or_a_seek_while_a_live_key_is_held_across_it() {
    let (track, notes) = tracked_track(1);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![track.clone()]);
    harness.song_end_beats.set(16.0);
    harness.loop_range.store(0.0, 0.05);
    track.note_on(64, 90);
    let start = harness.playhead_samples.load(Ordering::Relaxed);
    let mut wrapped = false;
    for _ in 0..12 {
        let before = harness.playhead_samples.load(Ordering::Relaxed);
        harness.render_block();
        wrapped |= harness.playhead_samples.load(Ordering::Relaxed) < before + BLOCK as u64;
    }
    assert!(wrapped, "the loop wrapped (from {start})");
    harness.post_seek(0.02);
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(sounding(&notes), [76], "the live key sounds on");
    assert!(heard(&notes).iter().all(|&(_, on, _)| on), "no off at all");
    assert!(track.midi_held.chain_holds(0, 76));
}

#[test]
fn a_force_end_due_while_the_instrument_lock_is_missed_is_sent_in_the_next_block_that_has_it() {
    let (track, notes, harness, _, _) = holding_72();
    track.midi_effects.set_enabled(false);
    {
        let _busy = track.instrument_mutex_for_test().lock_for_test();
        harness.render_block();
    }
    assert_eq!(
        heard(&notes),
        [(72, true, 100)],
        "nothing while the lock is held"
    );
    assert!(
        track.midi_held.chain_holds(0, 72),
        "the bit stays meanwhile"
    );
    harness.render_block();
    assert_eq!(heard(&notes), [(72, true, 100), (72, false, 0)]);
}

#[test]
fn the_note_log_gets_the_forced_offs_when_a_listener_is_there() {
    let (track, _, harness, slot, _) = holding_72();
    track.set_note_listeners(1);
    slot.set_bypassed(true);
    harness.render_block();
    assert_eq!(logged(&track), [(72, false, 0)]);
}

#[test]
fn the_stage_allocates_nothing_while_it_holds_and_force_ends_notes() {
    // Long notes held through bypass toggles, a mute and a chain switch-off.
    let notes = (0..40)
        .map(|b| placed(40 + b as u8, (b * 5 * BLOCK + 10) as u32, 4 * BLOCK as u32))
        .collect();
    let slot = transposer(12);
    let track = tone_track(1, notes, &[slot.clone(), transposer(-5)]);
    let harness = playing(vec![track.clone()]);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..150 {
        match block % 30 {
            3 => slot.set_bypassed(true),
            9 => slot.set_bypassed(false),
            15 => track.set_muted(true),
            18 => track.set_muted(false),
            21 => track.midi_effects.set_enabled(false),
            27 => track.midi_effects.set_enabled(true),
            _ => {}
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 150 blocks");
}

/// How late `NoteDelay` sends what it is handed.
pub(super) const NOTE_DELAY: u32 = 64;

/// A MIDI effect that sends each note it is handed `NOTE_DELAY` frames later, across blocks:
/// a look-ahead arpeggiator's shape. Its slot reports that as latency (`note_delay_slot`).
#[derive(Default)]
struct NoteDelay {
    pending: Vec<TapEvent>,
    due: Vec<TapEvent>,
}

impl crate::effects::Effect for NoteDelay {
    fn set_notes(&mut self, notes: &[TapEvent]) {
        for note in notes {
            let mut later = *note;
            later.offset_frames += NOTE_DELAY;
            self.pending.push(later);
        }
    }
    fn process(&mut self, buffer: &mut [f32], channels: usize, _: u32) {
        let frames = (buffer.len() / channels.max(1)) as u32;
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].offset_frames < frames {
                self.due.push(self.pending.remove(i));
            } else {
                self.pending[i].offset_frames -= frames;
                i += 1;
            }
        }
    }
    fn take_notes(&mut self, out: &mut crate::note_log::NoteList) {
        for note in self.due.drain(..) {
            out.push(note);
        }
    }
    fn has_note_output(&self) -> bool {
        true
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

pub(super) fn note_delay_slot() -> Arc<EffectSlot> {
    let slot = slot_of("Note delay", Box::new(NoteDelay::default()), Vec::new());
    slot.latency.store(NOTE_DELAY, Ordering::Relaxed);
    slot
}

#[test]
fn a_midi_chain_slot_reporting_64_samples_raises_the_tracks_own_latency_by_64_and_by_none_while_frozen(
) {
    let track = tone_track(1, Vec::new(), &[]);
    track.instrument_latency.store(10, Ordering::Relaxed);
    let harness = playing(vec![track.clone()]);
    harness.render_block();
    assert_eq!(track.own_latency(), 10);
    track
        .midi_effects
        .edit(|slots| slots.push(note_delay_slot()));
    assert_eq!(track.own_latency(), 10 + 64);
    for tap in [TapPoint::Dry, TapPoint::Wet] {
        let frames = 4 * BLOCK;
        let buffer = Arc::new(AudioBuffer {
            samples: vec![0.0; frames * 2],
            frames,
        });
        track.set_frozen(Some(FrozenAudio::new(buffer, 0, tap)));
        harness.render_block();
        assert_eq!(track.own_latency(), 0, "{tap:?}: the file holds the delay");
    }
    track.set_frozen(None);
    harness.render_block();
    assert_eq!(track.own_latency(), 10 + 64);
}

/// The first frame channel 0 of `output` sounds.
fn onset(output: &[f32]) -> Option<usize> {
    output.chunks(2).position(|frame| frame[0].abs() > 1e-6)
}

/// Two tracks play the same note at frame 100, one through a MIDI effect that delays it 64
/// frames and says so: each, heard alone, starts at frame 164 at the mix.
#[test]
fn a_track_behind_a_latent_midi_effect_stays_sample_aligned_with_one_without() {
    let arrival = |audible: u64| {
        let late = tone_track(1, vec![placed(60, 100, 2000)], &[note_delay_slot()]);
        let plain = tone_track(2, vec![placed(60, 100, 2000)], &[]);
        for track in [&late, &plain] {
            track.set_muted(track.id() != audible);
        }
        let harness = playing(vec![late, plain]);
        onset(&harness.render_block())
    };
    assert_eq!(arrival(1), Some(100 + 64), "through the MIDI effect");
    assert_eq!(arrival(2), Some(100 + 64), "compensated to match");
}

/// While muted the chain is not called, so the offs of the keys it was handed never reach it:
/// it is reset before the unmute's first block, never while muted, and nothing stale plays.
#[test]
fn after_mute_and_unmute_the_midi_chains_plugin_is_reset_before_it_processes_again() {
    let (track, notes, harness, _slot, state) = holding_72();
    let resets = state.resets.load(Ordering::Relaxed);
    track.set_muted(true);
    harness.render_block();
    harness.render_block();
    assert_eq!(
        state.resets.load(Ordering::Relaxed),
        resets,
        "not called while muted"
    );
    notes.lock_ignore_poison().clear();
    let processes = state.processes.load(Ordering::Relaxed);
    track.set_muted(false);
    harness.render_block();
    assert_eq!(
        state.resets.load(Ordering::Relaxed),
        resets + 1,
        "reset once"
    );
    assert_eq!(state.processes.load(Ordering::Relaxed), processes + 1);
    assert_eq!(
        heard(&notes),
        [(60, false, 0), (72, true, 0)],
        "the reset, then the clip note still under the playhead, through the chain"
    );
    harness.render_block();
    assert_eq!(
        state.resets.load(Ordering::Relaxed),
        resets + 1,
        "and only once"
    );
}

// ---- Notes that bypass the MIDI effects (a clip whose "MIDI effects" box is off) ----

#[test]
fn a_bypassing_placed_note_reaches_the_instrument_untransposed_while_the_next_note_is_transposed() {
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![bypassing(60, 100, 80), placed(62, 200, 40)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![track]).render_block();
    assert_eq!(
        heard(&notes),
        [
            (60, true, 100),
            (60, false, 180),
            (74, true, 200),
            (74, false, 240)
        ]
    );
}

#[test]
fn a_bypassing_notes_off_blocks_later_also_bypasses_and_nothing_hangs() {
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![bypassing(60, 100, 3 * BLOCK as u32)]);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![track.clone()]);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(heard(&notes), [(60, true, 100), (60, false, 100)]);
    assert!(sounding(&notes).is_empty());
    assert!(!track.midi_held.chain_holds(0, 72));
}

#[test]
fn a_bypassing_and_a_chain_note_overlapping_on_one_pitch_each_end_on_their_own_key_in_either_order()
{
    // The first runs from frame 0 to 300, the second from 280 (in the second block) to 380.
    for first_bypasses in [true, false] {
        let first = PlacedMidiNote {
            bypass: first_bypasses,
            ..placed(60, 0, 300)
        };
        let second = PlacedMidiNote {
            bypass: !first_bypasses,
            ..placed(60, 280, 100)
        };
        let (track, notes) = tracked_track(1);
        track.set_midi_notes(vec![first, second]);
        track.midi_effects.edit(|s| s.push(transposer(12)));
        let harness = playing(vec![track]);
        for _ in 0..3 {
            harness.render_block();
        }
        // At one frame the chain's output comes first.
        let expected = if first_bypasses {
            [
                (60, true, 0),
                (72, true, 24),
                (60, false, 24),
                (72, false, 124),
            ]
        } else {
            [
                (72, true, 0),
                (72, false, 24),
                (60, true, 24),
                (60, false, 124),
            ]
        };
        assert_eq!(heard(&notes), expected, "first bypasses: {first_bypasses}");
        assert!(
            sounding(&notes).is_empty(),
            "first bypasses: {first_bypasses}"
        );
    }
}

#[test]
fn a_loop_wrap_a_seek_and_stop_end_a_bypassing_note_on_its_written_key() {
    type Action = fn(&MixHarness);
    let actions: [(&str, Action); 3] = [
        ("loop wrap", |harness| {
            harness.song_end_beats.set(16.0);
            harness.loop_range.store(0.0, 0.05);
        }),
        ("seek", |harness| harness.post_seek(2.0)),
        ("Stop", |harness| {
            harness.playing.store(false, Ordering::Relaxed);
            harness.reset_generation.fetch_add(1, Ordering::Release);
        }),
    ];
    for (what, action) in actions {
        let (track, notes) = tracked_track(1);
        // From frame 100 for a beat: held across every block below.
        track.set_midi_notes(vec![bypassing(60, 100, 24_000)]);
        track.midi_effects.edit(|s| s.push(transposer(12)));
        let harness = playing(vec![track]);
        harness.render_block();
        action(&harness);
        for _ in 0..6 {
            harness.render_block();
        }
        let heard = heard(&notes);
        assert!(
            heard.iter().any(|&(key, on, _)| key == 60 && !on),
            "{what}: ended: {heard:?}"
        );
        assert!(
            heard.iter().all(|&(key, _, _)| key == 60),
            "{what}: only the written key: {heard:?}"
        );
        if what != "loop wrap" {
            assert!(sounding(&notes).is_empty(), "{what}: nothing hangs");
        }
    }
}

#[test]
fn without_a_midi_chain_a_bypassing_note_renders_bit_identically_to_one_that_follows() {
    let render = |bypass: bool| {
        let notes = vec![
            PlacedMidiNote {
                bypass,
                ..placed(60, 100, 300)
            },
            placed(67, 500, 200),
        ];
        let track = tone_track(1, notes, &[]);
        let harness = playing(vec![track.clone()]);
        (0..4)
            .map(|_| (harness.render_block(), logged(&track)))
            .collect::<Vec<_>>()
    };
    let follows = render(false);
    assert!(follows.iter().any(|(out, _)| out.iter().any(|s| *s != 0.0)));
    assert_eq!(render(true), follows);
}

#[test]
fn a_live_note_of_a_clip_played_alone_that_bypasses_skips_the_chain_while_a_key_held_with_it_goes_through(
) {
    let (track, notes) = tracked_track(1);
    track.set_note_listeners(1);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let alone = crate::live_events::LiveSource::clip_alone(true);
    track.push_live(crate::live_events::LiveEvent::note_on(60, 100, 0), alone);
    track.push_live(
        crate::live_events::LiveEvent::note_expression(
            60,
            0,
            crate::midi_clip::NoteExpressionKind::Pan,
            0.25,
        ),
        alone,
    );
    // A computer key, held at the same time.
    track.note_on(64, 90);
    let harness = playing(vec![track.clone()]);
    harness.render_block();
    let keys: Vec<_> = heard(&notes)
        .iter()
        .map(|&(key, on, _)| (key, on))
        .collect();
    // At one frame the chain's output comes first.
    assert_eq!(keys, [(76, true), (60, true)]);
    let pan = track
        .note_out
        .contents()
        .iter()
        .find(|e| matches!(e.kind, TapKind::Expression(_)))
        .copied()
        .expect("the expression is logged");
    assert_eq!(
        (pan.key, pan.is_bypass()),
        (60, true),
        "the expression bypasses with its note"
    );
    track.push_live(
        crate::live_events::LiveEvent::note_off_velocity(60, 64, 0),
        alone,
    );
    track.note_off(64);
    harness.render_block();
    assert!(
        sounding(&notes).is_empty(),
        "each off on its own key: {:?}",
        heard(&notes)
    );
}

// ---- Notes around a latent MIDI chain wait as long as the notes through it ----

/// A transposing slot that reports `latency` frames but delays nothing: the chain's latency
/// without a plugin that allocates.
fn latent_transposer(semitones: i32, latency: u32) -> Arc<EffectSlot> {
    let slot = transposer(semitones);
    slot.latency.store(latency, Ordering::Relaxed);
    slot
}

/// Every note `heard` got since the last call, `(key, on, song frame)`, given the block it was
/// rendered in; empties it.
fn take_heard(heard: &Heard, block: usize) -> Vec<(u8, bool, usize)> {
    heard
        .lock_ignore_poison()
        .drain(..)
        .map(|(key, on, offset, _)| (key, on, block * BLOCK + offset as usize))
        .collect()
}

#[test]
fn a_bypassing_clip_behind_a_chain_delaying_64_frames_starts_with_a_clip_through_it_and_with_a_track_without_a_chain(
) {
    let arrival = |audible: u64| {
        let bypassed = tone_track(1, vec![bypassing(60, 100, 2000)], &[note_delay_slot()]);
        let through = tone_track(2, vec![placed(60, 100, 2000)], &[note_delay_slot()]);
        let plain = tone_track(3, vec![placed(60, 100, 2000)], &[]);
        for track in [&bypassed, &through, &plain] {
            track.set_muted(track.id() != audible);
        }
        let harness = playing(vec![bypassed, through, plain]);
        onset(&harness.render_block())
    };
    assert_eq!(arrival(1), Some(100 + 64), "around the MIDI effect");
    assert_eq!(arrival(2), Some(100 + 64), "through the MIDI effect");
    assert_eq!(arrival(3), Some(100 + 64), "compensated to match");
}

#[test]
fn a_bypassing_notes_off_behind_a_latent_chain_is_delayed_alike_so_its_length_is_kept() {
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![bypassing(60, 100, 50), placed(62, 100, 50)]);
    track.midi_effects.edit(|s| s.push(note_delay_slot()));
    playing(vec![track]).render_block();
    // At one frame the chain's output comes first.
    assert_eq!(
        heard(&notes),
        [
            (62, true, 164),
            (60, true, 164),
            (62, false, 214),
            (60, false, 214)
        ]
    );
}

#[test]
fn with_a_chain_latency_of_0_a_bypassing_note_renders_bit_identically_to_one_on_a_track_without_a_chain(
) {
    let render = |chain: &[Arc<EffectSlot>]| {
        let notes = vec![
            bypassing(60, 100, 300),
            bypassing(67, 200, 500),
            bypassing(60, 600, 40),
        ];
        let track = tone_track(1, notes, chain);
        let harness = playing(vec![track.clone()]);
        (0..5)
            .map(|_| {
                let out = harness.render_block();
                assert!(!track.midi_held.delays.bypass.is_queued(), "never queued");
                (out, logged(&track))
            })
            .collect::<Vec<_>>()
    };
    let without = render(&[]);
    assert!(without.iter().any(|(out, _)| out.iter().any(|s| *s != 0.0)));
    assert_eq!(render(&[transposer(12)]), without);
}

#[test]
fn the_latency_rising_and_falling_while_bypassing_notes_are_held_back_loses_doubles_and_reorders_nothing(
) {
    let (track, notes) = tracked_track(1);
    // 20 notes on each of two keys, 30 frames long, one every 70 frames.
    track.set_midi_notes(
        (0..40u32)
            .map(|n| bypassing(60 + 2 * (n % 2) as u8, 20 + 70 * n, 30))
            .collect(),
    );
    let slot = latent_transposer(12, 64);
    track.midi_effects.edit(|s| s.push(slot.clone()));
    let harness = playing(vec![track.clone()]);
    let latencies = [64, 64, 200, 200, 0, 0, 120, 10, 300, 0, 0, 64, 0, 0, 0, 0];
    let mut timeline = Vec::new();
    for (block, latency) in latencies.into_iter().enumerate() {
        slot.latency.store(latency, Ordering::Relaxed);
        harness.render_block();
        timeline.extend(take_heard(&notes, block));
    }
    assert!(!track.midi_held.delays.bypass.is_queued(), "all out");
    for key in [60, 62] {
        let of_key: Vec<_> = timeline.iter().filter(|e| e.0 == key).collect();
        assert_eq!(
            of_key.len(),
            40,
            "key {key}: every on and off once: {of_key:?}"
        );
        for (i, event) in of_key.iter().enumerate() {
            assert_eq!(
                event.1,
                i % 2 == 0,
                "key {key}: on, off, on ...: {of_key:?}"
            );
        }
        assert!(
            of_key.windows(2).all(|w| w[0].2 <= w[1].2),
            "key {key}: in time order: {of_key:?}"
        );
    }
}

/// A track playing, around a chain delaying 64 frames, a bypassing 60 from frame 100 to 250
/// (its on heard at 164, its off held back to 314) and a bypassing 62 from frame 240 (its on
/// held back to 304), one block in.
fn holding_back_an_off_and_an_on() -> (Arc<TrackHandle>, Heard, MixHarness) {
    let (track, notes) = tracked_track(1);
    track.set_midi_notes(vec![bypassing(60, 100, 150), bypassing(62, 240, 100)]);
    track.midi_effects.edit(|s| s.push(note_delay_slot()));
    let harness = playing(vec![track.clone()]);
    harness.render_block();
    assert_eq!(heard(&notes), [(60, true, 164)]);
    assert!(track.midi_held.delays.bypass.is_queued());
    (track, notes, harness)
}

#[test]
fn stop_and_panic_empty_the_held_back_notes_and_nothing_hangs() {
    type Action = fn(&MixHarness);
    let actions: [(&str, Action); 2] = [
        ("Stop", |harness| {
            harness.playing.store(false, Ordering::Relaxed);
            harness.reset_generation.fetch_add(1, Ordering::Release);
        }),
        ("panic", |harness| {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }),
    ];
    for (what, action) in actions {
        let (track, notes, harness) = holding_back_an_off_and_an_on();
        action(&harness);
        harness.render_block();
        assert!(
            !heard(&notes).contains(&(62, true, 304 - BLOCK as u32)),
            "{what}: the held-back on never sounds: {:?}",
            heard(&notes)
        );
        harness.render_block();
        harness.render_block();
        assert!(!track.midi_held.delays.is_queued(), "{what}");
        assert!(sounding(&notes).is_empty(), "{what}: {:?}", heard(&notes));
    }
}

const RESTARTED: crate::plugin_gui::RestartReport = crate::plugin_gui::RestartReport::Restarted {
    latency: 0,
    has_sidechain: false,
};

#[test]
fn a_restarted_instrument_gets_no_note_held_back_for_it_before_the_restart() {
    let (track, notes, harness) = holding_back_an_off_and_an_on();
    track.follow_instrument_restart(RESTARTED);
    for _ in 0..3 {
        harness.render_block();
    }
    assert!(
        !heard(&notes).iter().any(|&(key, on, _)| key == 62 && on),
        "the held-back on never sounds: {:?}",
        heard(&notes)
    );
    assert!(!track.midi_held.delays.is_queued());
}

#[test]
fn a_restarted_instrument_gets_its_controllers_again() {
    let (track, _) = tracked_track(1);
    track.sent_controllers[7].store(100, Ordering::Relaxed);
    track.follow_instrument_restart(RESTARTED);
    assert_eq!(
        track.sent_controllers[7].load(Ordering::Relaxed),
        CONTROLLER_UNSENT
    );
}

#[test]
fn a_seek_delivers_the_held_back_offs_and_drops_the_held_back_ons() {
    let (track, notes, harness) = holding_back_an_off_and_an_on();
    harness.post_seek(2.0);
    harness.render_block();
    let heard = heard(&notes);
    assert!(
        heard.contains(&(60, false, 314 - BLOCK as u32)),
        "the off: {heard:?}"
    );
    assert!(
        !heard.iter().any(|&(key, on, _)| key == 62 && on),
        "the on of the song before the seek: {heard:?}"
    );
    assert!(sounding(&notes).is_empty());
    assert!(!track.midi_held.delays.is_queued());
}

/// Notes held back across a loop wrap are of the song before it, as the notes inside the chain
/// are: they sound and end as through the chain, each pass of the loop.
#[test]
fn a_loop_wrap_lets_the_held_back_notes_sound_and_end_each_pass_and_nothing_hangs() {
    let (track, notes) = tracked_track(1);
    // The loop is frames 0..1200; the note from 1150 to 1190 is heard from 1214 to 1254.
    track.set_midi_notes(vec![bypassing(60, 1150, 40)]);
    track.midi_effects.edit(|s| s.push(note_delay_slot()));
    let harness = playing(vec![track]);
    harness.song_end_beats.set(16.0);
    harness.loop_range.store(0.0, 0.05);
    let mut timeline = Vec::new();
    for block in 0..10 {
        harness.render_block();
        timeline.extend(take_heard(&notes, block));
    }
    let pairs: Vec<_> = timeline.chunks(2).map(|p| (p[0].2, p[1].2)).collect();
    assert_eq!(pairs.len(), 2, "two passes: {timeline:?}");
    for (on, off) in pairs {
        assert_eq!(off - on, 40, "its length: {timeline:?}");
    }
    assert_eq!(timeline[0].2, 1214);
    assert!(timeline.chunks(2).all(|p| p[0].1 && !p[1].1));
}

#[test]
fn a_mute_sends_the_held_back_offs_at_frame_0_and_drops_the_held_back_ons() {
    let (track, notes, harness) = holding_back_an_off_and_an_on();
    track.set_muted(true);
    harness.render_block();
    assert_eq!(heard(&notes), [(60, true, 164), (60, false, 0)]);
    assert!(!track.midi_held.delays.is_queued());
    track.set_muted(false);
    harness.render_block();
    harness.render_block();
    assert!(
        !heard(&notes).iter().any(|&(key, on, _)| key == 62 && on),
        "{:?}",
        heard(&notes)
    );
    assert!(sounding(&notes).is_empty());
}

#[test]
fn a_freeze_sends_the_held_back_offs_and_drops_the_ons_and_the_way_back_starts_empty() {
    let (track, notes, harness) = holding_back_an_off_and_an_on();
    let frames = 4 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.0; frames * 2],
        frames,
    });
    track.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    harness.render_block();
    assert_eq!(heard(&notes), [(60, true, 164), (60, false, 0)]);
    harness.render_block();
    track.set_frozen(None);
    harness.render_block();
    harness.render_block();
    assert!(!heard(&notes).iter().any(|&(key, on, _)| key == 62 && on));
    assert!(!track.midi_held.delays.is_queued());
    assert!(sounding(&notes).is_empty());
}

/// A note the instrument got: `(key, on, song frame)`.
type SongNote = (u8, bool, usize);

/// Renders `blocks` blocks with `track` muted through the blocks in `muted`, and returns every
/// note the instrument got.
pub(super) fn timeline_muting(
    harness: &MixHarness,
    track: &TrackHandle,
    heard_by: &Heard,
    blocks: std::ops::Range<usize>,
    muted: std::ops::Range<usize>,
) -> Vec<SongNote> {
    let mut timeline = Vec::new();
    for block in blocks {
        track.set_muted(muted.contains(&block));
        harness.render_block();
        timeline.extend(take_heard(heard_by, block));
    }
    timeline
}

#[test]
fn a_bypassing_note_around_a_chain_muted_mid_note_ends_as_on_a_track_without_a_chain() {
    // Muted in blocks 1 and 2: the long note is still due at the unmute, where the reset ends
    // it and it starts again; the short one ended during the mute.
    let (on, cut) = ((60, true, 100), (60, false, 3 * BLOCK));
    let long = vec![on, cut, (60, true, 3 * BLOCK), (60, false, 1124)];
    for (length, expected) in [(4 * BLOCK as u32, long), (300, vec![on, cut])] {
        for chain in [vec![transposer(12)], Vec::new()] {
            let (track, notes) = tracked_track(1);
            track.set_midi_notes(vec![bypassing(60, 100, length)]);
            let with_chain = !chain.is_empty();
            track.midi_effects.edit(|s| s.extend(chain));
            let harness = playing(vec![track.clone()]);
            assert_eq!(
                timeline_muting(&harness, &track, &notes, 0..8, 1..3),
                expected,
                "length {length}, chain {with_chain}"
            );
        }
    }
}

#[test]
fn a_bypassing_note_held_back_at_the_mute_never_sounds_and_its_off_alone_comes_after_the_unmute() {
    let (track, notes, harness) = holding_back_an_off_and_an_on();
    let mut timeline = take_heard(&notes, 0);
    timeline.extend(timeline_muting(&harness, &track, &notes, 1..6, 1..2));
    // 60's held-back off at the mute's frame 0; 62's on dropped there, and the reset at the
    // unmute sends its off.
    assert_eq!(
        timeline,
        [(60, true, 164), (60, false, BLOCK), (62, false, 2 * BLOCK)]
    );
    assert!(sounding(&notes).is_empty());
}

#[test]
fn a_bypassing_off_whose_on_the_mute_dropped_does_not_cut_the_chains_note_on_that_key() {
    let (track, notes) = tracked_track(1);
    // 62 around the chain from 240 (held back to 304, dropped by the mute in block 1); 62
    // through it from 600, which takes the first one's off (at 600, then 664) before its on.
    track.set_midi_notes(vec![bypassing(62, 240, 600), placed(62, 600, 1000)]);
    track.midi_effects.edit(|s| s.push(note_delay_slot()));
    let harness = playing(vec![track.clone()]);
    // Back at 512 the first note is still under the playhead and starts again.
    assert_eq!(
        timeline_muting(&harness, &track, &notes, 0..8, 1..2),
        [
            (62, false, BLOCK * 2),
            (62, true, BLOCK * 2 + 64),
            (62, true, 664),
            (62, false, 1664)
        ],
        "the chain's note sounds its whole length"
    );
}

#[test]
fn a_full_delay_line_drops_and_counts_and_allocates_nothing() {
    let line = midi_stage::NoteDelayLine::new();
    let dropouts = DropoutCounters::default();
    let event = |kind, i: usize| {
        TapEvent::new(
            kind,
            (i % 128) as u8,
            (i / 128 % 16) as u8,
            90.0,
            (i / 8) as u32,
        )
    };
    let block = midi_stage::LineBlock {
        start: 0,
        frames: BLOCK,
        seeked: false,
    };
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    line.pass(
        (0..2000).map(|i| event(TapKind::NoteOn, i)),
        10_000,
        &block,
        &dropouts,
        |_| {},
    );
    let ons_dropped = dropouts.midi_events_dropped.load(Ordering::Relaxed);
    // Releases still find room after the note-ons are refused.
    line.pass(
        (0..300).map(|i| event(TapKind::NoteOff, i)),
        10_000,
        &block,
        &dropouts,
        |_| {},
    );
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees)");
    let note_room = midi_stage::DELAY_NOTE_ROOM;
    assert_eq!(ons_dropped, (2000 - note_room) as u64);
    assert_eq!(
        dropouts.midi_events_dropped.load(Ordering::Relaxed),
        ons_dropped,
        "every release taken past the note-ons"
    );
    assert_eq!(dropouts.graph_buffer_miss.load(Ordering::Relaxed), 0);
}

/// A line holding its fullest room of note-ons still takes the off of every one of them: the
/// room kept for releases is the one every other note queue keeps, not a smaller one.
#[test]
fn a_full_delay_line_still_takes_every_queued_notes_off() {
    let line = midi_stage::NoteDelayLine::new();
    let dropouts = DropoutCounters::default();
    let block = midi_stage::LineBlock {
        start: 0,
        frames: BLOCK,
        seeked: false,
    };
    let keys = || (0..midi_stage::DELAY_NOTE_ROOM).map(|i| ((i % 128) as u8, (i / 128) as u8));
    line.pass(
        keys().map(|(key, channel)| TapEvent::new(TapKind::NoteOn, key, channel, 90.0, 0)),
        10_000,
        &block,
        &dropouts,
        |_| {},
    );
    assert_eq!(dropouts.midi_events_dropped.load(Ordering::Relaxed), 0);
    line.pass(
        keys().map(|(key, channel)| TapEvent::new(TapKind::NoteOff, key, channel, 0.0, 0)),
        10_000,
        &block,
        &dropouts,
        |_| {},
    );
    assert_eq!(
        dropouts.midi_events_dropped.load(Ordering::Relaxed),
        0,
        "every queued note-on's off fits"
    );
}

/// What a line sends block by block from `start`, each event with the output frame it came
/// out at, until it is empty.
fn line_output(
    line: &midi_stage::NoteDelayLine,
    dropouts: &DropoutCounters,
    mut block_start: u64,
) -> Vec<(TapEvent, u64)> {
    let mut sent = Vec::new();
    while line.is_queued() {
        let block = midi_stage::LineBlock {
            start: block_start,
            frames: BLOCK,
            seeked: false,
        };
        line.pass(std::iter::empty(), 0, &block, dropouts, |e| {
            sent.push((e, block_start + u64::from(e.offset_frames)))
        });
        block_start += BLOCK as u64;
    }
    sent
}

#[test]
fn a_line_given_its_events_through_pass_with_at_one_delay_sends_what_pass_sends_and_answers_each_due(
) {
    let dropouts = DropoutCounters::default();
    let events: Vec<TapEvent> = (0..40)
        .map(|i| {
            let kind = [TapKind::NoteOn, TapKind::NoteOff, TapKind::ControlChange][i % 3];
            TapEvent::new(kind, 60 + (i % 5) as u8, 0, 90.0, (i * 6) as u32)
        })
        .collect();
    let block = |start| midi_stage::LineBlock {
        start,
        frames: BLOCK,
        seeked: false,
    };
    let (by_pass, by_pass_with) = (
        midi_stage::NoteDelayLine::new(),
        midi_stage::NoteDelayLine::new(),
    );
    let mut first = Vec::new();
    by_pass.pass(events.iter().copied(), 300, &block(1000), &dropouts, |e| {
        first.push(e)
    });
    let mut second = Vec::new();
    let mut dues = Vec::new();
    by_pass_with.pass_with(
        &block(1000),
        &dropouts,
        |push| {
            for &event in &events {
                dues.push(push(event, 300));
            }
        },
        |e| second.push(e),
    );
    assert_eq!(first, second, "the block itself");
    let rest = line_output(&by_pass, &dropouts, 1000 + BLOCK as u64);
    assert_eq!(
        rest,
        line_output(&by_pass_with, &dropouts, 1000 + BLOCK as u64),
        "the blocks after"
    );
    // Every key's events keep their order and nothing waits behind another: each is due where
    // it was asked to be, and comes out there.
    let asked: Vec<_> = events
        .iter()
        .map(|e| Some(1300 + u64::from(e.offset_frames)))
        .collect();
    assert_eq!(dues, asked);
    let came_out: Vec<_> = rest.iter().map(|&(_, frame)| Some(frame)).collect();
    assert_eq!(came_out, asked);
}

#[test]
fn pass_with_answers_the_frame_each_event_comes_out_at_a_pulled_one_later_and_a_refused_one_none() {
    let line = midi_stage::NoteDelayLine::new();
    let dropouts = DropoutCounters::default();
    let block = midi_stage::LineBlock {
        start: 0,
        frames: BLOCK,
        seeked: false,
    };
    let on = TapEvent::new(TapKind::NoteOn, 60, 0, 90.0, 10);
    // Asked for frame 30, but its key's on is due at 610: it waits behind it.
    let pulled = TapEvent::new(TapKind::NoteOff, 60, 0, 0.0, 20);
    let other = TapEvent::new(TapKind::NoteOn, 64, 0, 90.0, 20);
    let bend = TapEvent::new(TapKind::PitchBend, 0, 0, 9000.0, 40);
    let mut dues = Vec::new();
    let mut out = Vec::new();
    line.pass_with(
        &block,
        &dropouts,
        |push| {
            for (event, delay) in [(on, 600), (pulled, 10), (other, 10), (bend, 0)] {
                dues.push((event, push(event, delay)));
            }
        },
        |e| out.push((e, u64::from(e.offset_frames))),
    );
    assert_eq!(
        dues.iter().map(|&(_, due)| due).collect::<Vec<_>>(),
        [Some(610), Some(610), Some(30), Some(40)]
    );
    out.extend(line_output(&line, &dropouts, BLOCK as u64));
    let came_out: Vec<_> = out
        .iter()
        .map(|&(event, frame)| {
            let pushed = dues
                .iter()
                .find(|(e, _)| (e.kind, e.key) == (event.kind, event.key))
                .expect("a pushed event");
            (pushed.1, Some(frame))
        })
        .collect();
    assert!(
        came_out.iter().all(|(due, frame)| due == frame),
        "{came_out:?}"
    );
    assert_eq!(out.len(), 4);

    // A full line refuses a note-on and answers none; it never comes out.
    let full = midi_stage::NoteDelayLine::new();
    let mut answers = Vec::new();
    full.pass_with(
        &block,
        &dropouts,
        |push| {
            for i in 0..midi_stage::DELAY_NOTE_ROOM + 256 {
                let event =
                    TapEvent::new(TapKind::NoteOn, (i % 128) as u8, (i / 128) as u8, 90.0, 0);
                answers.push(push(event, 10_000));
            }
        },
        |_| {},
    );
    let refused = answers.iter().filter(|due| due.is_none()).count();
    assert_eq!(refused, 256, "the room kept for releases");
    assert_eq!(
        answers.iter().flatten().count(),
        line_output(&full, &dropouts, 0).len()
    );
}

/// A MIDI effect's audio output is not heard: a slot writing a loud signal (a constant tone
/// plus the held note's level) on a stereo, a mono or an eight-channel output port adds
/// nothing to the track's audio, which is bit for bit a track without a chain playing the
/// transposed note, and its notes still reach the instrument and the log.
#[test]
fn a_midi_effects_loud_audio_output_adds_nothing_to_the_tracks_audio_and_its_notes_still_come_out()
{
    let render = |chain: &[Arc<EffectSlot>], pitch: u8| {
        let track = tone_track(1, vec![placed(pitch, 100, 300)], chain);
        let harness = playing(vec![track.clone()]);
        (0..3)
            .map(|_| (harness.render_block(), logged(&track)))
            .collect::<Vec<_>>()
    };
    let plain = render(&[], 72);
    assert!(plain[0].0.iter().any(|s| *s != 0.0), "the instrument plays");
    assert_eq!(plain[0].1, [(72, true, 100)]);
    for out_channels in [2, 1, 8] {
        let (state, slot) = fake_midi_fx_out(12, true, out_channels);
        state.set_tone(0.9);
        assert_eq!(render(&[slot], 60), plain, "{out_channels} output channels");
        assert!(
            state.processes.load(Ordering::Relaxed) >= 3,
            "the plugin ran"
        );
    }
}

// ---- The committed Arpeggiatore on a MIDI chain ----

/// The bundled Arpeggiatore, loaded from its committed `.clap` into a slot.
fn arpeggiatore() -> Arc<EffectSlot> {
    let path = crate::plugin_library::bundled_clap("slimphonic_arpeggiatore", "arpeggiatore.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the committed Arpeggiatore scans")
        .remove(0);
    let (processor, controls) = crate::clap_host::instantiate(&info, 48_000, BLOCK)
        .expect("the committed Arpeggiatore loads as a MIDI effect");
    slot_of(&info.name, processor, controls)
}

/// The song's swing for this test thread, put back to straight when dropped.
struct SongSwing;

impl SongSwing {
    fn set(amount: f32) -> Self {
        crate::song_swing::publish_song_swing(
            ::swing::Swing::STRAIGHT.with_amount(amount).unwrap(),
        );
        Self
    }
}

impl Drop for SongSwing {
    fn drop(&mut self) {
        crate::song_swing::publish_song_swing(::swing::Swing::STRAIGHT);
    }
}

/// C, E and G held on a track whose MIDI chain holds the Arpeggiatore, the song playing from
/// beat 0 at 120 BPM for `blocks` blocks: each note-on the instrument got, `(frame, key)`.
fn arpeggiated_c_e_g(blocks: usize) -> Vec<(u64, u8)> {
    let (track, notes) = tracked_track(1);
    track.midi_effects.edit(|s| s.push(arpeggiatore()));
    for key in [60, 64, 67] {
        track.note_on(key, 100);
    }
    note_ons(&playing(vec![track]), &notes, blocks)
}

/// Renders `blocks` blocks from the song's start: each note-on the instrument got,
/// `(frame, key)`.
fn note_ons(harness: &MixHarness, notes: &Heard, blocks: usize) -> Vec<(u64, u8)> {
    let mut ons = Vec::new();
    for block in 0..blocks {
        harness.render_block();
        let start = (block * BLOCK) as u64;
        ons.extend(
            notes
                .lock_ignore_poison()
                .drain(..)
                .filter(|&(_, on, _, _)| on)
                .map(|(key, _, offset, _)| (start + u64::from(offset), key)),
        );
    }
    ons
}

#[test]
fn the_committed_arpeggiatore_on_a_midi_chain_plays_c_e_g_held_as_up_steps_on_the_grid() {
    // 1/4 of a beat at 120 BPM is 6,000 frames.
    assert_eq!(
        arpeggiated_c_e_g(19_000 / BLOCK),
        [(0, 60), (6_000, 64), (12_000, 67), (18_000, 60)]
    );
}

/// The released TeAr CLAP (a third-party arpeggiator) on a MIDI chain, in process, no GUI:
/// it declares a note input and output, and with C, E and G held and the song playing it hands
/// notes back within the first second. Run with the file's path:
/// `SLIMPHONIC_TEAR_CLAP=<path to TeAr.clap> cargo test tear_on_a_midi_chain -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn tear_on_a_midi_chain_plays_notes_over_a_held_chord() {
    let path = std::path::PathBuf::from(
        std::env::var_os("SLIMPHONIC_TEAR_CLAP")
            .expect("set SLIMPHONIC_TEAR_CLAP to the path of TeAr.clap"),
    );
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("TeAr scans")
        .into_iter()
        .find(|p| p.plugin_id == "com.fx-mechanics.TeAr")
        .expect("the file holds TeAr");
    let (processor, controls) =
        crate::clap_host::instantiate(&info, 48_000, BLOCK).expect("TeAr loads as an effect");
    assert!(
        processor.has_note_output(),
        "the audio half takes notes back"
    );
    let slot = slot_of(&info.name, processor, controls);
    let ports = slot.with_native_gui_mut(|gui| (gui.has_note_input(), gui.has_note_output()));
    assert_eq!(ports, Some((true, true)), "a note input and a note output");

    let (track, notes) = tracked_track(1);
    track.midi_effects.edit(|s| s.push(slot));
    for key in [60, 64, 67] {
        track.note_on(key, 100);
    }
    let harness = playing(vec![track]);
    let mut ons = Vec::new();
    for block in 0..48_000 / BLOCK {
        harness.render_block();
        let start = (block * BLOCK) as u64;
        ons.extend(
            notes
                .lock_ignore_poison()
                .drain(..)
                .filter(|&(_, on, _, _)| on)
                .map(|(key, _, offset, _)| (start + u64::from(offset), key)),
        );
    }
    eprintln!("TeAr's note-ons over one second, (frame, key): {ons:?}");
    assert!(!ons.is_empty(), "TeAr plays nothing over a held chord");
}

/// The released LibreArp VST3 (a third-party pattern arpeggiator, an instrument by its own
/// categories) loaded in process as a MIDI effect, no GUI: its event output is on and it
/// declares a note input and output. A new instance has an empty pattern (LibreArp 2.5's
/// `ArpPattern` starts with no notes; the user draws one in its editor), and while the song
/// plays it takes the held keys as its chord and passes none of them on, so with C, E and G
/// held for one second the instrument hears nothing. Run with the bundle's path:
/// `SLIMPHONIC_LIBREARP_VST3=<path to LibreArp.vst3> cargo test librearp_on_a_midi_chain --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn librearp_on_a_midi_chain_takes_a_held_chord_and_plays_nothing_until_a_pattern_is_drawn() {
    let bundle = std::path::PathBuf::from(
        std::env::var_os("SLIMPHONIC_LIBREARP_VST3")
            .expect("set SLIMPHONIC_LIBREARP_VST3 to the path of LibreArp.vst3"),
    );
    let info = crate::vst3_host::scan_dirs(
        &[bundle.parent().unwrap().to_path_buf()],
        &crate::plugin_library::ScanSafety::NONE,
    )
    .into_iter()
    .find(|p| {
        crate::plugin_key::vst3_class_id_hex(&p.class_id) == "abcdef019182faeb4c6172784c617278"
    })
    .expect("the bundle holds LibreArp");
    let (processor, controls) = crate::vst3_host::instantiate_as(
        &info,
        48_000,
        BLOCK,
        None,
        crate::effects::EffectRole::Midi,
    )
    .expect("LibreArp loads as a MIDI effect");
    assert!(processor.has_note_output(), "its event output is on");
    let slot = slot_of(&info.name, processor, controls);
    let ports = slot.with_native_gui_mut(|gui| (gui.has_note_input(), gui.has_note_output()));
    assert_eq!(ports, Some((true, true)), "a note input and a note output");

    let (track, notes) = tracked_track(1);
    track.midi_effects.edit(|s| s.push(slot));
    for key in [60, 64, 67] {
        track.note_on(key, 100);
    }
    let harness = playing(vec![track]);
    let mut ons = Vec::new();
    for block in 0..48_000 / BLOCK {
        harness.render_block();
        let start = (block * BLOCK) as u64;
        ons.extend(
            notes
                .lock_ignore_poison()
                .drain(..)
                .filter(|&(_, on, _, _)| on)
                .map(|(key, _, offset, _)| (start + u64::from(offset), key)),
        );
    }
    eprintln!("LibreArp's note-ons over one second, (frame, key): {ons:?}");
    assert_eq!(
        ons,
        [],
        "no pattern, so nothing played and the chord not passed on"
    );
}

#[test]
fn the_committed_arpeggiatore_plays_swung_steps_with_the_songs_swing() {
    let _swing = SongSwing::set(66.0);
    // At 66 % the off sixteenth of each pair moves from 6,000 frames to 7,920.
    assert_eq!(
        arpeggiated_c_e_g(21_000 / BLOCK),
        [(0, 60), (7_920, 64), (12_000, 67), (19_920, 60)]
    );
}

/// The Arpeggiatore's Rate automated: an Add lane on the MIDI-chain slot's Rate, from half a
/// beat in, up from 1/4 to 1/8, is heard by the plugin from the first block that
/// starts inside the clip, and the steps follow on the 1/8 grid from there (the step on the
/// half beat itself still at 1/4); the knob keeps its own value. (An Absolute lane holds its
/// first value before its clip, so it would turn the Rate from the start.)
#[test]
fn the_committed_arpeggiatores_rate_automated_to_1_8_steps_on_its_grid_from_the_first_block_inside_the_clip(
) {
    use super::adjust_tests::lane;
    use crate::automation::ClipMode;
    use crate::parameters::{ParameterId, ParameterOwner};
    let slot = arpeggiatore();
    let index = slot
        .controls
        .iter()
        .position(|c| c.has_name("Rate"))
        .expect("a Rate param");
    let rate = slot.controls[index].clone();
    let start = rate.value.get();
    // 1/8 is the grid's sixth entry (1/1, 1/2, 1/3, 1/4, 1/6, 1/8, 1/12): that far in knob
    // travel above the Add lane's neutral 50 %.
    let percent = 50.0 + (5.0 - start) / (rate.max() - rate.min()) * 100.0;
    let (track, notes) = tracked_track(1);
    track.midi_effects.edit(|s| s.push(slot.clone()));
    track.note_on(60, 100);
    let harness = playing(vec![track]);
    harness.automation_tracks.publish(vec![lane(
        ParameterId::PluginParam(ParameterOwner::TrackEffect(1, slot.id), index),
        ClipMode::Add,
        (0.5, 4.0),
        percent,
    )]);
    let ons = note_ons(&harness, &notes, 22_000 / BLOCK);
    assert_eq!(rate.value.get(), start, "the knob keeps its value");
    let heard = rate.heard.at(harness.last_serial()).expect("stamped");
    assert!((heard - 5.0).abs() < 1e-3, "heard at 1/8, got {heard}");
    // 1/4 is 6,000 frames, 1/8 3,000; the block of 12,032 is the first inside the clip.
    assert_eq!(
        ons.iter().map(|&(frame, _)| frame).collect::<Vec<_>>(),
        [0, 6_000, 12_000, 15_000, 18_000, 21_000]
    );
}
pub(super) mod group_chain_tests;
