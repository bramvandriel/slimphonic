//! The format-neutral lifecycle gate: inactive, active, processing, and
//! "may the audio thread call into the plugin now?".
//!
//! Both specs forbid `process`, parameter flushes and `reset` on a plugin
//! that isn't processing, and a refused reactivation leaves it so. Each
//! host keeps one `PluginLifecycle` beside the plugin and the audio half
//! asks `may_call_plugin` before every call in: an inactive effect passes
//! its input through dry, an instrument stays silent. The host runs the
//! format's calls (CLAP `activate`/`start_processing`, VST3
//! `setActive`/`setProcessing`) inside the closures, so this type owns only
//! the flags and the order, and every transition is idempotent: a stop on a
//! plugin already stopped calls nothing, so a drop after a failed restart
//! can't double-stop it.
//!
//! A plugin the audio half lets sleep (`plugin_sleep.rs`) stays processing
//! as far as the gate is concerned, with `asleep` set: its audio half
//! called the format's stop itself and calls its start again before the
//! next call in (`sleep_here`/`wake_here`). Every stop skips the format
//! call for a sleeping plugin, which is stopped already.
//!
//! Wait-free: the gate is two atomic loads, no allocation.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct PluginLifecycle {
    /// Between a successful activation and its deactivation.
    activated: AtomicBool,
    /// Between a successful start and its stop.
    processing: AtomicBool,
    /// Processing, but the audio half stopped the plugin to let it sleep
    /// and starts it again before the next call in. Written only by
    /// whichever thread holds the audio half (or by a stop while nothing
    /// processes the plugin).
    asleep: AtomicBool,
}

impl PluginLifecycle {
    /// A plugin activated but not yet started, as a load leaves it between
    /// its `activate` and its first start.
    pub(crate) fn activated() -> Self {
        Self {
            activated: AtomicBool::new(true),
            processing: AtomicBool::new(false),
            asleep: AtomicBool::new(false),
        }
    }

    /// Records a first start the host ran itself (a load's).
    pub(crate) fn mark_started(&self) {
        self.processing.store(true, Ordering::Release);
    }

    /// A plugin already activated and processing.
    pub(crate) fn running() -> Self {
        Self {
            activated: AtomicBool::new(true),
            processing: AtomicBool::new(true),
            asleep: AtomicBool::new(false),
        }
    }

    /// Whether the plugin is activated and processing: the audio half may
    /// call `process`, flush parameters and `reset` only then.
    pub(crate) fn is_processing(&self) -> bool {
        self.processing.load(Ordering::Acquire)
    }

    /// `is_processing`, named for what the audio half asks.
    pub(crate) fn may_call_plugin(&self) -> bool {
        self.is_processing()
    }

    /// Whether the plugin is activated (a refused activation leaves it
    /// inactive, and main-thread calls that need it active must not run).
    pub(crate) fn is_activated(&self) -> bool {
        self.activated.load(Ordering::Acquire)
    }

    /// Whether the audio half let the plugin sleep (`sleep_here`): it is
    /// stopped until `wake_here`, though the gate stays open.
    pub(crate) fn is_asleep(&self) -> bool {
        self.asleep.load(Ordering::Acquire)
    }

    /// Lets a processing plugin sleep: marks it asleep and runs `stop` (the
    /// format's stop, on this thread, which is the audio thread). Nothing
    /// for a plugin that isn't processing or already sleeps.
    pub(crate) fn sleep_here(&self, stop: impl FnOnce()) {
        if self.is_processing() && !self.asleep.swap(true, Ordering::AcqRel) {
            stop();
        }
    }

    /// Wakes a sleeping plugin before a call in: runs `start` (the
    /// format's start, on this thread, the audio thread). Returns whether
    /// the plugin may be called now: `true` for one that was awake and
    /// processing; `false` if it refused to start, which shuts the gate
    /// as a refused reactivation does (a restart can open it again).
    pub(crate) fn wake_here(&self, start: impl FnOnce() -> bool) -> bool {
        if !self.asleep.load(Ordering::Acquire) {
            return self.is_processing();
        }
        let started = start();
        if !started {
            self.processing.store(false, Ordering::Release);
        }
        self.asleep.store(false, Ordering::Release);
        started
    }

    /// Marks it stopped, then runs `stop` on this thread (the audio thread
    /// suspending itself) if it was processing and not asleep (a sleeping
    /// plugin is stopped already); nothing calls in after.
    pub(crate) fn stop_here(&self, stop: impl FnOnce()) {
        if self.processing.swap(false, Ordering::AcqRel)
            && !self.asleep.swap(false, Ordering::AcqRel)
        {
            stop();
        }
    }

