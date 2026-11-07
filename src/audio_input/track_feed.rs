//! `TrackFeed`: a Recording track's input taken from one rope into it, not from a sound card.
//! The audio thread copies what that rope delivers (the source's output times the rope's gain)
//! into a short history in `render_track`'s routed-in sum; the take window is cut from that
//! history into the take ring exactly as `CaptureCore` does for a device, so the writer, the
//! ring and the loss accounting are the same code. The frame clock is the engine's output
//! frames (`TransportInfo::frame_clock`): no device, no drift. The routed audio is already in
//! the track's sum, so the monitor yields nothing.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::capture_core::{take_budget, CaptureCore, History, TakeScratch};
use super::{InputCapture, InputChannels, InputClock, InputLosses};
use crate::atomic_value::AtomicF32;
use crate::lock::LockIgnorePoison;

/// How much routed audio the history keeps, in seconds: a take start the GUI resolves a few
/// frames late still finds its frames.
const HISTORY_SECONDS: usize = 5;
/// Frames copied into the history per step; a longer block goes in several.
const CHUNK_FRAMES: usize = 4096;
/// Stands in for a device id: `InputClock::device` only groups captures of one stream.
const FEED_DEVICE: usize = usize::MAX;

/// What only the audio thread touches (its `try_lock` never contends).
struct FeedProducer {
    history: History,
    scratch: TakeScratch,
    block: Vec<f32>,
}

/// See the module doc.
pub(crate) struct TrackFeed {
    source_track_id: u64,
    channels: InputChannels,
    core: CaptureCore,
    producer: Mutex<FeedProducer>,
    /// The history's end, for the GUI: engine frames pushed so far.
    frames: AtomicU64,
    /// `incoming_max_latency` of the receiving track as the last block saw it.
    latency: AtomicU32,
    peak: AtomicF32,
    /// False once the track let go of it (`release`).
    alive: Arc<AtomicBool>,
}

impl TrackFeed {
    /// A feed of `source_track_id`'s rope at the engine's `sample_rate`. Mono mixes the rope's
    /// two channels down, Stereo keeps them; any other pick reads as Stereo.
    pub(crate) fn new(source_track_id: u64, channels: InputChannels, sample_rate: u32) -> Self {
        let count = channels.count() as usize;
        let pick = match channels {
            InputChannels::Mono(_) => InputChannels::Mono(0),
            InputChannels::Stereo(..) => InputChannels::Stereo(0, 1),
        };
        let rate = sample_rate.max(1) as usize;
        let alive = Arc::new(AtomicBool::new(true));
        Self {
            source_track_id,
            channels,
            // The monitor ring is never used: the smallest it can be.
            core: CaptureCore::with_ring_samples(
                pick,
                sample_rate,
                alive.clone(),
                2,
                rate * 20 * count,
            ),
            producer: Mutex::new(FeedProducer {
                history: History::new_at(count, rate * HISTORY_SECONDS, 0),
                scratch: TakeScratch::default(),
                block: Vec::with_capacity(CHUNK_FRAMES * count),
            }),
            frames: AtomicU64::new(0),
            latency: AtomicU32::new(0),
            peak: AtomicF32::new(0.0),
            alive,
        }
    }
}

impl InputCapture for TrackFeed {
    fn pop_monitor_stereo(&self, _out: &mut [f32]) -> usize {
        0
    }
    fn pop_take(&self, out: &mut [f32]) -> usize {
        self.core.pop_take(out)
    }
    fn clear_take(&self) {
        self.core.clear_take();
    }
    fn begin_take(&self, start_frame: u64) {
        self.core.begin_take(start_frame);
    }
    fn end_take(&self, stop_frame: u64) {
        self.core.end_take(stop_frame);
    }
    fn take_complete(&self) -> bool {
        self.core.take_complete()
    }
    fn clock(&self) -> InputClock {
        InputClock {
            device: FEED_DEVICE,
            frame0_ns: None,
            frames_captured: self.frames.load(Ordering::Acquire),
            output_clock: None,
        }
    }
    fn peak(&self) -> f32 {
        self.peak.get()
    }
    fn sample_rate(&self) -> u32 {
        self.core.sample_rate()
    }
    fn discard_monitor(&self) {}
    fn losses(&self) -> InputLosses {
        self.core.losses()
    }
    fn is_alive(&self) -> bool {
        self.core.is_alive()
    }
    fn release(&self) {
        self.alive.store(false, Ordering::Relaxed);
    }
    fn routed_source(&self) -> Option<u64> {
        Some(self.source_track_id)
    }
    fn routed_latency(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    fn push_routed(&self, block: RoutedBlock) {
        let RoutedBlock {
            out_frame,
            frames,
            out_channels,
            edge,
            latency,
        } = block;
        if out_channels < 2 {
            return;
        }
        let Ok(mut guard) = self.producer.try_lock_ignore_poison() else {
            return;
        };
        let FeedProducer {
            history,
            scratch,
            block,
        } = &mut *guard;
        // A block the track skipped (frozen, a missed lock) is silence in the take.
        history.fill_to(out_frame);
        let stereo = self.channels.count() == 2;
        let mut peak = 0.0f32;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(CHUNK_FRAMES);
            block.clear();
            for f in done..done + n {
                let (l, r) = match edge {
                    Some((buf, gain)) => (
                        buf[f * out_channels] * gain,
                        buf[f * out_channels + 1] * gain,
                    ),
                    None => (0.0, 0.0),
                };
                peak = peak.max(l.abs()).max(r.abs());
                if stereo {
                    block.push(l);
                    block.push(r);
                } else {
                    block.push((l + r) * 0.5);
                }
            }
            history.append(block);
            done += n;
        }
        self.core
            .produce_take(history, scratch, take_budget(frames));
        self.frames.store(history.end(), Ordering::Release);
        self.latency.store(latency, Ordering::Relaxed);
        self.peak.set(peak);
    }
}

/// One block of a rope's audio for [`InputCapture::push_routed`].
pub(crate) struct RoutedBlock<'a> {
    /// The engine's output frame the block starts at.
    pub out_frame: u64,
    pub frames: usize,
    /// Channels of `edge`'s buffer (interleaved).
    pub out_channels: usize,
    /// The source's output this block and the rope's gain; `None` when the source wrote nothing.
    pub edge: Option<(&'a [f32], f32)>,
    /// The receiving track's `incoming_max_latency`.
    pub latency: u32,
}
