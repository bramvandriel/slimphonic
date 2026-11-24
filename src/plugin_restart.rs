//! A plugin's restart, format-neutral: the suspend handshake between a
//! hosted instance's main-thread half and its audio half, its main-thread
//! driver, and the limiter that stops a plugin restarting in a loop. CLAP's
//! `request_restart` (`clap_host/restart.rs`) and VST3's `restartComponent`
//! (`vst3_host/restart.rs`) both run through it; each format brings only its
//! own cycle (what it deactivates, re-reads and hands back) and its own
//! flag decoding.
//!
//! A request only sets `ATTENTION_RESTART`; the GUI's per-frame pass
//! (`SlimphonicApp::service_plugin_callbacks`) then calls the format's
//! `NativeGui::service_restart`, which runs `RestartHandshake::run`:
//!
//! 1. **Suspend.** The main thread sets `SUSPEND_REQUESTED`. At its next
//!    visit the audio half (`RestartHandshake::audio_gate`, first thing in
//!    every block, whether it processes, flushes or resets) stops
//!    processing itself, on the audio thread (both specs put that call
//!    there), and acknowledges with `SUSPENDED`. From then on it doesn't
//!    call into the plugin: an effect passes its input through dry, an
//!    instrument is silent.
//! 2. **Cycle, no lock held.** The main thread runs the format's cycle:
//!    deactivate, reconfigure, activate at the same rate and block size,
//!    start processing and the warm-up block (both on an audio-role
//!    thread), and builds what the audio half needs afterwards.
//! 3. **Hand back.** That goes to the audio half through an
//!    `rt_handoff::Mailbox` and the phase becomes `RESUME`; at its next
//!    visit the audio half swaps it in, retires its old one (freed on the
//!    main thread at the next restart, or with the instance) and processes
//!    again.
//!
//! No `AudioMutex` is held around plugin code, so a restart costs the
//! track a few silent (or dry) blocks, not a lost lock: the dropout
//! counters count it as `plugin_restarts`, never as a lost lock. With no
//! stream running (or one that doesn't visit this plugin), the main thread
//! takes the audio lock just long enough to mark the plugin suspended,
//! proving nothing is inside it, and does the audio half's part itself.

use crate::plugin_gui::{RestartContext, RestartReport};
use std::sync::atomic::{AtomicU8, Ordering};

/// Not restarting: the audio half processes as usual.
pub(crate) const IDLE: u8 = 0;
/// The main thread asked the audio half to stop processing.
pub(crate) const SUSPEND_REQUESTED: u8 = 1;
/// The audio half is inside its stop.
pub(crate) const STOPPING: u8 = 2;
/// Processing stopped; the main thread owns the plugin.
pub(crate) const SUSPENDED: u8 = 3;
/// The cycle is done; the audio half installs the handoff at its next
/// visit and goes back to `IDLE`.
pub(crate) const RESUME: u8 = 4;

/// How long the main thread waits for the audio half to acknowledge a
/// suspend before it takes over as its stand-in: many blocks even at the
/// largest buffer size.
const SUSPEND_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
/// How long it waits for the audio half to take the handoff before leaving
/// it for the next visit.
const RESUME_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
const POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// The handshake's shared state, one per plugin instance, beside the plugin
/// in the object both halves hold. `H` is what a finished restart hands the
/// audio half (CLAP: port buffers and the note dialect; VST3: bus buffers).
pub(crate) struct RestartHandshake<H> {
    pub(crate) phase: AtomicU8,
    pub(crate) handoff: rt_handoff::Mailbox<H>,
}

impl<H> Default for RestartHandshake<H> {
    fn default() -> Self {
        Self {
            phase: AtomicU8::new(IDLE),
            handoff: rt_handoff::Mailbox::new(),
        }
    }
}

impl<H> RestartHandshake<H> {
    /// The audio half, before any call into the plugin in a block, holding
    /// its audio lock: acknowledges a suspend (running `stop_here`, the
    /// format's stop on this thread), installs a finished restart's handoff
    /// through `install`, and returns whether the audio half may call into
    /// the plugin now (it must still check its lifecycle: a refused restart
    /// leaves the plugin stopped). Wait-free; allocates and frees nothing.
    ///
    /// A stand-in for the audio thread (a reactivation or an offline flush
    /// with no stream) only ever meets `IDLE` or `RESUME`: the main thread's
    /// own restart, the only writer of `SUSPEND_REQUESTED`, doesn't overlap
    /// those.
    pub(crate) fn audio_gate(
        &self,
        stop_here: impl FnOnce(),
        install: impl FnOnce(&mut H),
    ) -> bool {
        match self.phase.load(Ordering::Acquire) {
            IDLE => true,
            SUSPEND_REQUESTED => {
                if self
                    .phase
                    .compare_exchange(
                        SUSPEND_REQUESTED,
                        STOPPING,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    stop_here();
                    self.phase.store(SUSPENDED, Ordering::Release);
                    false
                } else {
                    // The main thread withdrew the request just now.
                    self.phase.load(Ordering::Acquire) == IDLE
                }
            }
            RESUME => match self.handoff.take() {
                Some(mut handoff) => {
                    install(&mut handoff);
                    self.handoff.retire(handoff);
                    // A new restart's `SUSPEND_REQUESTED` may have landed
                    // meanwhile: kept, for the next visit to acknowledge.
                    let _ = self.phase.compare_exchange(
                        RESUME,
                        IDLE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    true
                }
                // The previous handoff isn't collected yet; next block.
                None => false,
            },
            _ => false,
        }
    }

    pub(crate) fn phase_is(&self, phase: u8) -> bool {
        self.phase.load(Ordering::Acquire) == phase
    }

    /// Whether a restart is under way or its handoff not yet installed.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.phase_is(IDLE)
    }

