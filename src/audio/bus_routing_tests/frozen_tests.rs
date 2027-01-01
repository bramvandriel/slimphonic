//! The frozen player (`frozen.rs`) inside `render_track`: what a track
//! frozen dry or wet plays, what it skips, what it still gets, its latency
//! for compensation and its way back. 120 BPM at 48 kHz: one beat is
//! 24 000 samples.

use super::*;
use crate::note_log::{TapEvent, TapKind};
use std::sync::atomic::AtomicUsize;

const BEAT: u64 = 24_000;
const BLOCK: usize = 256;
const PAN_CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Frame `n` holds `(a, -a)` with `a` distinct for many frames in a row.
fn signal(frames: usize) -> Arc<AudioBuffer> {
    let samples = (0..frames)
        .flat_map(|n| {
            let a = 0.0001 + 0.0002 * (n % 4000) as f32;
            [a, -a]
        })
        .collect();
    Arc::new(AudioBuffer { samples, frames })
}

fn frozen(buffer: &Arc<AudioBuffer>, start: u64, tap: TapPoint) -> Option<FrozenAudio> {
    Some(FrozenAudio::new(buffer.clone(), start, tap))
}

/// What the probes saw, in order.
type Events = Arc<Mutex<Vec<String>>>;

/// Adds 0.25 to every sample and says what was done to it.
struct Probe {
    events: Events,
    renders: Arc<AtomicUsize>,
    delivered: Arc<AtomicUsize>,
}

