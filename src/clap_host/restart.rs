//! A real `request_restart`: the suspend handshake between a hosted
//! instance's main-thread half and its audio half.
//!
//! `request_restart` (and a port rescan that needs the plugin inactive)
//! only sets `ATTENTION_RESTART`; the GUI's per-frame pass then calls
//! `ClapMainThread::service_restart`, which runs `ClapPluginCore::restart`:
//!
//! 1. **Suspend.** The main thread sets `SUSPEND_REQUESTED`. At its next
//!    visit the audio half (`RestartHandshake::audio_gate`, first thing in
//!    every block, whether it processes, flushes or resets) calls
//!    `stop_processing` itself, on the audio thread, and acknowledges with
//!    `SUSPENDED`. From then on it doesn't call into the plugin: an effect
//!    passes its input through dry, an instrument is silent.
//! 2. **Cycle, no lock held.** The main thread runs `deactivate`,
//!    `activate` at the same rate and block size, `start_processing` and
//!    the warm-up block (both on an audio-role thread), and re-reads the
//!    audio ports and the note dialect.
//! 3. **Hand back.** The new port buffers go to the audio half through an
//!    `rt_handoff::Mailbox` and the phase becomes `RESUME`; at its next
//!    visit the audio half swaps them in, retires its old ones (freed on
//!    the main thread at the next restart, or with the instance) and
//!    processes again.
//!
//! No `AudioMutex` is held around plugin code, so a restart costs the
//! track a few silent (or dry) blocks, not a lost lock: the dropout
//! counters count it as `plugin_restarts`, never as a lost lock. With no
//! stream running (or one that doesn't visit this plugin), the main thread
//! takes the audio lock just long enough to mark the plugin suspended,
//! proving nothing is inside it, and does the audio half's part itself.

use super::*;
use crate::plugin_gui::{RestartContext, RestartReport};
use std::sync::atomic::AtomicU8;

/// Not restarting: the audio half processes as usual.
const IDLE: u8 = 0;
/// The main thread asked the audio half to stop processing.
const SUSPEND_REQUESTED: u8 = 1;
/// The audio half is inside `stop_processing`.
const STOPPING: u8 = 2;
/// Processing stopped; the main thread owns the plugin.
const SUSPENDED: u8 = 3;
/// The cycle is done; the audio half installs the handoff at its next
/// visit and goes back to `IDLE`.
const RESUME: u8 = 4;

/// How long the main thread waits for the audio half to acknowledge a
/// suspend before it takes over as its stand-in: many blocks even at the
/// largest buffer size.
const SUSPEND_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
/// How long it waits for the audio half to take the handoff before leaving
/// it for the next visit.
const RESUME_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
const POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// What a restart hands the audio half: buffers for the ports the plugin
/// declares after `activate`, and the dialect for notes.
pub(super) struct RestartHandoff {
    pub(super) ports: PortBuffers,
    pub(super) note_dialect: u32,
}

/// The handshake's shared state, in `ClapPluginCore::restart`.
#[derive(Default)]
pub(crate) struct RestartHandshake {
    phase: AtomicU8,
    handoff: rt_handoff::Mailbox<RestartHandoff>,
}

impl RestartHandshake {
    /// The audio half, before any call into the plugin in a block, holding
    /// its audio lock: acknowledges a suspend (stopping processing on this
    /// thread), installs a finished restart's handoff through `install`,
    /// and returns whether the audio half may call into the plugin now (it
    /// must still check `is_processing`: a refused restart leaves the plugin
    /// stopped). Wait-free; allocates and frees nothing.
    ///
    /// A stand-in for the audio thread (a reactivation or an offline flush
    /// with no stream) only ever meets `IDLE` or `RESUME`: the main thread's
    /// own restart, the only writer of `SUSPEND_REQUESTED`, doesn't overlap
    /// those.
    pub(super) fn audio_gate(
        &self,
        core: &ClapPluginCore,
        install: impl FnOnce(&mut RestartHandoff),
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
                    core.stop_processing_here();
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

    fn phase_is(&self, phase: u8) -> bool {
        self.phase.load(Ordering::Acquire) == phase
    }

    /// Whether a restart is under way or its handoff not yet installed.
    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.phase_is(IDLE)
    }
}

