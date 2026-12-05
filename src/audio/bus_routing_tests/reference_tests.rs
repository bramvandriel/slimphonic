//! A Reference track (`TrackKind::Reference`) on the engine: it plays beside the song, never in
//! it. Its cable to Master has gain 0 (`GraphRoutes::to_master`), its output stage is unity
//! (`TrackHandle::set_unity_output`), and the master sum skips a 0-gain edge.

use super::clip_player_tests::{constant, input, schedule_at};
use super::*;
use crate::audio::clip_player::ClipSchedule;

pub(super) const BEAT: u64 = 24_000;

/// A Sample-track-like handle playing `buffer` from beat 0, routed to Master at full gain.
pub(super) fn clip_track(id: u64, buffer: Arc<AudioBuffer>) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    let schedule: ClipSchedule =
        schedule_at(120.0, false, &[(input(id, 0.0, 4.0, &buffer), buffer)]);
    track.set_clip_schedule(schedule);
    track
}

/// `clip_track` made a Reference: the cable to Master at gain 0, a unity output stage.
pub(super) fn reference_of(track: Arc<TrackHandle>) -> Arc<TrackHandle> {
    track.set_unity_output(true);
    track.set_routes_to_master(true);
    track.set_master_gain(0.0);
    track
}

/// A song played from frame 0, rendered in blocks of 256 frames: every sample of `blocks` blocks.
fn render(tracks: Vec<Arc<TrackHandle>>, blocks: usize) -> Vec<f32> {
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    let mut out = Vec::new();
    for _ in 0..blocks {
        let block = harness.render_block();
        out.extend(block);
    }
    out
}

fn ramp_buffer() -> Arc<AudioBuffer> {
    super::clip_player_tests::ramp(2 * BEAT as usize)
}

