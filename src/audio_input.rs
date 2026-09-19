//! Audio input capture: a Recording track's external input (`plans/
//! 20260919.AudioInput.md`) — see `app_inputs.rs` for the
//! connect/disconnect model glue and `take_writer.rs` for turning
//! captured audio into a project sample.
//!
//! Everything platform-specific sits behind [`AudioInputBackend`]/
//! [`InputCapture`] so a future Windows (WASAPI) backend, documented but
//! **not built** in `plans/20260919.AudioInput.md`, can plug in without
//! touching the model, UI or `audio::mix_callback`. Today only
//! [`PulseInputBackend`] exists, built on `libpulse-binding`/
//! `libpulse-simple-binding` — plain FFI, no bindgen, against
//! `libpulse.so.0`/`libpulse-simple.so.0`, present on every PulseAudio or
//! PipeWire desktop.
//!
//! The capture thread runs independently of `audio::mix_callback`: it
//! blocks on `Simple::read`, so it must never be the audio callback
//! itself. It's raised to the callback's own real-time priority (see
//! `thread_pool.rs`'s workers for the same pattern) so a capture stall
//! can't be starved by ordinary-priority threads, and it never touches a
//! lock the audio thread might hold — only the wait-free rings below.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------------
// SpscRing: the wait-free ring `audio::PreviewStream` and every
// capture's monitor/take rings are built from.
// ---------------------------------------------------------------------

/// A single-producer/single-consumer ring of interleaved `f32` samples.
/// One slot is always left empty so "full" and "empty" read apart
/// without a separate counter. `audio::PreviewStream` wraps one; a
/// capture's monitor and take rings are two more.
pub struct SpscRing {
    slots: Box<[UnsafeCell<f32>]>,
    /// Next slot to read; written by the consumer only.
    head: AtomicUsize,
    /// Next slot to write; written by the producer only.
    tail: AtomicUsize,
}

// The consumer only reads slots strictly below `tail`, the producer only
// writes slots at or above `tail` and never catches up to `head`, so no
// slot is ever touched by both sides at once.
unsafe impl Sync for SpscRing {}
unsafe impl Send for SpscRing {}

impl SpscRing {
    /// `capacity` in samples; at least 2 (one always stays empty).
    pub fn new(capacity: usize) -> Self {
        let slots: Vec<UnsafeCell<f32>> =
            (0..capacity.max(2)).map(|_| UnsafeCell::new(0.0)).collect();
        Self {
            slots: slots.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Producer: appends as much of `samples` as fits, returning how many
    /// it took. The caller decides what to do with the rest (drop it and
    /// count an overrun, or retry after a short sleep).
    pub fn push(&self, samples: &[f32]) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Relaxed);
        let free = cap - 1 - (tail.wrapping_sub(head) % cap);
        let n = samples.len().min(free);
        for (i, &v) in samples[..n].iter().enumerate() {
            // SAFETY: slot `(tail + i) % cap` is at or above `tail`,
            // which only this producer ever writes.
            unsafe { *self.slots[(tail + i) % cap].get() = v };
        }
        self.tail.store(tail.wrapping_add(n), Ordering::Release);
        n
    }

    /// Consumer: moves up to `out.len()` samples into `out`, returning
    /// how many were available. Fewer than requested (including zero) is
    /// a normal "nothing queued yet" -- callers on the audio thread treat
    /// a full miss as a silent block, exactly like a `try_lock` miss.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) % cap;
        let n = out.len().min(available);
        for (i, slot) in out[..n].iter_mut().enumerate() {
            // SAFETY: slot `(head + i) % cap` is strictly below `tail`,
            // which the producer no longer touches.
            *slot = unsafe { *self.slots[(head + i) % cap].get() };
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    /// Consumer: drops up to `n` queued samples unread, returning how
    /// many went. How a monitor consumer that fell behind (a muted track
    /// skips its pops) catches back up instead of playing stale audio.
    pub fn discard(&self, n: usize) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) % cap;
        let n = n.min(available);
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    /// Samples queued but not yet popped.
    pub fn queued(&self) -> usize {
        let cap = self.slots.len();
        self.tail
            .load(Ordering::Acquire)
            .wrapping_sub(self.head.load(Ordering::Acquire))
            % cap
    }

    /// Usable capacity (one less than the slot count).
    #[allow(dead_code)]
    pub fn capacity(&self) -> usize {
        self.slots.len() - 1
    }
}

// ---------------------------------------------------------------------
// Backend-agnostic model
// ---------------------------------------------------------------------