impl Instrument for Probe {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, _velocity: u8, _ch: u8, _offset: u32, _live: bool) {
        self.events.lock_ignore_poison().push(format!("on {note}"));
    }
    fn note_off_at(&mut self, note: u8, _velocity: u8, _ch: u8, _offset: u32, _live: bool) {
        self.events.lock_ignore_poison().push(format!("off {note}"));
    }
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        self.renders.fetch_add(1, Ordering::Relaxed);
        self.events.lock_ignore_poison().push("render".into());
        output.iter_mut().for_each(|s| *s += 0.25);
    }
    fn deliver_pending_params(&mut self) {
        self.delivered.fetch_add(1, Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.events.lock_ignore_poison().push("reset".into());
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Halves its input and says what was done to it.
struct HalvingEffect {
    events: Events,
    processed: Arc<AtomicUsize>,
    delivered: Arc<AtomicUsize>,
}

impl crate::effects::Effect for HalvingEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        self.processed.fetch_add(1, Ordering::Relaxed);
        self.events
            .lock_ignore_poison()
            .push("effect process".into());
        buffer.iter_mut().for_each(|s| *s *= 0.5);
    }
    fn deliver_pending_params(&mut self) {
        self.delivered.fetch_add(1, Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.events.lock_ignore_poison().push("effect reset".into());
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn slot(effect: Box<dyn crate::effects::Effect>, latency: u32) -> Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        effect,
        None,
    );
    slot.latency.store(latency, Ordering::Relaxed);
    slot
}

/// A track with a probing instrument and a probing halving effect, fader
/// at 100, into master.
struct Rig {
    track: Arc<TrackHandle>,
    instrument_events: Events,
    effect_events: Events,
    renders: Arc<AtomicUsize>,
    instrument_delivered: Arc<AtomicUsize>,
    processed: Arc<AtomicUsize>,
    effect_delivered: Arc<AtomicUsize>,
}

fn rig(id: u64) -> Rig {
    let rig = Rig {
        track: TrackHandle::new(id),
        instrument_events: Default::default(),
        effect_events: Default::default(),
        renders: Default::default(),
        instrument_delivered: Default::default(),
        processed: Default::default(),
        effect_delivered: Default::default(),
    };
    rig.track.set_instrument(Some(Box::new(Probe {
        events: rig.instrument_events.clone(),
        renders: rig.renders.clone(),
        delivered: rig.instrument_delivered.clone(),
    })));
    let effect = slot(
        Box::new(HalvingEffect {
            events: rig.effect_events.clone(),
            processed: rig.processed.clone(),
            delivered: rig.effect_delivered.clone(),
        }),
        0,
    );
    rig.track.effects.edit(|slots| slots.push(effect));
    rig.track.set_input_gain(100.0);
    rig.track.set_output_gain(100.0);
    rig.track.set_routes_to_master(true);
    rig
}

fn playing_at(tracks: Vec<Arc<TrackHandle>>, playhead: u64) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(16.0);
    harness.playhead_samples.store(playhead, Ordering::Relaxed);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

fn tap_of(track: &TrackHandle) -> Vec<f32> {
    track.sidechain_tap.contents()
}

fn output_of(track: &TrackHandle) -> Vec<f32> {
    track.output.contents()
}

/// The buffer's frames for song samples `from..from + frames`, times `gain`.
fn expected(buffer: &AudioBuffer, from: usize, frames: usize, gain: f32) -> Vec<f32> {
    (from..from + frames)
        .flat_map(|n| {
            let (l, r) = if n < buffer.frames {
                (buffer.samples[n * 2], buffer.samples[n * 2 + 1])
            } else {
                (0.0, 0.0)
            };
            [l * gain, r * gain]
        })
        .collect()
}

fn assert_close(got: &[f32], want: &[f32]) {
    assert_eq!(got.len(), want.len());
    let worst = got
        .iter()
        .zip(want)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(
        worst < 1e-6,
        "differs by {worst}: {:?} vs {:?}",
        &got[..8],
        &want[..8]
    );
}

#[test]
fn a_track_frozen_dry_plays_the_buffer_through_its_live_effect_and_fader() {
    let rig = rig(1);
    let buffer = signal(2 * BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Dry));
    let harness = playing_at(vec![rig.track.clone()], 0);
    for block in 0..3 {
        harness.render_block();
        // The chain halves the buffer; the fader (100) and a centred pan follow.
        let from = block * BLOCK;
        assert_close(&tap_of(&rig.track), &expected(&buffer, from, BLOCK, 0.5));
        assert_close(
            &output_of(&rig.track),
            &expected(&buffer, from, BLOCK, 0.5 * PAN_CENTRE),
        );
    }
    assert_eq!(
        rig.renders.load(Ordering::Relaxed),
        0,
        "no instrument render"
    );
    assert_eq!(rig.instrument_delivered.load(Ordering::Relaxed), 3);
    assert_eq!(
        rig.processed.load(Ordering::Relaxed),
        3,
        "the chain runs live"
    );
    assert_eq!(rig.track.frozen_blocks_played.load(Ordering::Relaxed), 3);
}

#[test]
fn a_stopped_frozen_track_is_silent_instead_of_repeating_one_block() {
    let rig = rig(1);
    let buffer = signal(2 * BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Dry));
    let harness = playing_at(vec![rig.track.clone()], BLOCK as u64);
    harness.playing.store(false, Ordering::Relaxed);
    for _ in 0..3 {
        harness.render_block();
        assert!(
            tap_of(&rig.track).iter().all(|&s| s == 0.0),
            "silence while stopped"
        );
    }
    assert_eq!(rig.track.frozen_blocks_played.load(Ordering::Relaxed), 0);
}

/// Muted (a solo elsewhere is a mute here too) or frozen, whatever did not run is reset once
/// on the way back: the instrument always, the chain unless it ran on the dry file.
#[test]
fn a_track_back_from_sitting_out_resets_what_sat_out() {
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.0; 2 * 4096],
        frames: 4096,
    });
    for (how, chain_resets) in [
        (None, 1),
        (Some(TapPoint::Dry), 0),
        (Some(TapPoint::Wet), 1),
    ] {
        let rig = rig(1);
        let harness = playing_at(vec![rig.track.clone()], 0);
        harness.render_block();
        match how {
            None => rig.track.set_muted(true),
            Some(tap) => rig.track.set_frozen(frozen(&buffer, 0, tap)),
        }
        harness.render_block();
        match how {
            None => rig.track.set_muted(false),
            Some(_) => rig.track.set_frozen(None),
        }
        harness.render_block();
        harness.render_block();
        let count = |events: &Events, name: &str| {
            let events = events.lock_ignore_poison();
            events.iter().filter(|e| *e == name).count()
        };
        assert_eq!(count(&rig.instrument_events, "reset"), 1, "{how:?}");
        assert_eq!(
            count(&rig.effect_events, "effect reset"),
            chain_resets,
            "{how:?}"
        );
    }
}

