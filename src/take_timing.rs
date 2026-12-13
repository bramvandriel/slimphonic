//! Frame-stamped take timing (`plans/20260927.JackAndRecordingRobustness.md`
//! S1): where a take starts and stops, as an exact frame on its capture
//! device's own clock, never from the GUI's playhead or a flag a capture
//! thread happens to see late.
//!
//! Three clocks meet here:
//! - the output's frames (`audio_backend::FrameClock`), stamped by the
//!   audio callback once per block with the song position it renders
//!   ([`TransportStampCell`]);
//! - each capture device's input frames, counted by its capture thread;
//! - the wall clock both sides observe their frames on
//!   (`audio_backend::FrameTiming`): when output frame 0 is heard, when a
//!   device's input frame 0 was captured (its read-time line less its
//!   averaged latency, `clock_drift::CaptureLatency`: the same method on
//!   every device, so takes on different devices start together too).
//!
//! A take starts at the output frame where its song position is rendered.
//! What the performer heard at that moment, the input captured at the same
//! wall-clock instant: input frame = output frame + a per-device delta
//! ([`device_delta`]: the two frame-0 times apart, plus a per-device record
//! offset from the app settings). The delta is worked out once per device
//! and shared by every take on it that runs at the same time, so takes on
//! one device are sample-aligned with each other by construction, and the
//! clip is placed at exactly the song position of its first frame.

use crate::tempo_map::TempoMap;
use rt_handoff::SeqCell;

/// One snapshot of the audio callback's transport stamps: the latest
/// block, and the blocks where playback last started and stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TransportStamps {
    /// The latest block's first output frame, frame count, and the song
    /// sample its first frame renders (the playhead when stopped).
    pub latest_frame: u64,
    pub latest_frames: u64,
    pub latest_song_sample: u64,
    /// The beat that sample is, as the block's own map resolved it (a map installed later
    /// does not move it).
    pub latest_song_beat: f64,
    pub latest_playing: bool,
    /// How often playback started, and the first playing block of the
    /// latest start: its output frame and song sample.
    pub play_starts: u64,
    pub play_start_frame: u64,
    pub play_start_song_sample: u64,
    pub play_start_song_beat: f64,
    /// How often playback stopped, and the output frame where the latest
    /// stop took effect (the first block no longer playing).
    pub play_stops: u64,
    pub play_stop_frame: u64,
    /// How many output frames after a block's frame its audio is heard: the
    /// master lateness (path compensation, Master chain, master clip) while
    /// playing, 0 otherwise. The latest block's, the latest start block's,
    /// and the last playing block's before the latest stop.
    pub latest_lateness: u64,
    pub play_start_lateness: u64,
    pub play_stop_lateness: u64,
    /// `live_events::now_ns` when the latest block started: the anchor
    /// that maps a live event's arrival time to a song beat.
    pub latest_block_start_ns: u64,
    /// The block before the latest: its start time and song sample, so an
    /// arrival from before a loop wrap the GUI has not yet seen still maps
    /// to the end of the range.
    pub prev_block_start_ns: u64,
    pub prev_song_sample: u64,
    pub prev_song_beat: f64,
    /// Beats played from the latest start to the latest block's first frame: loop wraps and
    /// seeks neither reset nor rewind it.
    pub latest_beats_played: f64,
}

impl TransportStamps {
    /// The song beat under wall-clock time `now_ns` (`live_events::now_ns`),
    /// reckoned from the latest block's start at the beat it renders, and on
    /// from there through `map`. `None` before any block or while
    /// stopped. An arrival older than the latest block maps through the
    /// previous block, which is what keeps it on the near side of a wrap.
    pub(crate) fn beat_at_ns(&self, now_ns: u64, map: &TempoMap) -> Option<f64> {
        if self.latest_block_start_ns == 0 || !self.latest_playing {
            return None;
        }
        let (anchor_ns, anchor_beat) =
            if now_ns < self.latest_block_start_ns && self.prev_block_start_ns != 0 {
                (self.prev_block_start_ns, self.prev_song_beat)
            } else {
                (self.latest_block_start_ns, self.latest_song_beat)
            };
        let elapsed_ns = now_ns as i128 - anchor_ns as i128;
        let elapsed_secs = elapsed_ns as f64 / 1e9;
        // The stored beat is where the block was, whatever map came after it.
        let secs = map.seconds_at(anchor_beat) + elapsed_secs;
        Some(map.beat_at(secs.max(0.0)))
    }
}

