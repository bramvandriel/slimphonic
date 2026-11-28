//! `CaptureCore`: one track's tap on a capture device -- the two rings
//! `mix_callback` (monitor) and `take_writer.rs` (take) drain, the
//! readouts, the loss counters and the take window -- plus the producer
//! side its device's capture thread runs for it (`device_capture.rs`):
//! `produce_monitor` per captured block, `produce_take` from the device's
//! [`History`]. Tests drive the same code with scripted blocks, so
//! overflows, stalls and take windows are tested without a sound server.
//!
//! A take is a window of the device's input frames, `[start, stop)`
//! (`take_timing` works out both). Every tap on one device cuts its
//! window from the same frames, so takes with one window are
//! sample-identical in timing. The start may lie a little in the past
//! (the GUI resolved it late): the history still holds it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use super::monitor_rate::MonitorReader;
use super::{InputChannels, InputLosses};
use crate::atomic_value::AtomicF32;
use crate::lock::LockIgnorePoison;
use crate::metering::LevelMeter;

/// Monitor ring headroom, in seconds of stereo audio, ahead of whatever
/// `mix_callback` drains per block.
const MONITOR_RING_SECONDS: usize = 2;
/// Take ring headroom: generous, since a disk stall on the writer thread
/// must not lose audio (`take_writer.rs` drains it, not the audio
/// thread). 20 s of mono 48 kHz is 3.8 MB per connected input.
const TAKE_RING_SECONDS: usize = 20;
/// The most monitor audio allowed to queue ahead of a pop, in frames
/// (~40 ms at 48 kHz). Anything older is dropped on the next pop: a
/// consumer that was away for a while (the stream was rebuilt, the
/// capture ran before `TrackHandle::set_input` landed) would otherwise
/// monitor seconds behind the input, forever.
pub(crate) const MONITOR_MAX_BACKLOG_FRAMES: usize = 2048;
/// Frames `produce_take` copies per ring push.
const TAKE_CHUNK_FRAMES: usize = 1024;
/// "No take window" for `take_start`/`take_stop`.
const NO_FRAME: u64 = u64::MAX;

/// A gap `fill_to` clears frame by frame at most this long; a longer one is recorded as a
/// silent range or a watermark instead, so no call touches more than this many frames.
const CLEAR_RUN_FRAMES: u64 = 4096;

/// What one `produce_take` call may cut at most, in frames, for a producer whose block is
/// `block_frames`: a few blocks' worth, so a late start (up to the whole history) is cut over
/// several calls and the worst call is known. Silence owed counts too.
pub(crate) fn take_budget(block_frames: usize) -> u64 {
    (block_frames as u64 * 4).max(4096)
}

/// A capture device's recent input frames, all channels interleaved, so a
/// take can start on a frame already captured. Owned by the device's
/// capture thread (or a rope's feed, on the audio thread); allocated and
/// touched once, in `new_at`.
pub(crate) struct History {
    samples: Vec<f32>,
    /// One frame of silence, what `frame` returns for a range never written.
    silence: Vec<f32>,
    channels: usize,
    capacity_frames: usize,
    /// Frames appended so far: the index after the newest.
    end: u64,
    /// Frames before this read as silence (a gap of a whole capacity or more skipped them).
    valid_from: u64,
    /// One range `[from, to)` of silence a long gap left, not cleared in `samples`.
    silent: (u64, u64),
    /// Samples `fill_to` wrote, for the tests that prove it does not memset.
    #[cfg(test)]
    writes: std::cell::Cell<usize>,
}

impl History {
    /// Allocates and writes every sample once, so the page faults happen on the creating
    /// thread (the connect worker or the GUI), never on the one that appends. `start_frame`
    /// is the index of the first frame appended: the first `fill_to` is then not a
    /// capacity-long gap.
    pub(crate) fn new_at(channels: usize, capacity_frames: usize, start_frame: u64) -> Self {
        let channels = channels.max(1);
        let capacity_frames = capacity_frames.max(1);
        let mut samples = vec![0.0; channels * capacity_frames];
        samples.fill(0.0);
        // Keeps the optimiser from folding the touch back into a lazily mapped allocation.
        std::hint::black_box(&mut samples);
        Self {
            samples,
            silence: vec![0.0; channels],
            channels,
            capacity_frames,
            end: start_frame,
            valid_from: start_frame,
            silent: (0, 0),
            #[cfg(test)]
            writes: std::cell::Cell::new(0),
        }
    }

    /// Appends whole frames, overwriting the oldest.
    pub(crate) fn append(&mut self, raw: &[f32]) {
        for frame in raw.chunks_exact(self.channels) {
            let at = (self.end % self.capacity_frames as u64) as usize * self.channels;
            self.samples[at..at + self.channels].copy_from_slice(frame);
            self.end += 1;
        }
    }

    /// Moves the end to `frame` (a later one), the frames between as silence: a stretch the
    /// producer never saw. A frame at or before the end changes nothing. Touches at most
    /// `CLEAR_RUN_FRAMES` frames: a longer gap is remembered as silence, not written.
    pub(crate) fn fill_to(&mut self, frame: u64) {
        if frame <= self.end {
            return;
        }
        let gap = frame - self.end;
        if gap >= self.capacity_frames as u64 {
            self.valid_from = frame;
            self.silent = (0, 0);
            self.end = frame;
            return;
        }
        if gap > CLEAR_RUN_FRAMES {
            let new_oldest = frame.saturating_sub(self.capacity_frames as u64);
            if self.silent.1 <= new_oldest {
                self.silent = (self.end, frame);
                self.end = frame;
                return;
            }
            if self.silent.1 == self.end {
                self.silent.1 = frame;
                self.end = frame;
                return;
            }
            // A second long gap while the first is still held: rare, bounded by the capacity.
        }
        while self.end < frame {
            let at = (self.end % self.capacity_frames as u64) as usize * self.channels;
            self.samples[at..at + self.channels].fill(0.0);
            #[cfg(test)]
            self.writes.set(self.writes.get() + self.channels);
            self.end += 1;
        }
    }

    /// The index after the newest frame.
    pub(crate) fn end(&self) -> u64 {
        self.end
    }

    /// The oldest frame still held.
    pub(crate) fn oldest(&self) -> u64 {
        self.end
            .saturating_sub(self.capacity_frames as u64)
            .max(self.valid_from)
    }

    /// Frame `index`, which must lie in `oldest()..end()`.
    fn frame(&self, index: u64) -> &[f32] {
        if index < self.valid_from || (self.silent.0..self.silent.1).contains(&index) {
            return &self.silence;
        }
        let at = (index % self.capacity_frames as u64) as usize * self.channels;
        &self.samples[at..at + self.channels]
    }
}

