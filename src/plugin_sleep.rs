//! When a hosted plugin may sleep: the audio half stops calling `process`
//! while the plugin has said it needn't be and nothing new has arrived for
//! it, and calls it again on the next thing that could change its output.
//!
//! The plugin says it after every block (CLAP's process status, as a
//! `SleepHint`; for VST3 the host picks the hint from `getTailSamples`,
//! `vst3_host/sleep.rs`). `SleepTracker` keeps what the decision needs
//! across blocks and decides; the audio half (`clap_host/instrument.rs`,
//! `effect.rs`, and VST3's) measures the block and does the stopping and
//! starting (CLAP: `PluginLifecycle::sleep_here`/`wake_here`; VST3 only
//! skips `process`). Pure arithmetic, no allocation, so it is tested on its
//! own.
//!
//! The rules, conservative everywhere the spec leaves room:
//! - `Continue` (and an error) never sleeps.
//! - `Sleep` sleeps once its input is quiet this block (an effect's audio,
//!   an instrument's notes and MIDI).
//! - `ContinueIfNotQuiet` sleeps once input and output have both been
//!   quiet (peak under `QUIET_PEAK`) for `QUIET_SECONDS` in a row.
//! - `Tail(n)` sleeps once the input has been quiet for `n` frames and the
//!   output is quiet this block; an infinite tail (`n >= i32::MAX`) never.
//! - Whatever the hint, a plugin stays awake for `QUIET_SECONDS` after it
//!   was woken (or made): a param ramp or a knob drag on an idle plugin
//!   then costs one stop and start per window, not one per block, and its
//!   smoothers get that long to settle.
//! - An instrument holding a note (`HeldNotes`) never sleeps on
//!   `ContinueIfNotQuiet` or `Tail`: a held note may be silent for a while
//!   (a sample's lead-in, a slow attack) and nothing would wake it. An
//!   explicit `Sleep` is the plugin's own word and is taken.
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
pub(crate) const QUIET_SECONDS: f64 = 1.0;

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

/// An effect's input for the sleep rules: the main input and the sidechain, quiet only when
/// both are.
pub(crate) fn effect_input_quiet(input: &[f32], sidechain: Option<&[f32]>) -> bool {
    is_quiet(input) && sidechain.is_none_or(is_quiet)
}

/// The notes an instrument holds (a note-on not yet followed by its
/// note-off), per channel and key; see the module comment. Fixed size,
/// no allocation.
#[derive(Default)]
pub(crate) struct HeldNotes {
    keys: crate::key_set::KeySet,
}

impl HeldNotes {
    pub(crate) fn note_on(&mut self, channel: u8, key: u8) {
        self.keys.insert(channel, key);
    }

    pub(crate) fn note_off(&mut self, channel: u8, key: u8) {
        self.keys.remove(channel, key);
    }

    /// All notes off on one channel (CC 120 or 123).
    pub(crate) fn channel_off(&mut self, channel: u8) {
        self.keys.clear_channel(channel);
    }

    /// Every note gone: a choke, a reset, a deactivation.
    pub(crate) fn clear(&mut self) {
        self.keys.clear();
    }

    pub(crate) fn any(&self) -> bool {
        self.keys.any()
    }

    /// The held keys of every channel as one mask (`PluginReadouts::set_held_keys`).
    pub(crate) fn keys_mask(&self) -> u128 {
        self.keys.keys_mask()
    }

    pub(crate) fn is_held(&self, channel: u8, key: u8) -> bool {
        self.keys.contains(channel, key)
    }

    /// Calls `f(channel, key)` for every held note and forgets them all.
    pub(crate) fn drain(&mut self, f: impl FnMut(u8, u8)) {
        self.keys.drain(f);
    }

    /// Follows one event of the notes an effect is handed: note-on, note-off and
    /// all-notes-off (CC 120, 123).
    pub(crate) fn follow_tap(&mut self, event: &crate::note_log::TapEvent) {
        use crate::note_log::TapKind;
        let channel = event.channel & 0x0F;
        match event.kind {
            TapKind::NoteOn => self.note_on(channel, event.key),
            TapKind::NoteOff => self.note_off(channel, event.key),
            TapKind::ControlChange => {
                self.follow_midi([0xB0 | channel, event.key & 0x7F, (event.a as u8) & 0x7F]);
            }
            TapKind::Expression(_) | TapKind::PitchBend => {}
        }
    }

    /// Follows one raw MIDI message: note-on (velocity 0 is an off),
    /// note-off, and all-notes-off (CC 120, 123).
    pub(crate) fn follow_midi(&mut self, data: [u8; 3]) {
        let channel = data[0] & 0x0F;
        match data[0] & 0xF0 {
            0x90 if data[2] > 0 => self.note_on(channel, data[1]),
            0x80 | 0x90 => self.note_off(channel, data[1]),
            0xB0 if matches!(data[1], 120 | 123) => self.channel_off(channel),
            _ => {}
        }
    }
}

/// Per audio half; see the module comment.
#[derive(Default)]
pub(crate) struct SleepTracker {
    /// Frames in a row with quiet input and output, since the last wake.
    quiet_frames: u64,
    /// Frames since the input was last not quiet.
    since_input: u64,
    /// Frames processed since the last wake (or since it was made).
    awake_frames: u64,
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