/// How a restart went, for `ClapMainThread::service_restart`.
pub(super) struct RestartResult {
    /// Activated and processing again; `false` if the plugin refused, when
    /// it stays inactive (or stopped) and the audio half leaves it alone.
    pub(super) started: bool,
    /// Whether the new ports include a sidechain input.
    pub(super) has_sidechain: bool,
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

impl ClapPluginCore {
    /// The whole restart; see the module comment. Main thread. `None` if
    /// it couldn't start (the audio lock was busy while no audio thread
    /// answered): nothing changed, try again later.
    pub(super) fn restart(&self, ctx: &RestartContext) -> Option<RestartResult> {
        let hs = &self.restart;
        hs.handoff.collect_retired();
        hs.phase.store(SUSPEND_REQUESTED, Ordering::Release);
        let acked = ctx.heartbeat.is_some_and(|heartbeat| {
            crate::audio::wait_while_callback_runs(heartbeat, SUSPEND_TIMEOUT, POLL, || {
                hs.phase_is(SUSPENDED)
            })
        });
        if !acked && !self.take_over_suspend(ctx) {
            return None;
        }

        // The plugin is ours: stopped, and the audio half won't call it
        // until `RESUME`.
        let started = self.activate_and_start(self.sample_rate(), self.max_block);
        let mut ports = self.query_ports();
        let note_dialect = self.note_dialect();
        if started {
            self.warm_up(&mut ports, self.max_block);
        }
        let has_sidechain = ports.has_sidechain();
        hs.handoff.offer(Box::new(RestartHandoff {
            ports,
            note_dialect,
        }));
        hs.phase.store(RESUME, Ordering::Release);
        if let Some(heartbeat) = ctx.heartbeat {
            if crate::audio::wait_while_callback_runs(heartbeat, RESUME_TIMEOUT, POLL, || {
                hs.phase_is(IDLE)
            }) {
                hs.handoff.collect_retired();
            }
        }
        Some(RestartResult {
            started,
            has_sidechain,
        })
    }

    /// No audio thread acknowledged the suspend: none runs, or it doesn't
    /// visit this plugin. Holding the audio lock proves nothing is inside
    /// the plugin; marked `SUSPENDED` under it, any later visit leaves the
    /// plugin alone, so processing is stopped here (on an audio-role
    /// thread). `false` (and the request withdrawn) if the lock is busy.
    fn take_over_suspend(&self, ctx: &RestartContext) -> bool {
        let hs = &self.restart;
        let mut acknowledged = false;
        let locked = (ctx.with_audio_lock)(&mut || {
            // Under the lock the audio half isn't mid-gate: whatever the
            // phase says (an acknowledgement that just came in, or anything
            // else), it becomes `SUSPENDED` here.
            acknowledged = hs.phase.swap(SUSPENDED, Ordering::AcqRel) == SUSPENDED;
        });
        if locked {
            if !acknowledged {
                self.stop_processing();
            }
            return true;
        }
        if hs
            .phase
            .compare_exchange(SUSPEND_REQUESTED, IDLE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return false;
        }
        // The audio half got there after all and is inside
        // `stop_processing`.
        wait_until(SUSPEND_TIMEOUT, || hs.phase_is(SUSPENDED))
    }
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

/// The restarts one instance has had, for `MAX_RESTARTS`.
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
    fn admit(&mut self, now: std::time::Instant) -> Result<(), bool> {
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

    fn record(&mut self, at: std::time::Instant) {
        self.recent.push_back(at);
    }

    /// Moves everything the limiter remembers `by` into the past, as if
    /// that much time had gone by with no requests.
    #[cfg(test)]
    pub(super) fn age(&mut self, by: std::time::Duration) {
        for at in self.recent.iter_mut().chain(self.refused_at.as_mut()) {
            *at = at.checked_sub(by).expect("an Instant that far back");
        }
    }
}

impl ClapMainThread {
    /// `NativeGui::service_restart` for CLAP. Requests the plugin makes
    /// during the cycle (from `activate`, the warm-up block, a port rescan
    /// it sends while inactive) answer that same cycle, so they are
    /// dropped once it is done; the ports and latency are re-read anyway.
    pub(super) fn restart(&mut self, ctx: &RestartContext) -> Option<RestartReport> {
        let readouts = &self.core.host_data.readouts;
        let name = self.core.host_data.log_name.as_str();
        match self.restart_limiter.admit(std::time::Instant::now()) {
            Ok(()) => {}
            Err(first) => {
                if !first {
                    return None;
                }
                eprintln!(
                    "[clap] {name}: asked to restart more than {MAX_RESTARTS} times in {} s; \
                     ignoring its requests until it has been quiet for {} s",
                    RESTART_WINDOW.as_secs(),
                    QUIET_TO_RECOVER.as_secs()
                );
                return Some(RestartReport::GaveUp);
            }
        }
        let Some(result) = self.core.restart(ctx) else {
            // The audio lock was busy and no audio thread answered: the
            // request stays, for the next frame.
            readouts.request_attention(crate::plugin_readouts::ATTENTION_RESTART);
            return None;
        };
        self.restart_limiter.record(std::time::Instant::now());
        readouts.take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART);
        // The ports' names, the voice count and the latency may all have
        // changed with the new activation.
        // SAFETY: main thread; the reference ends here.
        unsafe { self.core.gui_host() }.audio_port_names = None;
        self.voice_info = self.core.read_voice_info();
        self.core
            .host_data
            .latency_dirty
            .store(false, Ordering::Release);
        let latency = crate::plugin_gui::NativeGui::query_latency(self);
        if result.started {
            Some(RestartReport::Restarted {
                latency,
                has_sidechain: result.has_sidechain,
            })
        } else {
            eprintln!(
                "[clap] {}: refused to activate or start processing after a restart",
                self.core.host_data.log_name.as_str()
            );
            Some(RestartReport::Refused {
                has_sidechain: result.has_sidechain,
            })
        }
    }
}

#[cfg(test)]
#[path = "restart_tests.rs"]
mod tests;