/// A new capture's first blocks arrive at the source's old volume: the saved Gain is applied
/// on a worker after the capture lands (`app_inputs::poll_pending_input_connects`) and nothing
/// tells the capture when it has, so the held peak ignores this many tenths of a second.
const PEAK_SETTLE_TENTHS: u64 = 3;

/// How long a request for the level meter (`want_level_meter`) keeps it running, in seconds of
/// captured audio. The chart asks every frame it is drawn, so only a closed chart lets it lapse.
const METER_WANTED_SECONDS: u64 = 1;

/// See the module doc. Shared behind an `Arc` by the device's capture
/// thread (producer) and the track's tap (consumers); never holds a lock.
pub(crate) struct CaptureCore {
    pick: InputChannels,
    /// The rate captured blocks arrive at.
    sample_rate: u32,
    pub(crate) monitor: rt_handoff::SpscRing,
    pub(super) take: rt_handoff::SpscRing,
    /// The latest block's peak, for the Bus's Input gain knob's VU disc: a second reader beside
    /// the dialog, which drains `peak_hold`.
    peak: AtomicF32,
    /// The largest block peak since the GUI last took it (`take_peak_hold`):
    /// a frame at 60 Hz would see only the latest block's. Blocks inside
    /// [`PEAK_SETTLE_TENTHS`] of the capture's opening are left out.
    peak_hold: AtomicF32,
    /// The level chart's loudness meter over the picked channels, fed by the producer after
    /// the settling time (never contended: only `produce_monitor` locks it, with `try_lock`),
    /// and what it last read, for the GUI.
    meter: std::sync::Mutex<LevelMeter>,
    level_lufs: AtomicF32,
    level_dba: AtomicF32,
    /// Frames the meter is still wanted for: the GUI stores the full span each frame a chart
    /// is drawn (`want_level_meter`), the producer counts it down by the block's frames. At 0
    /// the meter does no work and the readings are silence.
    meter_wanted_frames: AtomicU64,
    /// Whether the producer last ran the meter (producer-only; atomic for `Sync`), to reset it
    /// when a request starts it again and to publish silence when it stops.
    meter_running: AtomicBool,
    /// Frames the meter has taken, to prove a gated meter does no work.
    #[cfg(test)]
    metered_frames: AtomicU64,
    /// Frames of the settling time still to pass (producer-only; atomic for `Sync`).
    settle_frames_left: AtomicU64,
    /// The device's: false once its capture thread ended.
    alive: Arc<AtomicBool>,
    /// Whether the audio thread is draining the monitor ring: set by a
    /// full pop, cleared while the track is muted. Monitor losses only
    /// count while it's set, so connecting, unmuting or a track the
    /// callback never visits doesn't read as a dropout.
    monitor_primed: AtomicBool,
    take_lost_frames: AtomicU64,
    take_loss_blocks: AtomicU64,
    monitor_overflows: AtomicU64,
    monitor_starved: AtomicU64,
    /// Audio-thread-only (`try_lock`, never contended): the monitor's rate
    /// control against clock drift (`monitor_rate`).
    monitor_reader: std::sync::Mutex<MonitorReader>,
    /// The device delivers inside the output callback, on the output's frame clock
    /// (`InputClock::output_clock`): the monitor needs no rate control and is exactly one
    /// block behind.
    output_clock: bool,
    /// The largest block the capture thread delivered, in frames: the
    /// monitor starts once this much is queued beyond its first block.
    largest_block: AtomicU64,
    /// The take window, written by `begin_take`/`end_take`: `take_gen`
    /// counts takes (0 = none yet), bumped after `take_start` is set.
    take_start: AtomicU64,
    take_stop: AtomicU64,
    take_gen: AtomicU64,
    /// The take generation the producer finished: every frame of the
    /// window is in the take ring.
    take_done_gen: AtomicU64,
    /// Producer-only (atomics just for `Sync`): the generation it is
    /// cutting, the next frame to copy, and frames of silence owed for
    /// audio that didn't fit the ring.
    take_seen_gen: AtomicU64,
    take_next: AtomicU64,
    take_owed: AtomicU64,
}

impl CaptureCore {
    pub(crate) fn new(pick: InputChannels, sample_rate: u32, alive: Arc<AtomicBool>) -> Self {
        let rate = sample_rate.max(1) as usize;
        Self::with_ring_samples(
            pick,
            sample_rate,
            alive,
            rate * MONITOR_RING_SECONDS * 2,
            rate * TAKE_RING_SECONDS * pick.count() as usize,
        )
    }

    /// `new` with explicit ring sizes, in samples; tests use small ones
    /// to overflow them.
    pub(crate) fn with_ring_samples(
        pick: InputChannels,
        sample_rate: u32,
        alive: Arc<AtomicBool>,
        monitor_samples: usize,
        take_samples: usize,
    ) -> Self {
        Self {
            pick,
            sample_rate: sample_rate.max(1),
            monitor: rt_handoff::SpscRing::new(monitor_samples),
            take: rt_handoff::SpscRing::new(take_samples),
            peak: AtomicF32::new(0.0),
            peak_hold: AtomicF32::new(0.0),
            meter: std::sync::Mutex::new(LevelMeter::new(
                pick.count() as usize,
                sample_rate.max(1),
            )),
            level_lufs: AtomicF32::new(f32::NEG_INFINITY),
            level_dba: AtomicF32::new(f32::NEG_INFINITY),
            meter_wanted_frames: AtomicU64::new(0),
            meter_running: AtomicBool::new(false),
            #[cfg(test)]
            metered_frames: AtomicU64::new(0),
            settle_frames_left: AtomicU64::new(sample_rate as u64 * PEAK_SETTLE_TENTHS / 10),
            alive,
            monitor_primed: AtomicBool::new(false),
            take_lost_frames: AtomicU64::new(0),
            take_loss_blocks: AtomicU64::new(0),
            monitor_overflows: AtomicU64::new(0),
            monitor_starved: AtomicU64::new(0),
            monitor_reader: std::sync::Mutex::new(MonitorReader::default()),
            output_clock: false,
            largest_block: AtomicU64::new(0),
            take_start: AtomicU64::new(NO_FRAME),
            take_stop: AtomicU64::new(NO_FRAME),
            take_gen: AtomicU64::new(0),
            take_done_gen: AtomicU64::new(0),
            take_seen_gen: AtomicU64::new(0),
            take_next: AtomicU64::new(0),
            take_owed: AtomicU64::new(0),
        }
    }