const FIELDS: usize = 19;

/// What the callback stamps for one block (`TransportStampCell::publish_block`): the block
/// renders `frames` output frames from output `frame`, starting at song position `song_sample`
/// (`song_beat` on the map it renders with); `lateness` is the live master lateness, in output
/// frames, and `block_start_ns` is `live_events::now_ns` at the block start.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BlockStamp {
    pub frame: u64,
    pub frames: u64,
    pub song_sample: u64,
    pub song_beat: f64,
    pub playing: bool,
    pub lateness: u64,
    pub block_start_ns: u64,
    /// Beats played from the latest start to the block's first frame (`RoutingScratch::beats_played`).
    pub beats_played: f64,
}

/// [`TransportStamps`] in a [`SeqCell`]: the audio callback writes one per
/// block (plain atomic stores, no lock, no allocation, never waits), the GUI
/// reads a consistent snapshot, retrying while a write is in progress.
#[derive(Default)]
pub(crate) struct TransportStampCell(SeqCell<FIELDS>);

impl TransportStampCell {
    /// Audio thread, once per rendered block: a block of `frames` output
    /// frames starting at `frame`, rendering from `song_sample`. A block
    /// playing after one that wasn't is a play start; the reverse a stop.
    /// `lateness` is the live master lateness, in output frames: what the
    /// block renders is heard that many frames after `frame`. The only
    /// writer. `block_start_ns` is `live_events::now_ns` at the block start.
    pub(crate) fn publish_block(&self, block: BlockStamp) {
        let BlockStamp {
            frame,
            frames,
            song_sample,
            song_beat,
            playing,
            lateness,
            block_start_ns,
            beats_played,
        } = block;
        let mut s = decode(self.0.last_written());
        let lateness = if playing { lateness } else { 0 };
        if playing && !s.latest_playing {
            s.play_starts += 1;
            s.play_start_frame = frame;
            s.play_start_song_sample = song_sample;
            s.play_start_song_beat = song_beat;
            s.play_start_lateness = lateness;
        } else if !playing && s.latest_playing {
            s.play_stops += 1;
            s.play_stop_frame = frame;
            s.play_stop_lateness = s.latest_lateness;
        }
        s.prev_block_start_ns = s.latest_block_start_ns;
        s.prev_song_sample = s.latest_song_sample;
        s.prev_song_beat = s.latest_song_beat;
        s.latest_lateness = lateness;
        s.latest_frame = frame;
        s.latest_frames = frames;
        s.latest_song_sample = song_sample;
        s.latest_song_beat = song_beat;
        s.latest_playing = playing;
        s.latest_block_start_ns = block_start_ns;
        s.latest_beats_played = beats_played;

        self.0.write(to_array(&s));
    }

    /// Any thread: a consistent snapshot.
    pub(crate) fn read(&self) -> TransportStamps {
        decode(self.0.read_spin())
    }
}

/// How many wraps keep their stamp; later ones are only counted.
pub(crate) const MAX_PASS_STAMPS: usize = 13;

/// Where the transport wrapped while an audio take ran, as the callback saw it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PassStamp {
    /// The output frame of the wrap: the block's first frame plus the wrap's offset in it.
    pub frame: u64,
    /// The song beat the transport wrapped to (the range start).
    pub beat: f64,
    /// The block's lateness, in output frames (`BlockStamp::lateness`).
    pub lateness: u64,
}

/// The wraps of the running audio take: how many, and the first [`MAX_PASS_STAMPS`] stamps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PassStamps {
    pub wraps: u32,
    pub stamps: [PassStamp; MAX_PASS_STAMPS],
}

impl PassStamps {
    /// The stamps written so far.
    pub(crate) fn filled(&self) -> &[PassStamp] {
        &self.stamps[..(self.wraps as usize).min(MAX_PASS_STAMPS)]
    }
}

/// [`PassStamps`] in a [`SeqCell`], with the same one writer (the callback) and no lock or
/// allocation; words: the count, then three per stamp.
#[derive(Default)]
pub(crate) struct PassStampCell(SeqCell<{ 1 + 3 * MAX_PASS_STAMPS }>);

impl PassStampCell {
    /// Audio thread: a take began, forget the last one's wraps.
    pub(crate) fn reset(&self) {
        if self.0.last_written()[0] != 0 {
            self.0.write([0; 1 + 3 * MAX_PASS_STAMPS]);
        }
    }

