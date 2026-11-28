//! Wait-free delivery of live note/controller events to the audio thread.
//!
//! `TrackHandle::note_on`/`note_off`/`pitch_bend`/`control_change` used
//! to take the instrument mutex blockingly from the MIDI input thread and
//! the GUI. The audio callback only ever `try_lock`s that mutex, so a key
//! press landing at the wrong instant made the callback skip the track for
//! one block — a dropout. Now those callers push into this ring and the
//! callback drains it while it already holds the instrument for
//! rendering; no caller outside the audio thread touches the instrument
//! for a live event any more.
//!
//! Single consumer, multiple producers: the consumer side (`pop`) is
//! wait-free and touches only atomics — the audio thread's requirement.
//! Producers (MIDI thread, GUI) are serialized among themselves by a
//! small mutex that the audio thread never takes. The consumer role
//! belongs to whoever holds `TrackHandle::instrument`: the callback
//! normally, or `TrackHandle::reset_offline` at shutdown, which
//! discards stale events under that same lock. An audio effect slot has one too
//! (`EffectSlot::live_queue`, notes played into its open editor while the transport
//! is stopped): its single consumer is whoever holds the slot's `note_input`
//! (`NoteInput::take_live`), which the audio thread only ever `try_lock`s, so one
//! worker or the callback at a time, whichever renders that track.

use crate::lock::LockIgnorePoison;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LiveEvent {
    /// `channel` on the note events: the channel the instrument receives
    /// (0..15); 0 except for an MPE device's member notes.
    NoteOn {
        note: u8,
        velocity: u8,
        channel: u8,
    },
    NoteOff {
        note: u8,
        channel: u8,
    },
    /// A note-off with a release velocity (a clip audition, which plays a
    /// clip's notes through this ring).
    NoteOffVelocity {
        note: u8,
        velocity: u8,
        channel: u8,
    },
    /// A note expression for the sounding `note`, sent right after its
    /// note-on (a clip audition).
    NoteExpression {
        note: u8,
        channel: u8,
        kind: crate::midi_clip::NoteExpressionKind,
        value: f32,
    },
    PitchBend(u16),
    ControlChange {
        cc: u8,
        value: u8,
    },
}

impl LiveEvent {
    pub(crate) const fn note_on(note: u8, velocity: u8, channel: u8) -> Self {
        Self::NoteOn {
            note,
            velocity,
            channel,
        }
    }

    pub(crate) const fn note_off(note: u8, channel: u8) -> Self {
        Self::NoteOff { note, channel }
    }

    pub(crate) const fn note_off_velocity(note: u8, velocity: u8, channel: u8) -> Self {
        Self::NoteOffVelocity {
            note,
            velocity,
            channel,
        }
    }

    pub(crate) const fn note_expression(
        note: u8,
        channel: u8,
        kind: crate::midi_clip::NoteExpressionKind,
        value: f32,
    ) -> Self {
        Self::NoteExpression {
            note,
            channel,
            kind,
            value,
        }
    }

    /// What a full ring keeps this event for (`note_queue::admit`).
    pub fn class(&self) -> crate::note_queue::EventClass {
        use crate::note_queue::{is_release_cc, EventClass};
        match *self {
            LiveEvent::NoteOn { velocity: 0, .. }
            | LiveEvent::NoteOff { .. }
            | LiveEvent::NoteOffVelocity { .. } => EventClass::Release,
            LiveEvent::NoteOn { .. } => EventClass::Note,
            LiveEvent::ControlChange { cc, value } if is_release_cc(cc, value) => {
                EventClass::Release
            }
            LiveEvent::NoteExpression { .. }
            | LiveEvent::PitchBend(_)
            | LiveEvent::ControlChange { .. } => EventClass::Expression,
        }
    }

