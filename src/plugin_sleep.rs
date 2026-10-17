//! When a hosted plugin may sleep: the audio half stops calling `process`
//! while the plugin has said it needn't be and nothing new has arrived for
//! it, and calls it again on the next thing that could change its output.
//!
//! The plugin says it after every block (CLAP's process status, as a
//! `SleepHint`). `SleepTracker` keeps what the decision needs across blocks
//! and decides; the audio half (`clap_host/instrument.rs`, `effect.rs`)
//! measures the block and does the stopping and starting
//! (`PluginLifecycle::sleep_here`/`wake_here`). Pure arithmetic, no
//! allocation, so it is tested on its own.
//!
//! The rules, conservative everywhere the spec leaves room:
//! - `Continue` (and an error) never sleeps.
//! - `Sleep` sleeps once its input is quiet this block (an effect's audio,
//!   an instrument's notes and MIDI).
//! - `ContinueIfNotQuiet` sleeps once input and output have both been
//!   quiet (peak under `QUIET_PEAK`) for `QUIET_SECONDS` in a row.
//! - `Tail(n)` sleeps once the input has been quiet for `n` frames and the
//!   output is quiet this block; an infinite tail (`n >= i32::MAX`) never.
//!
//! What wakes a sleeping plugin is the audio half's to see (a note, a
//! param change, a flush, input above `QUIET_PEAK`, the plugin's own
//! request); a change of the transport's play state, tempo or meter is
//! tracked here (`transport_changed`). Every wake starts the quiet count
//! over, so a plugin woken by anything gets `QUIET_SECONDS` before it
//! sleeps again on `ContinueIfNotQuiet`.

/// A block's peak at or below this is quiet: -120 dBFS.
pub(crate) const QUIET_PEAK: f32 = 1.0e-6;

/// How long input and output must stay quiet before a plugin that returned
/// `ContinueIfNotQuiet` sleeps.
pub(crate) const QUIET_SECONDS: f64 = 0.1;

/// What a plugin said about sleeping after a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SleepHint {
    /// Keep processing (CLAP `CONTINUE`, and `ERROR`).
    Continue,
    /// Keep processing while the output is not quiet.
    ContinueIfNotQuiet,
    /// Keep processing for this many frames after the input went quiet
    /// (CLAP `TAIL` with `clap.tail`'s answer; 0 without the extension).
    Tail(u32),
    /// No more processing until something new arrives.
    Sleep,
}

/// The transport facts whose change wakes a sleeping plugin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransportKey {
    pub playing: bool,
    pub recording: bool,
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
}

impl TransportKey {
    pub(crate) fn of(t: &crate::instrument::TransportInfo) -> Self {
        Self {
            playing: t.playing,
            recording: t.recording,
            tempo_bpm: t.tempo_bpm,
            time_sig_num: t.time_sig_num,
            time_sig_den: t.time_sig_den,
        }
    }
}

/// The peak of `samples`' magnitudes is at or below `QUIET_PEAK`.
pub(crate) fn is_quiet(samples: &[f32]) -> bool {
    // A NaN compares false, so it reads as not quiet.
    samples.iter().all(|s| s.abs() <= QUIET_PEAK)
}

/// Per audio half; see the module comment.
#[derive(Default)]
pub(crate) struct SleepTracker {
    /// Frames in a row with quiet input and output, since the last wake.
    quiet_frames: u64,
    /// Frames since the input was last not quiet.
    since_input: u64,
    /// The last block's transport; `None` before the first.
    transport: Option<TransportKey>,
}

impl SleepTracker {
    /// Records this block's transport; `true` if it changed since the last
    /// block (not on the first).
    pub(crate) fn transport_changed(&mut self, now: TransportKey) -> bool {
        let changed = self.transport.is_some_and(|last| last != now);
        self.transport = Some(now);
        changed
    }

    /// The plugin was just woken: the quiet count starts over.
    pub(crate) fn woke(&mut self) {
        self.quiet_frames = 0;
    }

