//! The master bus's metronome click generator.

use super::{mix_preview_frame, BlockClock, EngineShared};
use crate::tempo_map::SongClock;
use crate::time::frame_at_beat;
use crate::time_signature::TimeSignature;
use std::sync::atomic::Ordering;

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
/// Peak linear gain of a click (-6 dBFS), mixed onto the master bus after
/// the master chain, so a master Limiter never ducks it. Not
/// user-adjustable yet.
pub(super) const METRONOME_GAIN: f32 = 0.5;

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
    /// Ring of the click's samples, read back `delay` frames later by
    /// `delayed`. Allocated once, with the callback's scratch.
    delay_line: Vec<f32>,
    delay_pos: usize,
    /// Frames of delayed click still to come out after `remaining` ran out.
    pub(super) tail: usize,
}

/// The longest delay `delayed` keeps (a power of two, for the ring's mask).
const DELAY_LINE_FRAMES: usize = 1 << 16;

impl Metronome {
    pub(super) fn new() -> Self {
        Self {
            remaining: 0,
            total: 0,
            freq_hz: METRONOME_REGULAR_HZ,
            phase: 0.0,
            delay_line: vec![0.0; DELAY_LINE_FRAMES],
            delay_pos: 0,
            tail: 0,
        }
    }

    /// Passes one click sample through the delay line: the sample from
    /// `delay` frames ago (so a click lands with music that the master chain
    /// delays by as much). Real-time safe: no allocation.
    pub(super) fn delayed(&mut self, sample: f32, delay: usize) -> f32 {
        let mask = DELAY_LINE_FRAMES - 1;
        let delay = delay.min(mask);
        if self.remaining > 0 {
            self.tail = delay + 1;
        } else {
            self.tail = self.tail.saturating_sub(1);
        }
        self.delay_line[self.delay_pos & mask] = sample;
        let out = self.delay_line[self.delay_pos.wrapping_sub(delay) & mask];
        self.delay_pos = self.delay_pos.wrapping_add(1);
        out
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
        // The decay starts at the sine's first peak, so the click's peak is
        // the gain itself (-6 dBFS), not a few tenths below it. Decays to
        // roughly -60dB by the click's own end (exp(-6.9) ~ 1e-3): audibly
        // gone, not an abrupt cutoff.
        let first_peak = (sample_rate as f32 / (4.0 * self.freq_hz)) as usize;
        let decay = (-6.9 * pos.saturating_sub(first_peak) as f32 / self.total.max(1) as f32).exp();
        let sample = self.phase.sin() * decay * METRONOME_GAIN;
        self.phase += std::f32::consts::TAU * self.freq_hz / sample_rate.max(1) as f32;
        self.remaining -= 1;
        sample
    }
}

/// The most clicks one segment may hold: one beat unit is never shorter
/// than an eighth, so this is far beyond any real tempo and block size (an
/// eighth at 300 BPM is 4800 samples at 48 kHz, two per 8192-frame block),
/// and it bounds the scan at an absurd tempo the MIDI clock follow can set.
const MAX_CLICKS_PER_SEGMENT: usize = 64;

/// Where the metronome clicks: once per beat unit of the denominator
/// (quarters in 4/4, eighths in 6/8 and 7/8, halves in 2/2), accented on
/// the first unit of each bar. Every unit, not a grouping (6/8 is not
/// clicked as two dotted quarters): the denominator alone decides, so odd
/// meters like 7/8 need no grouping rule, and the accent still marks each
/// bar. Click `k` lies at `k * beat_unit` quarters from song start.
///
/// Every click in the song-time samples `[seg_start, seg_start + len)`, in
/// order, as (frame offset into the block, accent), delivered at
/// `offset_base + (click - seg_start)`. A segment may hold several (a long
/// block at a fast tempo).
#[allow(clippy::too_many_arguments)]
pub(super) fn clicks_in_segment(
    meter: TimeSignature,
    song: &SongClock,
    seg_start: u64,
    len: usize,
    offset_base: usize,
    on_click: &mut impl FnMut(usize, bool),
) {
    let unit = meter.beat_unit();
    let units_per_bar = meter.units_per_bar() as i64;
    let seg_end = seg_start + len as u64;
    let start_beats = song.beat_at_frame(seg_start as f64);
    // One unit early, so a click that rounds onto `seg_start` is never
    // missed; the samples before it are skipped below.
    let mut k = (start_beats / unit).floor() as i64 - 1;
    let mut found = 0;
    while found < MAX_CLICKS_PER_SEGMENT {
        let click_sample = song.frame_at_beat(k as f64 * unit).max(0) as u64;
        if click_sample >= seg_end {
            return;
        }
        if click_sample >= seg_start && k >= 0 {
            let accent = k.rem_euclid(units_per_bar) == 0;
            on_click(offset_base + (click_sample - seg_start) as usize, accent);
            found += 1;
        }
        k += 1;
    }
}

