//! The audio half of Ableton Link: while a session is installed, the callback makes exactly one
//! Link tick, publishes what it read for the GUI and applies each GUI request once. The rules
//! (`docs`: plan 4.7): one entry per callback, nothing blocking, the session handle reaches the
//! callback through `Published` and is only ever dropped on the GUI thread (dropping a real
//! session joins Link's threads).

use super::{LinkError, LinkSession, Request, Stamp, ALIGN_BEAT, SET_PLAYING, SET_TEMPO};
use crate::lock::LockIgnorePoison;
use crate::published::Published;
use rt_handoff::SeqCell;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A tick whose two clock readings differ by more than this is not published: a preempted read
/// would skew the pairing of our clock with Link's.
const MAX_CLOCK_GAP_NS: u64 = 50_000;

/// A launch is evaluated this long after the block is heard, plus two callback periods, so the
/// start it makes is never already late when the GUI hears of it.
const LAUNCH_MARGIN_NS: u64 = 20_000_000;

/// What the callback published: Link's reading, our own clock paired with it, the newest
/// request epoch applied and the newest align applied.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LinkReading {
    pub stamp: Stamp,
    /// `now_ns()` at the middle of the tick, paired with `stamp.link_now_us`.
    pub our_ns: u64,
    pub epoch: u64,
    pub align: AppliedAlign,
}

/// The block an align was applied for, as the callback saw it: the song beat of its first
/// frame (what Link was asked to put on its timeline there) and the beats played since the
/// latest start at the same instant. `seq` is the `request_align` that asked, 0 for none.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct AppliedAlign {
    pub seq: u64,
    pub link_beat: f64,
    pub beats_played: f64,
}

/// What the callback knows of the block it is about to render, when the transport plays it:
/// the song beat of its first frame and the beats played at that frame.
#[derive(Clone, Copy, Debug)]
pub struct BlockPlay {
    pub song_beat: f64,
    pub beats_played: f64,
}

/// The session behind an owner claim: `captureAudioSessionState` is not thread-safe, and a
/// stalled callback of a replaced stream may wake beside the new one. Everything the tick does
/// (the request, the Link call, the stamp write) happens inside the claim.
pub struct SessionCell {
    claimed: AtomicBool,
    /// Which `enable` made this cell; stamps carry it so a reading is never a past session's.
    generation: u64,
    session: UnsafeCell<Option<Box<dyn LinkSession>>>,
}

// SAFETY: `session` is only reached through `with`, which holds the claim for the whole access.
unsafe impl Sync for SessionCell {}

impl SessionCell {
    pub(super) fn new(session: Box<dyn LinkSession>, generation: u64) -> Self {
        Self {
            claimed: AtomicBool::new(false),
            generation,
            session: UnsafeCell::new(Some(session)),
        }
    }

    /// A test plays the callback holding the claim.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&self, on: bool) {
        self.claimed.store(on, Ordering::Release);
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
    /// Counts `request_align` calls; bumped before the flag, so a tick that took the flag reads
    /// a count at least that call's.
    align_seq: AtomicU64,
    /// The song beat a launch asked for, valid while `launching` (a plain align clears it, so
    /// the newest request is the one in force).
    launch_beat: AtomicU64,
    launching: AtomicBool,
}

impl RequestCell {
    /// Returns the request's epoch: a reading whose epoch is at least that has it applied.
    fn post(&self, flag: u32, store: impl FnOnce(&Self)) -> u64 {
        store(self);
        self.flags.fetch_or(flag, Ordering::Release);
        self.epoch.fetch_add(1, Ordering::Release) + 1
    }
}

/// Puts the flags a tick took back unless the tick got them to Link (an error or a panic
/// inside the session would otherwise lose the request while the epoch says it was applied).
struct FlagsBack<'a> {
    flags: &'a AtomicU32,
    taken: u32,
}

impl Drop for FlagsBack<'_> {
    fn drop(&mut self) {
        if self.taken != 0 {
            self.flags.fetch_or(self.taken, Ordering::Release);
        }
    }
}