    /// The event as the note log's `TapEvent` at `offset` with `flags`: the one shape the drain
    /// hands on. A note-on of velocity 0 is the note-off it means (as `class` reads it).
    pub fn tap(&self, offset: u32, flags: u8) -> crate::note_log::TapEvent {
        use crate::note_log::{TapEvent, TapKind};
        let (kind, key, channel, a) = match *self {
            LiveEvent::NoteOn {
                note,
                velocity: 0,
                channel,
            }
            | LiveEvent::NoteOff { note, channel } => (TapKind::NoteOff, note, channel, 0.0),
            LiveEvent::NoteOn {
                note,
                velocity,
                channel,
            } => (TapKind::NoteOn, note, channel, f32::from(velocity)),
            LiveEvent::NoteOffVelocity {
                note,
                velocity,
                channel,
            } => (TapKind::NoteOff, note, channel, f32::from(velocity)),
            LiveEvent::NoteExpression {
                note,
                channel,
                kind,
                value,
            } => (TapKind::Expression(kind), note, channel, value),
            LiveEvent::PitchBend(value) => (TapKind::PitchBend, 0, 0, f32::from(value)),
            LiveEvent::ControlChange { cc, value } => {
                (TapKind::ControlChange, cc, 0, f32::from(value))
            }
        };
        TapEvent {
            flags,
            ..TapEvent::new(kind, key, channel, a, offset)
        }
    }
}

impl LiveSource {
    /// The `TapEvent` flags of an event from this source: played live, around the MIDI effects
    /// when the source bypasses them.
    pub fn tap_flags(&self) -> u8 {
        use crate::note_log::TapEvent;
        TapEvent::LIVE
            | if self.bypass_midi_effects {
                TapEvent::BYPASS
            } else {
                0
            }
    }
}

/// Who produced a live event, for the recorder. `device` 0 is "not
/// recordable" (the piano roll's keys, a pad click, a test note, a clip
/// audition): the audio thread captures only events with a device.
/// `record_lane` is the track whose clip receives the event when it
/// differs from the track that plays it (a Group's id, set on exactly
/// one of its fan-out copies so a Group clip gets each note once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveSource {
    pub device: u16,
    pub channel: u8,
    pub record_lane: Option<u64>,
    /// The event goes around the track's MIDI effects, straight to the instrument: set only
    /// by a clip played alone that skips the track's MIDI effects (`MidiClip::bypasses_midi_effects`).
    pub bypass_midi_effects: bool,
    /// A note-off ending a latched note because a key press replaces it (Latch): the live
    /// hold times it as that press's note-on, so the old chord ends on the frame the new one
    /// starts. Set only through `for_held_note`, for a `Released` that says so.
    pub latch_release: bool,
}

impl LiveSource {
    pub const NONE: LiveSource = LiveSource {
        device: 0,
        channel: 0,
        record_lane: None,
        bypass_midi_effects: false,
        latch_release: false,
    };

    /// A later event of a held note (its off, a per-note expression), tagged as its note-on
    /// was routed: the same device (0 for an unrecorded copy), channel, record lane and MIDI
    /// effects path, so it is recorded on the lane the note started on, or nowhere.
    /// `latch_release` marks an off a Latch press causes.
    pub fn for_held_note(self, latch_release: bool) -> Self {
        Self {
            latch_release,
            ..self
        }
    }

    /// No device, its events bypassing the MIDI effects when `bypass`: a clip played alone.
    pub fn clip_alone(bypass: bool) -> Self {
        Self {
            bypass_midi_effects: bypass,
            ..Self::NONE
        }
    }
}

/// What `drain_live_events` needs of a block to date a delivered event on
/// the song's timeline: built once per block by `mix_callback` from what it
/// already computed.
#[derive(Clone, Copy)]
pub struct BlockCapture<'a> {
    /// Where the block's song time starts (`BlockClock::effective_base`).
    pub base_sample: u64,
    /// Frame at which the loop wraps inside the block, if it does.
    pub wrap_at: Option<u32>,
    /// Where song time continues after the wrap.
    pub loop_start_sample: u64,
    /// The block's song time (the map at the engine's rate).
    pub song: crate::tempo_map::SongClock<'a>,
    /// The engine's output frame at the block start.
    pub frame_clock: u64,
    pub playing: bool,
    /// Where captured events go; `None` captures nothing (a block rendered
    /// outside the engine).
    pub sink: Option<CaptureSink<'a>>,
    /// Grid assist this block (`hold_frames`): `Some` only while the transport plays, no
    /// render runs and Grid assist is on.
    pub grid: Option<GridHold>,
    /// How long this block's live note-ons are held back (`hold_frames`) with no grid: a
    /// test's rule.
    pub hold: HoldRule,
}

