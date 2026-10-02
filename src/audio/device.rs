//! Output device and sample-rate selection, and the dropout counters.

use super::*;

/// Picks a well-known rate inside `[min_rate, max_rate]`, preferring
/// 48kHz. "Always take the highest rate" was tried first: on a
/// PipeWire/PulseAudio desktop the default device advertises a range
/// like 1..384000Hz regardless of the graph's real rate (usually 48kHz),
/// and running above it made the graph resample or renegotiate
/// continuously — the cause of unexplained callback stalls. Falls back
/// to `max_rate` only if no known rate fits.
pub(super) fn pick_target_sample_rate(min_rate: u32, max_rate: u32) -> u32 {
    const PREFERRED_SAMPLE_RATES: [u32; 6] = [48_000, 44_100, 192_000, 176_400, 96_000, 88_200];
    PREFERRED_SAMPLE_RATES
        .into_iter()
        .find(|r| (min_rate..=max_rate).contains(r))
        .unwrap_or(max_rate)
}

/// Default master-clip oversampling per output rate: a lower rate needs
/// more oversampling for the same headroom above Nyquist.
///
/// | Sample Rate | Default oversampling |
/// |---|---|
/// | 192 kHz, 176.4 kHz, 96 kHz | 1x |
/// | 88.2 kHz | 2x |
/// | 48 kHz, 44.1 kHz, anything else | 4x |
pub fn default_oversampling_factor(sample_rate: u32) -> u32 {
    match sample_rate {
        192_000 | 176_400 | 96_000 => 1,
        88_200 => 2,
        _ => 4,
    }
}

/// The device's best f32 config, preferring stereo — some devices list a
/// mono or multichannel config first, which silently breaks panning.
pub(super) fn pick_output_config(
    device: &cpal::Device,
) -> Result<cpal::SupportedStreamConfigRange, String> {
    let mut f32_configs: Vec<_> = device
        .supported_output_configs()
        .map_err(|e| e.to_string())?
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .collect();
    f32_configs.sort_by_key(|c| if c.channels() == 2 { 0 } else { 1 });
    f32_configs
        .into_iter()
        .next()
        .ok_or_else(|| "output device has no f32 stream format".to_string())
}

/// Every rate the Settings dialog can offer (filtered to the device's
/// `sample_rate_range`), high to low.
pub const KNOWN_SAMPLE_RATES: [u32; 6] = [192_000, 176_400, 96_000, 88_200, 48_000, 44_100];

/// Every way the audio thread can lose (part of) a block, counted so a
/// glitch is visible instead of silent, plus what a live input lost.
/// Owned by `AudioEngine`, survives stream rebuilds. The audio thread
/// only ever `fetch_add`s (Relaxed); the GUI reads a `snapshot`, may
/// `reset`, and adds each input's losses as it sees them grow
/// (`add_input_losses`: a capture counts its own, since its thread has
/// no engine to reach). Printing happens on the GUI side, never from the
/// audio thread.
#[derive(Default)]
pub struct DropoutCounters {
    /// The callback took longer than its block's real-time budget.
    pub overrun_blocks: AtomicU64,
    /// A gap in the output timeline between two callbacks (see
    /// `is_timeline_gap`).
    pub xruns: AtomicU64,
    /// An error the audio backend reported for the stream.
    pub stream_errors: AtomicU64,
    /// The callback panicked; that block was silent.
    pub panicked_blocks: AtomicU64,
    /// A track's instrument was busy: that track lost a block.
    pub lost_instrument_lock: AtomicU64,
    /// An effect chain or slot was busy: that effect was bypassed (dry)
    /// for a block.
    pub lost_effect_lock: AtomicU64,
    /// Input capture blocks whose take audio didn't fit the take ring (a
    /// slow disk); the take got silence there (`InputLosses`).
    pub take_audio_lost: AtomicU64,
    /// Monitor input dropped: its ring was full or too far behind.
    pub monitor_overflows: AtomicU64,
    /// Blocks that found too little monitor input queued (a gap).
    pub monitor_starved: AtomicU64,
}