    /// Audio thread: the transport wrapped at output `frame` back to song `beat`.
    pub(crate) fn push(&self, frame: u64, beat: f64, lateness: u64) {
        let mut words = self.0.last_written();
        let wraps = words[0] as usize;
        if wraps < MAX_PASS_STAMPS {
            words[1 + 3 * wraps..4 + 3 * wraps].copy_from_slice(&[frame, beat.to_bits(), lateness]);
        }
        words[0] += 1;
        self.0.write(words);
    }

    /// Any thread: a consistent snapshot.
    pub(crate) fn read(&self) -> PassStamps {
        let words = self.0.read_spin();
        let mut out = PassStamps {
            wraps: words[0] as u32,
            ..Default::default()
        };
        for (stamp, w) in out.stamps.iter_mut().zip(words[1..].chunks(3)) {
            *stamp = PassStamp {
                frame: w[0],
                beat: f64::from_bits(w[1]),
                lateness: w[2],
            };
        }
        out
    }
}

fn decode(v: [u64; FIELDS]) -> TransportStamps {
    TransportStamps {
        latest_frame: v[0],
        latest_frames: v[1],
        latest_song_sample: v[2],
        latest_playing: v[3] != 0,
        play_starts: v[4],
        play_start_frame: v[5],
        play_start_song_sample: v[6],
        play_stops: v[7],
        play_stop_frame: v[8],
        latest_lateness: v[9],
        play_start_lateness: v[10],
        play_stop_lateness: v[11],
        latest_block_start_ns: v[12],
        prev_block_start_ns: v[13],
        prev_song_sample: v[14],
        latest_song_beat: f64::from_bits(v[15]),
        play_start_song_beat: f64::from_bits(v[16]),
        prev_song_beat: f64::from_bits(v[17]),
        latest_beats_played: f64::from_bits(v[18]),
    }
}

fn to_array(s: &TransportStamps) -> [u64; FIELDS] {
    [
        s.latest_frame,
        s.latest_frames,
        s.latest_song_sample,
        s.latest_playing as u64,
        s.play_starts,
        s.play_start_frame,
        s.play_start_song_sample,
        s.play_stops,
        s.play_stop_frame,
        s.latest_lateness,
        s.play_start_lateness,
        s.play_stop_lateness,
        s.latest_block_start_ns,
        s.prev_block_start_ns,
        s.prev_song_sample,
        s.latest_song_beat.to_bits(),
        s.play_start_song_beat.to_bits(),
        s.prev_song_beat.to_bits(),
        s.latest_beats_played.to_bits(),
    ]
}

/// Which instant a take starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartAnchor {
    /// The first playing block after play start number `after`: a take
    /// armed when the transport starts begins exactly where it starts,
    /// however late the GUI gets to it.
    PlayStart { after: u64 },
    /// The latest block: a take armed while the transport already runs
    /// (a punch-in).
    Now,
}

/// Which instant a take stops at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopAnchor {
    /// Where the transport stop after stop number `after` took effect.
    PlayStop { after: u64 },
    /// The end of the latest block (Record released, a disarm, a
    /// disconnect).
    Now,
    /// A past output frame, a pass stamp's (`PassStamp`): a looped take ends where a pass began.
    At { frame: u64, lateness: u64 },
}

/// `anchor`'s output frame and the song beat, once the stamps show it. The
/// frame is where that song position is *heard* (the rendered frame plus the
/// block's master lateness), the one the capture clock is mapped from; the
/// beat is the one the block rendered, never reconverted.
pub(crate) fn resolve_start(anchor: StartAnchor, s: &TransportStamps) -> Option<(u64, f64)> {
    match anchor {
        StartAnchor::PlayStart { after } => (s.play_starts > after).then_some((
            s.play_start_frame + s.play_start_lateness,
            s.play_start_song_beat,
        )),
        StartAnchor::Now => Some((s.latest_frame + s.latest_lateness, s.latest_song_beat)),
    }
}

/// `anchor`'s output frame as heard (see [`resolve_start`]), once the stamps
/// show it.
pub(crate) fn resolve_stop(anchor: StopAnchor, s: &TransportStamps) -> Option<u64> {
    match anchor {
        StopAnchor::PlayStop { after } => {
            (s.play_stops > after).then_some(s.play_stop_frame + s.play_stop_lateness)
        }
        StopAnchor::Now => Some(s.latest_frame + s.latest_frames + s.latest_lateness),
        StopAnchor::At { frame, lateness } => Some(frame + lateness),
    }
}