/// Every click of a playing block of `frames` from `base` (samples), in
/// order: up to the wrap at `wrap_at` the song time from `base`, after it
/// the song time from `loop_start` (the loop range's start), each
/// clicking its own beat units. A range start off the beat clicks at the
/// next beat unit, not at the wrap; a wrap at frame 0 plays the block from
/// `loop_start` (see `audio::begin_block`).
#[allow(clippy::too_many_arguments)]
pub(super) fn block_clicks(
    meter: TimeSignature,
    song: &SongClock,
    base: u64,
    frames: usize,
    wrap_at: Option<u32>,
    loop_start: u64,
    on_click: &mut impl FnMut(usize, bool),
) {
    let mut segment = |start: u64, len: usize, offset: usize| {
        clicks_in_segment(meter, song, start, len, offset, on_click)
    };
    match wrap_at {
        None => segment(base, frames, 0),
        Some(w) => {
            let w = (w as usize).min(frames);
            if w > 0 {
                segment(base, w, 0);
            }
            if frames > w {
                segment(loop_start, frames - w, w);
            }
        }
    }
}

/// One bar of count-in, in samples (`quarters_per_bar` at `tempo_bpm`).
pub(super) fn count_in_samples(meter: TimeSignature, tempo_bpm: f64, sample_rate: f64) -> u32 {
    frame_at_beat(meter.quarters_per_bar(), tempo_bpm, sample_rate).max(1) as u32
}

/// `bars` bars of count-in (1 or 2), in samples.
pub(super) fn count_in_total_samples(
    meter: TimeSignature,
    tempo_bpm: f64,
    sample_rate: f64,
    bars: u32,
) -> u32 {
    count_in_samples(meter, tempo_bpm, sample_rate).saturating_mul(bars.max(1))
}

/// The count-in's clicks in `[elapsed_before, elapsed_after)` samples from
/// its own start, clicked like `clicks_in_segment` (one per beat unit, the
/// first accented), as (frame offset into the block, accent).
pub(super) fn count_in_clicks(
    meter: TimeSignature,
    tempo_bpm: f64,
    sample_rate: f64,
    elapsed_before: u32,
    elapsed_after: u32,
    bars: u32,
    on_click: &mut impl FnMut(usize, bool),
) {
    let unit = meter.beat_unit();
    let units_per_bar = meter.units_per_bar();
    for k in 0..units_per_bar * bars.max(1) {
        let click_sample = frame_at_beat(k as f64 * unit, tempo_bpm, sample_rate).max(0) as u32;
        if click_sample >= elapsed_before && click_sample < elapsed_after {
            on_click(
                (click_sample - elapsed_before) as usize,
                k % units_per_bar == 0,
            );
        }
    }
}

