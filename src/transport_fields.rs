//! The musical fields a plugin wants from the transport each block, worked
//! out once from `TransportInfo` for both formats: CLAP's
//! `clap_event_transport` and (V3) VST3's `ProcessContext` read the same
//! `MusicalFields`, so they agree on every meter.
//!
//! Positions are in engine beats, which are quarter notes (what CLAP's
//! beat time and VST3's `projectTimeMusic` count in), and a bar is the
//! meter's true length, `time_signature::quarters_per_bar` (6/8 = 3
//! quarters, 7/8 = 3.5), the same bars the grid, loop and metronome use.
//! The loop runs from `loop_start_beats` to `loop_end_beats`: the cycle
//! the engine performs from this block's position (`audio::begin_block`,
//! `schedule::wrap_plan`), the song's loop range while this pass ends at
//! its end, else the range start to the song end (no range: 0 to the song
//! end); an empty one means the engine isn't looping, and a take that
//! started past the range, or with none set, never wraps: the loop is reported inactive then
//! (its range still carried). A block that starts at or past the loop end
//! already carries the wrapped position, so nothing here wraps.
//!
//! Pure arithmetic on `Copy` values: no allocation, safe on the audio thread.

use crate::instrument::TransportInfo;
use crate::time_signature::quarters_per_bar;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MusicalFields {
    pub tempo_bpm: f64,
    /// BPM added per frame across the block (CLAP's `tempo_inc`); 0 on a flat map.
    pub tempo_inc: f64,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub playing: bool,
    pub recording: bool,
    /// The loop is active: a non-empty `loop_start_beats..loop_end_beats`
    /// and no take recording (the engine plays on past it then).
    pub looping: bool,
    /// Song position at the block start, in beats.
    pub song_pos_beats: f64,
    /// Song position at the block start, in samples at the engine's rate.
    pub playhead_samples: u64,
    /// Quarters in one bar (`time_signature::quarters_per_bar`).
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
    /// `CLOCK_MONOTONIC` nanoseconds of the block start; 0 when unknown.
    pub system_time_ns: i64,
}

impl TransportInfo {
    pub(crate) fn musical_fields(&self) -> MusicalFields {
        let bar_beats = quarters_per_bar(self.time_sig_num, self.time_sig_den);
        let bar = (self.song_pos_beats / bar_beats).floor();
        MusicalFields {
            tempo_bpm: self.tempo_bpm as f64,
            tempo_inc: self.tempo_inc,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            playing: self.playing,
            recording: self.recording,
            looping: self.loop_end_beats > self.loop_start_beats && !self.no_wrap,
            song_pos_beats: self.song_pos_beats,
            playhead_samples: self.playhead_samples,
            bar_beats,
            bar_number: bar as i64,
            bar_start_beats: bar * bar_beats,
            loop_start_beats: self.loop_start_beats,
            loop_end_beats: self.loop_end_beats,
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
            loop_end_beats: loop_len,
            ..Default::default()
        }
    }

    /// Bars are true bars in quarters: 6/8 is 3 quarters, 7/8 3.5, 2/2 4.
    #[test]
    fn bar_start_follows_the_true_bar_in_every_meter() {
        for (num, den, bar_len) in [
            (4, 4, 4.0),
            (3, 4, 3.0),
            (6, 8, 3.0),
            (7, 8, 3.5),
            (2, 2, 4.0),
        ] {
            for beats in [0.0, 0.5, bar_len - 0.001, bar_len, 13.25, 100.75] {
                let m = info(num, den, beats, 0.0).musical_fields();
                let bar = (beats / bar_len).floor();
                assert_eq!(m.bar_beats, bar_len);
                assert_eq!(m.bar_number, bar as i64);
                assert_eq!(m.bar_start_beats, bar * bar_len);
                assert!(m.bar_start_beats <= beats && beats < m.bar_start_beats + m.bar_beats);
            }
        }
        // 7/8 at quarter 15: bars start at 0, 3.5, 7, 10.5, 14.
        let m = info(7, 8, 15.0, 0.0).musical_fields();
        assert_eq!((m.bar_number, m.bar_start_beats), (4, 14.0));
        // 6/8 at quarter 13: bars every 3 quarters, the fifth starts at 12.
        let m = info(6, 8, 13.0, 0.0).musical_fields();
        assert_eq!((m.bar_number, m.bar_start_beats), (4, 12.0));
        let m = info(7, 8, 13.99, 0.0).musical_fields();
        assert_eq!((m.bar_number, m.bar_start_beats), (3, 10.5));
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
        // Four bars of 7/8.
        let last = info(7, 8, 13.99, loop_len).musical_fields();
        assert_eq!((last.bar_number, last.bar_start_beats), (3, 10.5));
        assert!(!info(4, 4, 3.0, 0.0).musical_fields().looping);
    }

    /// The loop is active exactly while the engine wraps: inactive while
    /// a take runs past its range (its range still carried), active while a
    /// take loops in its range, both of which are `recording`.
    #[test]
    fn looping_follows_no_wrap() {
        let t = TransportInfo {
            loop_start_beats: 4.0,
            recording: true,
            no_wrap: true,
            ..info(4, 4, 6.0, 8.0)
        };
        let m = t.musical_fields();
        assert!(!m.looping && m.recording);
        assert_eq!((m.loop_start_beats, m.loop_end_beats), (4.0, 8.0));
        let m = TransportInfo {
            no_wrap: false,
            ..t
        }
        .musical_fields();
        assert!(m.looping && m.recording, "a take looping in its range");
        let m = TransportInfo {
            recording: false,
            ..t
        }
        .musical_fields();
        assert!(!m.looping, "no_wrap alone holds the loop off");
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