    /// A tap added to a device that has already captured `frames` frames: those count against
    /// the settling time, since only the device's own opening runs at the old volume (a
    /// channel pick changed on an open device is no new capture).
    pub(crate) fn settled_by(self, frames: u64) -> Self {
        let left = self.settle_frames_left.load(Ordering::Relaxed);
        self.settle_frames_left
            .store(left.saturating_sub(frames), Ordering::Relaxed);
        self
    }

    /// This tap's device is on the output's clock (see `output_clock`).
    pub(crate) fn on_output_clock(mut self) -> Self {
        self.output_clock = true;
        self
    }

    /// Producer (the capture thread): one captured block, `raw` holding
    /// `source_channels` interleaved channels, into the monitor ring and
    /// the held peak. Allocation-free: `buf` has room for the block.
    pub(crate) fn produce_monitor(&self, raw: &[f32], source_channels: usize, buf: &mut Vec<f32>) {
        buf.clear();
        let mut peak = 0.0f32;
        for frame in raw.chunks_exact(source_channels.max(1)) {
            let (l, r) = pick_frame(frame, self.pick);
            peak = peak.max(l.abs()).max(r.abs());
            buf.push(l);
            buf.push(r);
        }
        self.peak.set(peak);
        let settling = self.settle_frames_left.load(Ordering::Relaxed);
        if settling > 0 {
            let frames = (raw.len() / source_channels.max(1)) as u64;
            self.settle_frames_left
                .store(settling.saturating_sub(frames), Ordering::Relaxed);
        } else {
            self.peak_hold.fetch_max(peak);
            self.run_meter(buf);
        }
        self.largest_block
            .fetch_max((buf.len() / 2) as u64, Ordering::Relaxed);
        if push_whole_frames(&self.monitor, buf, 2) < buf.len() / 2
            && self.monitor_primed.load(Ordering::Relaxed)
        {
            self.monitor_overflows.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Producer: the level meter over this block, only while a chart asked for it within
    /// `METER_WANTED_SECONDS`. A lapsed request publishes silence once and stops all work; a
    /// new one starts from an emptied meter, so its 3 s window holds nothing from before.
    fn run_meter(&self, buf: &[f32]) {
        let frames = (buf.len() / 2) as u64;
        // A compare-exchange loop, so a request the GUI stores meanwhile is never overwritten.
        let mut left = self.meter_wanted_frames.load(Ordering::Relaxed);
        while let Err(now) = self.meter_wanted_frames.compare_exchange_weak(
            left,
            left.saturating_sub(frames),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            left = now;
        }
        let wanted = left > 0;
        let running = self.meter_running.load(Ordering::Relaxed);
        if !wanted {
            if running {
                self.meter_running.store(false, Ordering::Relaxed);
                self.level_lufs.set(f32::NEG_INFINITY);
                self.level_dba.set(f32::NEG_INFINITY);
            }
            return;
        }
        // A stereo `buf` of a mono pick holds the one channel twice: the meter reads
        // only the first, as BS.1770 reads a mono signal.
        if let Ok(mut meter) = self.meter.try_lock_ignore_poison() {
            if !running {
                meter.reset();
                self.meter_running.store(true, Ordering::Relaxed);
            }
            meter.push(buf, 2);
            self.level_lufs.set(meter.short_term_lufs());
            self.level_dba.set(meter.dba());
            #[cfg(test)]
            self.metered_frames.fetch_add(frames, Ordering::Relaxed);
        }
    }

    /// Producer: copies the take window's frames that `history` now holds
    /// into the take ring, in the pick's channel count. Take audio that
    /// doesn't fit is owed as silence and written as soon as the ring has
    /// room, ahead of anything captured later, so a stalled writer leaves
    /// a gap of silence in the take instead of shortening it (every later
    /// sound keeps its time); window frames already gone from the history
    /// are owed the same way. Cuts and pays at most `budget_frames` frames per call (owed
    /// silence included); the next call continues, and the take is complete once one finishes
    /// the window. Allocation-free.
    pub(crate) fn produce_take(
        &self,
        history: &History,
        scratch: &mut TakeScratch,
        budget_frames: u64,
    ) {
        let gen = self.take_gen.load(Ordering::Acquire);
        if gen == 0 || self.take_done_gen.load(Ordering::Relaxed) == gen {
            return;
        }
        if self.take_seen_gen.load(Ordering::Relaxed) != gen {
            // A new take owes nothing for the last one's losses.
            self.take_seen_gen.store(gen, Ordering::Relaxed);
            self.take_next
                .store(self.take_start.load(Ordering::Relaxed), Ordering::Relaxed);
            self.take_owed.store(0, Ordering::Relaxed);
        }
        let stop = self.take_stop.load(Ordering::Acquire);
        let channels = self.pick.count() as usize;
        let mut next = self.take_next.load(Ordering::Relaxed);
        let mut owed = self.take_owed.load(Ordering::Relaxed);
        let target = stop.min(history.end());
        let mut lost = 0;
        if next < target && next < history.oldest() {
            let gap = history.oldest().min(target) - next;
            owed += gap;
            lost += gap;
            next += gap;
        }
        let mut budget = budget_frames;
        while owed > 0 && budget > 0 {
            let n = owed
                .min(free_frames(&self.take, channels) as u64)
                .min((scratch.zeros.len() / channels.max(1)) as u64)
                .min(budget);
            if n == 0 {
                break;
            }
            self.take.push(&scratch.zeros[..n as usize * channels]);
            owed -= n;
            budget -= n;
        }
        while next < target && budget > 0 {
            let frames = (target - next).min(TAKE_CHUNK_FRAMES as u64).min(budget);
            scratch.take_buf.clear();
            for index in next..next + frames {
                let (l, r) = pick_frame(history.frame(index), self.pick);
                scratch.take_buf.push(l);
                if channels == 2 {
                    scratch.take_buf.push(r);
                }
            }
            lost += feed_take(
                &self.take,
                &scratch.take_buf,
                channels,
                &scratch.zeros,
                &mut owed,
            );
            next += frames;
            budget -= frames;
        }
        self.take_next.store(next, Ordering::Relaxed);
        self.take_owed.store(owed, Ordering::Relaxed);
        if lost > 0 {
            self.take_lost_frames.fetch_add(lost, Ordering::Relaxed);
            self.take_loss_blocks.fetch_add(1, Ordering::Relaxed);
        }
        if next >= stop && owed == 0 {
            self.take_done_gen.store(gen, Ordering::Release);
        }
    }

    /// GUI: starts a take at device frame `start_frame`, open-ended. Only
    /// while no take writer drains the ring (see `InputCapture::begin_take`).
    pub(crate) fn begin_take(&self, start_frame: u64) {
        self.take_stop.store(NO_FRAME, Ordering::Relaxed);
        self.take_start.store(start_frame, Ordering::Relaxed);
        self.take_gen.fetch_add(1, Ordering::Release);
    }

    /// GUI: ends the running take before device frame `stop_frame`.
    pub(crate) fn end_take(&self, stop_frame: u64) {
        self.take_stop.store(stop_frame, Ordering::Release);
    }

    /// Whether every frame of the latest take's window is in the ring.
    pub(crate) fn take_complete(&self) -> bool {
        let gen = self.take_gen.load(Ordering::Acquire);
        gen != 0 && self.take_done_gen.load(Ordering::Acquire) == gen
    }

    /// The monitor pop, with the backlog cap: whatever queued beyond
    /// `MONITOR_MAX_BACKLOG_FRAMES` plus this block is dropped first, so
    /// the monitor stays close behind the input however long the
    /// consumer was away. Read at a rate that follows the input's clock
    /// (`monitor_rate`), so a drifting device neither overflows nor runs
    /// dry. A skip or a short pop counts once the monitor runs
    /// (`monitor_primed`). Wait-free, like the pop itself.
    pub(crate) fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        let wanted = out.len() / 2;
        let primed = self.monitor_primed.load(Ordering::Relaxed);
        if self.output_clock {
            return self.pop_output_clock_monitor(out, wanted, primed);
        }
        let Ok(mut reader) = self.monitor_reader.try_lock_ignore_poison() else {
            return 0;
        };
        let max_queued = MONITOR_MAX_BACKLOG_FRAMES * 2 + wanted * 2;
        let queued = self.monitor.queued();
        if queued > max_queued {
            self.monitor.discard(queued - max_queued);
            reader.reset();
            if primed {
                self.monitor_overflows.fetch_add(1, Ordering::Relaxed);
            }
        }
        let margin = self.largest_block.load(Ordering::Relaxed) as usize;
        let popped = reader.read(
            &self.monitor,
            &mut out[..wanted * 2],
            self.sample_rate,
            margin,
        );
        if popped == wanted {
            self.monitor_primed.store(true, Ordering::Relaxed);
        } else {
            // Ran dry: start over with the margin again.
            reader.reset();
            if primed && self.alive.load(Ordering::Relaxed) {
                self.monitor_starved.fetch_add(1, Ordering::Relaxed);
            }
        }
        popped
    }

    /// The monitor pop of a device on the output's clock: the input block arrives in the
    /// same callback, so the newest `wanted` frames are the block to play. Nothing steers a
    /// leftover block back out (a skipped pop, a muted or frozen track), so everything older
    /// is dropped, or it would stay as latency for good. A drop of more than one block is a
    /// real loss; a routine one-block skip is not counted.
    fn pop_output_clock_monitor(&self, out: &mut [f32], wanted: usize, primed: bool) -> usize {
        let block = wanted * 2;
        let queued = self.monitor.queued();
        if queued > block {
            let drop = queued - block;
            self.monitor.discard(drop);
            if drop > block && primed {
                self.monitor_overflows.fetch_add(1, Ordering::Relaxed);
            }
        }
        let popped = self.monitor.pop(&mut out[..block]) / 2;
        if popped == wanted {
            self.monitor_primed.store(true, Ordering::Relaxed);
        } else if primed && self.alive.load(Ordering::Relaxed) {
            self.monitor_starved.fetch_add(1, Ordering::Relaxed);
        }
        popped
    }

    pub(crate) fn discard_monitor(&self) {
        self.monitor.discard(self.monitor.queued());
        if let Ok(mut reader) = self.monitor_reader.try_lock_ignore_poison() {
            reader.reset();
        }
        self.monitor_primed.store(false, Ordering::Relaxed);
    }

    /// The monitor's current read rate (`monitor_rate`).
    #[cfg(test)]
    pub(crate) fn monitor_ratio(&self) -> f64 {
        use crate::lock::LockIgnorePoison;
        self.monitor_reader.lock_ignore_poison().ratio()
    }

    pub(crate) fn pop_take(&self, out: &mut [f32]) -> usize {
        self.take.pop(out)
    }

    pub(crate) fn clear_take(&self) {
        self.take.discard(self.take.queued());
    }

    pub(crate) fn peak(&self) -> f32 {
        self.peak.get()
    }

    /// The largest block peak since the last call.
    pub(crate) fn take_peak_hold(&self) -> f32 {
        self.peak_hold.swap(0.0)
    }

    /// GUI: a Level chart for this capture is being drawn; the meter runs for the next
    /// `METER_WANTED_SECONDS` of audio. One atomic store, no lock.
    pub(crate) fn want_level_meter(&self) {
        self.meter_wanted_frames.store(
            self.sample_rate as u64 * METER_WANTED_SECONDS,
            Ordering::Relaxed,
        );
    }

    /// Short-term loudness (3 s) of the picked channels, in LUFS.
    pub(crate) fn level_lufs(&self) -> f32 {
        self.level_lufs.get()
    }

    /// The picked channels' A-weighted level over 400 ms, in dB.
    pub(crate) fn level_dba(&self) -> f32 {
        self.level_dba.get()
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(crate) fn losses(&self) -> InputLosses {
        InputLosses {
            take_lost_frames: self.take_lost_frames.load(Ordering::Relaxed),
            take_loss_blocks: self.take_loss_blocks.load(Ordering::Relaxed),
            monitor_overflows: self.monitor_overflows.load(Ordering::Relaxed),
            monitor_starved: self.monitor_starved.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

/// The capture thread's take buffers, shared by all of a device's taps:
/// one chunk in up to two channels, and a chunk of silence.
pub(crate) struct TakeScratch {
    take_buf: Vec<f32>,
    zeros: Vec<f32>,
}

impl Default for TakeScratch {
    fn default() -> Self {
        Self {
            take_buf: Vec::with_capacity(TAKE_CHUNK_FRAMES * 2),
            zeros: vec![0.0; TAKE_CHUNK_FRAMES * 2],
        }
    }
}

/// One captured frame's picked channel(s), de-interleaved from the raw
/// source-channel-count frame `raw`.
fn pick_frame(raw: &[f32], pick: InputChannels) -> (f32, f32) {
    match pick {
        InputChannels::Mono(ch) => {
            let v = raw.get(ch as usize).copied().unwrap_or(0.0);
            (v, v)
        }
        InputChannels::Stereo(l, r) => (
            raw.get(l as usize).copied().unwrap_or(0.0),
            raw.get(r as usize).copied().unwrap_or(0.0),
        ),
    }
}

/// Whole frames the producer can still push into `ring`. Exact or low:
/// the consumer can only make more room meanwhile.
fn free_frames(ring: &rt_handoff::SpscRing, channels: usize) -> usize {
    (ring.capacity() - ring.queued()) / channels
}

/// Pushes as many whole frames of `samples` as fit, never half a frame
/// (which would swap the channels of everything after it); returns the
/// frames pushed.
fn push_whole_frames(ring: &rt_handoff::SpscRing, samples: &[f32], channels: usize) -> usize {
    let frames = (samples.len() / channels).min(free_frames(ring, channels));
    ring.push(&samples[..frames * channels]) / channels
}

/// The take side of `CaptureCore::produce_take`: first pays `owed` frames
/// of silence from `zeros`, then pushes `block` -- or, while silence is
/// still owed or the ring is full, adds what doesn't fit to the debt.
/// Returns the frames of `block` lost (to be replaced by silence).
pub(super) fn feed_take(
    ring: &rt_handoff::SpscRing,
    block: &[f32],
    channels: usize,
    zeros: &[f32],
    owed: &mut u64,
) -> u64 {
    let channels = channels.max(1);
    let zero_frames = zeros.len() / channels;
    while *owed > 0 {
        let n = (*owed)
            .min(free_frames(ring, channels) as u64)
            .min(zero_frames as u64) as usize;
        if n == 0 {
            break;
        }
        ring.push(&zeros[..n * channels]);
        *owed -= n as u64;
    }
    let frames = block.len() / channels;
    if *owed > 0 {
        *owed += frames as u64;
        return frames as u64;
    }
    let lost = (frames - push_whole_frames(ring, block, channels)) as u64;
    *owed += lost;
    lost
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 480;

    fn alive() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(true))
    }

    /// A mono block whose samples count up from `first`, so a pop shows
    /// where in the stream it came from.
    fn block(first: usize) -> Vec<f32> {
        (first..first + BLOCK).map(|i| (i + 1) as f32).collect()
    }

    fn drain_take(core: &CaptureCore) -> Vec<f32> {
        let mut out = vec![0.0; core.take.capacity()];
        let n = core.take.pop(&mut out);
        out.truncate(n);
        out
    }

    /// The device side of one tap, without a device: appends `raw` to the
    /// history and runs both producer halves, as the capture thread does.
    struct Producer {
        history: History,
        monitor_buf: Vec<f32>,
        scratch: TakeScratch,
    }

    impl Producer {
        fn new(history_frames: usize) -> Self {
            Self {
                history: History::new_at(1, history_frames, 0),
                monitor_buf: Vec::with_capacity(BLOCK * 2),
                scratch: TakeScratch::default(),
            }
        }

        fn produce(&mut self, core: &CaptureCore, raw: &[f32]) {
            self.history.append(raw);
            core.produce_monitor(raw, 1, &mut self.monitor_buf);
            core.produce_take(&self.history, &mut self.scratch, u64::MAX);
        }
    }

    #[test]
    fn take_peak_hold_returns_the_max_since_the_last_call_and_clears() {
        // A rate of 1 Hz has no settling time.
        let core = CaptureCore::with_ring_samples(InputChannels::Mono(0), 1, alive(), 4096, 4096);
        let mut buf = Vec::with_capacity(16);
        core.produce_monitor(&[0.2, -0.5, 0.1], 1, &mut buf);
        core.produce_monitor(&[0.05], 1, &mut buf);
        assert_eq!(core.peak(), 0.05, "the live peak is the latest block's");
        assert_eq!(core.take_peak_hold(), 0.5);
        assert_eq!(core.take_peak_hold(), 0.0);
    }

    /// `blocks` blocks of `BLOCK` frames of a 997 Hz sine at `amplitude` through `core`, the
    /// source having `channels` identical channels, a chart asking for the meter before each.
    fn play_tone(core: &CaptureCore, amplitude: f32, channels: usize, blocks: usize) {
        play_tone_asking(core, amplitude, channels, blocks, true);
    }

    /// As [`play_tone`], with `asking` false no chart is drawn: the meter is not wanted.
    fn play_tone_asking(
        core: &CaptureCore,
        amplitude: f32,
        channels: usize,
        blocks: usize,
        asking: bool,
    ) {
        let mut buf = Vec::with_capacity(BLOCK * 2);
        for b in 0..blocks {
            let raw: Vec<f32> = (b * BLOCK..(b + 1) * BLOCK)
                .flat_map(|n| {
                    let s = amplitude
                        * (2.0 * std::f64::consts::PI * 997.0 * n as f64 / 48_000.0).sin() as f32;
                    std::iter::repeat_n(s, channels)
                })
                .collect();
            if asking {
                core.want_level_meter();
            }
            core.produce_monitor(&raw, channels, &mut buf);
        }
    }

    fn metered(core: &CaptureCore) -> u64 {
        core.metered_frames.load(Ordering::Relaxed)
    }

    #[test]
    fn the_capture_meter_runs_only_while_wanted() {
        let core = CaptureCore::new(InputChannels::Stereo(0, 1), 48_000, alive());
        // 1 s of loud audio past the 0.3 s settling time, nobody asking: no work, silence.
        play_tone_asking(&core, 0.5, 2, 100, false);
        assert_eq!(metered(&core), 0, "the meter took no frame");
        assert_eq!(core.level_lufs(), f32::NEG_INFINITY);
        assert_eq!(core.level_dba(), f32::NEG_INFINITY);
        // The peak is not gated.
        assert!(core.peak() > 0.4 && core.take_peak_hold() > 0.4);
        play_tone(&core, 0.5, 2, 100);
        assert!(metered(&core) > 0 && core.level_lufs().is_finite());
    }

    #[test]
    fn a_fresh_request_starts_the_meter_from_an_empty_window() {
        let core = CaptureCore::new(InputChannels::Stereo(0, 1), 48_000, alive());
        play_tone(&core, 0.5, 2, 400);
        assert!(core.level_lufs() > -12.0, "loud: {}", core.level_lufs());
        // The request lapses while the sound goes on: silence is published.
        play_tone_asking(&core, 0.5, 2, 150, false);
        assert_eq!(core.level_lufs(), f32::NEG_INFINITY);
        // Asking again over silence reads silence, not the 3 s window of the loud audio.
        let silence = vec![0.0f32; BLOCK * 2];
        let mut buf = Vec::with_capacity(BLOCK * 2);
        for _ in 0..50 {
            core.want_level_meter();
            core.produce_monitor(&silence, 2, &mut buf);
        }
        assert_eq!(core.level_lufs(), f32::NEG_INFINITY);
        assert_eq!(core.level_dba(), f32::NEG_INFINITY);
    }

    #[test]
    fn the_request_expires_after_about_a_second() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        play_tone(&core, 0.3, 1, 100);
        core.want_level_meter();
        let before = metered(&core);
        play_tone_asking(&core, 0.3, 1, 150, false);
        let after = metered(&core) - before;
        // One request carries 1 s of audio, 48 000 frames, and not a block more.
        assert!(
            (48_000 - BLOCK as u64..=48_000).contains(&after),
            "metered {after} frames after one request"
        );
    }

    #[test]
    fn the_capture_reads_a_known_tone_as_loudness_and_a_weighted_level() {
        // 5 s of a 997 Hz sine at amplitude 0.1: a mono signal reads 20 log10(0.1) - 3.01 =
        // -23.01 dB(A) (A-weighting is 0 dB there) and -23.0 LUFS (BS.1770's K gain of
        // +0.691 cancels its offset); a stereo pick of two equal channels is 3 dB louder in
        // LUFS (the channels add) and, as the mean of the channels, the same in dB(A).
        let mono = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        play_tone(&mono, 0.1, 1, 500);
        assert!(
            (mono.level_lufs() - -23.0).abs() < 0.2,
            "{}",
            mono.level_lufs()
        );
        assert!(
            (mono.level_dba() - -23.01).abs() < 0.2,
            "{}",
            mono.level_dba()
        );
        let stereo = CaptureCore::new(InputChannels::Stereo(0, 1), 48_000, alive());
        play_tone(&stereo, 0.1, 2, 500);
        assert!(
            (stereo.level_lufs() - -20.0).abs() < 0.2,
            "{}",
            stereo.level_lufs()
        );
        assert!(
            (stereo.level_dba() - -23.01).abs() < 0.2,
            "{}",
            stereo.level_dba()
        );
    }

    #[test]
    fn the_capture_meter_waits_out_the_settling_time_and_starts_silent() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        assert_eq!(core.level_lufs(), f32::NEG_INFINITY);
        assert_eq!(core.level_dba(), f32::NEG_INFINITY);
        // 0.3 s of old-volume blocks (30 of 480 frames at 48 kHz is 0.3 s): not metered.
        play_tone(&core, 0.5, 1, 30);
        assert_eq!(core.level_lufs(), f32::NEG_INFINITY);
        assert_eq!(core.level_dba(), f32::NEG_INFINITY);
    }

    #[test]
    fn the_capture_meter_allocates_nothing() {
        let core = CaptureCore::new(InputChannels::Stereo(0, 1), 48_000, alive());
        play_tone(&core, 0.2, 2, 60);
        let raw = vec![0.2f32; BLOCK * 2];
        let mut buf = Vec::with_capacity(BLOCK * 2);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        // Requests lapse and return, so the reset and the silence publish run in the count.
        for i in 0..600 {
            if i % 300 == 0 {
                core.want_level_meter();
            }
            core.produce_monitor(&raw, 2, &mut buf);
        }
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        assert_eq!(before, after);
    }

    #[test]
    fn a_new_captures_first_blocks_stay_out_of_the_held_peak() {
        let core =
            CaptureCore::with_ring_samples(InputChannels::Mono(0), 1000, alive(), 4096, 4096);
        let mut buf = Vec::with_capacity(512);
        // 300 ms at 1 kHz is 300 frames: the first block of 200 and the second of 200 (which
        // ends past it) are the old volume's; the third counts.
        core.produce_monitor(&[1.0; 200], 1, &mut buf);
        core.produce_monitor(&[1.0; 200], 1, &mut buf);
        assert_eq!(core.take_peak_hold(), 0.0, "still at the old system volume");
        core.produce_monitor(&[0.8; 10], 1, &mut buf);
        assert_eq!(core.take_peak_hold(), 0.8, "settled");
        assert_eq!(core.peak(), 0.8, "the live peak was never held back");
    }

    /// A writer that stalls long enough to overflow the take ring: the
    /// take comes out exactly as long as what was captured, the lost part
    /// silent, and everything after it at its own time.
    #[test]
    fn a_stalled_writer_leaves_silence_not_a_shorter_take() {
        let pick = InputChannels::Mono(0);
        // Room for 3 blocks.
        let core = CaptureCore::with_ring_samples(pick, 48_000, alive(), 4096, BLOCK * 3 + 1);
        let mut producer = Producer::new(BLOCK * 4);
        core.begin_take(0);
        let mut taken = Vec::new();
        // 5 blocks while nobody drains: blocks 3 and 4 don't fit.
        for b in 0..5 {
            producer.produce(&core, &block(b * BLOCK));
        }
        assert_eq!(core.losses().take_lost_frames, (BLOCK * 2) as u64);
        assert_eq!(core.losses().take_loss_blocks, 2);
        // The writer catches up a little: room for 2 blocks. Block 5
        // arrives while silence for 3 and 4 is still owed (it fills the
        // room), so it's lost too.
        let mut out = vec![0.0; BLOCK * 2];
        let n = core.take.pop(&mut out);
        taken.extend_from_slice(&out[..n]);
        producer.produce(&core, &block(5 * BLOCK));
        assert_eq!(core.losses().take_lost_frames, (BLOCK * 3) as u64);
        // The writer catches up fully; later blocks arrive normally.
        for b in 6..9 {
            taken.extend(drain_take(&core));
            producer.produce(&core, &block(b * BLOCK));
        }
        taken.extend(drain_take(&core));
        assert_eq!(taken.len(), BLOCK * 9, "every captured frame has a place");
        assert!(taken[..BLOCK * 3]
            .iter()
            .enumerate()
            .all(|(i, &s)| s == (i + 1) as f32));
        assert!(taken[BLOCK * 3..BLOCK * 6].iter().all(|&s| s == 0.0));
        assert!(taken[BLOCK * 6..]
            .iter()
            .enumerate()
            .all(|(i, &s)| s == (BLOCK * 6 + i + 1) as f32));
        assert_eq!(core.losses().take_lost_frames, (BLOCK * 3) as u64);
    }

    /// Silence owed by one take is never written into the next.
    #[test]
    fn a_new_take_owes_no_silence_for_the_last() {
        let pick = InputChannels::Mono(0);
        let core = CaptureCore::with_ring_samples(pick, 48_000, alive(), 4096, BLOCK + 1);
        let mut producer = Producer::new(BLOCK * 8);
        core.begin_take(0);
        producer.produce(&core, &block(0));
        producer.produce(&core, &block(BLOCK));
        core.end_take(2 * BLOCK as u64);
        producer.produce(&core, &block(2 * BLOCK));
        assert!(!core.take_complete(), "silence still owed");
        core.clear_take();
        core.begin_take(3 * BLOCK as u64);
        producer.produce(&core, &block(3 * BLOCK));
        let taken = drain_take(&core);
        assert_eq!(taken.len(), BLOCK);
        assert_eq!(taken[0], (3 * BLOCK + 1) as f32);
    }

    /// A take window cuts exactly its frames, whether its edges fall in a
    /// block captured long ago (from the history), mid-block, or in a
    /// block not captured yet.
    #[test]
    fn a_take_window_cuts_exactly_its_frames() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        let mut producer = Producer::new(BLOCK * 8);
        for b in 0..3 {
            producer.produce(&core, &block(b * BLOCK));
        }
        // Started on a frame captured two blocks ago, stopping mid-way
        // through a block still to come.
        core.begin_take(BLOCK as u64 + 7);
        core.end_take(4 * BLOCK as u64 + 100);
        producer.produce(&core, &block(3 * BLOCK));
        assert!(!core.take_complete());
        producer.produce(&core, &block(4 * BLOCK));
        assert!(core.take_complete());
        producer.produce(&core, &block(5 * BLOCK));
        let taken = drain_take(&core);
        let expected: Vec<f32> = (BLOCK + 7..4 * BLOCK + 100)
            .map(|i| (i + 1) as f32)
            .collect();
        assert_eq!(taken, expected);
    }

