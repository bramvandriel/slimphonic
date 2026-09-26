//! The master bus's metronome click generator.

/// The accented-downbeat and regular-beat click frequencies, and the
/// click's own total length. No single spec exists for "what a metronome
/// click sounds like" -- researched rather than guessed: a plain fast-
/// attack/exponential-decay sine burst is the most common simple shape
/// software metronomes actually use (what separates a "click" from a
/// "beep" is almost entirely the decay time, not the waveform), with the
/// downbeat's own pitch noticeably higher (roughly 1.25-1.5x) rather
/// than a specific musical interval.
pub(super) const METRONOME_ACCENT_HZ: f32 = 1200.0;
pub(super) const METRONOME_REGULAR_HZ: f32 = 800.0;
pub(super) const METRONOME_CLICK_SECONDS: f32 = 0.02;
/// Peak linear gain of a click, mixed straight onto the master bus
/// alongside every track (see `mix_callback`'s own "Mixed in first"
/// comment on `PreviewPlayer` for the identical pattern) -- audible
/// over a normal mix without dominating it. Not user-adjustable yet.
pub(super) const METRONOME_GAIN: f32 = 0.35;

/// The master bus's own metronome click generator: a one-shot fast-
/// attack/exponential-decay sine burst, retriggered on every beat
/// boundary while playing (`mix_callback`'s per-block beat scan) or
/// during a pre-roll count-in (`AudioEngine::start_count_in`). Only
/// tracks "how much of the current click is still ringing" -- unlike a
/// sustained MIDI note, a click has nothing to catch up *to* across a
/// block boundary or a seek, so no other cross-block state is needed:
/// each beat's own trigger sample position is a fixed point in time that
/// an ordinary forward-playing per-block scan visits at most once.
pub(super) struct Metronome {
    pub(super) remaining: usize,
    pub(super) total: usize,
    pub(super) freq_hz: f32,
    pub(super) phase: f32,
}

impl Metronome {
    pub(super) fn new() -> Self {
        Self {
            remaining: 0,
            total: 0,
            freq_hz: METRONOME_REGULAR_HZ,
            phase: 0.0,
        }
    }

    /// Starts a fresh click, discarding whatever's left of any previous
    /// one -- moot at any real tempo/buffer size (a click is always far
    /// shorter than the shortest realistic beat), but correct regardless
    /// of how it's called.
    pub(super) fn trigger(&mut self, accent: bool, sample_rate: u32) {
        self.total = ((METRONOME_CLICK_SECONDS * sample_rate as f32) as usize).max(1);
        self.remaining = self.total;
        self.freq_hz = if accent {
            METRONOME_ACCENT_HZ
        } else {
            METRONOME_REGULAR_HZ
        };
        self.phase = 0.0;
    }

    /// One more sample of whatever's currently ringing (0.0 once the
    /// click has finished), with its own exponential decay applied.
    pub(super) fn next_sample(&mut self, sample_rate: u32) -> f32 {
        if self.remaining == 0 {
            return 0.0;
        }
        let pos = self.total - self.remaining;
        // Decays to roughly -60dB by the click's own end (exp(-6.9) ~
        // 1e-3): audibly gone, not an abrupt cutoff.
        let decay = (-6.9 * pos as f32 / self.total.max(1) as f32).exp();
        let sample = self.phase.sin() * decay * METRONOME_GAIN;
        self.phase += std::f32::consts::TAU * self.freq_hz / sample_rate.max(1) as f32;
        self.remaining -= 1;
        sample
    }
}