#[test]
fn a_track_that_is_not_frozen_counts_no_frozen_blocks() {
    let rig = rig(1);
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    assert_eq!(rig.renders.load(Ordering::Relaxed), 1);
    assert_eq!(rig.track.frozen_blocks_played.load(Ordering::Relaxed), 0);
}

#[test]
fn a_track_frozen_wet_skips_its_chain_and_the_audio_routed_into_it() {
    let rig = rig(1);
    let feeder = rig_feeding(&rig.track, 2);
    let buffer = signal(2 * BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Wet));
    let harness = playing_at(vec![feeder.clone(), rig.track.clone()], 0);
    harness.render_block();
    harness.render_block();
    // The buffer is the signal at the tap: neither halved nor joined by the feeder.
    assert_close(&tap_of(&rig.track), &expected(&buffer, BLOCK, BLOCK, 1.0));
    assert_close(
        &output_of(&rig.track),
        &expected(&buffer, BLOCK, BLOCK, PAN_CENTRE),
    );
    assert_eq!(rig.processed.load(Ordering::Relaxed), 0);
    assert_eq!(rig.renders.load(Ordering::Relaxed), 0);
    assert_eq!(
        rig.effect_delivered.load(Ordering::Relaxed),
        2,
        "params still land"
    );
    assert_eq!(rig.instrument_delivered.load(Ordering::Relaxed), 2);
    assert_eq!(rig.track.frozen_blocks_played.load(Ordering::Relaxed), 2);
}

/// A track playing 0.25 constantly, routed into `target` only.
fn rig_feeding(target: &Arc<TrackHandle>, id: u64) -> Arc<TrackHandle> {
    let feeder = TrackHandle::new(id);
    feeder.set_instrument(Some(Box::new(ConstantInstrument)));
    feeder.set_input_gain(100.0);
    feeder.set_output_gain(100.0);
    feeder.set_routes_to_master(false);
    feeder.set_route_targets(vec![(target.clone(), 100.0)]);
    feeder
}

#[test]
fn the_audio_routed_into_a_track_frozen_dry_still_joins_after_the_buffer() {
    let rig = rig(1);
    let feeder = rig_feeding(&rig.track, 2);
    let buffer = signal(BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Dry));
    let harness = playing_at(vec![feeder, rig.track.clone()], 0);
    harness.render_block();
    // The feeder's ConstantInstrument renders 1.0, centred pan: 1/sqrt(2).
    let want: Vec<f32> = expected(&buffer, 0, BLOCK, 1.0)
        .iter()
        .map(|s| (s + PAN_CENTRE) * 0.5)
        .collect();
    assert_close(&tap_of(&rig.track), &want);
}

#[test]
fn a_frozen_track_plays_the_right_frames_after_a_seek() {
    let rig = rig(1);
    let buffer = signal(4 * BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Wet));
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    harness.post_seek(2.0);
    harness.render_block();
    assert_close(
        &tap_of(&rig.track),
        &expected(&buffer, 2 * BEAT as usize, BLOCK, 1.0),
    );
    harness.render_block();
    assert_close(
        &tap_of(&rig.track),
        &expected(&buffer, 2 * BEAT as usize + BLOCK, BLOCK, 1.0),
    );
}

#[test]
fn a_frozen_track_plays_the_right_frames_across_a_loop_wrap() {
    let rig = rig(1);
    let buffer = signal(4 * BEAT as usize);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Wet));
    let harness = playing_at(vec![rig.track.clone()], 2 * BEAT - 100);
    harness.loop_range.store(1.0, 2.0);
    harness.render_block();
    let mut want = expected(&buffer, 2 * BEAT as usize - 100, 100, 1.0);
    want.extend(expected(&buffer, BEAT as usize, BLOCK - 100, 1.0));
    assert_close(&tap_of(&rig.track), &want);
}