/// What kind of source a `list_sources` row is, so the dialog can group
/// them. Only `Interface` is ever shown today (`plans/20260919.
/// AudioInput.md`'s "Desktop audio" section documents the other two but
/// explicitly defers building them).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputSourceKind {
    Interface,
    #[allow(dead_code)] // not populated by `PulseInputBackend` yet; see the module doc.
    DesktopMonitor,
    #[allow(dead_code)]
    Application,
}

/// One selectable row before a mono/stereo pick is made.
#[derive(Clone, Debug)]
pub struct InputSource {
    /// Backend-stable id (a Pulse source name).
    pub id: String,
    pub display_name: String,
    /// The hardware's own short product name, when the source's property
    /// list actually has one (PulseAudio's standard `device.product.name`
    /// — what an external interface's own USB/driver descriptor reports,
    /// e.g. "M4" for a MOTU M4). Usually shorter and more specific than
    /// `display_name` (PulseAudio's own "MOTU M4 Analog Stereo"-style
    /// description, which appends the port/channel config); `None` when
    /// the source has no such property (common for a generic onboard
    /// audio codec, which typically has no separate product name from
    /// its own driver-reported description either).
    pub product_name: Option<String>,
    /// The source's own channel count.
    pub channels: u8,
    pub kind: InputSourceKind,
}

/// Which raw channel(s) of a source a binding actually uses, as 0-based
/// indices into its interleaved stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum InputChannels {
    Mono(u8),
    Stereo(u8, u8),
}

impl InputChannels {
    /// How many channels this pick reads from the source stream.
    pub fn count(self) -> u8 {
        match self {
            InputChannels::Mono(_) => 1,
            InputChannels::Stereo(_, _) => 2,
        }
    }
}

/// What the dialog asks `AudioInputBackend::open` to connect.
#[derive(Clone, Debug)]
pub struct InputPick {
    pub source_id: String,
    pub source_channels: u8,
    pub channels: InputChannels,
}

/// The dialog's row list for a source with `channels` raw channels: every
/// mono channel, then every adjacent stereo pair -- "In 1".."In N" plus
/// "In 1+2", "In 3+4", ...; a plain stereo source instead gets "L"/"R"/
/// "L+R", the more familiar labels for the common case. Pure, so it's
/// unit-tested without touching Pulse at all.
pub fn channel_picks(channels: u8) -> Vec<(String, InputChannels)> {
    if channels == 2 {
        return vec![
            ("L".to_string(), InputChannels::Mono(0)),
            ("R".to_string(), InputChannels::Mono(1)),
            ("L+R".to_string(), InputChannels::Stereo(0, 1)),
        ];
    }
    let mut picks = Vec::new();
    for ch in 0..channels {
        picks.push((format!("In {}", ch + 1), InputChannels::Mono(ch)));
    }
    let mut ch = 0u8;
    while ch + 1 < channels {
        picks.push((
            format!("In {}+{}", ch + 1, ch + 2),
            InputChannels::Stereo(ch, ch + 1),
        ));
        ch += 2;
    }
    picks
}

/// A live, connected input: the audio thread's own view (rings, meter,
/// underruns) plus the recording control `take_writer.rs` drives.
/// `Send + Sync`: shared behind `Arc` in `TrackHandle::input`.
pub trait InputCapture: Send + Sync {
    /// Consumer (audio thread): pops up to `out.len() / 2` frames of
    /// stereo-interleaved, mono-duplicated-if-needed audio into `out`;
    /// returns frames actually popped. A short pop is silence for the
    /// rest, exactly like every other `try_lock` miss in `mix_callback`.
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize;
    /// Consumer (the take writer thread): pops up to `out.len()` samples
    /// in the pick's own channel count (1 for Mono, 2 for Stereo).
    fn pop_take(&self, out: &mut [f32]) -> usize;
    /// Starts (`true`) or stops (`false`) feeding the take ring; the
    /// monitor ring always runs regardless. Idempotent.
    fn set_recording(&self, recording: bool);
    /// Instantaneous input peak (0..~a few, unclamped) for the input
    /// knob's VU disc.
    fn peak(&self) -> f32;
    /// Capture + output latency, in output-device frames, for take
    /// placement math.
    fn latency_frames(&self) -> u32;
    /// Ring overruns (producer outran a consumer) since connection.
    fn underruns(&self) -> u32;
    /// Whether the capture thread is still alive (a vanished device, a
    /// Pulse server restart).
    fn is_alive(&self) -> bool;
}