    /// A window that starts before the history's oldest frame: the frames
    /// already gone are silence, counted as lost, and the take keeps its
    /// timing.
    #[test]
    fn a_start_older_than_the_history_is_silence_and_counted() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        let mut producer = Producer::new(BLOCK);
        for b in 0..3 {
            producer.produce(&core, &block(b * BLOCK));
        }
        core.begin_take(BLOCK as u64);
        core.end_take(4 * BLOCK as u64);
        producer.produce(&core, &block(3 * BLOCK));
        let taken = drain_take(&core);
        assert_eq!(taken.len(), 3 * BLOCK);
        assert!(taken[..2 * BLOCK].iter().all(|&s| s == 0.0));
        assert_eq!(taken[2 * BLOCK], (3 * BLOCK + 1) as f32);
        assert_eq!(core.losses().take_lost_frames, 2 * BLOCK as u64);
        assert!(core.take_complete());
    }

    /// A stereo take ring with an odd number of free samples still only
    /// takes whole frames, so left stays left.
    #[test]
    fn a_full_stereo_ring_never_takes_half_a_frame() {
        let ring = rt_handoff::SpscRing::new(6); // 5 usable samples
        let zeros = vec![0.0; 8];
        let mut owed = 0;
        let lost = feed_take(&ring, &[1.0, 2.0, 1.0, 2.0, 1.0, 2.0], 2, &zeros, &mut owed);
        assert_eq!(lost, 1);
        assert_eq!(ring.queued(), 4);
        assert_eq!(owed, 1);
    }

    #[test]
    fn a_monitor_pop_drops_everything_older_than_the_backlog_cap() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        // Half a second nobody drained, stamped so the pop's contents show
        // where in the stream it came from.
        let stale: Vec<f32> = (0..48_000).map(|i| i as f32).collect();
        assert_eq!(core.monitor.push(&stale), stale.len());
        let mut out = vec![0.0f32; 512 * 2];
        assert_eq!(core.pop_monitor_stereo(&mut out), 512);
        let expected_first = (stale.len() - MONITOR_MAX_BACKLOG_FRAMES * 2 - out.len()) as f32;
        assert_eq!(out[0], expected_first, "the oldest samples were skipped");
        assert!(core.monitor.queued() <= MONITOR_MAX_BACKLOG_FRAMES * 2);
        // Not running yet when it skipped: no loss counted.
        assert_eq!(core.losses(), InputLosses::default());
    }

    #[test]
    fn a_monitor_pop_within_the_cap_drops_nothing() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        let fresh: Vec<f32> = (0..1024).map(|i| i as f32).collect();
        core.monitor.push(&fresh);
        let mut out = vec![0.0f32; 512 * 2];
        assert_eq!(core.pop_monitor_stereo(&mut out), 512);
        assert_eq!(out[0], 0.0);
        assert_eq!(core.monitor.queued(), 0);
    }

    /// Once the monitor runs, a short pop is a starved block and a full
    /// ring an overflow; muting (discarding) stops both from counting.
    #[test]
    fn monitor_losses_count_only_while_the_monitor_runs() {
        let pick = InputChannels::Mono(0);
        let core = CaptureCore::with_ring_samples(pick, 48_000, alive(), BLOCK * 2 * 2 + 1, 16);
        let mut producer = Producer::new(BLOCK);
        let mut out = vec![0.0; BLOCK * 2];
        // Connecting: nothing queued yet, not counted; it starts once a
        // block more than it reads is there.
        assert_eq!(core.pop_monitor_stereo(&mut out), 0);
        producer.produce(&core, &block(0));
        assert_eq!(core.pop_monitor_stereo(&mut out), 0);
        producer.produce(&core, &block(BLOCK));
        assert_eq!(core.pop_monitor_stereo(&mut out), BLOCK);
        assert_eq!(core.pop_monitor_stereo(&mut out), BLOCK);
        assert_eq!(core.losses(), InputLosses::default());
        // Running: the input fell behind.
        assert_eq!(core.pop_monitor_stereo(&mut out), 0);
        assert_eq!(core.losses().monitor_starved, 1);
        // The consumer went away while 3 blocks came in (room for 2).
        for b in 1..4 {
            producer.produce(&core, &block(b * BLOCK));
        }
        assert_eq!(core.losses().monitor_overflows, 1);
        // Muted: drained every block and nothing counts.
        core.discard_monitor();
        for b in 4..8 {
            producer.produce(&core, &block(b * BLOCK));
            core.discard_monitor();
        }
        let before = core.losses();
        // Unmuting: the monitor starts over, waiting for its margin.
        producer.produce(&core, &block(8 * BLOCK));
        let mut wide = vec![0.0; BLOCK * 4];
        assert_eq!(core.pop_monitor_stereo(&mut wide), 0);
        assert_eq!(core.losses(), before);
    }

    /// Pops one block of `BLOCK` frames; the mono samples come out duplicated on both sides.
    fn pop_block(core: &CaptureCore) -> (usize, Vec<f32>) {
        let mut out = vec![0.0; BLOCK * 2];
        (core.pop_monitor_stereo(&mut out), out)
    }

    /// On the output's clock the monitor is one block behind: block N fed, block N out, with no
    /// margin to wait for and no rate control.
    #[test]
    fn an_output_clock_monitor_returns_input_frame_n_as_output_frame_n() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive()).on_output_clock();
        let mut producer = Producer::new(BLOCK);
        for b in 0..20 {
            let fed = block(b * BLOCK);
            producer.produce(&core, &fed);
            let (popped, out) = pop_block(&core);
            assert_eq!(popped, BLOCK, "block {b}");
            let left: Vec<f32> = out.iter().step_by(2).copied().collect();
            assert_eq!(left, fed, "block {b}");
        }
        assert_eq!(core.losses(), InputLosses::default());
    }

    /// A pop that did not run (a caught panic, a missed track lock) leaves a block queued;
    /// nothing would steer it out, so the next pop skips to the newest block.
    #[test]
    fn a_skipped_pop_does_not_leave_the_output_clock_monitor_late() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive()).on_output_clock();
        let mut producer = Producer::new(BLOCK);
        let (first, second) = (block(0), block(BLOCK));
        producer.produce(&core, &first);
        let (popped, _) = pop_block(&core);
        assert_eq!(popped, BLOCK);
        producer.produce(&core, &first);
        producer.produce(&core, &second);
        let (popped, out) = pop_block(&core);
        assert_eq!(popped, BLOCK);
        assert_eq!(out[0], second[0], "the second block, not the first");
        assert_eq!(core.monitor.queued(), 0);
        assert_eq!(
            core.losses(),
            InputLosses::default(),
            "one block is routine"
        );
        // Three blocks behind is a loss, once the monitor runs.
        for b in 0..3 {
            producer.produce(&core, &block(b * BLOCK));
        }
        let (_, out) = pop_block(&core);
        assert_eq!(out[0], block(2 * BLOCK)[0]);
        assert_eq!(core.losses().monitor_overflows, 1);
    }

    /// A device on its own clock keeps the margin: a block alone is not popped yet.
    #[test]
    fn an_own_clock_monitor_is_unchanged() {
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
        let mut producer = Producer::new(BLOCK);
        producer.produce(&core, &block(0));
        assert_eq!(pop_block(&core).0, 0, "waits for its margin");
        producer.produce(&core, &block(BLOCK));
        assert_eq!(pop_block(&core).0, BLOCK);
    }

    /// 16 taps on one 2-channel history, a take started 3 s back: every call cuts at most
    /// the budget, and what the rings hold at the end is what one uncapped call cuts.
    #[test]
    fn a_three_second_late_start_on_sixteen_taps_never_exceeds_the_budget_and_is_bit_identical_to_an_uncapped_cut(
    ) {
        let frames = 3 * 48_000usize;
        let mut history = History::new_at(2, frames, 0);
        let raw: Vec<f32> = (0..frames * 2).map(|i| (i + 1) as f32).collect();
        history.append(&raw);
        let pick_of = |i: usize| {
            if i.is_multiple_of(2) {
                InputChannels::Mono((i / 2 % 2) as u8)
            } else {
                InputChannels::Stereo(0, 1)
            }
        };
        let mut scratch = TakeScratch::default();
        let budget = take_budget(128);
        for i in 0..16 {
            let capped = CaptureCore::new(pick_of(i), 48_000, alive());
            let uncapped = CaptureCore::new(pick_of(i), 48_000, alive());
            for core in [&capped, &uncapped] {
                core.begin_take(0);
                core.end_take(frames as u64);
            }
            uncapped.produce_take(&history, &mut scratch, u64::MAX);
            assert!(uncapped.take_complete());
            let channels = pick_of(i).count() as usize;
            let mut calls = 0;
            let mut previous = 0;
            while !capped.take_complete() {
                capped.produce_take(&history, &mut scratch, budget);
                let queued = capped.take.queued();
                assert!(
                    (queued - previous) as u64 <= budget * channels as u64,
                    "a call cut {} frames, budget {budget}",
                    (queued - previous) / channels
                );
                previous = queued;
                calls += 1;
                assert!(calls < 1000);
            }
            assert!(calls > 1, "a 3 s cut takes several budgeted calls");
            assert_eq!(drain_take(&capped), drain_take(&uncapped));
        }
    }

    /// A late start older than the history is owed as silence; the payment is budgeted too.
    #[test]
    fn owed_silence_is_paid_within_the_budget_and_matches_an_uncapped_cut() {
        let mut history = History::new_at(1, BLOCK, 0);
        for b in 0..3 {
            history.append(&block(b * BLOCK));
        }
        let mut scratch = TakeScratch::default();
        let mut run = |budget: u64| {
            let core = CaptureCore::new(InputChannels::Mono(0), 48_000, alive());
            core.begin_take(0);
            core.end_take(3 * BLOCK as u64);
            let mut previous = 0;
            while !core.take_complete() {
                core.produce_take(&history, &mut scratch, budget);
                assert!(core.take.queued() - previous <= budget as usize);
                previous = core.take.queued();
            }
            (drain_take(&core), core.losses())
        };
        let capped = run(100);
        assert_eq!(capped, run(u64::MAX));
    }

    #[test]
    fn the_first_feed_and_a_huge_gap_touch_only_o_block_samples() {
        let mut history = History::new_at(2, 240_000, 1_000_000);
        history.fill_to(1_000_000 + 64);
        assert_eq!(
            history.writes.get(),
            64 * 2,
            "the first feed clears its own gap"
        );
        history.fill_to(1_000_000 + 64 + 50_000_000);
        history.fill_to(1_000_000 + 64 + 50_000_000 + 100_000);
        assert_eq!(history.writes.get(), 64 * 2, "long gaps write nothing");
        history.fill_to(history.end() + 3000);
        assert_eq!(history.writes.get(), (64 + 3000) * 2);
    }

    #[test]
    fn a_watermarked_range_reads_as_silence() {
        let mut history = History::new_at(1, 1000, 0);
        history.append(&vec![7.0; 1000]);
        history.fill_to(1000 + 10_000);
        assert_eq!(history.oldest(), 11_000);
        assert_eq!(history.frame(10_999), &[0.0]);
        let mut long = History::new_at(1, 20_000, 0);
        long.append(&vec![7.0; 100]);
        long.fill_to(100 + 8000);
        long.append(&[9.0]);
        assert_eq!(long.frame(99), &[7.0]);
        assert_eq!(long.frame(4000), &[0.0]);
        assert_eq!(long.frame(8100), &[9.0]);
        assert_eq!(long.oldest(), 0);
    }
}
