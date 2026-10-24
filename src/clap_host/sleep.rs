//! The CLAP audio halves' side of letting a plugin sleep: the rules are in
//! `plugin_sleep.rs`; this maps the process status onto them and does the
//! spec's calls. Sleeping is `stop_processing`, waking `start_processing`,
//! both on the audio thread (`plugin.h`: "Call stop processing before
//! sending the plugin to sleep"). Meanwhile an instrument adds nothing, an
//! effect outputs silence (its input is quiet too), and `steady_time` keeps
//! counting the frames it slept through.
//!
//! One departure from the CLAP contract, instruments only: a plugin that
//! answers `CLAP_PROCESS_CONTINUE` is taken to mean "keep going" by the spec,
//! yet some (Six Sines) answer it forever and render ~100 us of silence per
//! block. An instrument holding no note, handed no event, whose output has
//! been quiet for `QUIET_SECONDS` in a row, therefore sleeps as after
//! `CONTINUE_IF_NOT_QUIET`. A free-running state (an LFO, a drone, a
//! self-oscillating filter) does not advance while it sleeps and starts over
//! at the wake; the per-plugin "May be put to sleep" switch (`keep_awake`) is
//! the escape hatch. Effects are left to the plugin's own status.

use super::*;
use crate::plugin_readouts::PluginReadouts;
use crate::plugin_sleep::{SleepHint, SleepTracker, TransportKey};

#[derive(Default)]
pub(super) struct AudioSleep {
    tracker: SleepTracker,
    /// A `reset` arrived while the plugin slept. It is made right after the
    /// wake, before the next `process`: `[audio-thread & active]` allows it
    /// on a stopped plugin, but a plugin's reset may well assume it runs
    /// between blocks.
    reset_on_wake: bool,
    /// Never lets the plugin sleep: a test's reference render.
    #[cfg(test)]
    pub(super) never: bool,
}

impl AudioSleep {
    /// Before every block: records the transport and takes the plugin's
    /// `request_process`. Returns whether either wakes a sleeping plugin.
    pub(super) fn wake_requested(
        &mut self,
        core: &ClapPluginCore,
        transport: Option<TransportKey>,
    ) -> bool {
        let transport_changed = transport.is_some_and(|t| self.tracker.transport_changed(t));
        let requested = &core.host_data.process_requested;
        let process_requested =
            requested.load(Ordering::Relaxed) && requested.swap(false, Ordering::AcqRel);
        transport_changed || process_requested
    }

    /// The plugin's `reset`, now when awake, else after the next wake. The
    /// caller checked that it may call the plugin.
    pub(super) fn reset(&mut self, core: &ClapPluginCore) {
        if core.is_asleep() {
            self.reset_on_wake = true;
        } else {
            unsafe { ((*core.plugin_ptr).reset)(core.plugin_ptr) };
        }
    }

    /// Wakes the sleeping plugin before a block: `start_processing`, then a
    /// `reset` that arrived meanwhile. `false` if it refused to start (the
    /// gate is then shut, as after a refused reactivation).
    pub(super) fn wake(&mut self, core: &ClapPluginCore, readouts: &PluginReadouts) -> bool {
        readouts.set_asleep(false);
        if !core.wake_here() {
            self.reset_on_wake = false;
            return false;
        }
        if std::mem::take(&mut self.reset_on_wake) {
            unsafe { ((*core.plugin_ptr).reset)(core.plugin_ptr) };
        }
        self.tracker.woke();
        true
    }

    /// After a processed block of `frames`: lets the plugin sleep if its
    /// `status` and the block's quiet allow it (`plugin_sleep.rs`; the
    /// quiet checks run only for a status that needs them). `TAIL` from a
    /// plugin without `clap.tail` counts as `CONTINUE_IF_NOT_QUIET`; with
    /// `notes_held` (an instrument holding a note) neither may sleep.
    /// `Some(idle)` makes `CONTINUE` count as `CONTINUE_IF_NOT_QUIET` for an instrument, with `idle`
    /// whether this block held no note, MIDI or parameter event.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn after_block(
        &mut self,
        core: &ClapPluginCore,
        readouts: &PluginReadouts,
        status: i32,
        frames: usize,
        sample_rate: u32,
        notes_held: bool,
        silence_sleep: Option<bool>,
        input_quiet: impl FnOnce() -> bool,
        output_quiet: impl FnOnce() -> bool,
    ) {
        #[cfg(test)]
        if self.never {
            return;
        }
        let hint = match status {
            _ if readouts.keep_awake() => SleepHint::Continue,
            _ if notes_held && status != CLAP_PROCESS_SLEEP => SleepHint::Continue,
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET => SleepHint::ContinueIfNotQuiet,
            CLAP_PROCESS_TAIL => core
                .tail()
                .map_or(SleepHint::ContinueIfNotQuiet, SleepHint::Tail),
            CLAP_PROCESS_SLEEP => SleepHint::Sleep,
            CLAP_PROCESS_CONTINUE if silence_sleep.is_some() => SleepHint::ContinueIfNotQuiet,
            _ => SleepHint::Continue,
        };
        // A busy block (an event of any kind) is not an idle one for the silence rule only.
        let idle = silence_sleep.unwrap_or(true) || status != CLAP_PROCESS_CONTINUE;
        if self.tracker.may_sleep_after(
            hint,
            frames,
            sample_rate,
            move || idle && input_quiet(),
            output_quiet,
        ) {
            core.sleep_here();
            readouts.set_asleep(core.is_asleep());
        }
    }

    /// Starts over with the plugin awake: after a reactivation or a
    /// restart, or once the gate shut.
    pub(super) fn clear(&mut self, readouts: &PluginReadouts) {
        self.tracker.clear();
        self.reset_on_wake = false;
        readouts.set_asleep(false);
    }
}

#[cfg(test)]
#[path = "sleep_tests.rs"]
mod tests;