/// The metronome click, mixed onto `output` after the master chain (a master
/// Limiter never ducks it). The music of song sample `s` leaves the chain
/// `master_path_latency + chain latency` frames late, so a playing click is
/// delayed by the same (`Metronome::delayed`) to land with its beat; a
/// count-in has no music to align with and is not.
pub(super) fn render_metronome(
    shared: &EngineShared,
    metronome: &mut Metronome,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let meter = shared.meter();
    let EngineShared {
        metronome_enabled,
        count_in_bars,
        count_in_target_samples,
        count_in_elapsed_samples,
        count_in_finished,
        ..
    } = shared;
    let BlockClock {
        frame_count,
        is_playing,
        song,
        sr64,
        base_sample,
        wrap_at,
        loop_start,
        ..
    } = *clock;
    // Rendered in one pass from frame 0: up to each click (in block order),
    // then the click is (re)started, then on to the block's end, so a click
    // still ringing from a previous block carries through. A count-in bar
    // takes priority over clicking while playing (`playing` stays false
    // throughout a count-in, so the two never actually overlap).
    let count_in_left = count_in_target_samples.load(Ordering::Relaxed);
    let delay = if count_in_left > 0 {
        0
    } else {
        (shared.master_path_latency.load(Ordering::Relaxed) as usize)
            .saturating_add(shared.master_effects.total_latency_samples() as usize)
    };
    let mut rendered = 0;
    let mut on_click = |offset: usize, accent: bool| {
        render_click(
            metronome,
            output,
            out_channels,
            sample_rate,
            rendered,
            offset,
            delay,
        );
        rendered = offset;
        metronome.trigger(accent, sample_rate);
    };
    if count_in_left > 0 {
        let elapsed_before = count_in_elapsed_samples.load(Ordering::Relaxed);
        let elapsed_after = (elapsed_before + frame_count as u32).min(count_in_left);
        // One bar counted from the count-in's own start (not the song's
        // playhead): its first unit is the accented downbeat.
        count_in_clicks(
            meter,
            song.map().start_bpm,
            sr64,
            elapsed_before,
            elapsed_after,
            count_in_bars.load(Ordering::Relaxed),
            &mut on_click,
        );
        if elapsed_after >= count_in_left {
            count_in_target_samples.store(0, Ordering::Relaxed);
            count_in_elapsed_samples.store(0, Ordering::Relaxed);
            count_in_finished.store(true, Ordering::Relaxed);
        } else {
            count_in_elapsed_samples.store(elapsed_after, Ordering::Relaxed);
        }
    } else if is_playing && metronome_enabled.load(Ordering::Relaxed) {
        // Song-time beat units on each side of a loop wrap.
        block_clicks(
            meter,
            &song,
            base_sample,
            frame_count,
            wrap_at,
            loop_start,
            &mut on_click,
        );
    }
    render_click(
        metronome,
        output,
        out_channels,
        sample_rate,
        rendered,
        frame_count,
        delay,
    );
}