/// Shared by the GUI (enable, disable, requests, reading the stamp) and the callback (`tick`).
pub struct LinkAudio {
    /// Whether the callback has anything to do: raised by `enable` and `collect`, cleared by the
    /// callback once it installed `None`. With Link off the callback pays this one load.
    active: AtomicBool,
    slot: Published<Option<Arc<SessionCell>>>,
    /// GUI only: a session a stalled callback kept `disable(false)` from destroying.
    stalled: Mutex<Option<Arc<SessionCell>>>,
    /// GUI only: the session of a `disable(true)`, until the callback installed `None` or
    /// `collect` is told no callback runs; then it moves to `stalled` to be destroyed.
    waiting: Mutex<Option<Arc<SessionCell>>>,
    request: RequestCell,
    /// Under the session claim: the newest request epoch applied.
    applied_epoch: AtomicU64,
    /// Under the session claim: the newest align applied (`AppliedAlign`, as bits).
    applied_align: [AtomicU64; 3],
    /// Under the session claim: the one writer.
    stamp: SeqCell<14>,
    /// GUI: `enable` counts up, so every session has its own number.
    generations: AtomicU64,
    /// The session whose stamps `reading` accepts; 0 while none.
    live: AtomicU64,
    /// Ticks whose clock readings were too far apart to pair, for U10's log.
    dropped_stamps: AtomicU64,
}

impl Default for LinkAudio {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(false),
            slot: Published::new(None),
            stalled: Mutex::new(None),
            waiting: Mutex::new(None),
            request: RequestCell::default(),
            applied_epoch: AtomicU64::new(0),
            applied_align: Default::default(),
            stamp: SeqCell::default(),
            generations: AtomicU64::new(0),
            live: AtomicU64::new(0),
            dropped_stamps: AtomicU64::new(0),
        }
    }
}

