//! Add and Multiply automation lanes through the callback: the heard value they stamp, when it
//! lands and lapses, and that the knob's own value is never touched by them.

use super::sync_latency_tests::{chain_track, latency_slot, slot_of};
use super::*;
use crate::automation::{AutomationPoint, ClipMode, PlacedAutomationClip, PlacedAutomationTrack};
use crate::effects::{EffectControl, NoopEffect};
use crate::parameters::{ParameterId, ParameterOwner};

pub(super) const BEAT: usize = 24_000;

pub(super) fn effect_target(slot_id: u64, index: usize) -> ParameterId {
    ParameterId::PluginParam(ParameterOwner::TrackEffect(1, slot_id), index)
}

fn strip_target(track_id: u64, index: usize) -> ParameterId {
    ParameterId::PluginParam(ParameterOwner::TrackStrip(track_id), index)
}

/// A lane of `mode` with one clip over beats `start..start + length`, flat at `percent`.
pub(super) fn lane(
    target: ParameterId,
    mode: ClipMode,
    (start, length): (f32, f32),
    percent: f32,
) -> PlacedAutomationTrack {
    let point = |id, time_beats| AutomationPoint {
        id,
        time_beats,
        value: percent,
        tension: 0.0,
    };
    PlacedAutomationTrack::new(
        Some(target),
        vec![PlacedAutomationClip::new(
            start,
            length,
            vec![point(1, start), point(2, start + length)],
        )],
    )
    .with_mode(mode)
}

pub(super) fn long(target: ParameterId, mode: ClipMode, percent: f32) -> PlacedAutomationTrack {
    lane(target, mode, (0.0, 400.0), percent)
}

/// A 0..100 linear control that starts at 20.
pub(super) fn control(name: &str) -> EffectControl {
    EffectControl::new(
        name.to_string(),
        Arc::new(AtomicF32::new(20.0)),
        0.0,
        100.0,
        20.0,
    )
}

/// Track 1 with one slot holding `controls` (after `latency` frames of delay), in a harness.
fn rig(controls: &[EffectControl], latency: u32) -> (MixHarness, u64) {
    let slot = slot_of(Box::new(NoopEffect), 0, controls.to_vec());
    let slot_id = slot.id;
    let mut slots = Vec::new();
    if latency > 0 {
        slots.push(latency_slot(latency));
    }
    slots.push(slot);
    let harness = MixHarness::new(vec![chain_track(1, slots)]);
    harness.playing.store(true, Ordering::Relaxed);
    (harness, slot_id)
}

fn assert_close(got: Option<f32>, want: f32, what: &str) {
    let got = got.unwrap_or(f32::NAN);
    assert!((got - want).abs() < 1e-3, "{what}: {got} against {want}");
}

pub(super) fn heard(harness: &MixHarness, control: &EffectControl) -> Option<f32> {
    control.heard.at(harness.last_serial())
}

