//! Tempo-synced effects and sidechains behind a path with latency: a slot
//! reads the song position its audio carries, and a sidechain tap lines up
//! with the audio it keys. 120 BPM at 48 kHz: one beat is 24 000 frames.

use super::*;
use crate::effects::{Effect, EffectControl, EffectSlot};
use crate::instrument::TransportInfo;

const BEAT: usize = 24_000;

/// A click (1.0 on both channels) on every frame its transport's song
/// position crosses a whole beat, extrapolated from the block start.
struct BeatClickEffect {
    transport: TransportInfo,
}
impl Effect for BeatClickEffect {
    fn set_transport(&mut self, transport: &TransportInfo, _playhead_samples: u64) {
        self.transport = *transport;
    }
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        let per_frame = self.transport.tempo_bpm as f64 / 60.0 / sample_rate as f64;
        for (frame, samples) in buffer.chunks_exact_mut(channels).enumerate() {
            let pos = self.transport.song_pos_beats + frame as f64 * per_frame;
            if (pos + 1e-9).floor() > (pos - per_frame + 1e-9).floor() {
                samples.fill(1.0);
            }
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Outputs its control's value (percent of its 0..100 range) on every frame.
struct ControlLevelEffect {
    value: Arc<AtomicF32>,
}
impl Effect for ControlLevelEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer.fill(self.value.get() / 100.0);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Replaces its audio with its sidechain, or adds the sidechain to it (`sum`).
struct SidechainCopyEffect {
    sum: bool,
}
impl Effect for SidechainCopyEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        match sidechain {
            Some(tap) if tap.len() == buffer.len() && self.sum => {
                buffer.iter_mut().zip(tap).for_each(|(b, t)| *b += t)
            }
            Some(tap) if tap.len() == buffer.len() => buffer.copy_from_slice(tap),
            _ if self.sum => {}
            _ => buffer.fill(0.0),
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

pub(super) fn slot_of(
    effect: Box<dyn Effect>,
    latency: u32,
    controls: Vec<EffectControl>,
) -> Arc<EffectSlot> {
    let slot = EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        effect,
        None,
    );
    slot.latency.store(latency, Ordering::Relaxed);
    slot
}

pub(super) fn latency_slot(latency: u32) -> Arc<EffectSlot> {
    slot_of(
        Box::new(LatencyEffect {
            history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
        }),
        latency,
        Vec::new(),
    )
}

fn beat_click_slot() -> Arc<EffectSlot> {
    slot_of(
        Box::new(BeatClickEffect {
            transport: TransportInfo::default(),
        }),
        0,
        Vec::new(),
    )
}

/// A track with no instrument, its chain `slots`, out at unity.
pub(super) fn chain_track(id: u64, slots: Vec<Arc<EffectSlot>>) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.effects.edit(|chain| chain.extend(slots));
    track
}

fn play(harness: &MixHarness, frames: usize) -> Vec<f32> {
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_frames(frames)
}

/// A kick (an impulse on the first frame) on one track and the beat click
/// of a synced effect on another land on the same output frame, however
/// much latency sits before the effect.
#[test]
fn a_synced_effect_after_a_latent_one_clicks_on_the_kicks_frame() {
    for latency in [0u32, 480] {
        let kick = impulse_track(1, 0);
        let mut slots = Vec::new();
        if latency > 0 {
            slots.push(latency_slot(latency));
        }
        slots.push(beat_click_slot());
        let clicker = chain_track(2, slots);
        let harness = MixHarness::new(vec![kick, clicker]);
        let frames = impulse_frames(&play(&harness, 2048));
        assert_eq!(
            frames,
            vec![latency as usize],
            "latency {latency}: kick and click share one output frame"
        );
    }
}

/// The same through a Bus whose input arrives late, and a click on the
/// Master chain behind the latest path.
#[test]
fn a_synced_effect_on_a_bus_or_master_follows_the_latency_into_it() {
    let kick = impulse_track(1, 0);
    let latent = impulse_track(2, 480);
    latent.set_instrument(None);
    let bus = chain_track(3, vec![beat_click_slot()]);
    latent.set_route_targets(vec![(bus.clone(), 100.0)]);
    latent.set_routes_to_master(false);
    let harness = MixHarness::new(vec![kick, latent, bus]);
    assert_eq!(impulse_frames(&play(&harness, 2048)), vec![480], "bus");

    let kick = impulse_track(1, 0);
    let latent = impulse_track(2, 480);
    latent.set_instrument(None);
    let harness = MixHarness::new(vec![kick, latent]);
    harness
        .master_effects
        .edit(|chain| chain.push(beat_click_slot()));
    // The kick lands on 480; the click is its own, so it is the one frame
    // the master chain adds besides.
    assert_eq!(impulse_frames(&play(&harness, 2048)), vec![480], "master");
}

/// A parameter step on a slot behind a latent effect reaches the output on
/// the beat it was drawn on: the block's value is read at the position its
/// audio carries.
#[test]
fn automation_on_a_slot_after_a_latent_effect_steps_on_the_beat() {
    let value = Arc::new(AtomicF32::new(0.0));
    let control = EffectControl::new("Level".to_string(), value.clone(), 0.0, 100.0, 0.0);
    let level = slot_of(Box::new(ControlLevelEffect { value }), 0, vec![control]);
    let slot_id = level.id;
    let track = chain_track(1, vec![latency_slot(512), level]);
    let harness = MixHarness::new(vec![track]);
    let point = |id, time_beats, value| crate::automation::AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    };
    harness
        .automation_tracks
        .publish(vec![crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 4.0,
                points: vec![
                    point(1, 0.0, 0.0),
                    point(2, 1.0 - 1e-6, 0.0),
                    point(3, 1.0, 100.0),
                    point(4, 4.0, 100.0),
                ]
                .into(),
            }],
        }]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut first_audible = None;
    for block in 0..(BEAT + 2048) / 64 {
        let out = harness.render_frames(64);
        if let Some(frame) = out.chunks(2).position(|f| f[0].abs() > 1e-6) {
            first_audible = Some(block * 64 + frame);
            break;
        }
    }
    assert_eq!(first_audible, Some(BEAT + 512));
}