/// [`resolve_start`] for audio taken inside the engine (a rope's, `audio_input::track_feed`):
/// the output frame it is *rendered* at, with no master lateness, since that audio is not
/// heard but passes on the engine's own frame clock.
pub(crate) fn resolve_start_rendered(
    anchor: StartAnchor,
    s: &TransportStamps,
) -> Option<(u64, f64)> {
    match anchor {
        StartAnchor::PlayStart { after } => {
            (s.play_starts > after).then_some((s.play_start_frame, s.play_start_song_beat))
        }
        StartAnchor::Now => Some((s.latest_frame, s.latest_song_beat)),
    }
}

/// [`resolve_stop`] on the rendered frame clock (see [`resolve_start_rendered`]).
pub(crate) fn resolve_stop_rendered(anchor: StopAnchor, s: &TransportStamps) -> Option<u64> {
    match anchor {
        StopAnchor::PlayStop { after } => (s.play_stops > after).then_some(s.play_stop_frame),
        StopAnchor::Now => Some(s.latest_frame + s.latest_frames),
        StopAnchor::At { frame, .. } => Some(frame),
    }
}

/// `num / den`, rounded to the nearest integer (halves away from zero).
fn div_round(num: i128, den: i128) -> i128 {
    let half = den / 2;
    if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    }
}

/// Input frame minus output frame for one device, in input frames: output
/// frame 0 was heard at `out_frame0_ns`, the device's input frame 0
/// captured at `in_frame0_ns` (same wall clock), plus `offset_frames`, the
/// device's record offset (positive: the input really arrives later than
/// reported). Only meaningful with both streams at one rate; see
/// [`input_frame_for`].
pub(crate) fn device_delta(
    out_frame0_ns: i64,
    in_frame0_ns: i64,
    in_rate: u32,
    offset_frames: i64,
) -> i64 {
    let ns = out_frame0_ns as i128 - in_frame0_ns as i128;
    (div_round(ns * in_rate as i128, 1_000_000_000) as i64).saturating_add(offset_frames)
}

/// The input frame captured while output frame `out_frame` was heard,
/// given the device's [`device_delta`]. Exact for equal rates; across rates
/// (an input not yet reconnected after a rate change) the frame count is
/// scaled first.
pub(crate) fn input_frame_for(out_frame: u64, out_rate: u32, in_rate: u32, delta: i64) -> u64 {
    let scaled = out_frame as i128 * in_rate.max(1) as i128 / out_rate.max(1) as i128;
    (scaled + delta as i128).max(0) as u64
}

