//! The musical fields a plugin wants from the transport each block, worked
//! out once from `TransportInfo` for both formats: CLAP's
//! `clap_event_transport` and (V3) VST3's `ProcessContext` read the same
//! `MusicalFields`, so they agree on every meter.
//!
//! A bar is `time_sig_num` engine beats whatever the denominator
//! (`audio::total_beats` counts bars that way), so the bar fields follow
//! that, not the musical meter. The loop runs from beat 0 to
//! `loop_length_beats`; 0 means the engine isn't looping. A block that
//! starts at or past the loop end already carries the wrapped position
//! (`audio::begin_block`), so nothing here wraps.
//!
//! Pure arithmetic on `Copy` values: no allocation, safe on the audio thread.

use crate::instrument::TransportInfo;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MusicalFields {
    pub tempo_bpm: f64,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub playing: bool,
    pub recording: bool,
    /// The loop is active (`loop_start_beats..loop_end_beats`).
    pub looping: bool,
    /// Song position at the block start, in beats.
    pub song_pos_beats: f64,
    /// Song position at the block start, in samples at the engine's rate.
    pub playhead_samples: u64,
    /// Beats in one bar (`time_sig_num`, at least 1).
    pub bar_beats: f64,
    /// Zero-based bar index containing the song position.
    pub bar_number: i64,
    /// Beat the current bar began on.
    pub bar_start_beats: f64,
    pub loop_start_beats: f64,
    pub loop_end_beats: f64,
    /// The engine's monotonic output frame at the block start (never rewinds
    /// on seek or loop, unlike `playhead_samples`).
    pub frame_clock: u64,
    /// Wall-clock nanoseconds of the block start; 0 when unknown.
    pub system_time_ns: i64,
}

impl TransportInfo {
    pub(crate) fn musical_fields(&self) -> MusicalFields {
        let bar_beats = self.time_sig_num.max(1) as f64;
        let bar = (self.song_pos_beats / bar_beats).floor();
        MusicalFields {
            tempo_bpm: self.tempo_bpm as f64,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            playing: self.playing,
            recording: self.recording,
            looping: self.loop_length_beats > 0.0,
            song_pos_beats: self.song_pos_beats,
            playhead_samples: self.playhead_samples,
            bar_beats,
            bar_number: bar as i64,
            bar_start_beats: bar * bar_beats,
            loop_start_beats: 0.0,
            loop_end_beats: self.loop_length_beats,
            frame_clock: self.frame_clock,
            system_time_ns: self.system_time_ns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(num: u32, den: u32, beats: f64, loop_len: f64) -> TransportInfo {
        TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: num,
            time_sig_den: den,
            playing: true,
            song_pos_beats: beats,
            loop_length_beats: loop_len,
            ..Default::default()
        }
    }

    #[test]
    fn bar_start_follows_the_numerator_in_every_meter() {
        for (num, den) in [(4, 4), (3, 4), (6, 8), (7, 8)] {
            for beats in [0.0, 0.5, num as f64 - 0.001, num as f64, 13.25, 100.75] {
                let m = info(num, den, beats, 0.0).musical_fields();
                let bar = (beats / num as f64).floor();
                assert_eq!(m.bar_number, bar as i64);
                assert_eq!(m.bar_start_beats, bar * num as f64);
                assert!(m.bar_start_beats <= beats && beats < m.bar_start_beats + m.bar_beats);
            }
        }
        let m = info(7, 8, 15.0, 0.0).musical_fields();
        assert_eq!((m.bar_number, m.bar_start_beats), (2, 14.0));
    }

    #[test]
    fn a_wrapped_position_starts_the_first_bar_and_the_loop_is_reported() {
        let loop_len = 14.0;
        let at_wrap = info(7, 8, 0.0, loop_len).musical_fields();
        assert!(at_wrap.looping);
        assert_eq!(
            (at_wrap.loop_start_beats, at_wrap.loop_end_beats),
            (0.0, loop_len)
        );
        assert_eq!((at_wrap.bar_number, at_wrap.bar_start_beats), (0, 0.0));
        let last = info(7, 8, 13.99, loop_len).musical_fields();
        assert_eq!((last.bar_number, last.bar_start_beats), (1, 7.0));
        assert!(!info(4, 4, 3.0, 0.0).musical_fields().looping);
    }

    #[test]
    fn zero_numerator_counts_as_one_beat_bars() {
        let m = info(0, 4, 2.5, 0.0).musical_fields();
        assert_eq!(
            (m.bar_beats, m.bar_number, m.bar_start_beats),
            (1.0, 2, 2.0)
        );
    }

    #[test]
    fn playhead_and_frame_clock_pass_through() {
        let t = TransportInfo {
            playhead_samples: 96_000,
            frame_clock: 1_000_000,
            system_time_ns: 42,
            ..info(4, 4, 4.0, 0.0)
        };
        let m = t.musical_fields();
        assert_eq!(
            (m.playhead_samples, m.frame_clock, m.system_time_ns),
            (96_000, 1_000_000, 42)
        );
    }

    #[test]
    fn computing_the_fields_does_not_allocate() {
        let t = info(7, 8, 33.3, 28.0);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        let mut acc = 0.0;
        for i in 0..1000 {
            acc += TransportInfo {
                song_pos_beats: i as f64 * 0.37,
                ..t
            }
            .musical_fields()
            .bar_start_beats;
        }
        assert!(acc > 0.0);
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        assert_eq!(before, after);
    }
}