/// A track keyed from a source with latency lines the keyed signal up
/// with the source's own audio at Master: the consumer's input waits for
/// the source, and a consumer with latency of its own before the slot
/// waits only for the difference. With the source's gain-0 route into the consumer, as the app
/// makes it, the consumer and the rest of the song (track 3) reach Master with the source too.
#[test]
fn a_sidechain_lines_up_with_a_source_that_has_latency() {
    // `own_sound`: the consumer plays an impulse of its own and sums the key into it.
    for (source_latency, consumer_latency, rope, own_sound) in [
        (480u32, 0u32, false, false),
        (480, 128, false, false),
        (100, 300, false, false),
        (480, 0, true, false),
        (480, 128, true, false),
        (100, 300, true, false),
        (480, 0, true, true),
    ] {
        let source = impulse_track(1, source_latency);
        let mut slots = Vec::new();
        if consumer_latency > 0 {
            slots.push(latency_slot(consumer_latency));
        }
        let copy = slot_of(
            Box::new(SidechainCopyEffect { sum: own_sound }),
            0,
            Vec::new(),
        );
        copy.set_live(crate::effects::SlotInput::Sidechain, Some(1));
        slots.push(copy);
        let consumer = chain_track(2, slots);
        if own_sound {
            consumer.set_instrument(Some(Box::new(ImpulseInstrument { fired: false })));
        }
        let chain = consumer.clone();
        if rope {
            source.set_route_targets(vec![(consumer.clone(), 0.0)]);
        }
        // The source's own audio is the reference.
        let harness = MixHarness::new(vec![source, consumer, impulse_track(3, 0)]);
        let frames = impulse_frames(&play(&harness, 2048));
        let expected = source_latency.max(consumer_latency) as usize;
        assert_eq!(
            frames,
            vec![expected],
            "source {source_latency}, consumer {consumer_latency}, rope {rope}: the key, the source and the song share a frame"
        );
        assert_eq!(
            chain
                .effects
                .sidechain_misaligned_blocks
                .load(Ordering::Relaxed),
            0
        );
    }
}

/// A source later than the audio at the slot (nothing made the input wait)
/// is used as it is, undelayed, and counted.
#[test]
fn a_sidechain_source_that_cannot_be_waited_for_is_counted() {
    let copy = slot_of(Box::new(SidechainCopyEffect { sum: false }), 0, Vec::new());
    copy.set_live(crate::effects::SlotInput::Sidechain, Some(2));
    let consumer = chain_track(1, vec![copy]);
    let mut buffer = vec![0.0f32; 16];
    let mut scratch = Vec::new();
    let mut run = |source_late: u32| {
        crate::lock::as_audio_thread(|| {
            consumer.effects.process(
                &mut buffer,
                2,
                48_000,
                &TransportInfo::default(),
                0,
                crate::effects::InputLateness {
                    frames: 100,
                    frames_since_wrap: u64::MAX,
                },
                &mut scratch,
                &mut |_, tap| {
                    tap.clear();
                    tap.resize(16, 0.5);
                    Some(source_late)
                },
            )
        });
        consumer
            .effects
            .sidechain_misaligned_blocks
            .load(Ordering::Relaxed)
    };
    assert_eq!(run(40), 0, "a source earlier than the audio is delayed");
    assert_eq!(run(500), 1, "a later one is counted");
    assert!(buffer.iter().all(|s| *s == 0.5), "and still keyed from");
}