/// Grid assist's rule for one block: a live key played early for a grid line or for a step's
/// centre is held until that target (`grid_assist::held`); a late one sounds at once. Built
/// once per block on the callback from what the GUI published (`EngineShared::grid_assist`,
/// `song_swing::current`) and the block's clock, so the graph's workers read only this copy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridHold {
    /// The Top menu's grid, in steps per quarter (`GRID_OPTIONS`).
    pub division: u32,
    /// The meter, whose bar lines are grid lines too.
    pub num: u32,
    pub den: u32,
    /// The song's swing: the zone is judged on the beat as written (`unwarp`), the target
    /// held until it plays swung (`warp`), as a recorded note is stored and played back.
    pub swing: ::swing::Swing,
    /// The pass the block plays, `(start, end)` in song beats, when the transport wraps at
    /// `end` (`BlockClock::cycle`): a target at or past `end` sounds where the song wraps, on
    /// `start`.
    pub cycle: Option<(f64, f64)>,
}

impl GridHold {
    /// The frames a key at song sample `at` (song beat `beat`) waits for its target on `song`.
    fn frames(&self, song: &crate::tempo_map::SongClock, at: u64, beat: f64) -> u32 {
        use crate::grid_assist;
        let meter = crate::time_signature::TimeSignature::new(self.num, self.den);
        let bar = meter.quarters_per_bar();
        let bpm_at = |b| song.bpm_at(b);
        let written = self.swing.unwarp(beat, bar, bpm_at);
        if !grid_assist::held(grid_assist::position_in_step(written, self.division, meter)) {
            return 0;
        }
        let target = grid_assist::target_beat(written, self.division, meter);
        let mut plays = self.swing.warp(target, bar, bpm_at);
        // Past the wrap the song goes on from the cycle's start: the target there sounds at
        // the wrap's frame, `end`'s.
        if let Some((_, end)) = self.cycle {
            plays = plays.min(end);
        }
        let frames = song.frame_at_beat(plays) - at as i64;
        frames.clamp(0, i64::from(u32::MAX)) as u32
    }
}

/// A test's rule for holding a live note-on back, for a block with no grid (Grid assist's own
/// rule is `GridHold`). A normal build has none; a test sets one on the thread that runs the
/// callback (`set_test_hold`), read once per block where the block's `BlockCapture` is built.
#[derive(Clone, Copy)]
pub struct HoldRule {
    #[cfg(test)]
    test: Option<TestRule>,
}

/// Test-only: the frames a note-on at a block offset is held.
#[cfg(test)]
type TestRule = fn(u32) -> u32;

#[cfg(test)]
thread_local! {
    static TEST_HOLD: std::cell::Cell<Option<TestRule>> = const { std::cell::Cell::new(None) };
}

/// Test-only: the rule every block built on this thread from now on holds by (`None`: no rule).
#[cfg(test)]
pub fn set_test_hold(rule: Option<TestRule>) {
    TEST_HOLD.with(|cell| cell.set(rule));
}

impl HoldRule {
    /// No rule: what a block rendered outside the engine carries.
    #[cfg(test)]
    pub const NONE: HoldRule = HoldRule {
        #[cfg(test)]
        test: None,
    };

    /// The rule of a block the callback builds on this thread.
    pub fn current() -> Self {
        Self {
            #[cfg(test)]
            test: TEST_HOLD.with(std::cell::Cell::get),
        }
    }

    /// A rule holding a note-on at offset `o` for `rule(o)` frames.
    #[cfg(test)]
    pub fn test(rule: TestRule) -> Self {
        Self { test: Some(rule) }
    }

    #[cfg(test)]
    fn rule(&self) -> Option<TestRule> {
        self.test
    }

    #[cfg(not(test))]
    fn rule(&self) -> Option<fn(u32) -> u32> {
        None
    }
}

/// The engine-wide capture queue and the counter for a push that finds it
/// full.
#[derive(Clone, Copy)]
pub struct CaptureSink<'a> {
    pub queue: &'a CaptureQueue,
    pub dropped: &'a std::sync::atomic::AtomicU64,
}

/// One engine-wide queue, drained by the GUI each frame.
pub type CaptureQueue = rt_handoff::BoundedMpsc<CapturedEvent, CAPTURE_CAPACITY>;
pub const CAPTURE_CAPACITY: usize = 8192;

/// The map a block that captures nothing carries.
#[cfg(test)]
static NO_CAPTURE_MAP: crate::tempo_map::TempoMap = crate::tempo_map::TempoMap::flat(120.0);

