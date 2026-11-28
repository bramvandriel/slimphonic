//! The live input path: a bound track's monitor signal, and the Input gain and pan stage.

use super::*;

/// A Recording track's bound input (`TrackHandle::input`) is a live
/// signal path, distinct from its Sampler-driven clip playback: even
/// with the transport stopped and no clips placed, a bound track's
/// live input must still reach Master (this is the "monitor" a
/// Recording track's input knob shows a VU meter for).
#[test]
fn a_bound_track_s_live_input_reaches_master() {
    let track = TrackHandle::new(1);
    track.set_input_gain(100.0);
    track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track]);
    // No playback at all -- this is monitoring, not clip playback.
    harness.playing.store(false, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().any(|&s| s.abs() > 0.01),
        "a bound track's live input should reach master even while stopped, got silence"
    );
}

/// With no Input knobs on a Recording track, its fader alone sets the monitor level: the live
/// input at the neutral input stage follows the fader, loudest at 100 and silent at 0.
#[test]
fn a_bound_track_s_monitor_follows_its_fader() {
    let peak_at = |fader: f32| {
        let track = TrackHandle::new(1);
        track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
        track.set_routes_to_master(true);
        track.set_output_gain(fader);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(false, Ordering::Relaxed);
        // The fader ramps in over the first block.
        harness.render_block();
        harness
            .render_block()
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let (loud, half, off) = (peak_at(100.0), peak_at(50.0), peak_at(0.0));
    assert!(loud > 0.01, "the monitor sounds");
    assert!(half > 0.0 && half < loud, "a lower fader is quieter");
    assert!(off < 1e-6, "fader at zero is silent");
}

/// Muting a bound track silences its live input exactly like
/// everything else on it -- the monitor "switch" is just mute, per
/// `plans/20260919.AudioInput.md`.
#[test]
fn muting_a_bound_track_silences_its_live_input() {
    let track = TrackHandle::new(1);
    track.set_input_gain(100.0);
    track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    track.set_routes_to_master(true);
    track.set_muted(true);
    let harness = MixHarness::new(vec![track]);
    let output = harness.render_block();
    assert!(
        output.iter().all(|&s| s.abs() < 1e-6),
        "a muted bound track's live input must not reach master"
    );
}

/// The input monitor path on the audio thread: a muted track's monitor
/// is drained (so it neither overflows nor counts), an unmuted one that
/// runs dry counts a starved block, and neither allocates or frees.
#[test]
fn the_input_monitor_path_counts_starvation_drains_muted_inputs_and_never_allocates() {
    use crate::audio_input::{AudioInputBackend, InputChannels, InputPick};
    let inputs = crate::audio_backend::fake::FakeInputBackend::new(&[("in", 1)]);
    let pick = InputPick {
        source_id: "in".to_string(),
        source_channels: 1,
        channels: InputChannels::Mono(0),
    };
    // Two taps on one device: each block feeds both.
    let live = inputs.open(&pick, 48_000).unwrap();
    let muted = inputs.open(&pick, 48_000).unwrap();
    let live_track = TrackHandle::new(1);
    live_track.set_input_gain(100.0);
    live_track.set_routes_to_master(true);
    live_track.set_input(Some(live.clone()));
    let muted_track = TrackHandle::new(2);
    muted_track.set_routes_to_master(true);
    muted_track.set_muted(true);
    muted_track.set_input(Some(muted.clone()));
    let harness = MixHarness::new(vec![live_track, muted_track]);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let block_frames = crate::effects::MAX_BLOCK_FRAMES;
    let input = vec![0.25; block_frames];
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };

    // A block and a little more: the monitor starts once a capture block
    // (the fake's 512 frames) more than it reads is queued.
    inputs.pump("in", &input, 0, 0);
    inputs.pump("in", &input[..512], 0, 0);
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) with live input");
    assert!(
        scratch.output.iter().any(|&s| s != 0.0),
        "the input is heard"
    );
    assert_eq!(muted.losses(), Default::default());

    // Nothing captured for this block: the running monitor starves once.
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) on a starved block");
    assert_eq!(live.losses().monitor_starved, 1);

    // Seconds of input on the muted track: drained every block, so its
    // ring never fills and nothing counts.
    for _ in 0..(48_000 * 3 / block_frames) {
        inputs.pump("in", &input, 0, 0);
        harness.render_into(&mut scratch);
    }
    assert_eq!(muted.losses(), Default::default());
    let mut rest = vec![0.0; 64];
    assert_eq!(muted.pop_monitor_stereo(&mut rest), 0, "drained, not left");
    harness.collect_retired();
}

/// A centered Input pan leaves the signal bit for bit as the input gain
/// alone made it (`signal * gain / 100`).
#[test]
fn a_centered_input_pan_is_bit_identical_to_the_gain_alone() {
    for gain in [100.0f32, 73.0, 37.5, 120.0] {
        let (_, _, tap) = input_stage_tap(ramp_left, ramp_right, gain, crate::DEFAULT_PAN);
        let g = gain / 100.0;
        for (k, frame) in tap.chunks(2).enumerate() {
            assert_eq!(
                frame[0].to_bits(),
                (ramp_left(k) * g).to_bits(),
                "L {k} at {gain}"
            );
            assert_eq!(
                frame[1].to_bits(),
                (ramp_right(k) * g).to_bits(),
                "R {k} at {gain}"
            );
        }
    }
}

