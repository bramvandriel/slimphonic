//! `CaptureCore`: the backend-agnostic half of a live input -- the two
//! rings `mix_callback` (monitor) and `take_writer.rs` (take) drain, the
//! readouts, and the loss counters -- plus `produce`, which turns one
//! captured block into ring pushes. A backend's capture thread reads
//! blocks and hands each to `produce` (`audio_backend/cpal_pulse/
//! pulse_input.rs`); tests do the same with scripted blocks, so overflows
//! and stalls are tested without a sound server.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::{InputCapture, InputChannels, InputLosses};
use crate::atomic_value::AtomicF32;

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
pub(super) const MONITOR_MAX_BACKLOG_FRAMES: usize = 2048;

/// See the module doc. Shared behind an `Arc` by the capture thread
/// (producer) and the capture's owner; never holds a lock.
pub(crate) struct CaptureCore {
    pick: InputChannels,
    /// The rate captured blocks arrive at.
    sample_rate: u32,
    pub(super) monitor: rt_handoff::SpscRing,
    pub(super) take: rt_handoff::SpscRing,
    peak: AtomicF32,
    latency_frames: AtomicU32,
    recording: AtomicBool,
    pub(crate) stop: AtomicBool,
    pub(crate) alive: AtomicBool,
    /// Whether the audio thread is draining the monitor ring: set by a
    /// full pop, cleared while the track is muted. Monitor losses only
    /// count while it's set, so connecting, unmuting or a track the
    /// callback never visits doesn't read as a dropout.
    monitor_primed: AtomicBool,
    take_lost_frames: AtomicU64,
    take_loss_blocks: AtomicU64,
    monitor_overflows: AtomicU64,
    monitor_starved: AtomicU64,
}

impl CaptureCore {
    pub(crate) fn new(pick: InputChannels, sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as usize;
        Self::with_ring_samples(
            pick,
            sample_rate,
            rate * MONITOR_RING_SECONDS * 2,
            rate * TAKE_RING_SECONDS * pick.count() as usize,
        )
    }

    /// `new` with explicit ring sizes, in samples; tests use small ones
    /// to overflow them.
    pub(crate) fn with_ring_samples(
        pick: InputChannels,
        sample_rate: u32,
        monitor_samples: usize,
        take_samples: usize,
    ) -> Self {
        Self {
            pick,
            sample_rate: sample_rate.max(1),
            monitor: rt_handoff::SpscRing::new(monitor_samples),
            take: rt_handoff::SpscRing::new(take_samples),
            peak: AtomicF32::new(0.0),
            latency_frames: AtomicU32::new(0),
            recording: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            monitor_primed: AtomicBool::new(false),
            take_lost_frames: AtomicU64::new(0),
            take_loss_blocks: AtomicU64::new(0),
            monitor_overflows: AtomicU64::new(0),
            monitor_starved: AtomicU64::new(0),
        }
    }

    pub(crate) fn pick(&self) -> InputChannels {
        self.pick
    }

    pub(crate) fn set_latency_frames(&self, frames: u32) {
        self.latency_frames.store(frames, Ordering::Relaxed);
    }