#[test]
fn a_block_straddling_the_buffer_s_start_and_end_is_silent_outside_it() {
    let rig = rig(1);
    // 200 frames of signal starting at song sample 100.
    let buffer = signal(200);
    rig.track.set_frozen(frozen(&buffer, 100, TapPoint::Wet));
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    let mut want = vec![0.0; 200];
    want.extend(expected(&buffer, 0, BLOCK - 100, 1.0));
    assert_close(&tap_of(&rig.track), &want);
    harness.render_block();
    let mut want = expected(&buffer, BLOCK - 100, 300 - BLOCK, 1.0);
    want.extend(vec![0.0; 2 * (BLOCK - (300 - BLOCK))]);
    assert_close(&tap_of(&rig.track), &want);
}

#[test]
fn a_frozen_track_s_latency_is_what_the_file_does_not_replace() {
    // A: instrument 100, a chain of 200; B: none. Both into master.
    let a = rig(1);
    a.track.instrument_latency.store(100, Ordering::Relaxed);
    let delay = slot(
        Box::new(HalvingEffect {
            events: Default::default(),
            processed: Default::default(),
            delivered: Default::default(),
        }),
        200,
    );
    a.track.effects.edit(|slots| slots.push(delay));
    let feeder = rig_feeding(&a.track, 3);
    feeder.instrument_latency.store(50, Ordering::Relaxed);
    let b = rig(2);
    let harness = playing_at(vec![feeder, a.track.clone(), b.track.clone()], 0);
    let compensation_of_b = |harness: &MixHarness| {
        harness.render_block();
        let scratch = harness.scratch.lock_ignore_poison();
        (
            scratch.routing.effective_latency[1],
            scratch.routing.compensation[2],
        )
    };
    // Feeder 50, then A's instrument 100 and chain 200 on top of it.
    assert_eq!(compensation_of_b(&harness), (350, 350));
    // Dry: no instrument latency; what is routed in and the chain still count.
    a.track.set_frozen(frozen(&signal(BLOCK), 0, TapPoint::Dry));
    assert_eq!(compensation_of_b(&harness), (250, 250));
    // Wet: the file has the feeder, the instrument and the chain in it.
    a.track.set_frozen(frozen(&signal(BLOCK), 0, TapPoint::Wet));
    assert_eq!(compensation_of_b(&harness), (0, 0));
    a.track.set_frozen(None);
    assert_eq!(compensation_of_b(&harness), (350, 350));
}

#[test]
fn unfreezing_resets_the_instrument_and_the_chain_before_they_run_and_chases_the_notes() {
    let rig = rig(1);
    let buffer = signal(4 * BEAT as usize);
    // A note sounding across the unfreeze point.
    rig.track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 2.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    rig.track.set_frozen(frozen(&buffer, 0, TapPoint::Wet));
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    harness.render_block();
    assert!(
        rig.instrument_events.lock_ignore_poison().is_empty(),
        "a frozen instrument is sent nothing"
    );
    rig.track.set_frozen(None);
    harness.render_block();
    let events = rig.instrument_events.lock_ignore_poison().clone();
    let position = |what: &str| events.iter().position(|e| e == what);
    let (reset, on, render) = (position("reset"), position("on 60"), position("render"));
    assert!(reset < on && on < render, "{events:?}");
    assert_eq!(events.iter().filter(|e| *e == "reset").count(), 1);
    let chain = rig.effect_events.lock_ignore_poison().clone();
    assert_eq!(chain, ["effect reset", "effect process"], "{chain:?}");
    // And it keeps running normally afterwards.
    harness.render_block();
    assert_eq!(rig.renders.load(Ordering::Relaxed), 2);
    assert_eq!(
        rig.instrument_events
            .lock_ignore_poison()
            .iter()
            .filter(|e| *e == "reset")
            .count(),
        1
    );
}

