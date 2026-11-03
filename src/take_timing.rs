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

use std::sync::atomic::{fence, AtomicU64, Ordering};

/// One snapshot of the audio callback's transport stamps: the latest
/// block, and the blocks where playback last started and stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TransportStamps {
    /// The latest block's first output frame, frame count, and the song
    /// sample its first frame renders (the playhead when stopped).
    pub latest_frame: u64,
    pub latest_frames: u64,
    pub latest_song_sample: u64,
    pub latest_playing: bool,
    /// How often playback started, and the first playing block of the
    /// latest start: its output frame and song sample.
    pub play_starts: u64,
    pub play_start_frame: u64,
    pub play_start_song_sample: u64,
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
}

impl TransportStamps {
    /// The song beat under wall-clock time `now_ns` (`live_events::now_ns`),
    /// reckoned from the latest block's start at the song position it
    /// renders, at `tempo_bpm` and `rate`. `None` before any block or while
    /// stopped. An arrival older than the latest block maps through the
    /// previous block, which is what keeps it on the near side of a wrap.
    pub(crate) fn beat_at_ns(&self, now_ns: u64, tempo_bpm: f32, rate: u32) -> Option<f64> {
        if self.latest_block_start_ns == 0 || !self.latest_playing {
            return None;
        }
        let (anchor_ns, anchor_sample) =
            if now_ns < self.latest_block_start_ns && self.prev_block_start_ns != 0 {
                (self.prev_block_start_ns, self.prev_song_sample)
            } else {
                (self.latest_block_start_ns, self.latest_song_sample)
            };
        let elapsed_ns = now_ns as i128 - anchor_ns as i128;
        let samples = anchor_sample as f64 + elapsed_ns as f64 * rate as f64 / 1e9;
        Some(crate::time::beat_at_frame(
            samples.max(0.0),
            tempo_bpm as f64,
            rate.max(1) as f64,
        ))
    }
}

const FIELDS: usize = 15;

/// [`TransportStamps`] behind a seqlock: the audio callback writes one per
/// block with plain atomic stores (no lock, no allocation, never waits),
/// the GUI reads a consistent snapshot, retrying while a write is in
/// progress.
pub(crate) struct TransportStampCell {
    seq: AtomicU64,
    fields: [AtomicU64; FIELDS],
}