/// Mixes whatever click is ringing into frames `from..to` of `output`.
pub(super) fn render_click(
    metronome: &mut Metronome,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    from: usize,
    to: usize,
    delay: usize,
) {
    for frame in from..to {
        if metronome.remaining == 0 && metronome.tail == 0 {
            return;
        }
        let s = metronome.next_sample(sample_rate);
        let s = metronome.delayed(s, delay);
        mix_preview_frame(output, out_channels, frame, s, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempo_map::TempoMap;

    const SR: f64 = 48_000.0;
    const BLOCK: usize = 256;

    /// Every click over `blocks` blocks from song start, as (song sample,
    /// accent): the schedule `render_metronome` follows.
    fn clicks(meter: TimeSignature, tempo: f64, blocks: u64) -> Vec<(u64, bool)> {
        let mut out = Vec::new();
        let map = TempoMap::flat(tempo);
        for b in 0..blocks {
            let start = b * BLOCK as u64;
            block_clicks(
                meter,
                &SongClock::new(&map, SR),
                start,
                BLOCK,
                None,
                0,
                &mut |off, accent| out.push((start + off as u64, accent)),
            );
        }
        out
    }

    /// One block's clicks, as (frame offset, accent).
    fn one_block(base: u64, frames: usize, wrap_at: Option<u32>, rs: u64) -> Vec<(usize, bool)> {
        let mut out = Vec::new();
        let map = TempoMap::flat(120.0);
        block_clicks(
            TimeSignature::COMMON,
            &SongClock::new(&map, SR),
            base,
            frames,
            wrap_at,
            rs,
            &mut |off, accent| out.push((off, accent)),
        );
        out
    }

    const BEAT: u64 = 24_000;

    /// A wrap block clicks the beat before the wrap and the range start's
    /// beat right on the wrap frame.
    #[test]
    fn a_wrap_block_clicks_on_both_sides_of_the_wrap() {
        // Range 1..2.1 beats; the block runs 4096 frames up to its end
        // (beat 2 at 1696) and 4096 from its start (beat 1 at the wrap).
        let re = 50_400;
        let got = one_block(re - 4096, 8192, Some(4096), BEAT);
        assert_eq!(
            got,
            vec![
                (BEAT as usize * 2 - (re as usize - 4096), false),
                (4096, false)
            ]
        );
        assert_eq!(got[0].0, 1696);
    }

    /// A range start between beats clicks at the next beat, not the wrap.
    #[test]
    fn an_off_beat_wrap_clicks_at_the_next_beat() {
        // Range from beat 1.5 (36 000): the next beat, 2, is 12 000 samples on.
        assert_eq!(one_block(BEAT * 4 - 100, 256, Some(100), 36_000), vec![]);
        assert_eq!(
            one_block(BEAT * 4 - 100, 16_384, Some(100), 36_000),
            vec![(100 + 12_000, false)]
        );
        // A wrap at frame 0 to the same start: no click either.
        assert_eq!(one_block(BEAT * 4, 256, Some(0), 36_000), vec![]);
    }

    /// A range starting on a bar line gets its accented downbeat on the
    /// wrap frame, mid-block and at a block's first frame.
    #[test]
    fn a_bar_aligned_range_start_clicks_the_downbeat_on_the_wrap() {
        assert_eq!(
            one_block(BEAT * 8 - 50, 256, Some(50), BEAT * 4),
            vec![(50, true)]
        );
        assert_eq!(one_block(BEAT * 8, 256, Some(0), BEAT * 4), vec![(0, true)]);
    }

    /// A long block at a fast tempo holds several clicks, every one heard:
    /// an eighth at 300 BPM is 4800 samples, so an 8192-frame block holds
    /// two.
    #[test]
    fn a_long_block_clicks_every_unit_in_it() {
        let meter = TimeSignature::new(6, 8);
        let mut got = Vec::new();
        let map = TempoMap::flat(300.0);
        let song = SongClock::new(&map, SR);
        block_clicks(meter, &song, 0, 8192, None, 0, &mut |off, accent| {
            got.push((off, accent))
        });
        assert_eq!(got, vec![(0, true), (4800, false)]);
    }

    #[test]
    fn finding_the_clicks_does_not_allocate() {
        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        let before = counts();
        let mut n = 0;
        let map = TempoMap::flat(173.0);
        let song = SongClock::new(&map, SR);
        for i in 0..1000u64 {
            block_clicks(
                TimeSignature::new(7, 8),
                &song,
                i * 8192,
                8192,
                (i % 3 == 0).then_some(1000),
                BEAT,
                &mut |_, _| n += 1,
            );
        }
        assert!(n > 0);
        assert_eq!(counts(), before);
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
                count_in_clicks(meter, tempo, SR, elapsed, after, 1, &mut |off, accent| {
                    got.push((elapsed + off as u32, accent))
                });
                elapsed = after;
            }
            let unit_samples = meter.beat_unit() * SR / 2.0;
            let expected: Vec<(u32, bool)> = (0..num)
                .map(|k| ((k as f64 * unit_samples) as u32, k == 0))
                .collect();
            assert_eq!(got, expected, "{num}/{den}");
        }
    }

    #[test]
    fn a_two_bar_count_in_is_twice_the_samples_with_an_accent_per_bar() {
        let tempo = 120.0;
        let meter = TimeSignature::new(4, 4);
        let one = count_in_total_samples(meter, tempo, SR, 1);
        let two = count_in_total_samples(meter, tempo, SR, 2);
        assert_eq!(two, 2 * one);
        let mut got = Vec::new();
        count_in_clicks(meter, tempo, SR, 0, two, 2, &mut |off, accent| {
            got.push((off, accent))
        });
        assert_eq!(got.len(), 8);
        let accents: Vec<usize> = (0..got.len()).filter(|&i| got[i].1).collect();
        assert_eq!(accents, [0, 4]);
    }
}
