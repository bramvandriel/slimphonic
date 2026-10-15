//! The master bus's metronome click generator.

use super::beats_to_sample;
use crate::time_signature::TimeSignature;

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

/// Where the metronome clicks: once per beat unit of the denominator
/// (quarters in 4/4, eighths in 6/8 and 7/8, halves in 2/2), accented on
/// the first unit of each bar. Every unit, not a grouping (6/8 is not
/// clicked as two dotted quarters): the denominator alone decides, so odd
/// meters like 7/8 need no grouping rule, and the accent still marks each
/// bar. Click `k` lies at `k * beat_unit` quarters from song start.
///
/// The first click in `[block_start, block_start + frame_count)` samples,
/// as (frame offset into the block, accent), for a block whose song
/// position is `song_pos_beats` quarters.
pub(super) fn playing_click(
    meter: TimeSignature,
    tempo_bpm: f64,
    sample_rate: f64,
    song_pos_beats: f64,
    block_start: u64,
    frame_count: usize,
) -> Option<(usize, bool)> {
    let unit = meter.beat_unit();
    let units_per_bar = meter.units_per_bar() as i64;
    let block_end = block_start + frame_count as u64;
    let mut k = (song_pos_beats / unit).floor() as i64;
    // Bounded: a block is always far shorter than one beat unit at any
    // real tempo, so this finds at most one boundary in practice.
    loop {
        let click_sample = beats_to_sample(k as f64 * unit, tempo_bpm, sample_rate).max(0) as u64;
        if click_sample >= block_end {
            return None;
        }
        if click_sample >= block_start {
            let accent = k.rem_euclid(units_per_bar) == 0;
            return Some(((click_sample - block_start) as usize, accent));
        }
        k += 1;
    }
}

/// One bar of count-in, in samples (`quarters_per_bar` at `tempo_bpm`).
pub(super) fn count_in_samples(meter: TimeSignature, tempo_bpm: f64, sample_rate: f64) -> u32 {
    beats_to_sample(meter.quarters_per_bar(), tempo_bpm, sample_rate).max(1) as u32
}

/// The count-in's click in `[elapsed_before, elapsed_after)` samples from
/// its own start, clicked like `playing_click` (one per beat unit, the
/// first accented).
pub(super) fn count_in_click(
    meter: TimeSignature,
    tempo_bpm: f64,
    sample_rate: f64,
    elapsed_before: u32,
    elapsed_after: u32,
) -> Option<(usize, bool)> {
    let unit = meter.beat_unit();
    (0..meter.units_per_bar()).find_map(|k| {
        let click_sample = beats_to_sample(k as f64 * unit, tempo_bpm, sample_rate).max(0) as u32;
        (click_sample >= elapsed_before && click_sample < elapsed_after)
            .then(|| ((click_sample - elapsed_before) as usize, k == 0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;
    const BLOCK: usize = 256;

    /// Every click over `blocks` blocks from song start, as (song sample,
    /// accent): the schedule `render_metronome` follows.
    fn clicks(meter: TimeSignature, tempo: f64, blocks: u64) -> Vec<(u64, bool)> {
        (0..blocks)
            .filter_map(|b| {
                let start = b * BLOCK as u64;
                let pos = start as f64 / SR / 60.0 * tempo;
                playing_click(meter, tempo, SR, pos, start, BLOCK)
                    .map(|(off, accent)| (start + off as u64, accent))
            })
            .collect()
    }

    /// Two bars' clicks: (position in quarters, accent).
    fn two_bars(num: u32, den: u32) -> Vec<(f64, bool)> {
        let meter = TimeSignature::new(num, den);
        // 120 BPM: a quarter is 24 000 samples, so every unit lands on a whole sample.
        let samples_per_quarter = SR / 2.0;
        let blocks = (2.0 * meter.quarters_per_bar() * samples_per_quarter) as u64 / BLOCK as u64;
        clicks(meter, 120.0, blocks)
            .into_iter()
            .map(|(s, a)| (s as f64 / samples_per_quarter, a))
            .collect()
    }

    #[test]
    fn four_four_clicks_every_quarter_accenting_the_downbeat() {
        let expected: Vec<(f64, bool)> = (0..8).map(|q| (q as f64, q % 4 == 0)).collect();
        assert_eq!(two_bars(4, 4), expected);
    }

    #[test]
    fn six_eight_clicks_every_eighth_accenting_every_three_quarters() {
        let expected: Vec<(f64, bool)> = (0..12).map(|e| (e as f64 * 0.5, e % 6 == 0)).collect();
        assert_eq!(two_bars(6, 8), expected);
    }

    #[test]
    fn seven_eight_clicks_every_eighth_accenting_every_three_and_a_half_quarters() {
        let clicks = two_bars(7, 8);
        let expected: Vec<(f64, bool)> = (0..14).map(|e| (e as f64 * 0.5, e % 7 == 0)).collect();
        assert_eq!(clicks, expected);
        let accents: Vec<f64> = clicks.iter().filter(|c| c.1).map(|c| c.0).collect();
        assert_eq!(accents, [0.0, 3.5]);
    }

    #[test]
    fn two_two_clicks_every_half() {
        let expected: Vec<(f64, bool)> = (0..4).map(|h| (h as f64 * 2.0, h % 2 == 0)).collect();
        assert_eq!(two_bars(2, 2), expected);
    }

    #[test]
    fn count_in_is_one_true_bar_clicked_per_unit() {
        let tempo = 120.0;
        for (num, den, quarters) in [(4, 4, 4.0), (6, 8, 3.0), (7, 8, 3.5)] {
            let meter = TimeSignature::new(num, den);
            let total = count_in_samples(meter, tempo, SR);
            assert_eq!(total as f64, quarters * SR / 2.0, "{num}/{den}");
            let mut got = Vec::new();
            let mut elapsed = 0;
            while elapsed < total {
                let after = (elapsed + BLOCK as u32).min(total);
                if let Some((off, accent)) = count_in_click(meter, tempo, SR, elapsed, after) {
                    got.push((elapsed + off as u32, accent));
                }
                elapsed = after;
            }
            let unit_samples = meter.beat_unit() * SR / 2.0;
            let expected: Vec<(u32, bool)> = (0..num)
                .map(|k| ((k as f64 * unit_samples) as u32, k == 0))
                .collect();
            assert_eq!(got, expected, "{num}/{den}");
        }
    }
}
