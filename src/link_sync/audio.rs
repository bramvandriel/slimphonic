//! The audio half of Ableton Link: while a session is installed, the callback makes exactly one
//! Link tick, publishes what it read for the GUI and applies each GUI request once. The rules
//! (`docs`: plan 4.7): one entry per callback, nothing blocking, the session handle reaches the
//! callback through `Published` and is only ever dropped on the GUI thread (dropping a real
//! session joins Link's threads).

use super::{LinkSession, Request, Stamp, ALIGN_BEAT, SET_PLAYING, SET_TEMPO};
use crate::published::Published;
use rt_handoff::SeqCell;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// A tick whose two clock readings differ by more than this is not published: a preempted read
/// would skew the pairing of our clock with Link's.
const MAX_CLOCK_GAP_NS: u64 = 50_000;

/// What the callback published: Link's reading, our own clock paired with it, and the newest
/// request epoch applied.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LinkReading {
    pub stamp: Stamp,
    /// `now_ns()` at the middle of the tick, paired with `stamp.link_now_us`.
    pub our_ns: u64,
    pub epoch: u64,
}

/// The session behind an owner claim: `captureAudioSessionState` is not thread-safe, and a
/// stalled callback of a replaced stream may wake beside the new one.
pub struct SessionCell {
    claimed: AtomicBool,
    session: UnsafeCell<Option<Box<dyn LinkSession>>>,
}

// SAFETY: `session` is only reached through `with`, which holds the claim for the whole access.
unsafe impl Sync for SessionCell {}

impl SessionCell {
    pub(super) fn new(session: Box<dyn LinkSession>) -> Self {
        Self {
            claimed: AtomicBool::new(false),
            session: UnsafeCell::new(Some(session)),
        }
    }

    /// Runs `f` on the session if nobody else holds the claim; `None` when it is taken.
    pub(super) fn with<R>(
        &self,
        f: impl FnOnce(&mut Option<Box<dyn LinkSession>>) -> R,
    ) -> Option<R> {
        self.claimed
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _release = Release(&self.claimed);
        // SAFETY: the claim makes this the only access.
        Some(f(unsafe { &mut *self.session.get() }))
    }
}

/// The GUI's requests: values first, then the flags, then the epoch that tells the callback
/// there is something new. One writer (the GUI thread).
#[derive(Default)]
struct RequestCell {
    epoch: AtomicU64,
    flags: AtomicU32,
    playing: AtomicU32,
    quantum: AtomicU64,
    tempo_bpm: AtomicU64,
    beat: AtomicU64,
}

impl RequestCell {
    fn post(&self, flag: u32, store: impl FnOnce(&Self)) {
        store(self);
        self.flags.fetch_or(flag, Ordering::Release);
        self.epoch.fetch_add(1, Ordering::Release);
    }
}

/// Shared by the GUI (enable, disable, requests, reading the stamp) and the callback (`tick`).
pub struct LinkAudio {
    /// Whether the callback has anything to do: set by `enable`, cleared by the callback once it
    /// installed `None`. With Link off the callback pays this one load.
    active: AtomicBool,
    slot: Published<Option<Arc<SessionCell>>>,
    request: RequestCell,
    /// Callback only: the newest request epoch applied.
    applied_epoch: AtomicU64,
    stamp: SeqCell<10>,
}

impl Default for LinkAudio {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(false),
            slot: Published::new(None),
            request: RequestCell::default(),
            applied_epoch: AtomicU64::new(0),
            stamp: SeqCell::default(),
        }
    }
}

impl LinkAudio {
    /// GUI: hands a session to the callback. The value goes out before `active` is raised, so
    /// the callback clearing `active` after an old `None` re-checks and cannot lose it.
    pub fn enable(&self, session: Box<dyn LinkSession>) {
        self.slot.publish(Some(Arc::new(SessionCell::new(session))));
        self.active.store(true, Ordering::Release);
    }

    /// GUI: withdraws the session. With no callback running it is destroyed here at once;
    /// otherwise `collect` destroys it once the callback has installed the change. Returns
    /// whether it is gone.
    pub fn disable(&self, callback_runs: bool) -> bool {
        let old = self.slot.with_published(|cell| cell.clone());
        self.slot.publish(None);
        if !callback_runs {
            // A claim held by a stalled callback leaves the session to `collect`.
            let gone = old.is_none_or(|cell| cell.with(|s| drop(s.take())).is_some());
            if gone {
                self.active.store(false, Ordering::Release);
                self.slot.collect_retired();
                return true;
            }
        }
        false
    }