/// Input pan and the Mixer's pan are one law ([`pan_law`]); the input
/// stage's is only normalized to unity at the center.
#[test]
fn the_input_pan_law_is_the_mixer_pan_law_normalized_to_the_center() {
    let (center, _) = pan_law(0.5);
    for pan in [0.0f32, 10.0, 25.0, 50.0, 70.0, 100.0] {
        let (l, r) = pan_law(pan / 100.0);
        let (in_l, in_r) = input_stage_gains(100.0, pan);
        assert!((in_l - l / center).abs() < 1e-6, "{pan}");
        assert!((in_r - r / center).abs() < 1e-6, "{pan}");
    }
    assert_eq!(input_stage_gains(80.0, 50.0), (0.8, 0.8));
}

/// Hard left/right: a mono source keeps its power in one channel, a
/// stereo source keeps just that side, as the Mixer's pan does.
#[test]
fn a_hard_input_pan_moves_a_mono_and_a_stereo_source_to_one_side() {
    let root2 = std::f32::consts::SQRT_2;
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    let (_, _, mono_left) = input_stage_tap(half, half, 100.0, 0.0);
    let (_, _, mono_right) = input_stage_tap(half, half, 100.0, 100.0);
    let (_, _, stereo_left) = input_stage_tap(half, quarter, 100.0, 0.0);
    let (_, _, stereo_right) = input_stage_tap(half, quarter, 100.0, 100.0);
    for k in 0..256 {
        let at = |tap: &[f32]| (tap[k * 2], tap[k * 2 + 1]);
        let (l, r) = at(&mono_left);
        assert!(close(l, 0.5 * root2) && r == 0.0, "mono left {l} {r}");
        assert!(
            close(l * l, 0.5 * 0.5 + 0.5 * 0.5),
            "the mono source's power"
        );
        let (l, r) = at(&mono_right);
        assert!(l == 0.0 && close(r, 0.5 * root2), "mono right {l} {r}");
        let (l, r) = at(&stereo_left);
        assert!(close(l, 0.5 * root2) && r == 0.0, "stereo left {l} {r}");
        let (l, r) = at(&stereo_right);
        assert!(l == 0.0 && close(r, 0.25 * root2), "stereo right {l} {r}");
    }
}

/// On a stereo source, Input pan at `p` sounds as the Mixer pan at `p`
/// does: the master output is the same either way.
#[test]
fn input_pan_on_a_stereo_source_matches_the_mixer_pan() {
    let master = |input_pan: f32, mixer_pan: f32| {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(StereoSignalInstrument {
            left: half,
            right: quarter,
        })));
        track.set_input_pan(input_pan);
        track.set_pan(mixer_pan);
        MixHarness::new(vec![track]).render_block()
    };
    for pan in [0.0f32, 25.0, 70.0, 100.0] {
        let by_input = master(pan, crate::DEFAULT_PAN);
        let by_mixer = master(crate::DEFAULT_PAN, pan);
        assert!(energy(&by_input) > 0.0);
        for (a, b) in by_input.iter().zip(&by_mixer) {
            assert!((a - b).abs() < 1e-5, "pan {pan}: {a} vs {b}");
        }
    }
}

/// An Input pan move ramps across the next block: no step.
#[test]
fn an_input_pan_move_ramps_across_the_block() {
    let (track, harness, _) = input_stage_tap(half, half, 100.0, crate::DEFAULT_PAN);
    track.set_input_pan(0.0);
    harness.render_block();
    let tap = track.sidechain_tap.contents();
    let right: Vec<f32> = tap.chunks(2).map(|f| f[1]).collect();
    let left: Vec<f32> = tap.chunks(2).map(|f| f[0]).collect();
    let frames = right.len() as f32;
    assert!(
        (right[0] - 0.5).abs() <= 0.5 / frames + 1e-6,
        "starts where it was"
    );
    assert_eq!(*right.last().unwrap(), 0.0, "ends at the new pan");
    assert!((left.last().unwrap() - 0.5 * std::f32::consts::SQRT_2).abs() < 1e-6);
    for pair in right.windows(2) {
        let step = pair[0] - pair[1];
        assert!(step > 0.0 && step <= 0.5 / frames + 1e-6, "no step: {step}");
    }
    for pair in left.windows(2) {
        assert!(pair[1] >= pair[0], "left rises smoothly");
    }
}

/// Input gain and Input pan are automatable track knobs: an automation
/// curve moves them.
#[test]
fn automation_moves_the_input_gain_and_pan_knobs() {
    use crate::parameters::strip;
    let automation = |index: usize, percent: f32| {
        let point = |id, time_beats| crate::automation::AutomationPoint {
            id,
            time_beats,
            value: percent,
            tension: 0.0,
        };
        crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(1),
                index,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 100.0,
                points: vec![point(1, 0.0), point(2, 100.0)].into(),
            }],
        }
    };
    let track = TrackHandle::new(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.automation_tracks.publish(vec![
        automation(strip::INPUT_GAIN, 25.0),
        automation(strip::INPUT_PAN, 80.0),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.input_gain() - 0.25 * crate::VOLUME_MAX).abs() < 1e-3);
    assert!((track.input_pan() - 80.0).abs() < 1e-3);
}