impl BlockCapture<'_> {
    /// A block that captures nothing.
    #[cfg(test)]
    pub const NONE: BlockCapture<'static> = BlockCapture {
        base_sample: 0,
        wrap_at: None,
        loop_start_sample: 0,
        song: crate::tempo_map::SongClock::new(&NO_CAPTURE_MAP, 48_000.0),
        frame_clock: 0,
        playing: false,
        sink: None,
        grid: None,
        hold: HoldRule::NONE,
    };

    /// The song sample under frame `offset` of the block: after a wrap
    /// the song continues from the loop start.
    pub fn song_sample_at(&self, offset: u32) -> u64 {
        match self.wrap_at {
            Some(w) if offset >= w => self.loop_start_sample + (offset - w) as u64,
            _ => self.base_sample + offset as u64,
        }
    }

    pub fn beat_at(&self, offset: u32) -> f64 {
        self.song.beat_at_frame(self.song_sample_at(offset) as f64)
    }

    /// Whether this block has a rule that may hold a live note-on back.
    pub fn holds(&self) -> bool {
        self.grid.is_some() || self.hold.rule().is_some()
    }

    /// The frames a live note-on arriving at frame `offset` of the block is held back; 0
    /// sounds it at once. Judged on the beat the recorder dates the key with (`beat_at`), so
    /// a key after a wrap inside the block is judged in the new pass.
    pub fn hold_frames(&self, offset: u32) -> u32 {
        match self.grid {
            Some(grid) => grid.frames(
                &self.song,
                self.song_sample_at(offset),
                self.beat_at(offset),
            ),
            None => self.hold.rule().map_or(0, |rule| rule(offset)),
        }
    }

    /// Audio thread: hands a delivered, recordable event to the recorder.
    /// `lane_default` is the delivering track; a full queue is counted,
    /// never waited on.
    pub fn capture(&self, event: LiveEvent, source: LiveSource, lane_default: u64, offset: u32) {
        let Some(sink) = self.sink else { return };
        if source.device == 0 {
            return;
        }
        let captured = CapturedEvent {
            event,
            lane: source.record_lane.unwrap_or(lane_default),
            device: source.device,
            channel: source.channel,
            song_beat: self.beat_at(offset),
            frame_clock: self.frame_clock + offset as u64,
            playing: self.playing,
        };
        if !sink.queue.try_push(captured) {
            sink.dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// A live event the recorder gets: delivered to a track at `song_beat`
/// (what was heard, one block after the key).
#[derive(Clone, Copy, Debug)]
pub struct CapturedEvent {
    pub event: LiveEvent,
    /// The track whose clip records it.
    pub lane: u64,
    pub device: u16,
    pub channel: u8,
    pub song_beat: f64,
    /// The engine's output frame: what places an event captured while the
    /// transport was stopped (retrospective capture, plan C1); the recorder
    /// itself reads `song_beat`.
    #[cfg_attr(not(test), allow(dead_code))]
    // retrospective capture is not built; tests read it
    pub frame_clock: u64,
    /// False while the transport was stopped.
    pub playing: bool,
}

/// Nanoseconds on the monotonic clock (`platform::clock`): every live event
/// is stamped with it on arrival, and the callback with it at each block's
/// start, so an event lands at the same point inside the next block (see
/// `LiveTiming`).
pub fn now_ns() -> u64 {
    #[cfg(test)]
    if let Some(ns) = TEST_NOW_NS.get() {
        return ns;
    }
    crate::platform::clock::now_ns()
}

#[cfg(test)]
thread_local! {
    /// A test that pumps the fake backend on its own thread sets the clock the fake's blocks
    /// run on, so everything that reads `now_ns` there agrees with the simulated time.
    pub(crate) static TEST_NOW_NS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Where a live event lands in the block that delivers it: one block
/// after it arrived, at the same distance from the block's start as it
/// arrived after the previous block's start. Every live note is so
/// delayed by exactly one block period, with no timing wobble.
#[derive(Clone, Copy, Debug)]
pub struct LiveTiming {
    /// When the previous block started (`now_ns`); 0 for "no previous
    /// block", which puts everything at offset 0.
    pub prev_block_start_ns: u64,
    pub sample_rate: u32,
    pub frames: usize,
}

impl LiveTiming {
    /// Every event at offset 0 (no block timing known).
    #[cfg(test)]
    pub const IMMEDIATE: LiveTiming = LiveTiming {
        prev_block_start_ns: 0,
        sample_rate: 0,
        frames: 1,
    };

    /// The frame offset for an event stamped `t_ns`, clamped into the
    /// block.
    pub fn offset(&self, t_ns: u64) -> u32 {
        if self.prev_block_start_ns == 0 || self.frames == 0 {
            return 0;
        }
        let elapsed = t_ns.saturating_sub(self.prev_block_start_ns) as f64;
        let frames = (elapsed * self.sample_rate as f64 / 1e9) as u64;
        frames.min(self.frames as u64 - 1) as u32
    }
}

/// Ring capacity; a burst larger than this between two audio blocks
/// drops the excess (counted in `dropped`) rather than blocking anyone.
const CAPACITY: usize = 1024;

/// Slots allocated: the capacity plus the room releases still get
/// (`note_queue::admit`).
const SLOTS: usize = CAPACITY + crate::note_queue::HELD_NOTE_SLOTS;

pub struct LiveEventQueue {
    /// Each event with its arrival time (`now_ns`) and its source.
    slots: Box<[UnsafeCell<(LiveEvent, u64, LiveSource)>]>,
    /// Next slot to read; written by the consumer only.
    head: AtomicUsize,
    /// Next slot to write; written by producers only, under `producer`.
    tail: AtomicUsize,
    producer: Mutex<()>,
    dropped: AtomicU64,
    drops_seen: crate::audio::DropsSeen,
}

// The consumer reads slots strictly below `tail` and producers write
// slots at or above `tail` (mod SLOTS, never wrapping onto `head`), so
// no slot is ever accessed from two threads at once.
unsafe impl Sync for LiveEventQueue {}
unsafe impl Send for LiveEventQueue {}

impl Default for LiveEventQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveEventQueue {
    pub fn new() -> Self {
        let slots: Vec<UnsafeCell<(LiveEvent, u64, LiveSource)>> = (0..SLOTS)
            .map(|_| {
                UnsafeCell::new((
                    LiveEvent::NoteOff {
                        note: 0,
                        channel: 0,
                    },
                    0,
                    LiveSource::NONE,
                ))
            })
            .collect();
        Self {
            slots: slots.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            producer: Mutex::new(()),
            dropped: AtomicU64::new(0),
            drops_seen: Default::default(),
        }
    }

    /// Producer side (MIDI thread, GUI), stamped with the arrival time
    /// now. Never blocks the audio thread; producers only wait on each
    /// other.
    #[cfg(test)]
    pub fn push(&self, event: LiveEvent) {
        self.push_from(event, LiveSource::NONE);
    }

    /// `push` for an event a recordable device produced.
    pub fn push_from(&self, event: LiveEvent, source: LiveSource) {
        self.push_at(event, now_ns(), source);
    }

    /// `push` with an explicit arrival time (`now_ns`) and source.
    pub fn push_at(&self, event: LiveEvent, t_ns: u64, source: LiveSource) {
        let _guard = self.producer.lock_ignore_poison();
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if !crate::note_queue::admit(tail.wrapping_sub(head), CAPACITY, event.class()) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        unsafe { *self.slots[tail % SLOTS].get() = (event, t_ns, source) };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
    }

    /// Consumer side — see the module doc for who may call this.
    pub fn pop(&self) -> Option<LiveEvent> {
        self.pop_timed().map(|(event, _, _)| event)
    }

    /// `pop` with the event's arrival time and source.
    pub fn pop_timed(&self) -> Option<(LiveEvent, u64, LiveSource)> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let event = unsafe { *self.slots[head % SLOTS].get() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(event)
    }

    /// Whether an event waits (any thread: two atomic loads).
    pub fn has_pending(&self) -> bool {
        self.head.load(Ordering::Acquire) != self.tail.load(Ordering::Acquire)
    }

    /// Consumer side: throws away everything queued so far.
    pub fn discard_all(&self) {
        while self.pop().is_some() {}
    }

    /// Events dropped because the ring was full, since construction.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// GUI thread: the drops since the last call, for the dropout counters.
    pub fn take_new_drops(&self) -> u64 {
        self.drops_seen.new_drops(self.dropped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_live_event_stays_small_enough_to_copy_through_the_ring() {
        assert!(std::mem::size_of::<LiveEvent>() <= 12);
    }

    /// Step 5.3: an event lands as far into the next block as it arrived
    /// after the previous block's start, clamped into the block.
    #[test]
    fn a_live_event_lands_one_block_later_at_its_arrival_offset() {
        let prev = 1_000_000_000;
        let timing = LiveTiming {
            prev_block_start_ns: prev,
            sample_rate: 48_000,
            frames: 512,
        };
        assert_eq!(timing.offset(prev), 0);
        assert_eq!(timing.offset(prev + 1_000_000), 48, "1 ms = 48 frames");
        assert_eq!(timing.offset(prev + 5_000_000), 240);
        assert_eq!(
            timing.offset(prev - 3_000_000),
            0,
            "before the block: clamped"
        );
        assert_eq!(
            timing.offset(prev + 50_000_000),
            511,
            "past the block: clamped"
        );
        assert_eq!(LiveTiming::IMMEDIATE.offset(prev + 5_000_000), 0);
    }

    #[test]
    fn events_keep_the_time_they_were_pushed_at() {
        let q = LiveEventQueue::new();
        q.push_at(
            LiveEvent::NoteOn {
                note: 1,
                velocity: 1,
                channel: 0,
            },
            42,
            LiveSource::NONE,
        );
        let before = now_ns();
        q.push(LiveEvent::NoteOff {
            note: 1,
            channel: 0,
        });
        let after = now_ns();
        assert_eq!(
            q.pop_timed(),
            Some((
                LiveEvent::NoteOn {
                    note: 1,
                    velocity: 1,
                    channel: 0
                },
                42,
                LiveSource::NONE
            ))
        );
        let (_, t, _) = q.pop_timed().unwrap();
        assert!((before..=after).contains(&t), "stamped on push");
    }

    #[test]
    fn events_come_out_in_the_order_they_went_in() {
        let q = LiveEventQueue::new();
        q.push(LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        });
        q.push(LiveEvent::PitchBend(8192));
        q.push(LiveEvent::NoteOff {
            note: 60,
            channel: 0,
        });
        assert_eq!(
            q.pop(),
            Some(LiveEvent::NoteOn {
                note: 60,
                velocity: 100,
                channel: 0
            })
        );
        assert_eq!(q.pop(), Some(LiveEvent::PitchBend(8192)));
        assert_eq!(
            q.pop(),
            Some(LiveEvent::NoteOff {
                note: 60,
                channel: 0
            })
        );
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn a_full_ring_drops_instead_of_blocking_and_counts_it() {
        let q = LiveEventQueue::new();
        for i in 0..(CAPACITY + 5) {
            q.push(LiveEvent::NoteOn {
                note: (i % 128) as u8,
                velocity: 1,
                channel: 0,
            });
        }
        assert_eq!(q.dropped(), 5);
        let mut n = 0;
        while q.pop().is_some() {
            n += 1;
        }
        assert_eq!(n, CAPACITY);
    }

    fn queued(q: &LiveEventQueue) -> usize {
        std::iter::from_fn(|| q.pop()).count()
    }

    #[test]
    fn a_ring_full_of_expressions_still_takes_note_ons_and_every_note_off() {
        use crate::note_queue::{HELD_NOTE_SLOTS, NOTE_RESERVE};
        let q = LiveEventQueue::new();
        for _ in 0..CAPACITY + 10 {
            q.push(LiveEvent::PitchBend(8192));
        }
        assert_eq!(
            q.dropped(),
            10 + NOTE_RESERVE as u64,
            "refused past the reserve"
        );
        for note in 0..NOTE_RESERVE {
            q.push(LiveEvent::NoteOn {
                note: note as u8,
                velocity: 90,
                channel: 0,
            });
        }
        assert_eq!(
            q.dropped(),
            10 + NOTE_RESERVE as u64,
            "the reserve took the note-ons"
        );
        q.push(LiveEvent::NoteOn {
            note: 1,
            velocity: 90,
            channel: 0,
        });
        assert_eq!(
            q.dropped(),
            11 + NOTE_RESERVE as u64,
            "a note-on past the capacity"
        );
        for i in 0..HELD_NOTE_SLOTS {
            q.push(LiveEvent::NoteOff {
                note: (i % 128) as u8,
                channel: (i / 128) as u8,
            });
        }
        assert_eq!(q.dropped(), 11 + NOTE_RESERVE as u64, "every note-off fit");
        assert_eq!(queued(&q), CAPACITY + HELD_NOTE_SLOTS);
    }

    #[test]
    fn a_ring_full_of_note_ons_still_takes_a_release_cc() {
        let q = LiveEventQueue::new();
        for i in 0..CAPACITY {
            q.push(LiveEvent::NoteOn {
                note: (i % 128) as u8,
                velocity: 90,
                channel: 0,
            });
        }
        q.push(LiveEvent::NoteOff {
            note: 1,
            channel: 0,
        });
        q.push(LiveEvent::ControlChange { cc: 64, value: 0 });
        q.push(LiveEvent::ControlChange { cc: 64, value: 127 });
        assert_eq!(q.dropped(), 1, "only the sustain-on is refused");
    }

    #[test]
    fn wraps_around_many_times_without_losing_or_duplicating() {
        let q = LiveEventQueue::new();
        for round in 0..10u32 {
            for i in 0..(CAPACITY / 3) {
                q.push(LiveEvent::ControlChange {
                    cc: (round % 128) as u8,
                    value: (i % 128) as u8,
                });
            }
            for i in 0..(CAPACITY / 3) {
                assert_eq!(
                    q.pop(),
                    Some(LiveEvent::ControlChange {
                        cc: (round % 128) as u8,
                        value: (i % 128) as u8
                    })
                );
            }
        }
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn two_producers_and_one_consumer_across_threads_deliver_everything_once() {
        let q = Arc::new(LiveEventQueue::new());
        let per_producer = 300usize;
        let producers: Vec<_> = (0..2u8)
            .map(|p| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for i in 0..per_producer {
                        q.push(LiveEvent::NoteOn {
                            note: p,
                            velocity: (i % 128) as u8,
                            channel: 0,
                        });
                    }
                })
            })
            .collect();
        let mut seen = [0usize; 2];
        let mut spins = 0;
        while seen[0] + seen[1] < per_producer * 2 && spins < 10_000_000 {
            match q.pop() {
                Some(LiveEvent::NoteOn { note, .. }) => seen[note as usize] += 1,
                Some(_) => panic!("unexpected event"),
                None => spins += 1,
            }
        }
        for p in producers {
            p.join().unwrap();
        }
        assert_eq!(seen, [per_producer, per_producer]);
        assert_eq!(q.dropped(), 0);
    }

    /// Two threads each play one key 2000 times while the consumer drains:
    /// every key's events come out strictly on, off, on, off, none lost.
    #[test]
    fn concurrent_note_pairs_come_out_alternating_with_nothing_lost() {
        const PAIRS: usize = 2000;
        let q = Arc::new(LiveEventQueue::new());
        let producers: Vec<_> = (0..2u8)
            .map(|note| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for _ in 0..PAIRS {
                        for event in [
                            LiveEvent::NoteOn {
                                note,
                                velocity: 100,
                                channel: 0,
                            },
                            LiveEvent::NoteOff { note, channel: 0 },
                        ] {
                            // Stay clear of the full ring (two producers
                            // can each pass the check) so nothing drops.
                            while q
                                .tail
                                .load(Ordering::Relaxed)
                                .wrapping_sub(q.head.load(Ordering::Acquire))
                                > CAPACITY - 8
                            {
                                std::thread::yield_now();
                            }
                            q.push(event);
                        }
                    }
                })
            })
            .collect();
        let mut last_on = [false; 2];
        let (mut ons, mut offs) = ([0usize; 2], [0usize; 2]);
        let mut popped = 0;
        while popped < PAIRS * 4 {
            match q.pop() {
                Some(LiveEvent::NoteOn { note, .. }) => {
                    assert!(!last_on[note as usize], "two ons in a row");
                    last_on[note as usize] = true;
                    ons[note as usize] += 1;
                    popped += 1;
                }
                Some(LiveEvent::NoteOff { note, .. }) => {
                    assert!(last_on[note as usize], "off without its on");
                    last_on[note as usize] = false;
                    offs[note as usize] += 1;
                    popped += 1;
                }
                Some(_) => panic!("unexpected event"),
                None => std::thread::yield_now(),
            }
        }
        for p in producers {
            p.join().unwrap();
        }
        assert_eq!(q.dropped(), 0);
        assert_eq!(q.pop(), None);
        assert_eq!(ons, [PAIRS, PAIRS]);
        assert_eq!(offs, [PAIRS, PAIRS]);
    }
}