pub(super) fn same_bits(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[test]
fn a_song_without_a_reference_renders_bit_identical_to_before() {
    // The golden digests of the seeded random graphs (`golden_digests_match`) and the parallel
    // graph's equality tests (`graph_parallel_tests`) run with no Reference and pin the sum;
    // here the 0-gain skip changes nothing for the sidechain-only cable they contain.
    let song = || clip_track(1, constant(2 * BEAT as usize, 0.25));
    let alone = render(vec![song()], 6);
    assert!(alone.iter().any(|s| s.abs() > 0.1), "the song sounds");
    let sidechain_only = {
        let silent_source = clip_track(2, ramp_buffer());
        silent_source.set_master_gain(0.0);
        render(vec![song(), silent_source], 6)
    };
    assert!(same_bits(&alone, &sidechain_only));
}

#[test]
fn a_song_with_a_reference_renders_bit_identical_to_the_same_song_without() {
    let song = || clip_track(1, ramp_buffer());
    let without = render(vec![song()], 8);
    let with = render(
        vec![
            song(),
            reference_of(clip_track(2, constant(2 * BEAT as usize, 0.5))),
        ],
        8,
    );
    assert!(without.iter().any(|s| s.abs() > 0.001), "the song sounds");
    assert!(same_bits(&without, &with));
}

#[test]
fn a_song_with_a_reference_renders_bit_identical_also_when_the_reference_emits_nan() {
    let mut poisoned = vec![0.5f32; 2 * BEAT as usize * 2];
    poisoned[3_604] = f32::NAN;
    poisoned[3_700] = f32::INFINITY;
    let buffer = Arc::new(AudioBuffer {
        samples: poisoned,
        frames: 2 * BEAT as usize,
    });
    let song = || clip_track(1, ramp_buffer());
    let without = render(vec![song()], 8);
    let r = reference_of(clip_track(2, buffer));
    let with = render(vec![song(), r.clone()], 8);
    assert!(
        r.sidechain_tap.contents().iter().any(|s| !s.is_finite()),
        "the reference itself carries the NaN"
    );
    assert!(with.iter().all(|s| s.is_finite()), "no NaN reached the mix");
    assert!(same_bits(&without, &with));
}

#[test]
fn a_zero_gain_cable_is_skipped_by_the_master_sum() {
    // A sidechain-only cable (a plain track with a 0-gain Master edge) adds nothing, and a NaN
    // on it cannot turn the sum into NaN (`NaN * 0.0` is NaN).
    let mut poisoned = vec![0.5f32; 2 * BEAT as usize * 2];
    poisoned[3_604] = f32::NAN;
    let buffer = Arc::new(AudioBuffer {
        samples: poisoned,
        frames: 2 * BEAT as usize,
    });
    let source = clip_track(2, buffer);
    source.set_master_gain(0.0);
    let source_kept = source.clone();
    let song = || clip_track(1, constant(2 * BEAT as usize, 0.25));
    let with = render(vec![song(), source], 8);
    assert!(source_kept
        .sidechain_tap
        .contents()
        .iter()
        .any(|s| s.is_nan()));
    assert!(same_bits(&render(vec![song()], 8), &with));
}

#[test]
fn a_512_frame_effect_on_a_reference_delays_the_song_by_512_and_changes_nothing_else() {
    let song = || impulse_track(1, 0);
    let reference = |latency| {
        let track = reference_of(impulse_track(2, latency));
        track.set_output_gain(100.0);
        track
    };
    let plain = render(vec![song(), reference(0)], 6);
    let delayed = render(vec![song(), reference(512)], 6);
    assert!(
        same_bits(&plain, &render(vec![song()], 6)),
        "a latency-free reference changes nothing"
    );
    let shift = 512 * 2;
    assert!(
        delayed[..shift].iter().all(|&s| s == 0.0),
        "silence while the reference's latency fills"
    );
    assert!(
        same_bits(&plain[..plain.len() - shift], &delayed[shift..]),
        "the song, shifted by exactly 512 frames, is otherwise the same"
    );
    assert!(!impulse_frames(&delayed).is_empty());
}

#[test]
fn the_tap_the_output_and_the_meters_of_a_reference_carry_one_level() {
    let file_level = 0.25f32;
    let reference = reference_of(clip_track(1, constant(2 * BEAT as usize, file_level)));
    // The Gain knob at its top (120 %); Pan centred, which the input stage leaves at unity.
    reference.set_input_gain(120.0);
    reference.set_input_pan(50.0);
    // The fader and the output pan would change a normal track: a Reference has neither.
    reference.set_output_gain(50.0);
    reference.set_pan(0.0);
    let harness = MixHarness::new(vec![reference.clone()]);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..8 {
        harness.render_block();
    }
    let want = file_level * 1.2;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
    let tap = reference.sidechain_tap.contents();
    let output = reference.output.contents();
    assert!(near(*tap.last().unwrap(), want), "tap {:?}", tap.last());
    assert!(
        near(*output.last().unwrap(), want),
        "output {:?}",
        output.last()
    );
    let want_db = 20.0 * want.log10();
    for db in [reference.level_l_dbfs(), reference.level_r_dbfs()] {
        assert!((db - want_db).abs() < 0.01, "meter {db} vs {want_db}");
    }
}

/// Passes its audio through untouched, so a slot keyed on a sidechain changes nothing it hears.
struct PassThroughEffect;
impl crate::effects::Effect for PassThroughEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_song_with_a_reference_carrying_an_effect_and_keying_a_master_slot_renders_bit_identical_with_and_without_it_serial_and_parallel(
) {
    use super::sync_latency_tests::slot_of;
    const REFERENCE_ID: u64 = 9;
    let song = || -> Vec<Arc<TrackHandle>> {
        (1..=3)
            .map(|id| {
                let track = clip_track(id, ramp_buffer());
                track.set_pan(20.0 + 30.0 * id as f32);
                track
            })
            .collect()
    };
    let render_song = |with_reference: bool, parallel: bool| {
        let mut tracks = song();
        if with_reference {
            let reference =
                reference_of(clip_track(REFERENCE_ID, constant(2 * BEAT as usize, 0.5)));
            let slot = slot_of(Box::new(PassThroughEffect), 0, Vec::new());
            reference.effects.edit(|chain| chain.push(slot));
            tracks.push(reference);
        }
        let harness = MixHarness::new(tracks);
        let keyed = slot_of(Box::new(PassThroughEffect), 0, Vec::new());
        keyed.set_live(crate::effects::SlotInput::Sidechain, Some(REFERENCE_ID));
        harness.master_effects.edit(|chain| chain.push(keyed));
        if parallel {
            harness.enable_graph_for_test(
                Arc::new(crate::thread_pool::ThreadPool::with_workers(2)),
                2,
                Some(2),
            );
        }
        harness.song_end_beats.set(32.0);
        harness.playing.store(true, Ordering::Relaxed);
        (0..8)
            .flat_map(|_| harness.render_block())
            .collect::<Vec<f32>>()
    };
    let baseline = render_song(false, false);
    assert!(baseline.iter().any(|s| s.abs() > 0.001), "the song sounds");
    for parallel in [false, true] {
        assert!(
            same_bits(&baseline, &render_song(true, parallel)),
            "with the reference, parallel = {parallel}"
        );
    }
    assert!(
        same_bits(&baseline, &render_song(false, true)),
        "the song alone, parallel"
    );
}