    /// The whole restart, main thread; see the module comment. `stop_as_role`
    /// stops processing on an audio-role thread, for when no audio thread
    /// answered and the main thread stands in for it (idempotent: the
    /// format's lifecycle skips it if the audio half already stopped).
    /// `cycle` runs with the plugin stopped and the audio half staying
    /// out; it returns the handoff and the format's own result. `None` if
    /// the restart couldn't start (the audio lock was busy while no audio
    /// thread answered): nothing changed, try again later.
    pub(crate) fn run<R>(
        &self,
        ctx: &RestartContext,
        stop_as_role: impl FnOnce(),
        cycle: impl FnOnce() -> (H, R),
    ) -> Option<R> {
        self.handoff.collect_retired();
        self.phase.store(SUSPEND_REQUESTED, Ordering::Release);
        let acked = ctx.heartbeat.is_some_and(|heartbeat| {
            crate::audio::wait_while_callback_runs(heartbeat, SUSPEND_TIMEOUT, POLL, || {
                self.phase_is(SUSPENDED)
            })
        });
        if !acked && !self.take_over_suspend(ctx, stop_as_role) {
            return None;
        }

        // The plugin is ours: stopped, and the audio half won't call it
        // until `RESUME`.
        let (handoff, result) = cycle();
        self.handoff.offer(Box::new(handoff));
        self.phase.store(RESUME, Ordering::Release);
        if let Some(heartbeat) = ctx.heartbeat {
            if crate::audio::wait_while_callback_runs(heartbeat, RESUME_TIMEOUT, POLL, || {
                self.phase_is(IDLE)
            }) {
                self.handoff.collect_retired();
            }
        }
        Some(result)
    }

    /// No audio thread acknowledged the suspend: none runs, or it doesn't
    /// visit this plugin. Holding the audio lock proves nothing is inside
    /// the plugin; marked `SUSPENDED` under it, any later visit leaves the
    /// plugin alone, so processing is stopped here (on an audio-role
    /// thread). `false` (and the request withdrawn) if the lock is busy.
    fn take_over_suspend(&self, ctx: &RestartContext, stop_as_role: impl FnOnce()) -> bool {
        let mut acknowledged = false;
        let locked = (ctx.with_audio_lock)(&mut || {
            // Under the lock the audio half isn't mid-gate: whatever the
            // phase says (an acknowledgement that just came in, or anything
            // else), it becomes `SUSPENDED` here.
            acknowledged = self.phase.swap(SUSPENDED, Ordering::AcqRel) == SUSPENDED;
        });
        if locked {
            if !acknowledged {
                stop_as_role();
            }
            return true;
        }
        if self
            .phase
            .compare_exchange(SUSPEND_REQUESTED, IDLE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return false;
        }
        // The audio half got there after all and is inside its stop.
        wait_until(SUSPEND_TIMEOUT, || self.phase_is(SUSPENDED))
    }
}

/// Polls `done` every `POLL` until it holds or `timeout` passed; for the
/// short waits on the audio half's own steps, where no heartbeat applies.
fn wait_until(timeout: std::time::Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while !done() {
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(POLL);
    }
    true
}

/// A plugin restarted this many times within `RESTART_WINDOW` is asking in
/// a loop (some do from `activate` or from the warm-up block's `process`):
/// its next request is refused, and so is every one after it until it has
/// been quiet for `QUIET_TO_RECOVER`, so a playing track doesn't drop out
/// every second.
pub(crate) const MAX_RESTARTS: usize = 3;
pub(crate) const RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a refused plugin must go without asking before its next request
/// is honoured again. A loop asks far more often than this, so it stays
/// refused; a user stepping through presets that each change the latency
/// (a lookahead or oversampling switch) gets restarts again once they
/// pause, instead of wrong delay compensation until a reload. As long as
/// the window: a plugin that recovers can then cost at most `MAX_RESTARTS`
/// cycles per twice the window, the same order as the cap itself.
pub(crate) const QUIET_TO_RECOVER: std::time::Duration = RESTART_WINDOW;

/// The restarts one instance has had, for `MAX_RESTARTS`. Main thread, in
/// the format's main-thread half.
#[derive(Default)]
pub(crate) struct RestartLimiter {
    recent: std::collections::VecDeque<std::time::Instant>,
    /// While refusing: when the plugin last asked (each refused request
    /// starts the quiet period over).
    refused_at: Option<std::time::Instant>,
}