/// A record offset in microseconds (the app settings' unit, independent of
/// the rate), in frames at `rate`.
pub(crate) fn record_offset_frames(offset_us: i64, rate: u32) -> i64 {
    div_round(offset_us as i128 * rate as i128, 1_000_000) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT_120: TempoMap = TempoMap::flat(120.0);

    #[test]
    fn the_cell_records_play_starts_and_stops_at_their_blocks() {
        let cell = TransportStampCell::default();
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 256,
            song_sample: 0,
            song_beat: 0.0,
            playing: false,
            lateness: 5,
            block_start_ns: 1_000,
            ..Default::default()
        });
        cell.publish_block(BlockStamp {
            frame: 256,
            frames: 256,
            song_sample: 1000,
            song_beat: 0.04,
            playing: true,
            lateness: 20,
            block_start_ns: 2_000,
            ..Default::default()
        });
        cell.publish_block(BlockStamp {
            frame: 512,
            frames: 256,
            song_sample: 1256,
            song_beat: 0.05,
            playing: true,
            lateness: 30,
            block_start_ns: 3_000,
            ..Default::default()
        });
        let s = cell.read();
        assert_eq!((s.play_starts, s.play_start_frame), (1, 256));
        assert_eq!(s.play_start_song_sample, 1000);
        assert_eq!((s.latest_frame, s.latest_song_sample), (512, 1256));
        assert!(s.latest_playing);
        cell.publish_block(BlockStamp {
            frame: 768,
            frames: 128,
            song_sample: 0,
            song_beat: 0.0,
            playing: false,
            lateness: 30,
            block_start_ns: 4_000,
            ..Default::default()
        });
        let s = cell.read();
        assert_eq!((s.play_stops, s.play_stop_frame), (1, 768));
        assert_eq!(s.play_starts, 1, "a stop is no start");
        assert_eq!(
            (
                s.play_start_lateness,
                s.play_stop_lateness,
                s.latest_lateness
            ),
            (20, 30, 0),
            "stopped blocks carry no lateness; a stop keeps the last playing one"
        );
    }

    #[test]
    fn block_start_ns_round_trips() {
        let cell = TransportStampCell::default();
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 256,
            song_sample: 0,
            song_beat: 0.0,
            playing: true,
            lateness: 0,
            block_start_ns: 123_456_789,
            ..Default::default()
        });
        assert_eq!(cell.read().latest_block_start_ns, 123_456_789);
        cell.publish_block(BlockStamp {
            frame: 256,
            frames: 256,
            song_sample: 256,
            song_beat: 0.01,
            playing: true,
            lateness: 0,
            block_start_ns: 987_654_321,
            ..Default::default()
        });
        let s = cell.read();
        assert_eq!(s.latest_block_start_ns, 987_654_321);
        assert_eq!(s.latest_frame, 256, "the other fields keep their slots");
        assert_eq!(s.play_starts, 1);
    }

    #[test]
    fn beat_at_ns_maps_an_arrival_inside_the_block() {
        let cell = TransportStampCell::default();
        // 120 BPM at 48 kHz: one beat is 24 000 samples. The block renders
        // from beat 4 (96 000 samples) and started at t = 10 s.
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 512,
            song_sample: 96_000,
            song_beat: 4.0,
            playing: true,
            lateness: 0,
            block_start_ns: 10_000_000_000,
            ..Default::default()
        });
        let s = cell.read();
        let at = |ns| s.beat_at_ns(ns, &FLAT_120).unwrap();
        assert!((at(10_000_000_000) - 4.0).abs() < 1e-9);
        // 500 ms later: one beat at 120 BPM.
        assert!((at(10_500_000_000) - 5.0).abs() < 1e-9);
        assert!(at(9_500_000_000) < 4.0, "an arrival before the block");
        cell.publish_block(BlockStamp {
            frame: 512,
            frames: 512,
            song_sample: 0,
            song_beat: 0.0,
            playing: false,
            lateness: 0,
            block_start_ns: 11_000_000_000,
            ..Default::default()
        });
        assert_eq!(cell.read().beat_at_ns(11, &FLAT_120), None, "stopped");
        assert_eq!(
            TransportStamps::default().beat_at_ns(5, &FLAT_120),
            None,
            "no block yet"
        );
    }

    #[test]
    fn arrival_before_an_unseen_wrap_maps_to_range_end() {
        let cell = TransportStampCell::default();
        // 120 BPM, 48 kHz: 24 000 samples a beat. The range is beats 0..8.
        // A block starting at t = 10 s renders beat 7.9; the next block
        // (t = 10.01 s) has wrapped and renders beat 0.
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 512,
            song_sample: 189_600,
            song_beat: 7.9,
            playing: true,
            lateness: 0,
            block_start_ns: 10_000_000_000,
            ..Default::default()
        });
        cell.publish_block(BlockStamp {
            frame: 512,
            frames: 512,
            song_sample: 0,
            song_beat: 0.0,
            playing: true,
            lateness: 0,
            block_start_ns: 10_010_000_000,
            ..Default::default()
        });
        let s = cell.read();
        let before = s.beat_at_ns(10_005_000_000, &FLAT_120).unwrap();
        assert!((7.9..8.0).contains(&before), "{before}");
        let after = s.beat_at_ns(10_012_000_000, &FLAT_120).unwrap();
        assert!(after < 0.1, "{after}");
    }

    #[test]
    fn the_previous_block_shifts_in_on_every_publish() {
        let cell = TransportStampCell::default();
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 256,
            song_sample: 100,
            song_beat: 0.0,
            playing: true,
            lateness: 0,
            block_start_ns: 5,
            ..Default::default()
        });
        cell.publish_block(BlockStamp {
            frame: 256,
            frames: 256,
            song_sample: 356,
            song_beat: 0.0,
            playing: true,
            lateness: 0,
            block_start_ns: 9,
            ..Default::default()
        });
        let s = cell.read();
        assert_eq!((s.prev_block_start_ns, s.prev_song_sample), (5, 100));
    }

    #[test]
    fn anchors_resolve_once_the_stamps_show_them() {
        let mut s = TransportStamps {
            latest_frame: 900,
            latest_frames: 100,
            latest_song_sample: 50,
            latest_song_beat: 0.5,
            latest_playing: true,
            play_starts: 3,
            play_start_frame: 700,
            play_start_song_sample: 10,
            play_start_song_beat: 0.25,
            play_stops: 2,
            play_stop_frame: 600,
            latest_lateness: 11,
            play_start_lateness: 7,
            play_stop_lateness: 3,
            latest_block_start_ns: 0,
            prev_block_start_ns: 0,
            prev_song_sample: 0,
            prev_song_beat: 0.0,
            latest_beats_played: 0.0,
        };
        assert_eq!(resolve_start(StartAnchor::PlayStart { after: 3 }, &s), None);
        assert_eq!(
            resolve_start(StartAnchor::PlayStart { after: 2 }, &s),
            Some((707, 0.25))
        );
        assert_eq!(resolve_start(StartAnchor::Now, &s), Some((911, 0.5)));
        assert_eq!(resolve_stop(StopAnchor::PlayStop { after: 2 }, &s), None);
        assert_eq!(resolve_stop(StopAnchor::Now, &s), Some(1011));
        let at = StopAnchor::At {
            frame: 400,
            lateness: 5,
        };
        assert_eq!(resolve_stop(at, &s), Some(405));
        assert_eq!(resolve_stop_rendered(at, &s), Some(400));
        s.play_stops = 3;
        assert_eq!(
            resolve_stop(StopAnchor::PlayStop { after: 2 }, &s),
            Some(603)
        );
    }

    #[test]
    fn the_input_frame_is_the_one_captured_while_the_output_frame_was_heard() {
        let rate = 48_000;
        // Output frame 0 heard at 10 ms, input frame 0 captured at 2 ms:
        // at 10 ms the input is 8 ms (384 frames) further along.
        let delta = device_delta(10_000_000, 2_000_000, rate, 0);
        assert_eq!(delta, 384);
        assert_eq!(input_frame_for(1000, rate, rate, delta), 1384);
        // The input started later than the output: a negative delta.
        let delta = device_delta(2_000_000, 10_000_000, rate, 0);
        assert_eq!(input_frame_for(1000, rate, rate, delta), 616);
        assert_eq!(input_frame_for(10, rate, rate, delta), 0, "never negative");
        // A record offset moves it on by that many frames.
        assert_eq!(device_delta(10_000_000, 2_000_000, rate, 48), 432);
        assert_eq!(record_offset_frames(1_000, rate), 48);
        assert_eq!(record_offset_frames(-1_000, rate), -48);
    }

    #[test]
    fn an_audio_take_over_a_ramp_is_placed_at_its_first_frames_beat_with_its_seconds_length() {
        use crate::tempo_map::Segment;
        let map = TempoMap::new(
            120.0,
            vec![Segment {
                start_beat: 0.0,
                end_beat: 32.0,
                from_bpm: 120.0,
                to_bpm: 240.0,
                start_secs: 0.0,
            }],
        );
        // The block renders from second 6, which the ramp puts at a beat a flat 120 BPM
        // (12 beats) does not.
        let secs = 6.0;
        let beat = map.beat_at(secs);
        let cell = TransportStampCell::default();
        cell.publish_block(BlockStamp {
            frame: 0,
            frames: 256,
            song_sample: 288_000,
            song_beat: beat,
            playing: true,
            lateness: 20,
            block_start_ns: 1_000,
            ..Default::default()
        });
        let s = cell.read();
        let (_, start) = resolve_start(StartAnchor::Now, &s).unwrap();
        assert_eq!(start, beat);
        assert!((start - 12.0).abs() > 1.0, "{start}");

        // One second of audio: its length is seconds, whatever the ramp does after.
        let frames = 48_000;
        let local = crate::take_writer::frames_to_local_beats(frames, 48_000, start, &map);
        let local_bpm = map.bpm_at(start);
        assert!((f64::from(local) - local_bpm / 60.0).abs() < 1e-4);
        let end = start + map.drawn_len_beats(start, f64::from(local));
        assert!((end - map.beat_at(secs + 1.0)).abs() < 1e-4, "{end}");
    }
}