#[test]
fn unfreezing_a_dry_track_resets_the_instrument_and_leaves_the_running_chain_alone() {
    let rig = rig(1);
    rig.track
        .set_frozen(frozen(&signal(BEAT as usize), 0, TapPoint::Dry));
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    rig.track.set_frozen(None);
    harness.render_block();
    let events = rig.instrument_events.lock_ignore_poison().clone();
    assert_eq!(events, ["reset", "render"]);
    assert!(rig
        .effect_events
        .lock_ignore_poison()
        .iter()
        .all(|e| e == "effect process"));
}

fn notes_of(log: &[TapEvent]) -> Vec<(bool, u8, u32)> {
    log.iter()
        .filter_map(|e| match e.kind {
            TapKind::NoteOn => Some((true, e.key, e.offset_frames)),
            TapKind::NoteOff => Some((false, e.key, e.offset_frames)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_frozen_track_still_carries_its_clip_notes_to_a_midi_route() {
    let notes = vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 100.0 / 24_000.0,
            length_beats: 80.0 / 24_000.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 150.0 / 24_000.0,
            length_beats: 40.0 / 24_000.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ];
    let log_with = |frozen_dry: Option<TapPoint>| {
        let rig = rig(1);
        rig.track.set_midi_notes(notes.clone());
        rig.track.set_note_listeners(1);
        if let Some(tap) = frozen_dry {
            rig.track.set_frozen(frozen(&signal(BLOCK), 0, tap));
        }
        let harness = playing_at(vec![rig.track.clone()], 0);
        harness.render_block();
        let log = rig.track.note_out.contents();
        (notes_of(&log), rig.renders.load(Ordering::Relaxed))
    };
    let (live, live_renders) = log_with(None);
    let (dry, dry_renders) = log_with(Some(TapPoint::Dry));
    let (wet, wet_renders) = log_with(Some(TapPoint::Wet));
    assert_eq!(live.len(), 4, "{live:?}");
    assert_eq!((live_renders, dry_renders, wet_renders), (1, 0, 0));
    assert_eq!(dry, live);
    assert_eq!(wet, live);
}

#[test]
fn live_keys_to_a_frozen_track_are_dropped_not_queued() {
    let rig = rig(1);
    rig.track
        .set_frozen(frozen(&signal(BEAT as usize), 0, TapPoint::Dry));
    rig.track.note_on(72, 100);
    let harness = playing_at(vec![rig.track.clone()], 0);
    harness.render_block();
    rig.track.set_frozen(None);
    harness.render_block();
    let events = rig.instrument_events.lock_ignore_poison().clone();
    assert!(!events.iter().any(|e| e == "on 72"), "{events:?}");
}

#[test]
fn a_frozen_block_allocates_nothing() {
    // Plain fakes: the probes record into Strings.
    struct Halve;
    impl crate::effects::Effect for Halve {
        fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            buffer.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let rig = rig(1);
    rig.track.set_instrument(Some(Box::new(ConstantInstrument)));
    rig.track.effects.edit(|slots| {
        slots.clear();
        slots.push(slot(Box::new(Halve), 0));
    });
    rig.track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 3.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    rig.track.set_note_listeners(1);
    let buffer = signal(2 * BEAT as usize);
    let harness = playing_at(vec![rig.track.clone()], 2 * BEAT - 600);
    harness.loop_range.store(1.0, 2.0);
    let mut scratch = BlockScratch::new(BLOCK);
    for tap in [TapPoint::Dry, TapPoint::Wet] {
        rig.track.set_frozen(frozen(&buffer, 0, tap));
        harness.render_into(&mut scratch); // warm-up: installs the buffer
        harness.render_into(&mut scratch);
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..6 {
            harness.render_into(&mut scratch); // crosses the wrap
        }
        let after = alloc_counter::thread_alloc_count();
        assert_eq!(before, after, "a frozen {tap:?} block must not allocate");
    }
    harness.collect_retired();
}
