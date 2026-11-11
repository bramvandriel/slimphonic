//! A Recording track whose input is one rope into it (`audio_input::track_feed`), in the
//! callback: the take window holds what that rope delivered, nothing else, on the engine's
//! frame clock.

use super::*;
use crate::audio_input::track_feed::TrackFeed;
use crate::audio_input::{InputCapture, InputChannels};

/// Song frame `p` holds `(p + 1) * 1e-5`, both channels.
struct SongRamp;
impl Instrument for SongRamp {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        for (k, frame) in output.chunks_mut(out_channels).enumerate() {
            let v = (transport.playhead_samples + k as u64 + 1) as f32 * 1e-5;
            frame[0] += v * gain_l;
            frame[1] += v * gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A constant level on both channels.
struct Level(f32);
impl Instrument for Level {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for frame in output.chunks_mut(out_channels) {
            frame[0] += self.0 * gain_l;
            frame[1] += self.0 * gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A source track playing `instrument` at unity gain, centred, heard only through its ropes.
fn source_track(id: u64, instrument: Box<dyn Instrument>) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(instrument));
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_routes_to_master(false);
    track
}

/// A Recording track `id` with a stereo feed of the rope from track `source_id`.
fn recording_track(id: u64, source_id: u64) -> (Arc<TrackHandle>, Arc<TrackFeed>) {
    let track = TrackHandle::new(id);
    let feed = Arc::new(TrackFeed::new(
        source_id,
        InputChannels::Stereo(0, 1),
        48_000,
    ));
    track.set_input(Some(feed.clone()));
    (track, feed)
}

fn playing(tracks: Vec<Arc<TrackHandle>>) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// Everything the take ring holds, stereo interleaved.
fn drain(feed: &TrackFeed) -> Vec<f32> {
    let mut all = Vec::new();
    let mut chunk = vec![0.0; 4096];
    loop {
        let n = feed.pop_take(&mut chunk);
        if n == 0 {
            return all;
        }
        all.extend_from_slice(&chunk[..n]);
    }
}

/// A take over the first `blocks` blocks of 256 frames.
fn record_blocks(harness: &MixHarness, feed: &TrackFeed, blocks: usize) -> Vec<f32> {
    feed.begin_take(0);
    for _ in 0..blocks {
        harness.render_block();
    }
    feed.end_take(blocks as u64 * 256);
    // The window is cut as blocks arrive: one more closes it.
    harness.render_block();
    assert!(feed.take_complete(), "the whole window reached the ring");
    drain(feed)
}

#[test]
fn a_take_from_a_routed_track_records_exactly_what_the_rope_delivers() {
    let source = source_track(1, Box::new(SongRamp));
    let (half, half_feed) = recording_track(2, 1);
    let (full, full_feed) = recording_track(3, 1);
    source.set_route_targets(vec![(half.clone(), 50.0), (full.clone(), 100.0)]);
    let harness = playing(vec![source, half, full]);
    half_feed.begin_take(0);
    full_feed.begin_take(0);
    for _ in 0..8 {
        harness.render_block();
    }
    half_feed.end_take(8 * 256);
    full_feed.end_take(8 * 256);
    let (half, full) = (drain(&half_feed), drain(&full_feed));
    assert_eq!(full.len(), 8 * 256 * 2, "every frame of the window, stereo");
    // The source's fader and centred pan are part of what the rope delivers.
    let centre = 0.5f32.sqrt();
    for (k, frame) in full.chunks(2).enumerate() {
        let song = (k as f32 + 1.0) * 1e-5 * centre;
        assert!(
            (frame[0] - song).abs() < 1e-6,
            "frame {k}: {} vs {song}",
            frame[0]
        );
        assert_eq!(frame[0], frame[1]);
    }
    assert!(
        full.iter().zip(&half).all(|(f, h)| *h == f * 0.5),
        "a rope at half gain delivers exactly half"
    );
}

#[test]
fn other_ropes_into_the_recording_track_are_heard_but_not_recorded() {
    let first = source_track(1, Box::new(Level(0.25)));
    let second = source_track(2, Box::new(Level(0.5)));
    let (recording, feed) = recording_track(3, 1);
    first.set_route_targets(vec![(recording.clone(), 100.0)]);
    second.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![first, second, recording.clone()]);
    let take = record_blocks(&harness, &feed, 4);
    let centre = 0.5f32.sqrt();
    assert!(
        take.iter().all(|s| (s - 0.25 * centre).abs() < 1e-6),
        "only the picked rope"
    );
    let heard = recording.sidechain_tap.contents()[0];
    assert!(
        (heard - 0.75 * centre).abs() < 1e-6,
        "the track still hears both: {heard}"
    );
}

#[test]
fn a_mono_pick_records_both_channels_mixed_down() {
    let source = source_track(1, Box::new(Level(0.4)));
    let recording = TrackHandle::new(2);
    let feed = Arc::new(TrackFeed::new(1, InputChannels::Mono(0), 48_000));
    recording.set_input(Some(feed.clone()));
    source.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![source, recording]);
    let take = record_blocks(&harness, &feed, 2);
    assert_eq!(take.len(), 2 * 256, "one channel");
    assert!(take.iter().all(|s| (s - 0.4 * 0.5f32.sqrt()).abs() < 1e-6));
}

#[test]
fn the_feed_reports_the_latency_its_audio_arrives_with_and_the_take_holds_it() {
    let source = impulse_track(1, 64);
    source.set_routes_to_master(false);
    let (recording, feed) = recording_track(2, 1);
    source.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![source, recording]);
    let take = record_blocks(&harness, &feed, 2);
    assert_eq!(feed.routed_latency(), 64);
    let impulse_at: Vec<usize> = impulse_frames(&take);
    assert_eq!(
        impulse_at,
        vec![64],
        "the song's first frame sits as many frames into the take as the routing is late"
    );
}

#[test]
fn a_rope_whose_source_stays_silent_records_silence_and_the_take_keeps_its_length() {
    let source = source_track(1, Box::new(Level(0.5)));
    source.set_muted(true);
    let (recording, feed) = recording_track(2, 1);
    source.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![source, recording]);
    let take = record_blocks(&harness, &feed, 3);
    assert_eq!(take.len(), 3 * 256 * 2);
    assert!(take.iter().all(|s| *s == 0.0));
}

#[test]
fn a_muted_rope_fed_recording_track_still_cuts_its_take() {
    let source = source_track(1, Box::new(SongRamp));
    let (recording, feed) = recording_track(2, 1);
    recording.set_muted(true);
    source.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![source, recording]);
    let take = record_blocks(&harness, &feed, 3);
    assert_eq!(take.len(), 3 * 256 * 2, "the window is cut while muted");
    assert!(
        take.iter().any(|s| *s != 0.0),
        "with what the rope delivered"
    );
}

#[test]
fn no_allocation_on_the_audio_thread_while_recording_from_a_track() {
    let source = source_track(1, Box::new(SongRamp));
    let (recording, feed) = recording_track(2, 1);
    source.set_route_targets(vec![(recording.clone(), 100.0)]);
    let harness = playing(vec![source, recording]);
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // warm-up: every scratch buffer grows once
    feed.begin_take(256);
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..40 {
        harness.render_into(&mut scratch);
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(
        before, after,
        "a take from a rope allocates nothing per block"
    );
    assert!(!feed.take_complete(), "the take really ran");
    assert!(feed.pop_take(&mut vec![0.0; 1024]) > 0);
}