#[test]
fn without_adjust_clips_the_render_is_bit_identical() {
    // Volume driven by Absolute automation, by the knob alone (set to where the automation
    // puts it) and with neutral adjust lanes (Add at 50 % is +0, Multiply at 50 % is x1) on
    // top: the same bits, and nothing stamped.
    let play = |lanes: &[ClipMode], knob: Option<f32>| {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_routes_to_master(true);
        let harness = MixHarness::new(vec![track.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        let volume = strip_target(1, crate::parameters::strip::VOLUME);
        harness.automation_tracks.publish(
            lanes
                .iter()
                .map(|&mode| {
                    long(
                        volume,
                        mode,
                        if mode == ClipMode::Absolute {
                            30.0
                        } else {
                            50.0
                        },
                    )
                })
                .collect(),
        );
        if let Some(knob) = knob {
            track.set_output_gain(knob);
        }
        let out: Vec<u32> = (0..4)
            .flat_map(|_| harness.render_block())
            .map(f32::to_bits)
            .collect();
        let serial = harness.last_serial();
        assert_eq!(
            track.volume_control.heard.at(serial),
            None,
            "nothing stamped"
        );
        (out, track.output_gain())
    };
    let (automated, gain) = play(&[ClipMode::Absolute], None);
    assert_ne!(gain, 100.0, "automation moved the knob");
    assert_eq!(play(&[], Some(gain)).0, automated, "the knob alone");
    let neutral = [ClipMode::Absolute, ClipMode::Add, ClipMode::Multiply];
    assert_eq!(
        play(&neutral, None),
        (automated, gain),
        "neutral adjust lanes"
    );
}

#[test]
fn add_and_multiply_land_on_the_block_covering_the_beat_at_the_slots_delayed_position() {
    let (add, mul) = (control("Add"), control("Multiply"));
    let (harness, slot) = rig(&[add.clone(), mul.clone()], 512);
    harness.automation_tracks.publish(vec![
        lane(effect_target(slot, 0), ClipMode::Add, (1.0, 2.0), 100.0),
        lane(
            effect_target(slot, 1),
            ClipMode::Multiply,
            (1.0, 2.0),
            100.0,
        ),
    ]);
    let (mut first_add, mut first_mul) = (None, None);
    for block in 0..(BEAT + 2048) / 64 {
        harness.render_frames(64);
        if first_add.is_none() && heard(&harness, &add).is_some() {
            first_add = Some(block);
            assert_eq!(heard(&harness, &add), Some(70.0), "20 % + 50 %");
        }
        if first_mul.is_none() && heard(&harness, &mul).is_some() {
            first_mul = Some(block);
            assert_eq!(heard(&harness, &mul), Some(40.0), "20 % x 2");
        }
    }
    // The slot sits behind 512 frames of latency: the clip's first beat is heard in the block
    // that starts 512 frames after the beat's own.
    let expected = Some((BEAT + 512).div_ceil(64));
    assert_eq!((first_add, first_mul), (expected, expected));
}

#[test]
fn an_adjust_clip_stamps_only_inside_its_length() {
    let c = control("Add");
    let (harness, slot) = rig(std::slice::from_ref(&c), 0);
    harness.automation_tracks.publish(vec![lane(
        effect_target(slot, 0),
        ClipMode::Add,
        (1.0, 1.0),
        100.0,
    )]);
    let mut stamped = Vec::new();
    for block in 0..(3 * BEAT) / 64 {
        harness.render_frames(64);
        if heard(&harness, &c).is_some() {
            stamped.push(block);
        }
    }
    assert_eq!(stamped.first(), Some(&(BEAT / 64)));
    assert_eq!(stamped.last(), Some(&(2 * BEAT / 64 - 1)));
    assert_eq!(
        stamped.len(),
        BEAT / 64,
        "one beat of blocks, no hold after it"
    );
}

#[test]
fn an_adjustment_never_writes_value() {
    let (add, mul, both) = (control("Add"), control("Mul"), control("Both"));
    let (harness, slot) = rig(&[add.clone(), mul.clone(), both.clone()], 0);
    harness.automation_tracks.publish(vec![
        long(effect_target(slot, 0), ClipMode::Add, 80.0),
        long(effect_target(slot, 1), ClipMode::Multiply, 75.0),
        long(effect_target(slot, 2), ClipMode::Add, 80.0),
        long(effect_target(slot, 2), ClipMode::Multiply, 75.0),
    ]);
    for _ in 0..8 {
        harness.render_frames(64);
        for c in [&add, &mul, &both] {
            assert_eq!(c.value.get(), 20.0, "the knob keeps its own value");
        }
    }
    assert_eq!(heard(&harness, &add), Some(50.0), "20 + 30");
    let factor = 2f32.powf(0.5);
    assert!((heard(&harness, &mul).unwrap() - 20.0 * factor).abs() < 1e-3);
    // Multiply first, then Add.
    assert!((heard(&harness, &both).unwrap() - (20.0 * factor + 30.0)).abs() < 1e-3);
}

#[test]
fn the_heard_value_is_clamped_to_the_knobs_travel() {
    let (c, d) = (control("Up"), control("Down"));
    let (harness, slot) = rig(&[c.clone(), d.clone()], 0);
    harness.automation_tracks.publish(vec![
        long(effect_target(slot, 0), ClipMode::Add, 100.0),
        long(effect_target(slot, 0), ClipMode::Add, 100.0),
        long(effect_target(slot, 0), ClipMode::Add, 100.0),
        long(effect_target(slot, 1), ClipMode::Add, 0.0),
        long(effect_target(slot, 1), ClipMode::Add, 0.0),
    ]);
    harness.render_frames(64);
    assert_eq!(heard(&harness, &c), Some(100.0));
    assert_eq!(heard(&harness, &d), Some(0.0));
}

#[test]
fn neutral_delivers_value() {
    let (c, m) = (control("Add"), control("Mul"));
    let (harness, slot) = rig(&[c.clone(), m.clone()], 0);
    harness.automation_tracks.publish(vec![
        long(effect_target(slot, 0), ClipMode::Add, 50.0),
        long(effect_target(slot, 1), ClipMode::Multiply, 50.0),
    ]);
    harness.render_frames(64);
    let serial = harness.last_serial();
    for c in [&c, &m] {
        assert_eq!(
            heard(&harness, c),
            None,
            "no heard value for a neutral adjustment"
        );
        assert_eq!(c.delivered_value(serial), 20.0);
    }
}

#[test]
fn the_latch_pauses_absolute_but_not_add_or_multiply() {
    let (abs_add, mul) = (control("Abs+Add"), control("Mul"));
    let (harness, slot) = rig(&[abs_add.clone(), mul.clone()], 0);
    harness.automation_tracks.publish(vec![
        long(effect_target(slot, 0), ClipMode::Absolute, 50.0),
        long(effect_target(slot, 0), ClipMode::Add, 60.0),
        long(effect_target(slot, 1), ClipMode::Multiply, 100.0),
    ]);
    harness.render_frames(64);
    assert_eq!(abs_add.value.get(), 50.0, "Absolute moves the knob");
    assert_close(
        heard(&harness, &abs_add),
        60.0,
        "its base is the lane's 50 %",
    );
    assert_close(heard(&harness, &mul), 40.0, "20 % x 2");

    // The user takes both knobs: Absolute stops, the adjustments go on over where they sit.
    for c in [&abs_add, &mul] {
        c.set_user_controlled(true);
    }
    abs_add.value.set(30.0);
    mul.value.set(10.0);
    harness.render_frames(64);
    assert_eq!(abs_add.value.get(), 30.0, "Absolute is paused");
    assert_close(heard(&harness, &abs_add), 40.0, "30 % + 10 %");
    assert_close(heard(&harness, &mul), 20.0, "10 % x 2");
}

#[test]
fn after_stop_a_deleted_lane_or_a_missed_lock_the_next_block_delivers_value() {
    let c = control("Add");
    let (harness, slot) = rig(std::slice::from_ref(&c), 0);
    let adjust = || vec![long(effect_target(slot, 0), ClipMode::Add, 100.0)];
    let delivered = |harness: &MixHarness| c.delivered_value(harness.last_serial());
    harness.automation_tracks.publish(adjust());
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 70.0);

    // A deleted lane.
    harness.automation_tracks.publish(Vec::new());
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 20.0, "deleted lane");

    // After Stop.
    harness.automation_tracks.publish(adjust());
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 70.0);
    harness.playing.store(false, Ordering::Relaxed);
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 20.0, "stopped");
    harness.playing.store(true, Ordering::Relaxed);

    // A missed lock: the chain's slots are busy, the pass skips the target.
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 70.0);
    let track = harness.published_tracks()[0].clone();
    {
        let _busy = track.effects.slots_mutex_for_test().lock_structural();
        harness.render_frames(64);
    }
    assert_eq!(delivered(&harness), 20.0, "missed lock");
    harness.render_frames(64);
    assert_eq!(delivered(&harness), 70.0, "and back the block after");
    assert_eq!(c.value.get(), 20.0);
}