/// A `DropoutCounters` reading: each counter's name and value, in a fixed
/// order.
pub type DropoutSnapshot = [(&'static str, u64); 9];

impl DropoutCounters {
    pub(super) fn named(&self) -> [(&'static str, &AtomicU64); 9] {
        [
            ("overrun_blocks", &self.overrun_blocks),
            ("xruns", &self.xruns),
            ("stream_errors", &self.stream_errors),
            ("panicked_blocks", &self.panicked_blocks),
            ("lost_instrument_lock", &self.lost_instrument_lock),
            ("lost_effect_lock", &self.lost_effect_lock),
            ("take_audio_lost", &self.take_audio_lost),
            ("monitor_overflows", &self.monitor_overflows),
            ("monitor_starved", &self.monitor_starved),
        ]
    }

    /// GUI thread: adds what an input lost since it was last looked at.
    pub fn add_input_losses(&self, delta: crate::audio_input::InputLosses) {
        self.take_audio_lost
            .fetch_add(delta.take_loss_blocks, Ordering::Relaxed);
        self.monitor_overflows
            .fetch_add(delta.monitor_overflows, Ordering::Relaxed);
        self.monitor_starved
            .fetch_add(delta.monitor_starved, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> DropoutSnapshot {
        self.named()
            .map(|(name, c)| (name, c.load(Ordering::Relaxed)))
    }

    pub fn reset(&self) {
        for (_, c) in self.named() {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// Audio-thread increment; a no-op for 0 so callers can pass a
    /// "misses this block" count without a branch of their own.
    pub(super) fn add(counter: &AtomicU64, n: u32) {
        if n > 0 {
            counter.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}

/// The number the Top menu's "⚠ N" shows: every counter except
/// `stream_errors`, which describes the backend rather than a lost block.
pub fn dropout_total(snapshot: &DropoutSnapshot) -> u64 {
    snapshot
        .iter()
        .filter(|(name, _)| *name != "stream_errors")
        .map(|(_, n)| n)
        .sum()
}

/// `name=value` for every non-zero counter, space-separated.
pub fn dropout_breakdown(snapshot: &DropoutSnapshot) -> String {
    snapshot
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("{name}={n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the time between two callbacks' output timestamps shows a gap
/// in the output timeline: longer than the previous callback's frames
/// last, plus a tolerance of `max(1 ms, a quarter block)` for scheduling
/// jitter.
///
/// This measures the callback timeline, not the device's: one late
/// callback that the device buffer (several periods) absorbs, with a burst
/// of short callbacks catching up afterwards, counts too. Accepted: the
/// gaps actually seen on the dev machine were longer than the whole
/// buffer with no catch-up burst after them, i.e. real underruns.
pub(super) fn is_timeline_gap(
    elapsed: std::time::Duration,
    prev_frames: usize,
    sample_rate: u32,
) -> bool {
    let block = std::time::Duration::from_secs_f64(prev_frames as f64 / sample_rate.max(1) as f64);
    let tolerance = (block / 4).max(std::time::Duration::from_millis(1));
    elapsed > block + tolerance
}

#[cfg(test)]
mod sample_rate_selection_tests {
    use super::*;

    #[test]
    fn prefers_48khz_in_a_wide_open_range() {
        // A PipeWire-style 1..384000 range: 48kHz must win over the top.
        assert_eq!(pick_target_sample_rate(8_000, 192_000), 48_000);
    }

    #[test]
    fn prefers_48khz_even_when_a_lower_top_is_available() {
        assert_eq!(pick_target_sample_rate(8_000, 96_000), 48_000);
    }

    #[test]
    fn does_not_blindly_chase_an_absurd_reported_maximum() {
        // 200kHz isn't a real rate; 48kHz inside the range wins.
        assert_eq!(pick_target_sample_rate(44_100, 200_000), 48_000);
    }

    #[test]
    fn falls_back_to_max_rate_when_no_standard_rate_is_in_range() {
        assert_eq!(pick_target_sample_rate(50_000, 60_000), 60_000);
    }

    #[test]
    fn common_44_1k_only_interface_still_gets_44_1k() {
        assert_eq!(pick_target_sample_rate(44_100, 44_100), 44_100);
    }

    #[test]
    fn an_interface_without_48k_or_44_1k_still_gets_its_own_highest_rate() {
        // No 48k/44.1k available: climb to the highest known rate in range.
        assert_eq!(pick_target_sample_rate(88_200, 96_000), 96_000);
    }
}