    /// Runs `stop` on an audio-role thread if processing and not asleep.
    /// The caller guarantees nothing processes the plugin any more.
    pub(crate) fn stop_as_role(&self, stop: impl FnOnce() + Send) {
        if self.processing.swap(false, Ordering::AcqRel)
            && !self.asleep.swap(false, Ordering::AcqRel)
        {
            crate::audio_role::run_as_audio_role(stop);
        }
    }

    /// Marks it inactive and runs `deactivate` if it was activated.
    /// Idempotent.
    pub(crate) fn deactivate_if_active(&self, deactivate: impl FnOnce()) {
        if self.activated.swap(false, Ordering::AcqRel) {
            deactivate();
        }
    }

    /// The spec's bring-up: `activate` (main thread), and only if it
    /// succeeded `start_as_role` on an audio-role thread. The caller stopped
    /// processing and deactivated first (`stop_as_role`,
    /// `deactivate_if_active`). `false` if either refused; the plugin is
    /// then inactive, or active but not processing, and the gate stays shut.
    pub(crate) fn activate_and_start(
        &self,
        activate: impl FnOnce() -> bool,
        start_as_role: impl FnOnce() -> bool + Send,
    ) -> bool {
        debug_assert!(!self.is_processing(), "stopped before a reactivation");
        if !activate() {
            return false;
        }
        self.activated.store(true, Ordering::Release);
        let started = crate::audio_role::run_as_audio_role(start_as_role);
        self.processing.store(started, Ordering::Release);
        started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_activation_keeps_the_gate_shut_and_a_later_one_opens_it() {
        let l = PluginLifecycle::running();
        assert!(l.may_call_plugin());
        l.stop_as_role(|| ());
        l.deactivate_if_active(|| ());
        assert!(!l.may_call_plugin() && !l.is_activated());
        assert!(!l.activate_and_start(|| false, || true));
        assert!(!l.may_call_plugin() && !l.is_activated());
        // Activated, but the start is refused: still shut.
        assert!(!l.activate_and_start(|| true, || false));
        assert!(l.is_activated() && !l.may_call_plugin());
        l.deactivate_if_active(|| ());
        assert!(l.activate_and_start(|| true, || true));
        assert!(l.may_call_plugin() && l.is_activated());
    }

    #[test]
    fn stops_and_deactivations_are_idempotent() {
        let l = PluginLifecycle::running();
        let mut calls = 0;
        l.stop_here(|| calls += 1);
        l.stop_here(|| calls += 1);
        l.stop_as_role(|| ());
        l.deactivate_if_active(|| calls += 10);
        l.deactivate_if_active(|| calls += 10);
        assert_eq!(calls, 11);
    }

    #[test]
    fn a_sleeping_plugin_is_stopped_once_and_started_once() {
        let l = PluginLifecycle::running();
        let (mut stops, mut starts) = (0, 0);
        l.sleep_here(|| stops += 1);
        l.sleep_here(|| stops += 1);
        assert!(l.is_asleep() && l.may_call_plugin(), "asleep, gate open");
        assert!(l.wake_here(|| {
            starts += 1;
            true
        }));
        assert!(l.wake_here(|| {
            starts += 1;
            true
        }));
        assert_eq!((stops, starts), (1, 1));
        assert!(!l.is_asleep());
    }

    #[test]
    fn a_stop_while_asleep_does_not_stop_again() {
        let l = PluginLifecycle::running();
        let mut stops = 0;
        l.sleep_here(|| stops += 1);
        l.stop_here(|| stops += 1);
        assert_eq!(stops, 1);
        assert!(!l.is_asleep() && !l.may_call_plugin());
        let l = PluginLifecycle::running();
        l.sleep_here(|| ());
        l.stop_as_role(|| panic!("already stopped"));
        assert!(!l.is_asleep() && !l.may_call_plugin());
    }

    #[test]
    fn a_refused_wake_shuts_the_gate() {
        let l = PluginLifecycle::running();
        l.sleep_here(|| ());
        assert!(!l.wake_here(|| false));
        assert!(!l.may_call_plugin() && !l.is_asleep() && l.is_activated());
        // Not processing: nothing to put to sleep.
        l.sleep_here(|| panic!("not processing"));
    }

    #[test]
    fn the_gate_neither_allocates_nor_frees() {
        let l = PluginLifecycle::running();
        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        let before = counts();
        let mut open = 0;
        for _ in 0..1000 {
            open += usize::from(l.may_call_plugin()) + usize::from(l.is_activated());
        }
        l.stop_here(|| ());
        assert_eq!(open, 2000);
        assert!(!l.may_call_plugin());
        assert_eq!(counts(), before);
    }
}