#[test]
fn past_a_render_stop_the_last_heard_value_holds() {
    let c = control("Add");
    let (harness, slot) = rig(std::slice::from_ref(&c), 0);
    harness
        .automation_tracks
        .publish(vec![long(effect_target(slot, 0), ClipMode::Add, 100.0)]);
    harness.render.enter_with_taps(&[], 64);
    harness.render.set_stop_beats_for_test(1.0);
    let mut past = 0;
    for block in 0..(BEAT / 64 + 12) {
        harness.render_frames(64);
        if block >= BEAT / 64 {
            past += 1;
            assert_eq!(
                heard(&harness, &c),
                Some(70.0),
                "block {block} is past the stop"
            );
        }
    }
    assert!(past >= 12);
    assert_eq!(c.value.get(), 20.0);
}

#[test]
fn the_gui_bypass_toggle_flips_the_base() {
    // A slot's own bypass parameter: an Add lane holds it "on" for the audio path while the
    // GUI's toggle reads and flips the base.
    let bypass = EffectControl::new(
        "Bypass".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    );
    bypass.set_meta(crate::effects::ControlMeta {
        flags: crate::effects::ControlFlags::from_clap(
            clap_abi::CLAP_PARAM_IS_BYPASS | clap_abi::CLAP_PARAM_IS_AUTOMATABLE,
        ),
        ..Default::default()
    });
    let slot = slot_of(Box::new(NoopEffect), 0, vec![bypass.clone()]);
    let slot_id = slot.id;
    let harness = MixHarness::new(vec![chain_track(1, vec![slot.clone()])]);
    harness.playing.store(true, Ordering::Relaxed);
    // Two lanes at +50 % each lift the base's 0 % to the top of the travel.
    harness.automation_tracks.publish(vec![
        long(effect_target(slot_id, 0), ClipMode::Add, 100.0),
        long(effect_target(slot_id, 0), ClipMode::Add, 100.0),
    ]);
    harness.render_frames(64);
    let serial = harness.last_serial();
    assert!(slot.own_bypass().is_some());
    assert!(!slot.is_bypassed(), "the GUI reads the base: off");
    assert!(
        slot.is_bypassed_at(serial),
        "the audio path hears the lane: on"
    );
    slot.toggle_bypass_by_user();
    assert!(slot.is_bypassed(), "the toggle flips the base");
    assert_eq!(bypass.value.get(), 1.0);
    // Heard: 100 % + 100 %, clamped: still on.
    harness.render_frames(64);
    assert!(slot.is_bypassed_at(harness.last_serial()));
    assert_eq!(bypass.value.get(), 1.0);
}