    /// Producer (the capture thread): one captured block, `raw` holding
    /// `source_channels` interleaved channels, into the monitor ring and,
    /// while recording, the take ring. Take audio that doesn't fit is
    /// owed as silence and written as soon as the ring has room, ahead of
    /// anything captured later, so a stalled writer leaves a gap of
    /// silence in the take instead of shortening it (every later sound
    /// keeps its time). Allocation-free: `state` holds every buffer.
    pub(crate) fn produce(&self, raw: &[f32], source_channels: usize, state: &mut ProducerState) {
        let source_channels = source_channels.max(1);
        let recording = self.recording.load(Ordering::Relaxed);
        if recording && !state.was_recording {
            // A new take owes nothing for the last one's losses.
            state.owed_frames = 0;
        }
        state.was_recording = recording;

        state.monitor_buf.clear();
        state.take_buf.clear();
        let mut peak = 0.0f32;
        for frame in raw.chunks_exact(source_channels) {
            let (l, r) = pick_frame(frame, self.pick);
            peak = peak.max(l.abs()).max(r.abs());
            state.monitor_buf.push(l);
            state.monitor_buf.push(r);
            if recording {
                match self.pick {
                    InputChannels::Mono(_) => state.take_buf.push(l),
                    InputChannels::Stereo(_, _) => {
                        state.take_buf.push(l);
                        state.take_buf.push(r);
                    }
                }
            }
        }
        self.peak.set(peak);
        let monitor_frames = state.monitor_buf.len() / 2;
        if push_whole_frames(&self.monitor, &state.monitor_buf, 2) < monitor_frames
            && self.monitor_primed.load(Ordering::Relaxed)
        {
            self.monitor_overflows.fetch_add(1, Ordering::Relaxed);
        }
        if recording {
            let lost = feed_take(
                &self.take,
                &state.take_buf,
                self.pick.count() as usize,
                &state.zeros,
                &mut state.owed_frames,
            );
            if lost > 0 {
                self.take_lost_frames.fetch_add(lost, Ordering::Relaxed);
                self.take_loss_blocks.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The capture thread's own buffers and silence debt, preallocated for
/// one block of up to `block_frames` frames.
pub(crate) struct ProducerState {
    monitor_buf: Vec<f32>,
    take_buf: Vec<f32>,
    /// A block of silence in the take's channel count, pushed for owed
    /// frames.
    zeros: Vec<f32>,
    /// Take frames lost to a full ring and not yet written as silence.
    owed_frames: u64,
    was_recording: bool,
}

impl ProducerState {
    pub(crate) fn new(pick: InputChannels, block_frames: usize) -> Self {
        let take_channels = pick.count() as usize;
        Self {
            monitor_buf: Vec::with_capacity(block_frames * 2),
            take_buf: Vec::with_capacity(block_frames * take_channels),
            zeros: vec![0.0; block_frames.max(1) * take_channels],
            owed_frames: 0,
            was_recording: false,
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

/// The take side of `CaptureCore::produce`: first pays `owed` frames of
/// silence from `zeros`, then pushes `block` -- or, while silence is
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

impl InputCapture for CaptureCore {
    /// The monitor pop, with the backlog cap: whatever queued beyond
    /// `MONITOR_MAX_BACKLOG_FRAMES` plus this block is dropped first, so
    /// the monitor stays close behind the input however long the
    /// consumer was away. A skip or a short pop counts once the monitor
    /// runs (`monitor_primed`). Wait-free, like the pop itself.
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        let wanted = out.len() / 2;
        let primed = self.monitor_primed.load(Ordering::Relaxed);
        let max_queued = MONITOR_MAX_BACKLOG_FRAMES * 2 + wanted * 2;
        let queued = self.monitor.queued();
        if queued > max_queued {
            self.monitor.discard(queued - max_queued);
            if primed {
                self.monitor_overflows.fetch_add(1, Ordering::Relaxed);
            }
        }
        let popped = self.monitor.pop(&mut out[..wanted * 2]) / 2;
        if popped == wanted {
            self.monitor_primed.store(true, Ordering::Relaxed);
        } else if primed && self.alive.load(Ordering::Relaxed) {
            self.monitor_starved.fetch_add(1, Ordering::Relaxed);
        }
        popped
    }

    fn discard_monitor(&self) {
        self.monitor.discard(self.monitor.queued());
        self.monitor_primed.store(false, Ordering::Relaxed);
    }

    fn pop_take(&self, out: &mut [f32]) -> usize {
        self.take.pop(out)
    }

    fn clear_take(&self) {
        self.take.discard(self.take.queued());
    }

    fn set_recording(&self, recording: bool) {
        self.recording.store(recording, Ordering::Relaxed);
    }

    fn peak(&self) -> f32 {
        self.peak.get()
    }

    fn latency_frames(&self) -> u32 {
        self.latency_frames.load(Ordering::Relaxed)
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn losses(&self) -> InputLosses {
        InputLosses {
            take_lost_frames: self.take_lost_frames.load(Ordering::Relaxed),
            take_loss_blocks: self.take_loss_blocks.load(Ordering::Relaxed),
            monitor_overflows: self.monitor_overflows.load(Ordering::Relaxed),
            monitor_starved: self.monitor_starved.load(Ordering::Relaxed),
        }
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 480;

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

    /// A writer that stalls long enough to overflow the take ring: the
    /// take comes out exactly as long as what was captured, the lost part
    /// silent, and everything after it at its own time.
    #[test]
    fn a_stalled_writer_leaves_silence_not_a_shorter_take() {
        let pick = InputChannels::Mono(0);
        // Room for 3 blocks.
        let core = CaptureCore::with_ring_samples(pick, 48_000, 4096, BLOCK * 3 + 1);
        let mut state = ProducerState::new(pick, BLOCK);
        core.set_recording(true);
        let mut taken = Vec::new();
        // 5 blocks while nobody drains: blocks 3 and 4 don't fit.
        for b in 0..5 {
            core.produce(&block(b * BLOCK), 1, &mut state);
        }
        assert_eq!(core.losses().take_lost_frames, (BLOCK * 2) as u64);
        assert_eq!(core.losses().take_loss_blocks, 2);
        // The writer catches up a little: room for 2 blocks. Block 5
        // arrives while silence for 3 and 4 is still owed (it fills the
        // room), so it's lost too.
        let mut out = vec![0.0; BLOCK * 2];
        let n = core.take.pop(&mut out);
        taken.extend_from_slice(&out[..n]);
        core.produce(&block(5 * BLOCK), 1, &mut state);
        assert_eq!(core.losses().take_lost_frames, (BLOCK * 3) as u64);
        // The writer catches up fully; later blocks arrive normally.
        for b in 6..9 {
            taken.extend(drain_take(&core));
            core.produce(&block(b * BLOCK), 1, &mut state);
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
        let core = CaptureCore::with_ring_samples(pick, 48_000, 4096, BLOCK + 1);
        let mut state = ProducerState::new(pick, BLOCK);
        core.set_recording(true);
        core.produce(&block(0), 1, &mut state);
        core.produce(&block(BLOCK), 1, &mut state);
        core.set_recording(false);
        core.produce(&block(2 * BLOCK), 1, &mut state);
        core.clear_take();
        core.set_recording(true);
        core.produce(&block(3 * BLOCK), 1, &mut state);
        let taken = drain_take(&core);
        assert_eq!(taken.len(), BLOCK);
        assert_eq!(taken[0], (3 * BLOCK + 1) as f32);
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
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000);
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
        let core = CaptureCore::new(InputChannels::Mono(0), 48_000);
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
        let core = CaptureCore::with_ring_samples(pick, 48_000, BLOCK * 2 * 2 + 1, 16);
        let mut state = ProducerState::new(pick, BLOCK);
        let mut out = vec![0.0; BLOCK * 2];
        // Connecting: nothing queued yet, not counted.
        assert_eq!(core.pop_monitor_stereo(&mut out), 0);
        core.produce(&block(0), 1, &mut state);
        assert_eq!(core.pop_monitor_stereo(&mut out), BLOCK);
        // Running: the input fell behind.
        assert_eq!(core.pop_monitor_stereo(&mut out), 0);
        assert_eq!(core.losses().monitor_starved, 1);
        // The consumer went away while 3 blocks came in (room for 2).
        for b in 1..4 {
            core.produce(&block(b * BLOCK), 1, &mut state);
        }
        assert_eq!(core.losses().monitor_overflows, 1);
        // Muted: drained every block and nothing counts.
        core.discard_monitor();
        for b in 4..8 {
            core.produce(&block(b * BLOCK), 1, &mut state);
            core.discard_monitor();
        }
        let before = core.losses();
        // Unmuting: the first pop may be short.
        core.produce(&block(8 * BLOCK), 1, &mut state);
        let mut wide = vec![0.0; BLOCK * 4];
        assert_eq!(core.pop_monitor_stereo(&mut wide), BLOCK);
        assert_eq!(core.losses(), before);
    }
}