/// Discovers sources and opens a capture; the seam a Windows backend
/// (`plans/20260919.AudioInput.md`'s "Windows alternative") would
/// implement instead of `PulseInputBackend`.
pub trait AudioInputBackend: Send {
    fn list_sources(&self) -> Vec<InputSource>;
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String>;
}

// ---------------------------------------------------------------------
// Pulse backend
// ---------------------------------------------------------------------

mod pulse_backend;
pub use pulse_backend::PulseInputBackend;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_channel_interface_yields_mono_and_paired_stereo_rows() {
        let picks = channel_picks(4);
        assert_eq!(
            picks,
            vec![
                ("In 1".to_string(), InputChannels::Mono(0)),
                ("In 2".to_string(), InputChannels::Mono(1)),
                ("In 3".to_string(), InputChannels::Mono(2)),
                ("In 4".to_string(), InputChannels::Mono(3)),
                ("In 1+2".to_string(), InputChannels::Stereo(0, 1)),
                ("In 3+4".to_string(), InputChannels::Stereo(2, 3)),
            ]
        );
    }

    #[test]
    fn stereo_source_yields_l_r_and_l_plus_r() {
        let picks = channel_picks(2);
        assert_eq!(
            picks,
            vec![
                ("L".to_string(), InputChannels::Mono(0)),
                ("R".to_string(), InputChannels::Mono(1)),
                ("L+R".to_string(), InputChannels::Stereo(0, 1)),
            ]
        );
    }

    #[test]
    fn mono_source_yields_a_single_row() {
        assert_eq!(
            channel_picks(1),
            vec![("In 1".to_string(), InputChannels::Mono(0))]
        );
    }

    #[test]
    fn odd_channel_count_leaves_the_last_channel_unpaired() {
        let picks = channel_picks(3);
        assert_eq!(
            picks,
            vec![
                ("In 1".to_string(), InputChannels::Mono(0)),
                ("In 2".to_string(), InputChannels::Mono(1)),
                ("In 3".to_string(), InputChannels::Mono(2)),
                ("In 1+2".to_string(), InputChannels::Stereo(0, 1)),
            ]
        );
    }

    #[test]
    fn ring_push_pop_round_trips_and_reports_queued() {
        let ring = SpscRing::new(8);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0]), 3);
        assert_eq!(ring.queued(), 3);
        let mut out = [0.0; 2];
        assert_eq!(ring.pop(&mut out), 2);
        assert_eq!(out, [1.0, 2.0]);
        assert_eq!(ring.queued(), 1);
    }

    #[test]
    fn ring_discard_skips_unread_samples_in_order() {
        let ring = SpscRing::new(8);
        ring.push(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(ring.discard(3), 3);
        let mut out = [0.0; 2];
        assert_eq!(ring.pop(&mut out), 1);
        assert_eq!(out[0], 4.0);
        assert_eq!(ring.discard(5), 0, "nothing left to drop");
    }

    #[test]
    fn ring_push_past_capacity_only_takes_what_fits() {
        // Capacity 4 usable (one slot always stays empty out of 5).
        let ring = SpscRing::new(5);
        assert_eq!(ring.capacity(), 4);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0, 5.0]), 4);
        assert_eq!(ring.queued(), 4);
    }

    #[test]
    fn ring_survives_many_wraps_without_losing_samples() {
        let ring = SpscRing::new(16);
        let mut next_pushed = 0.0f32;
        let mut next_popped = 0.0f32;
        for _ in 0..500 {
            let batch: Vec<f32> = (0..5).map(|i| next_pushed + i as f32).collect();
            next_pushed += 5.0;
            let mut pushed_at = 0;
            while pushed_at < batch.len() {
                pushed_at += ring.push(&batch[pushed_at..]);
                let mut out = [0.0; 3];
                let n = ring.pop(&mut out);
                for &v in &out[..n] {
                    assert_eq!(v, next_popped);
                    next_popped += 1.0;
                }
            }
        }
    }

    #[test]
    fn listing_sources_never_panics_or_hangs_without_a_server() {
        // No assertion on the *contents*: whether a Pulse server happens
        // to be reachable in this environment is out of this test's
        // control. What must hold either way is that it returns quickly
        // (the backend's own connect timeout) rather than blocking
        // forever or panicking when nothing answers.
        let backend = PulseInputBackend::new();
        let sources = backend.list_sources();
        let _ = sources.len();
    }
}