    /// GUI, once per frame: frees what the callback replaced (the session, after a disable).
    /// True once the callback has installed `None` and nothing is left to wait for.
    pub fn collect(&self) -> bool {
        self.slot.collect_retired();
        !self.active.load(Ordering::Acquire)
    }

    pub fn set_quantum(&self, quantum: f64) {
        self.request
            .quantum
            .store(quantum.to_bits(), Ordering::Relaxed);
    }

    pub fn request_tempo(&self, bpm: f64) {
        self.request.post(SET_TEMPO, |r| {
            r.tempo_bpm.store(bpm.to_bits(), Ordering::Relaxed)
        });
    }

    /// Asks for `beat` to land on the next time with the same phase.
    pub fn request_align(&self, beat: f64) {
        self.request.post(ALIGN_BEAT, |r| {
            r.beat.store(beat.to_bits(), Ordering::Relaxed)
        });
    }

    pub fn request_playing(&self, playing: bool) {
        self.request.post(SET_PLAYING, |r| {
            r.playing.store(playing.into(), Ordering::Relaxed)
        });
    }

    /// GUI: the newest settled reading, `None` before the first or while a write is in flight.
    pub fn reading(&self) -> Option<LinkReading> {
        let w = self.stamp.read()?;
        Some(LinkReading {
            stamp: Stamp {
                link_now_us: w[0] as i64,
                at_us: w[1] as i64,
                tempo_bpm: f64::from_bits(w[2]),
                beat: f64::from_bits(w[3]),
                phase: f64::from_bits(w[4]),
                play_time_us: w[5] as i64,
                playing: w[6] as u32,
                pad: 0,
                num_peers: w[7],
            },
            our_ns: w[8],
            epoch: w[9],
        })
    }

    /// Callback: the one Link entry per callback. `latency_us` is the output latency plus the
    /// heard lateness, so Link evaluates at the instant the block is heard; `now` reads our
    /// monotonic clock. Returns whether a stamp was published.
    pub fn tick(&self, latency_us: i64, now: impl FnMut() -> u64) -> bool {
        if !self.active.load(Ordering::Relaxed) {
            return false;
        }
        self.slot.refresh();
        // The guard stays held for the tick: nothing replaces the handle while it runs, so the
        // audio thread never holds the last reference and never drops a session.
        if let Some(guard) = self.slot.current() {
            if let Some(cell) = guard.as_ref() {
                return self.tick_session(cell, latency_us, now);
            }
        } else {
            return false;
        }
        // Installed `None`: done, unless an enable raced in behind it.
        self.active.store(false, Ordering::Release);
        if self.slot.refresh() {
            self.active.store(true, Ordering::Release);
        }
        false
    }

    fn tick_session(
        &self,
        cell: &SessionCell,
        latency_us: i64,
        mut now: impl FnMut() -> u64,
    ) -> bool {
        let epoch = self.request.epoch.load(Ordering::Acquire);
        let fresh = epoch != self.applied_epoch.load(Ordering::Relaxed);
        let r = &self.request;
        let request = Request {
            flags: if fresh {
                r.flags.swap(0, Ordering::Acquire)
            } else {
                0
            },
            playing: r.playing.load(Ordering::Relaxed),
            quantum: f64::from_bits(r.quantum.load(Ordering::Relaxed)),
            tempo_bpm: f64::from_bits(r.tempo_bpm.load(Ordering::Relaxed)),
            beat: f64::from_bits(r.beat.load(Ordering::Relaxed)),
            latency_us,
        };
        let before = now();
        let result = cell.with(|s| s.as_mut().map(|s| s.audio_tick(&request)));
        let after = now();
        let Some(Some(Ok(stamp))) = result else {
            return false;
        };
        if fresh {
            self.applied_epoch.store(epoch, Ordering::Relaxed);
        }
        let gap = after.saturating_sub(before);
        if gap > MAX_CLOCK_GAP_NS {
            return false;
        }
        self.stamp.write([
            stamp.link_now_us as u64,
            stamp.at_us as u64,
            stamp.tempo_bpm.to_bits(),
            stamp.beat.to_bits(),
            stamp.phase.to_bits(),
            stamp.play_time_us as u64,
            u64::from(stamp.playing),
            stamp.num_peers,
            before + gap / 2,
            self.applied_epoch.load(Ordering::Relaxed),
        ]);
        true
    }
}