#[test]
fn the_block_serial_survives_a_stream_rebuild_and_a_render() {
    // A rebuild and a render both build a fresh `EngineProcess` on the shared state.
    let c = control("Add");
    let slot = slot_of(Box::new(NoopEffect), 0, vec![c.clone()]);
    let slot_id = slot.id;
    let shared = Arc::new(EngineShared::new(1));
    shared.publish_tracks(vec![chain_track(1, vec![slot])]);
    shared.playing.store(true, Ordering::Relaxed);
    shared
        .automation_tracks
        .publish(vec![long(effect_target(slot_id, 0), ClipMode::Add, 100.0)]);
    let format = StreamFormat {
        sample_rate: 48_000,
        out_channels: 2,
        rates: vec![48_000],
        rate_fixed_by_server: false,
    };
    let block = |process: &mut EngineProcess| {
        let mut out = vec![0.0f32; 128];
        crate::lock::as_audio_thread(|| {
            mix_callback(
                &mut out,
                2,
                48_000,
                &shared,
                &mut process.scratch,
                &mut HardwareBlock::none(),
            )
        });
        shared.block_serial.load(Ordering::Relaxed)
    };
    let mut first = EngineProcess::new(shared.clone(), &format);
    let serials: Vec<u64> = (0..5).map(|_| block(&mut first)).collect();
    assert_eq!(serials, [1, 2, 3, 4, 5]);
    assert_eq!(c.heard.at(5), Some(70.0));

    // The lane is gone and a new stream starts: no old stamp may match any new block.
    shared.automation_tracks.publish(Vec::new());
    let mut rebuilt = EngineProcess::new(shared.clone(), &format);
    for expected in 6..16 {
        let serial = block(&mut rebuilt);
        assert_eq!(serial, expected, "the serial goes on, never restarts");
        assert_eq!(c.delivered_value(serial), 20.0, "block {serial}");
    }
}

#[test]
fn parallel_equals_serial_with_adjust_clips() {
    use super::graph_fixture::{build, Fnv};
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..40 {
        let adjust = |fixture: &super::graph_fixture::Fixture| {
            let n = fixture.harness.published_tracks().len() as u64;
            let mut lanes = Vec::new();
            for id in 1..=n {
                let volume = strip_target(id, crate::parameters::strip::VOLUME);
                let pan = strip_target(id, crate::parameters::strip::PAN);
                lanes.push(long(volume, ClipMode::Absolute, 60.0 + id as f32));
                lanes.push(long(volume, ClipMode::Add, 40.0 + id as f32));
                lanes.push(long(volume, ClipMode::Multiply, 30.0 + 7.0 * id as f32));
                lanes.push(long(pan, ClipMode::Add, 70.0 - id as f32));
                lanes.push(long(pan, ClipMode::Multiply, 62.0));
            }
            fixture.harness.automation_tracks.publish(lanes);
        };
        let (mut serial, mut parallel, mut plain) = (Fnv::new(), Fnv::new(), Fnv::new());
        let fixture = build(seed, 2);
        adjust(&fixture);
        fixture.run(256, 8, &mut serial);
        let fixture = build(seed, 2);
        adjust(&fixture);
        fixture
            .harness
            .enable_graph_for_test(pool.clone(), 3, Some(3));
        fixture.run(256, 8, &mut parallel);
        assert_eq!(parallel.0, serial.0, "seed {seed}");
        build(seed, 2).run(256, 8, &mut plain);
        assert_ne!(plain.0, serial.0, "seed {seed}: the adjustments are heard");
    }
}

#[test]
fn no_allocation_with_65_adjusted_targets() {
    // 64 controls of one slot and the track's volume, each with an Add and a Multiply lane.
    let controls: Vec<EffectControl> = (0..64).map(|i| control(&format!("P{i}"))).collect();
    let slot = slot_of(Box::new(NoopEffect), 0, controls);
    let slot_id = slot.id;
    let track = chain_track(1, vec![slot]);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut targets: Vec<ParameterId> = (0..64).map(|i| effect_target(slot_id, i)).collect();
    targets.push(strip_target(1, crate::parameters::strip::VOLUME));
    let lanes = targets
        .iter()
        .flat_map(|&t| {
            [
                long(t, ClipMode::Add, 70.0),
                long(t, ClipMode::Multiply, 60.0),
            ]
        })
        .collect();
    harness.automation_tracks.publish(lanes);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the first block");
    let before = counts();
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    assert_eq!(counts(), before, "(allocations, frees) in the blocks after");
    assert!(scratch.output.iter().any(|&s| s != 0.0));
}
