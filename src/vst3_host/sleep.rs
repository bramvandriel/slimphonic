//! The VST3 audio halves' side of letting a plugin sleep: the rules are in
//! `plugin_sleep.rs`; this picks the hint VST3 gives no status for and
//! keeps the flag. Sleeping is only not calling `process`: the plugin stays
//! processing as far as VST3 is concerned (`setProcessing(false)` is a
//! reset to JUCE, which would cut a ringing tail on every wake), so the
//! lifecycle gate and every stop path are unchanged. Meanwhile an
//! instrument adds nothing and an effect outputs silence (its input is
//! quiet too).
//!
//! The hint, from `getTailSamples` (read at every activation,
//! `Vst3Core::tail_samples`): `kInfiniteTail` never sleeps; an effect with a
//! finite tail sleeps once its input has been quiet that long (`Tail`);
//! `kNoTail`, and every instrument, once input and output have been quiet
//! for `QUIET_SECONDS` (`ContinueIfNotQuiet`): JUCE answers `kNoTail` for a
//! tail of 0 seconds, the default even for a synth with a release, and never
//! sets output silence flags, so neither alone can say a plugin is done. An
//! instrument holding a note, and a plugin that declares an event output
//! (its events would stop with it), never sleep.

use crate::plugin_readouts::PluginReadouts;
use crate::plugin_sleep::{SleepHint, SleepTracker, TransportKey};

/// `kInfiniteTail` (`ivstaudioprocessor.h`: `kMaxInt32u`).
pub(super) const K_INFINITE_TAIL: u32 = u32::MAX;

/// What a block's facts say about sleeping; see the module comment.
pub(super) fn sleep_hint(
    tail_samples: u32,
    is_effect: bool,
    notes_held: bool,
    has_event_out: bool,
) -> SleepHint {
    if notes_held || has_event_out || tail_samples == K_INFINITE_TAIL {
        SleepHint::Continue
    } else if is_effect && tail_samples > 0 {
        SleepHint::Tail(tail_samples)
    } else {
        SleepHint::ContinueIfNotQuiet
    }
}

/// Per audio half.
#[derive(Default)]
pub(super) struct AudioSleep {
    tracker: SleepTracker,
    /// `process` is skipped until something wakes it. Only the audio half
    /// writes it; the readouts carry it to the GUI.
    asleep: bool,
    /// Never lets the plugin sleep: a test's reference render.
    #[cfg(test)]
    pub(super) never: bool,
}

impl AudioSleep {
    pub(super) fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// Before every block: records the transport; `true` if it changed
    /// in a way that wakes a sleeping plugin.
    pub(super) fn transport_changed(&mut self, transport: Option<TransportKey>) -> bool {
        transport.is_some_and(|t| self.tracker.transport_changed(t))
    }

    /// Wakes it before a block.
    pub(super) fn wake(&mut self, readouts: &PluginReadouts) {
        self.asleep = false;
        readouts.set_asleep(false);
        self.tracker.woke();
    }

    /// After a processed block of `frames`: lets it sleep if `hint` and the
    /// block's quiet allow it (`plugin_sleep.rs`).
    pub(super) fn after_block(
        &mut self,
        readouts: &PluginReadouts,
        hint: SleepHint,
        frames: usize,
        sample_rate: u32,
        input_quiet: impl FnOnce() -> bool,
        output_quiet: impl FnOnce() -> bool,
    ) {
        #[cfg(test)]
        if self.never {
            return;
        }
        // The user's "May be put to sleep when silent" off: one relaxed load per block.
        let hint = if readouts.keep_awake() {
            SleepHint::Continue
        } else {
            hint
        };
        if self
            .tracker
            .may_sleep_after(hint, frames, sample_rate, input_quiet, output_quiet)
        {
            self.asleep = true;
            readouts.set_asleep(true);
        }
    }

    /// Starts over awake: after a reactivation or a restart, or while the
    /// plugin may not be called.
    pub(super) fn clear(&mut self, readouts: &PluginReadouts) {
        self.tracker.clear();
        self.asleep = false;
        readouts.set_asleep(false);
    }
}

#[cfg(test)]
#[path = "sleep_tests.rs"]
mod tests;