    /// The plugin was just woken: the quiet count and the time awake
    /// start over.
    pub(crate) fn woke(&mut self) {
        self.quiet_frames = 0;
        self.awake_frames = 0;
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
        let frames = frames as u64;
        self.awake_frames = self.awake_frames.saturating_add(frames);
        if hint == SleepHint::Continue {
            self.since_input = 0;
            self.quiet_frames = 0;
            return false;
        }
        let window = QUIET_SECONDS * sample_rate.max(1) as f64;
        let awake_long_enough = self.awake_frames as f64 >= window;
        let input_quiet = input_quiet();
        if input_quiet {
            self.since_input = self.since_input.saturating_add(frames);
        } else {
            self.since_input = 0;
        }
        if hint == SleepHint::Sleep {
            return input_quiet && awake_long_enough;
        }
        let output_quiet = output_quiet();
        if input_quiet && output_quiet {
            self.quiet_frames = self.quiet_frames.saturating_add(frames);
        } else {
            self.quiet_frames = 0;
        }
        match hint {
            SleepHint::ContinueIfNotQuiet => self.quiet_frames as f64 >= window,
            SleepHint::Tail(tail) => {
                tail < i32::MAX as u32
                    && input_quiet
                    && output_quiet
                    && awake_long_enough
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
    fn continue_if_not_quiet_sleeps_after_a_second_of_quiet() {
        let mut t = SleepTracker::default();
        // 480 frames = 10 ms: 99 blocks are 990 ms, the 100th is a second.
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 99, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
        // A loud block (input or output) starts the count over.
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, false));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 99, true, true));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 1, false, true));
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 99, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
        // A wake does too.
        t.woke();
        assert!(!run(&mut t, SleepHint::ContinueIfNotQuiet, 99, true, true));
        assert!(run(&mut t, SleepHint::ContinueIfNotQuiet, 1, true, true));
    }

    #[test]
    fn sleep_sleeps_once_awake_a_second_and_only_with_quiet_input() {
        let mut t = SleepTracker::default();
        assert!(
            !run(&mut t, SleepHint::Sleep, 99, true, false),
            "awake 990 ms"
        );
        assert!(!run(&mut t, SleepHint::Sleep, 1, false, true), "loud input");
        assert!(run(&mut t, SleepHint::Sleep, 1, true, false));
        // A wake gives it another second.
        t.woke();
        assert!(!run(&mut t, SleepHint::Sleep, 99, true, true));
        assert!(run(&mut t, SleepHint::Sleep, 1, true, true));
    }

    /// A param event every block on a sleeping plugin: each wakes it, and
    /// it sleeps again only a second later, so at most one stop and start
    /// per second, never one per block.
    #[test]
    fn a_wake_every_block_costs_one_stop_per_second() {
        for hint in [
            SleepHint::Sleep,
            SleepHint::Tail(0),
            SleepHint::ContinueIfNotQuiet,
        ] {
            let mut t = SleepTracker::default();
            let mut asleep = false;
            let mut stops = 0;
            // Ten seconds of 10 ms blocks.
            for _ in 0..1000 {
                if asleep {
                    t.woke();
                    asleep = false;
                }
                if t.may_sleep_after(hint, 480, RATE, || true, || true) {
                    asleep = true;
                    stops += 1;
                }
            }
            assert!(stops <= 10, "{hint:?}: {stops} stops in ten seconds");
            assert!(stops >= 8, "{hint:?}: it does sleep ({stops})");
        }
    }

    #[test]
    fn held_notes_follow_note_on_off_and_all_notes_off() {
        let mut h = HeldNotes::default();
        assert!(!h.any());
        h.note_on(0, 60);
        h.note_on(3, 127);
        h.note_off(0, 60);
        assert!(h.any());
        h.follow_midi([0xB3, 123, 0]);
        assert!(!h.any());
        h.follow_midi([0x91, 64, 100]);
        assert!(h.any());
        h.follow_midi([0x91, 64, 0]);
        assert!(!h.any(), "a note-on at velocity 0 is an off");
        h.follow_midi([0x92, 1, 1]);
        h.clear();
        assert!(!h.any());
    }

    #[test]
    fn a_tail_runs_out_from_the_last_loud_input_and_needs_quiet_output() {
        let mut t = SleepTracker::default();
        run(&mut t, SleepHint::Tail(96_000), 10, false, false);
        // 96000 frames (two seconds) of quiet input: 200 blocks.
        assert!(!run(&mut t, SleepHint::Tail(96_000), 199, true, true));
        // Output still ringing past the reported tail: not yet.
        assert!(!run(&mut t, SleepHint::Tail(96_000), 1, true, false));
        assert!(run(&mut t, SleepHint::Tail(96_000), 1, true, true));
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
        // No tail: sleeps on the first quiet block once awake a second.
        let mut t = SleepTracker::default();
        assert!(!run(&mut t, SleepHint::Tail(0), 99, true, true));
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

    #[test]
    fn held_keys_reach_the_readouts_across_channels_without_allocating() {
        let readouts = crate::plugin_readouts::PluginReadouts::default();
        let mut held = HeldNotes::default();
        let mut seen = Vec::with_capacity(5);
        let (a, f) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for message in [
            [0x90, 60, 90],
            [0x91, 100, 90],
            [0x80, 60, 0],
            [0x91, 127, 90],
            [0xB1, 123, 0],
        ] {
            held.follow_midi(message);
            readouts.set_held_keys(held.keys_mask());
            seen.push(readouts.held_keys());
        }
        let (allocs, frees) = (
            alloc_counter::thread_alloc_count() - a,
            alloc_counter::thread_free_count() - f,
        );
        assert_eq!((allocs, frees), (0, 0));
        let bit = |key: u32| 1u128 << key;
        assert_eq!(
            seen,
            [
                bit(60),
                bit(60) | bit(100),
                bit(100),
                bit(100) | bit(127),
                0
            ]
        );
    }
}