/// The synced position stays inside the loop after a wrap: the part of the
/// delayed audio older than the wrap carries the pre-wrap position.
#[test]
fn a_synced_effect_after_a_latent_one_never_sees_a_negative_position_after_a_wrap() {
    let positions = Arc::new(Mutex::new(Vec::new()));
    struct Recording(Arc<Mutex<Vec<f64>>>);
    impl Effect for Recording {
        fn set_transport(&mut self, transport: &TransportInfo, _playhead_samples: u64) {
            self.0.lock_ignore_poison().push(transport.song_pos_beats);
        }
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let track = chain_track(
        1,
        vec![
            latency_slot(480),
            slot_of(Box::new(Recording(positions.clone())), 0, Vec::new()),
        ],
    );
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(4.0);
    harness.loop_range.store(0.0, 0.5);
    harness.playing.store(true, Ordering::Relaxed);
    // 0.5 beat is 12 000 frames: several wraps in 40 blocks of 1000.
    for _ in 0..40 {
        harness.render_frames(1000);
    }
    let seen = positions.lock_ignore_poison();
    let wrapped: Vec<f64> = seen.iter().copied().skip(13).collect();
    assert!(
        wrapped.iter().all(|p| *p > -1e-9),
        "after the first pass every position is inside the loop: {wrapped:?}"
    );
}

/// The shifted transport and the sidechain alignment run without
/// allocating once the scratch has grown.
#[test]
fn mix_callback_with_a_sidechain_wait_and_a_synced_slot_does_not_allocate() {
    let source = impulse_track(1, 480);
    let copy = slot_of(Box::new(SidechainCopyEffect { sum: false }), 0, Vec::new());
    copy.set_live(crate::effects::SlotInput::Sidechain, Some(1));
    let consumer = chain_track(2, vec![latency_slot(128), copy, beat_click_slot()]);
    let harness = MixHarness::new(vec![source, consumer]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..20 {
        harness.render_into(&mut scratch);
    }
    assert_eq!(before, alloc_counter::thread_alloc_count());
}

/// `TransportInfo::delayed`: the position the late audio carries.
#[test]
fn a_delayed_transport_carries_the_position_of_the_late_audio() {
    let base = TransportInfo {
        tempo_bpm: 120.0,
        playing: true,
        song_pos_beats: 2.0,
        playhead_samples: 2 * BEAT as u64,
        loop_start_beats: 1.0,
        loop_end_beats: 3.0,
        ..Default::default()
    };
    let late = base.delayed(&FLAT_120, 480, 48_000, u64::MAX);
    assert!((late.song_pos_beats - (2.0 - 480.0 / BEAT as f64)).abs() < 1e-12);
    assert_eq!(late.playhead_samples, 2 * BEAT as u64 - 480);

    let stopped = TransportInfo {
        playing: false,
        ..base
    };
    assert_eq!(
        stopped
            .delayed(&FLAT_120, 480, 48_000, u64::MAX)
            .song_pos_beats,
        2.0
    );

    // At the song start the beat count goes negative, the sample count stops at 0.
    let start = TransportInfo {
        song_pos_beats: 0.0,
        playhead_samples: 0,
        loop_start_beats: 0.0,
        ..base
    };
    let before_start = start.delayed(&FLAT_120, 480, 48_000, u64::MAX);
    assert!(before_start.song_pos_beats < 0.0);
    assert_eq!(before_start.playhead_samples, 0);

    // 100 frames after a wrap to beat 1, audio 480 late is 380 frames older
    // than the wrap: it carries a position near the loop end.
    let wrapped = TransportInfo {
        song_pos_beats: 1.0 + 100.0 / BEAT as f64,
        playhead_samples: BEAT as u64 + 100,
        ..base
    };
    let carried = wrapped.delayed(&FLAT_120, 480, 48_000, 100);
    assert!((carried.song_pos_beats - (3.0 - 380.0 / BEAT as f64)).abs() < 1e-9);
    assert_eq!(carried.playhead_samples, 3 * BEAT as u64 - 380);
    // Further than the delay from the wrap, nothing is older than it.
    let settled = TransportInfo {
        song_pos_beats: 1.0 + 600.0 / BEAT as f64,
        playhead_samples: BEAT as u64 + 600,
        ..base
    }
    .delayed(&FLAT_120, 480, 48_000, 600);
    assert!((settled.song_pos_beats - (1.0 + 120.0 / BEAT as f64)).abs() < 1e-9);
}