impl RestartLimiter {
    /// Whether a restart may run `now`; the first refusal of an episode
    /// returns `Err(true)` (report it), later ones `Err(false)`. A request
    /// at least `QUIET_TO_RECOVER` after the last refused one ends the
    /// episode and is admitted with a fresh window.
    pub(crate) fn admit(&mut self, now: std::time::Instant) -> Result<(), bool> {
        if let Some(last) = self.refused_at {
            if now.saturating_duration_since(last) < QUIET_TO_RECOVER {
                self.refused_at = Some(now);
                return Err(false);
            }
            self.refused_at = None;
            self.recent.clear();
        }
        while self
            .recent
            .front()
            .is_some_and(|&at| now.saturating_duration_since(at) >= RESTART_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= MAX_RESTARTS {
            self.refused_at = Some(now);
            return Err(true);
        }
        Ok(())
    }

    /// Whether a refused request is still owed its restart: the plugin has
    /// not asked again for `QUIET_TO_RECOVER`, so its last request is the one
    /// to honour (the latency it ended on). A plugin that keeps asking keeps
    /// moving `refused_at` and is never owed.
    pub(crate) fn owed(&self, now: std::time::Instant) -> bool {
        self.refused_at
            .is_some_and(|last| now.saturating_duration_since(last) >= QUIET_TO_RECOVER)
    }

    pub(crate) fn record(&mut self, at: std::time::Instant) {
        self.recent.push_back(at);
    }

    /// `admit` now, as the format's `service_restart` starts: `Err` with
    /// what to report when refused (`GaveUp` once per episode, logged as
    /// `[<format>] <name>: ...`; `None` after that).
    pub(crate) fn admit_or_report(
        &mut self,
        format: &str,
        name: &str,
    ) -> Result<(), Option<RestartReport>> {
        match self.admit(std::time::Instant::now()) {
            Ok(()) => Ok(()),
            Err(false) => Err(None),
            Err(true) => {
                eprintln!(
                    "[{format}] {name}: asked to restart more than {MAX_RESTARTS} times in {} s; \
                     it will be restarted once it has been quiet for {} s",
                    RESTART_WINDOW.as_secs(),
                    QUIET_TO_RECOVER.as_secs()
                );
                Err(Some(RestartReport::GaveUp))
            }
        }
    }

    /// Moves everything the limiter remembers `by` into the past, as if
    /// that much time had gone by with no requests.
    #[cfg(test)]
    pub(crate) fn age(&mut self, by: std::time::Duration) {
        for at in self.recent.iter_mut().chain(self.refused_at.as_mut()) {
            *at = at.checked_sub(by).expect("an Instant that far back");
        }
    }
}

/// What the restart tests of both formats render with.
#[cfg(test)]
pub(crate) mod test_support {
    use crate::audio_backend::fake::FakeDriver;
    use crate::lock::LockIgnorePoison;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// The engine block the restart tests pump.
    const BLOCK: usize = 256;

    /// Pumps engine blocks on its own thread, standing in for the audio
    /// thread, recording each block's first left sample, until dropped.
    pub(crate) struct Pump {
        levels: Arc<Mutex<Vec<f32>>>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Pump {
        pub(crate) fn start(driver: FakeDriver) -> Self {
            let levels = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread = {
                let (levels, stop) = (levels.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        assert!(driver.pump(BLOCK));
                        levels.lock_ignore_poison().push(driver.output()[0]);
                        std::thread::sleep(std::time::Duration::from_micros(300));
                    }
                })
            };
            Self {
                levels,
                stop,
                thread: Some(thread),
            }
        }

        pub(crate) fn blocks(&self) -> usize {
            self.levels.lock_ignore_poison().len()
        }

        /// Waits until `n` more blocks have been rendered.
        pub(crate) fn wait_blocks(&self, n: usize) {
            let target = self.blocks() + n;
            while self.blocks() < target {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        pub(crate) fn finish(mut self) -> Vec<f32> {
            self.stop.store(true, Ordering::Relaxed);
            self.thread
                .take()
                .unwrap()
                .join()
                .expect("the pump ran clean");
            self.levels.lock_ignore_poison().clone()
        }
    }

    impl Drop for Pump {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// `levels` is `normal`, then (for at least one block) `during`, then
    /// `normal` again to the end, with nothing else anywhere.
    pub(crate) fn assert_one_gap(levels: &[f32], normal: f32, during: f32) {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let shape: Vec<char> = levels
            .iter()
            .skip(2) // the faders' first-block ramps
            .map(|&l| {
                if close(l, normal) {
                    'n'
                } else if close(l, during) {
                    'g'
                } else {
                    panic!("level {l} is neither {normal} nor {during}: {levels:?}")
                }
            })
            .collect();
        let shape: String = shape.into_iter().collect();
        let trimmed = shape.trim_start_matches('n').trim_end_matches('n');
        assert!(
            !trimmed.is_empty() && trimmed.chars().all(|c| c == 'g'),
            "one gap, then back to normal: {shape}"
        );
        assert!(shape.ends_with('n'), "resumed: {shape}");
    }
}