    /// Starts everything over (a reactivation or restart).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// After a processed block of `frames` at `sample_rate`: counts it and
    /// returns whether the plugin may sleep now. The quiet checks are asked
    /// only when the hint needs them, so a plugin that always continues
    /// costs no scan of its buffers; such a block counts as loud.
    pub(crate) fn may_sleep_after(
        &mut self,
        hint: SleepHint,
        frames: usize,
        sample_rate: u32,
        input_quiet: impl FnOnce() -> bool,
        output_quiet: impl FnOnce() -> bool,
    ) -> bool {
        if hint == SleepHint::Continue {
            self.since_input = 0;
            self.quiet_frames = 0;
            return false;
        }
        let frames = frames as u64;
        let input_quiet = input_quiet();
        if input_quiet {
            self.since_input = self.since_input.saturating_add(frames);
        } else {
            self.since_input = 0;
        }
        if hint == SleepHint::Sleep {
            return input_quiet;
        }
        let output_quiet = output_quiet();
        if input_quiet && output_quiet {
            self.quiet_frames = self.quiet_frames.saturating_add(frames);
        } else {
            self.quiet_frames = 0;
        }
        match hint {
            SleepHint::ContinueIfNotQuiet => {
                self.quiet_frames as f64 >= QUIET_SECONDS * sample_rate.max(1) as f64
            }
            SleepHint::Tail(tail) => {
                tail < i32::MAX as u32
                    && input_quiet
                    && output_quiet
                    && self.since_input >= tail as u64
            }
            SleepHint::Continue | SleepHint::Sleep => unreachable!("answered above"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn run(
        t: &mut SleepTracker,
        hint: SleepHint,
        blocks: usize,
        input: bool,
        output: bool,
    ) -> bool {
        let mut slept = false;
        for _ in 0..blocks {
            slept = t.may_sleep_after(hint, 480, RATE, || input, || output);
        }
        slept
    }

    #[test]
    fn continue_never_sleeps() {
        let mut t = SleepTracker::default();
        assert!(!run(&mut t, SleepHint::Continue, 1000, true, true));
    }

    #[test]
    fn continue_if_not_quiet_sleeps_after_a_tenth_of_a_second_of_quiet() {
        let mut t = SleepTracker::default();
        // 480 frames = 10 ms: nine blocks are 90 ms, the tenth is 100 ms.
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 9, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
        // A loud block (input or output) starts the count over.
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, false));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 9, true, true));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 1, false, true));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 9, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
        // A wake does too.
        t.woke();
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 9, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
    }

    #[test]
    fn sleep_sleeps_at_once_but_only_with_quiet_input() {
        let mut t = SleepTracker::default();
        assert!(!run(&mut t, SleepHint::Sleep, 1, false, true));
        assert!(run(&mut t, SleepHint::Sleep, 1, true, false));
    }

    #[test]
    fn a_tail_runs_out_from_the_last_loud_input_and_needs_quiet_output() {
        let mut t = SleepTracker::default();
        run(&mut t, SleepHint::Tail(4800), 1, false, false);
        // 4800 frames of quiet input: ten blocks.
        assert!(!run(&mut t, SleepHint::Tail(4800), 9, true, true));
        // Output still ringing past the reported tail: not yet.
        assert!(!run(&mut t, SleepHint::Tail(4800), 1, true, false));
        assert!(run(&mut t, SleepHint::Tail(4800), 1, true, true));
        // An infinite tail never sleeps.
        let mut t = SleepTracker::default();
        assert!(!run(
            &mut t,
            SleepHint::Tail(i32::MAX as u32),
            10_000,
            true,
            true
        ));
        assert!(!run(&mut t, SleepHint::Tail(u32::MAX), 10, true, true));
        // No tail: sleeps on the first quiet block.
        assert!(run(&mut t, SleepHint::Tail(0), 1, true, true));
    }

    #[test]
    fn the_transport_wakes_on_play_tempo_and_meter_but_not_position() {
        let mut t = SleepTracker::default();
        let mut info = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        assert!(!t.transport_changed(TransportKey::of(&info)), "first block");
        info.song_pos_beats = 3.0;
        info.playhead_samples = 1000;
        assert!(!t.transport_changed(TransportKey::of(&info)));
        info.playing = true;
        assert!(t.transport_changed(TransportKey::of(&info)));
        assert!(!t.transport_changed(TransportKey::of(&info)));
        info.tempo_bpm = 121.0;
        assert!(t.transport_changed(TransportKey::of(&info)));
        info.time_sig_num = 7;
        info.time_sig_den = 8;
        assert!(t.transport_changed(TransportKey::of(&info)));
    }

    #[test]
    fn quiet_means_at_or_under_minus_120_dbfs() {
        assert!(is_quiet(&[0.0, 1.0e-6, -1.0e-6]));
        assert!(!is_quiet(&[0.0, 2.0e-6]));
        assert!(!is_quiet(&[f32::NAN]));
        assert!(is_quiet(&[]));
    }
}