impl Default for TransportStampCell {
    fn default() -> Self {
        Self {
            seq: AtomicU64::new(0),
            fields: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl TransportStampCell {
    /// Audio thread, once per rendered block: a block of `frames` output
    /// frames starting at `frame`, rendering from `song_sample`. A block
    /// playing after one that wasn't is a play start; the reverse a stop.
    /// `lateness` is the live master lateness, in output frames: what the
    /// block renders is heard that many frames after `frame`. The only
    /// writer. `block_start_ns` is `live_events::now_ns` at the block start.
    pub(crate) fn publish_block(
        &self,
        frame: u64,
        frames: u64,
        song_sample: u64,
        playing: bool,
        lateness: u64,
        block_start_ns: u64,
    ) {
        let mut s = self.load_fields();
        let lateness = if playing { lateness } else { 0 };
        if playing && !s.latest_playing {
            s.play_starts += 1;
            s.play_start_frame = frame;
            s.play_start_song_sample = song_sample;
            s.play_start_lateness = lateness;
        } else if !playing && s.latest_playing {
            s.play_stops += 1;
            s.play_stop_frame = frame;
            s.play_stop_lateness = s.latest_lateness;
        }
        s.prev_block_start_ns = s.latest_block_start_ns;
        s.prev_song_sample = s.latest_song_sample;
        s.latest_lateness = lateness;
        s.latest_frame = frame;
        s.latest_frames = frames;
        s.latest_song_sample = song_sample;
        s.latest_playing = playing;
        s.latest_block_start_ns = block_start_ns;

        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        for (field, value) in self.fields.iter().zip(to_array(&s)) {
            field.store(value, Ordering::Relaxed);
        }
        self.seq.store(seq + 2, Ordering::Release);
    }

    /// Any thread: a consistent snapshot.
    pub(crate) fn read(&self) -> TransportStamps {
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let s = self.load_fields();
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return s;
            }
        }
    }

    fn load_fields(&self) -> TransportStamps {
        let v: [u64; FIELDS] = std::array::from_fn(|i| self.fields[i].load(Ordering::Relaxed));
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
        }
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
}

/// `anchor`'s output frame and the song sample, once the stamps show it. The
/// frame is where that song sample is *heard* (the rendered frame plus the
/// block's master lateness), the one the capture clock is mapped from.
pub(crate) fn resolve_start(anchor: StartAnchor, s: &TransportStamps) -> Option<(u64, u64)> {
    match anchor {
        StartAnchor::PlayStart { after } => (s.play_starts > after).then_some((
            s.play_start_frame + s.play_start_lateness,
            s.play_start_song_sample,
        )),
        StartAnchor::Now => Some((s.latest_frame + s.latest_lateness, s.latest_song_sample)),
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

/// `samples` of song time at `rate` and `tempo_bpm`, in beats.
pub(crate) fn song_samples_to_beats(samples: u64, rate: u32, tempo_bpm: f32) -> f32 {
    crate::time::beat_at_frame(samples as f64, tempo_bpm as f64, rate.max(1) as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cell_records_play_starts_and_stops_at_their_blocks() {
        let cell = TransportStampCell::default();
        cell.publish_block(0, 256, 0, false, 5, 1_000);
        cell.publish_block(256, 256, 1000, true, 20, 2_000);
        cell.publish_block(512, 256, 1256, true, 30, 3_000);
        let s = cell.read();
        assert_eq!((s.play_starts, s.play_start_frame), (1, 256));
        assert_eq!(s.play_start_song_sample, 1000);
        assert_eq!((s.latest_frame, s.latest_song_sample), (512, 1256));
        assert!(s.latest_playing);
        cell.publish_block(768, 128, 0, false, 30, 4_000);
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
        cell.publish_block(0, 256, 0, true, 0, 123_456_789);
        assert_eq!(cell.read().latest_block_start_ns, 123_456_789);
        cell.publish_block(256, 256, 256, true, 0, 987_654_321);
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
        cell.publish_block(0, 512, 96_000, true, 0, 10_000_000_000);
        let s = cell.read();
        let at = |ns| s.beat_at_ns(ns, 120.0, 48_000).unwrap();
        assert!((at(10_000_000_000) - 4.0).abs() < 1e-9);
        // 500 ms later: one beat at 120 BPM.
        assert!((at(10_500_000_000) - 5.0).abs() < 1e-9);
        assert!(at(9_500_000_000) < 4.0, "an arrival before the block");
        cell.publish_block(512, 512, 0, false, 0, 11_000_000_000);
        assert_eq!(cell.read().beat_at_ns(11, 120.0, 48_000), None, "stopped");
        assert_eq!(
            TransportStamps::default().beat_at_ns(5, 120.0, 48_000),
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
        cell.publish_block(0, 512, 189_600, true, 0, 10_000_000_000);
        cell.publish_block(512, 512, 0, true, 0, 10_010_000_000);
        let s = cell.read();
        let before = s.beat_at_ns(10_005_000_000, 120.0, 48_000).unwrap();
        assert!((7.9..8.0).contains(&before), "{before}");
        let after = s.beat_at_ns(10_012_000_000, 120.0, 48_000).unwrap();
        assert!(after < 0.1, "{after}");
    }

    #[test]
    fn the_previous_block_shifts_in_on_every_publish() {
        let cell = TransportStampCell::default();
        cell.publish_block(0, 256, 100, true, 0, 5);
        cell.publish_block(256, 256, 356, true, 0, 9);
        let s = cell.read();
        assert_eq!((s.prev_block_start_ns, s.prev_song_sample), (5, 100));
    }

    #[test]
    fn anchors_resolve_once_the_stamps_show_them() {
        let mut s = TransportStamps {
            latest_frame: 900,
            latest_frames: 100,
            latest_song_sample: 50,
            latest_playing: true,
            play_starts: 3,
            play_start_frame: 700,
            play_start_song_sample: 10,
            play_stops: 2,
            play_stop_frame: 600,
            latest_lateness: 11,
            play_start_lateness: 7,
            play_stop_lateness: 3,
            latest_block_start_ns: 0,
            prev_block_start_ns: 0,
            prev_song_sample: 0,
        };
        assert_eq!(resolve_start(StartAnchor::PlayStart { after: 3 }, &s), None);
        assert_eq!(
            resolve_start(StartAnchor::PlayStart { after: 2 }, &s),
            Some((707, 10))
        );
        assert_eq!(resolve_start(StartAnchor::Now, &s), Some((911, 50)));
        assert_eq!(resolve_stop(StopAnchor::PlayStop { after: 2 }, &s), None);
        assert_eq!(resolve_stop(StopAnchor::Now, &s), Some(1011));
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
    fn song_samples_convert_to_beats() {
        assert_eq!(song_samples_to_beats(48_000, 48_000, 120.0), 2.0);
    }
}