impl LinkAudio {
    /// GUI: hands a session to the callback. Readings of an earlier session stop at once.
    pub fn enable(&self, session: Box<dyn LinkSession>) {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed) + 1;
        self.live.store(generation, Ordering::Release);
        self.slot
            .publish(Some(Arc::new(SessionCell::new(session, generation))));
        self.active.store(true, Ordering::Release);
    }

    /// GUI: withdraws the session. With no callback running it is destroyed here at once;
    /// otherwise `collect` destroys it once the callback has installed the change (or is told
    /// none runs). Returns whether it is gone; when not, keep calling `collect` every frame
    /// until it returns true.
    pub fn disable(&self, callback_runs: bool) -> bool {
        self.live.store(0, Ordering::Release);
        let old = self.slot.with_published(|cell| cell.clone());
        self.slot.publish(None);
        if callback_runs {
            *self.waiting.lock_ignore_poison() = old;
            return false;
        }
        match old {
            Some(cell) if Self::destroy(&cell).is_none() => {
                *self.stalled.lock_ignore_poison() = Some(cell);
                false
            }
            _ => {
                self.active.store(false, Ordering::Release);
                self.slot.collect_retired();
                true
            }
        }
    }

    /// Takes the session out of the cell and drops it, here: `None` while a callback holds it.
    fn destroy(cell: &SessionCell) -> Option<()> {
        cell.with(|s| drop(s.take()))
    }

    /// GUI, once per frame (keep calling it until a disable returns true): frees what the
    /// callback replaced, retries a destroy a stalled callback prevented, and raises `active`
    /// again while a session is published (a callback clearing it can race an `enable`). True
    /// once the session is gone and the callback has installed `None`. `no_callback`: no block
    /// has run for a while, so a disabled session is destroyed without waiting for one.
    pub fn collect(&self, no_callback: bool) -> bool {
        self.slot.collect_retired();
        let mut stalled = self.stalled.lock_ignore_poison();
        let published = self.slot.with_published(|cell| cell.is_some());
        let mut waiting = self.waiting.lock_ignore_poison();
        if no_callback || published || !self.active.load(Ordering::Acquire) {
            if let Some(cell) = waiting.take() {
                stalled.get_or_insert(cell);
            }
        }
        drop(waiting);
        if stalled
            .as_deref()
            .is_some_and(|c| Self::destroy(c).is_some())
        {
            *stalled = None;
            if !published {
                // No callback is going to clear it: none runs, or it would not have stalled.
                self.active.store(false, Ordering::Release);
            }
        }
        if published {
            self.active.store(true, Ordering::Release);
            return false;
        }
        // `active` may have fallen after the check above (the callback installed `None`), with
        // the session still waiting: it is destroyed on the next call, not reported gone.
        stalled.is_none()
            && self.waiting.lock_ignore_poison().is_none()
            && !self.active.load(Ordering::Acquire)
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

    /// Asks Link to put our song beat on its timeline: the callback fills in the beat of the
    /// first block that plays after this call (a block that does not play leaves the request
    /// for the next). Alone the beat lands there; with peers it lands at the next time with the
    /// same phase. Returns the request's number, which `AppliedAlign::seq` reaches once applied.
    pub fn request_align(&self) -> u64 {
        self.post_align(None, false).0
    }

    /// `request_align` that also tells the session the song plays (Start Stop Sync), in the
    /// same tick. Returns the align's number and the request's epoch.
    pub fn request_align_playing(&self) -> (u64, u64) {
        self.post_align(None, true)
    }

    /// Asks Link to put `beat` on its timeline for the song to start on: the next block, playing
    /// or not, sends it evaluated `LAUNCH_MARGIN_NS` plus two callback periods after the block is
    /// heard. The reading that carries this number (`AppliedAlign::link_beat == beat`) says
    /// where Link's beat was at its `at_us`, from which the GUI finds the instant the beat is
    /// `beat`. A newer align or launch replaces this one.
    pub fn request_launch(&self, beat: f64) -> u64 {
        self.post_align(Some(beat), false).0
    }

    /// `request_launch` that also tells the session the song plays, in the launch's own
    /// commit. Returns the launch's number and the request's epoch.
    pub fn request_launch_playing(&self, beat: f64) -> (u64, u64) {
        self.post_align(Some(beat), true)
    }

    /// The one align request path: the beat comes from the playing block (`launch` None) or
    /// from the GUI; `announce` adds the play state to the same request.
    fn post_align(&self, launch: Option<f64>, announce: bool) -> (u64, u64) {
        let mut seq = 0;
        let flags = if announce {
            ALIGN_BEAT | SET_PLAYING
        } else {
            ALIGN_BEAT
        };
        let epoch = self.request.post(flags, |r| {
            r.launch_beat
                .store(launch.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
            r.launching.store(launch.is_some(), Ordering::Relaxed);
            if announce {
                r.playing.store(1, Ordering::Relaxed);
            }
            seq = r.align_seq.fetch_add(1, Ordering::Release) + 1;
        });
        (seq, epoch)
    }

    /// Tells the session the song plays or stops. Returns the request's epoch.
    pub fn request_playing(&self, playing: bool) -> u64 {
        self.request.post(SET_PLAYING, |r| {
            r.playing.store(playing.into(), Ordering::Relaxed)
        })
    }

    /// GUI: switches the session's Start Stop Sync through the owner claim. False while the
    /// callback holds the claim (or no session exists): the caller tries again next frame.
    pub fn set_start_stop_sync(&self, on: bool) -> bool {
        let Some(cell) = self.slot.with_published(|cell| cell.clone()) else {
            return false;
        };
        cell.with(|s| s.as_ref().map(|s| s.set_start_stop_sync(on)))
            .flatten()
            .is_some()
    }

    /// How many ticks were not published for a clock-read gap over 50 µs.
    pub fn dropped_stamps(&self) -> u64 {
        self.dropped_stamps.load(Ordering::Relaxed)
    }

    /// GUI: the newest settled reading of the current session; `None` until its first tick
    /// published, or while a write is in flight.
    pub fn reading(&self) -> Option<LinkReading> {
        let w = self.stamp.read()?;
        let live = self.live.load(Ordering::Acquire);
        if live == 0 || w[13] != live {
            return None;
        }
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
            align: AppliedAlign {
                seq: w[10],
                link_beat: f64::from_bits(w[11]),
                beats_played: f64::from_bits(w[12]),
            },
        })
    }

    /// Callback: the one Link entry per callback. `heard_ns` is when the block is heard on our
    /// clock (callback time, output latency, heard lateness); Link evaluates there, so the
    /// request carries what is left of it after the time already spent. `play` is asked only when
    /// an align is taken: the block's first beat while the transport plays it (an align needs
    /// one), read after the flag so a seek posted before the align is seen; a launch brings its
    /// own beat and is applied by any block. `period_ns` is the callback's period, which the
    /// launch's margin counts. `now` reads our monotonic clock. Returns whether a stamp was
    /// published.
    pub fn tick(
        &self,
        heard_ns: u64,
        period_ns: u64,
        play: impl FnOnce() -> Option<BlockPlay>,
        now: impl FnMut() -> u64,
    ) -> bool {
        if !self.active.load(Ordering::Relaxed) {
            return false;
        }
        self.slot.refresh();
        // The guard stays held for the tick: nothing replaces the handle while it runs, so the
        // audio thread never holds the last reference and never drops a session.
        if let Some(guard) = self.slot.current() {
            if let Some(cell) = guard.as_ref() {
                return self
                    .tick_session(cell, heard_ns, period_ns, play, now, |s, r| s.audio_tick(r));
            }
        } else {
            return false;
        }
        // Installed `None`: done. An `enable` that raced in behind it is re-raised by `collect`.
        self.active.store(false, Ordering::Release);
        self.slot.refresh();
        false
    }

    /// GUI, while no callback runs: the same tick through the application-thread call, heard
    /// now. It takes the session through the owner claim only, never the callback's `Published`
    /// reads, so a callback that wakes up beside it just skips its tick. Returns whether a
    /// stamp was published.
    pub fn app_tick(&self, mut now: impl FnMut() -> u64) -> bool {
        let Some(cell) = self.slot.with_published(|cell| cell.clone()) else {
            return false;
        };
        let heard_ns = now();
        self.tick_session(&cell, heard_ns, 0, || None, now, |s, r| s.app_tick(r))
    }

    fn tick_session(
        &self,
        cell: &SessionCell,
        heard_ns: u64,
        period_ns: u64,
        play: impl FnOnce() -> Option<BlockPlay>,
        mut now: impl FnMut() -> u64,
        call: impl FnOnce(&mut dyn LinkSession, &Request) -> Result<Stamp, LinkError>,
    ) -> bool {
        let published = cell.with(|session| {
            let session = session.as_mut()?;
            let r = &self.request;
            let epoch = r.epoch.load(Ordering::Acquire);
            let fresh = epoch != self.applied_epoch.load(Ordering::Relaxed);
            let mut back = FlagsBack {
                flags: &r.flags,
                taken: if fresh {
                    r.flags.swap(0, Ordering::Acquire)
                } else {
                    0
                },
            };
            // An align needs a block that plays: without one it goes back and the epoch stays
            // unapplied, so the next tick takes the flags again. A launch is the one align whose
            // beat the GUI gave, so any block applies it, and Link evaluates it later by the margin.
            let launch = back.taken & ALIGN_BEAT != 0 && r.launching.load(Ordering::Relaxed);
            let align = if launch {
                Some(BlockPlay {
                    song_beat: f64::from_bits(r.launch_beat.load(Ordering::Relaxed)),
                    beats_played: 0.0,
                })
            } else if back.taken & ALIGN_BEAT != 0 {
                play()
            } else {
                None
            };
            let margin_ns = if launch {
                LAUNCH_MARGIN_NS + 2 * period_ns
            } else {
                0
            };
            // A play announcement that came with the align waits with it, so Link gets the beat
            // and the play state in one commit.
            let deferred = if back.taken & ALIGN_BEAT != 0 && align.is_none() {
                ALIGN_BEAT
                    | if r.playing.load(Ordering::Relaxed) != 0 {
                        back.taken & SET_PLAYING
                    } else {
                        0
                    }
            } else {
                0
            };
            let before = now();
            let request = Request {
                flags: back.taken & !deferred,
                playing: r.playing.load(Ordering::Relaxed),
                quantum: f64::from_bits(r.quantum.load(Ordering::Relaxed)),
                tempo_bpm: f64::from_bits(r.tempo_bpm.load(Ordering::Relaxed)),
                beat: align.map_or(0.0, |p| p.song_beat),
                latency_us: ((heard_ns + margin_ns) as i64 - before as i64) / 1_000,
            };
            let stamp = call(session.as_mut(), &request).ok()?;
            back.taken = deferred;
            if let Some(p) = align {
                let seq = r.align_seq.load(Ordering::Acquire);
                let words = [seq, p.song_beat.to_bits(), p.beats_played.to_bits()];
                for (cell, word) in self.applied_align.iter().zip(words) {
                    cell.store(word, Ordering::Relaxed);
                }
            }
            let after = now();
            if fresh && deferred == 0 {
                self.applied_epoch.store(epoch, Ordering::Relaxed);
            }
            let gap = after.saturating_sub(before);
            if gap > MAX_CLOCK_GAP_NS {
                self.dropped_stamps.fetch_add(1, Ordering::Relaxed);
                return None;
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
                self.applied_align[0].load(Ordering::Relaxed),
                self.applied_align[1].load(Ordering::Relaxed),
                self.applied_align[2].load(Ordering::Relaxed),
                cell.generation,
            ]);
            Some(())
        });
        published.flatten().is_some()
    }

    #[cfg(test)]
    pub(crate) fn cell(&self) -> Option<Arc<SessionCell>> {
        self.slot.with_published(|cell| cell.clone())
    }

    /// A stalled callback that read `None` clears `active` after a later `enable`.
    #[cfg(test)]
    pub(super) fn clear_active(&self) {
        self.active.store(false, Ordering::Release);
    }
}
