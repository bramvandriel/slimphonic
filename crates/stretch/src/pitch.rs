//! The Precise pitch shifter: a phase vocoder that moves pitch at time ratio 1 and keeps
//! the formants, in the design of Signalsmith Stretch (see the crate header), for the
//! plugin's Precise mode.
//!
//! Per block (a quarter-block interval apart) both channels are analysed in one complex FFT.
//! Spectral peaks are found in the summed power; each peak's true frequency comes from its
//! phase advance since the block an interval earlier, and every bin of its region (valley to
//! valley) is read from the input `d = (ratio - 1) * f` bins lower, so the lobe lands on
//! `ratio * f`, turned by the extra phase advance `d` implies (one turn per peak, gathered
//! block on block at the lobe's output place, the same over its whole region). The vertical
//! phase prediction of the time stretcher then runs unchanged on those mapped spectra; the
//! horizontal one is not used, since the mapped input already carries every bin's advance
//! (a replacement by the input itself changed no test figure by more than 0.1 dB). The formant
//! envelope (the summed power smoothed by a triangle one f0 wide, which interpolates the
//! harmonics linearly) is divided out where a bin came from and put back where it lands,
//! read at `f / a` for a Character of `a = 2^(st / 12)`.
//!
//! A block's work is split over the interval that follows it (the FFT work and the bin loops
//! in `UNITS` pieces, each run at its frame, so no call carries a whole block): its output
//! is laid down one interval after the block ends. Latency is [`latency_frames`], one block
//! (input latency plus output latency) plus that interval, and one function returns it. Real-time: everything is sized in [`PitchShifter::new`]; `process`
//! allocates nothing and its output does not depend on how the stream is cut into calls
//! (a block runs whenever the input count reaches a multiple of the interval, and reads
//! its ratio at its own centre).
//!
//! An unvoiced block (or one the lookup gives no estimate for) runs at ratio 1: Precise has
//! no separate unvoiced path. At ratio 1 and Character 0 the mapping is skipped and the output
//! spectra are the input's, whatever came before: the output is the input delayed by the
//! latency to within -134 dB, float error (`ratio_one_is_transparent_within_a_stated_db`,
//! and after two seconds of shifting `ratio_one_is_transparent_after_two_seconds_of_shifting`).
//!
//! The output is held to the larger of +12 dBFS and twice the recent input peak, a backstop
//! the correction range never reaches (a formant move can lift a 1/f spectrum by a lot).

use crate::{
    block_frames, block_window, fill_inverse, fractional, predict_vertical, PhaseState, Step, C,
    NOISE_FLOOR, SEED,
};
use fft::{fft_in_place_with_twiddles, precompute_twiddles};
use std::f32::consts::{PI, TAU};
use xorshift::XorShift64Star;

/// The block, in seconds: 4096 frames at 44.1 and 48 kHz, 8192 at 96 kHz.
pub const BLOCK_SECS: f64 = 0.08;
/// This many blocks in a row with an unvoiced centre (a block and its three overlaps, so the
/// last voiced centre lies before the newest block's window) bring the turns back to unit.
const RESET_AFTER_UNVOICED: u32 = 4;
/// An unvoiced stretch also has to be quiet before the turns are reset: its block's window
/// peaks under this share of the recent voiced level, or under `SILENT_PEAK`. A consonant right
/// after a vowel is louder than that, and resetting under it dipped its first 2048 frames by up
/// to 2.1 dB. A phrase that never goes quiet keeps its turns: at ratio 1 the mapping then runs
/// with no displacement, which carries the input through as every voiced block at ratio 1
/// does, and the reset comes with the first quiet block.
const QUIET_SHARE: f32 = 0.1;
/// The recent voiced level falls by this each block (about 0.4 dB).
const VOICED_LEVEL_DECAY: f32 = 0.95;
/// A window peaking under this (-80 dBFS) is quiet whatever came before.
const SILENT_PEAK: f32 = 1.0e-4;
/// The correction ratio is held to this where it is read.
pub const RATIO_RANGE: std::ops::RangeInclusive<f32> = 0.25..=4.0;
/// Character's range in semitones, either way.
pub const MAX_CHARACTER_ST: f32 = 12.0;
/// The smoothing width of the envelope without a usable f0, in Hz.
const FIXED_SMOOTHING_HZ: f32 = 150.0;
/// An f0 outside this range is not used for the smoothing width.
const USABLE_F0_HZ: std::ops::RangeInclusive<f32> = 30.0..=4000.0;
/// The pieces one block's work is cut into: analysis, peaks, envelope, the bin mapping, the
/// vertical phase prediction, synthesis.
const MAP_CHUNKS: usize = 6;
const VERTICAL_CHUNKS: usize = 6;
const UNITS: usize = 3 + MAP_CHUNKS + VERTICAL_CHUNKS + 1;

/// Each unit's cost relative to the others (measured, rounded): a unit is run at the frame
/// of the interval where the costs before it have used up their share, so the two FFT units
/// never share a call with much else.
fn unit_weight(unit: usize) -> usize {
    match unit {
        0 | UNITS_LAST => 80,
        1 => 25,
        2 => 10,
        u if u < 3 + MAP_CHUNKS => 10,
        _ => 16,
    }
}
const UNITS_LAST: usize = UNITS - 1;

/// The frame offset in the interval at which each unit runs.
fn unit_schedule(interval: usize) -> [usize; UNITS] {
    let total: usize = (0..UNITS).map(unit_weight).sum();
    let mut due = [0; UNITS];
    let mut before = 0;
    for (u, d) in due.iter_mut().enumerate() {
        *d = before * interval / total;
        before += unit_weight(u);
    }
    due
}
/// A peak is the loudest bin within this many bins either side, and at least `PEAK_FLOOR`
/// times the loudest within `PEAK_REACH` (below the window's sidelobes, whose phase advance
/// names a frequency up to four bins off).
const PEAK_SPAN: usize = 3;
const PEAK_REACH: usize = 8;
const PEAK_FLOOR: f32 = 1e-4;
/// A bin's formant gain is measured against the envelope's peak times this (-50 dB): bins
/// near the noise floor are not lifted by tens of dB.
const GAIN_FLOOR: f32 = 1e-5;
const UNIT: C = C { re: 1.0, im: 0.0 };
/// A bin's formant gain, as power, never exceeds this (+40 dB): a guard, since the gain
/// floor keeps the envelope's quiet end from asking for more.
const MAX_GAIN_POWER: f32 = 10_000.0;
/// The output never exceeds the larger of this (+12 dBFS) and twice the input's recent peak:
/// a backstop for a formant move that would lift a 1/f spectrum by a lot (a full-scale square
/// two octaves down with Character +12), never reached within the correction range.
const OUTPUT_LIMIT: f32 = 3.98;
/// The recent peak falls by this per frame (a time constant of about 0.4 s at 48 kHz).
const PEAK_DECAY: f32 = 0.999_95;
/// Input beyond this is clamped (+40 dBFS); a non-finite sample is silence.
const INPUT_LIMIT: f32 = 100.0;

/// The latency in frames at `sample_rate`: output frame `t` shows input frame `t - latency`.
pub fn latency_frames(sample_rate: u32) -> usize {
    let block = block_frames(sample_rate, BLOCK_SECS);
    block + block / 4
}

/// A call's input: two channels of equal length.
pub struct Input<'a> {
    pub left: &'a [f32],
    pub right: &'a [f32],
    /// Formant shift in semitones, -12..+12 (clamped).
    pub character_st: f32,
}

/// The correction at an input frame: `(ratio, f0_hz, voiced)`. The ratio is clamped to
/// [`RATIO_RANGE`] where it is read; an unvoiced frame is read at ratio 1; a zero, absurd or
/// non-finite f0 gives the fixed smoothing width.
pub type Lookup<'a> = &'a dyn Fn(u64) -> (f32, f32, bool);

/// One spectral peak and the input range it owns.
#[derive(Clone, Copy, Default)]
struct Peak {
    bin: u32,
    /// The region's first bin and the first bin of the next region (the valley between).
    lo: u32,
    hi: u32,
    /// The turn the lobe has gathered with this block: the turn already at its output place
    /// times `exp(i pi d / 2)` for this peak's displacement `d` (the extra phase advance per
    /// interval, a quarter block). Uniform over the region, so a lobe never carries two
    /// histories when the regions move with the pitch.
    after: C,
    /// `d`, in bins.
    shift: f32,
}

pub struct PitchShifter {
    sample_rate: f32,
    n: usize,
    interval: usize,
    bands: usize,
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    in_ring: [Vec<f32>; 2],
    out_ring: [Vec<f32>; 2],
    mask: usize,
    /// The output ring holds a block and the interval it waits.
    out_mask: usize,
    /// Input frames taken since the start; the output position is the same.
    frames: u64,
    /// The recent input peak, for the output backstop.
    peak: f32,
    // The analysed spectra of this block and the one before it, then the mapped ones the
    // phase prediction reads. Two channels back to back, `bands` each.
    spectrum: Vec<C>,
    spectrum_prev: Vec<C>,
    input: Vec<C>,
    /// The turn each output bin's lobe has gathered from the shifts so far (unit length,
    /// the same over a peak's region): the mapped spectra carry it, so the phase relations
    /// between the bins of different peaks follow the peaks' different advances.
    turned: Vec<C>,
    energy: Vec<f32>,
    output: Vec<C>,
    pred_energy: Vec<f32>,
    // Per block scratch, one value per bin.
    power: Vec<f32>,
    envelope: Vec<f32>,
    prefix: Vec<f64>,
    prefix_2: Vec<f64>,
    peaks: Vec<Peak>,
    rng: XorShift64Star,
    // The block being worked on: its parameters, the next unit and the mapping's cursor.
    job_start: u64,
    unit: usize,
    due: [usize; UNITS],
    ratio: f32,
    /// The previous block's ratio: the phase step between overlapping blocks uses the mean.
    ratio_prev: f32,
    /// Test seam: turn by this block's ratio alone, the rule the mean replaced.
    #[cfg(test)]
    turn_by_current_ratio: bool,
    formant: f32,
    smoothing_hz: f32,
    map_peak: usize,
    map_eps: f32,
    /// Some block has shifted since `turned` was last all unit: the exact-identity path
    /// would drop the lobes' accumulated phase while three shifted blocks still overlap it.
    shifted: bool,
    /// Blocks in a row (up to [`RESET_AFTER_UNVOICED`]) whose centre the lookup called unvoiced.
    unvoiced_blocks: u32,
    /// The input's peak in each of the last four intervals, written round (`interval_peaks[
    /// (frames / interval) % 4]` is the one being filled); their maximum is the block window's.
    interval_peaks: [f32; 4],
    /// The loudest block window of the recent voiced blocks, falling by `VOICED_LEVEL_DECAY`.
    voiced_level: f32,
}

impl PitchShifter {
    /// Allocates and touches everything; `process` allocates nothing.
    pub fn new(sample_rate: u32) -> Self {
        let n = block_frames(sample_rate, BLOCK_SECS);
        let bands = n / 2 + 1;
        let mut s = Self {
            sample_rate: sample_rate as f32,
            n,
            interval: n / 4,
            bands,
            window: block_window(n),
            twiddles: precompute_twiddles(n),
            re: vec![0.0; n],
            im: vec![0.0; n],
            in_ring: [vec![0.0; n], vec![0.0; n]],
            out_ring: [vec![0.0; 2 * n], vec![0.0; 2 * n]],
            mask: n - 1,
            out_mask: 2 * n - 1,
            frames: 0,
            peak: 0.0,
            spectrum: vec![C::default(); 2 * bands],
            spectrum_prev: vec![C::default(); 2 * bands],
            input: vec![C::default(); 2 * bands],
            turned: vec![UNIT; bands],
            energy: vec![0.0; 2 * bands],
            output: vec![C::default(); 2 * bands],
            pred_energy: vec![0.0; 2 * bands],
            power: vec![0.0; bands],
            envelope: vec![0.0; bands],
            prefix: vec![0.0; bands + 1],
            prefix_2: vec![0.0; bands + 1],
            peaks: Vec::with_capacity(bands / 2 + 2),
            rng: XorShift64Star::new(SEED),
            job_start: 0,
            unit: UNITS,
            due: unit_schedule(n / 4),
            ratio: 1.0,
            ratio_prev: 1.0,
            #[cfg(test)]
            turn_by_current_ratio: false,
            formant: 1.0,
            smoothing_hz: FIXED_SMOOTHING_HZ,
            map_peak: 0,
            map_eps: 0.0,
            shifted: false,
            unvoiced_blocks: 0,
            interval_peaks: [0.0; 4],
            voiced_level: 0.0,
        };
        // Writing every buffer maps its pages here, not on the audio thread.
        s.reset();
        s
    }

    pub fn latency_frames(&self) -> usize {
        self.n + self.interval
    }

    /// Forgets all audio and phase state, as after `new`; frames count from 0 again.
    pub fn reset(&mut self) {
        for r in self.in_ring.iter_mut().chain(self.out_ring.iter_mut()) {
            r.fill(0.0);
        }
        for v in [
            &mut self.spectrum,
            &mut self.spectrum_prev,
            &mut self.input,
            &mut self.output,
        ] {
            v.fill(C::default());
        }
        self.turned.fill(UNIT);
        for v in [&mut self.energy, &mut self.pred_energy] {
            v.fill(0.0);
        }
        self.re.fill(0.0);
        self.im.fill(0.0);
        self.power.fill(0.0);
        self.envelope.fill(0.0);
        self.prefix.fill(0.0);
        self.prefix_2.fill(0.0);
        self.peaks.clear();
        self.frames = 0;
        self.peak = 0.0;
        self.rng = XorShift64Star::new(SEED);
        self.job_start = 0;
        self.unit = UNITS;
        self.ratio = 1.0;
        self.ratio_prev = 1.0;
        self.formant = 1.0;
        self.map_peak = 0;
        self.shifted = false;
        self.unvoiced_blocks = 0;
        self.interval_peaks = [0.0; 4];
        self.voiced_level = 0.0;
    }

    /// Shifts one call. The four slices share a length (the shortest is used).
    pub fn process(&mut self, input: &Input, lookup: Lookup, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = input
            .left
            .len()
            .min(input.right.len())
            .min(out_l.len())
            .min(out_r.len());
        let character = if input.character_st.is_finite() {
            input
                .character_st
                .clamp(-MAX_CHARACTER_ST, MAX_CHARACTER_ST)
        } else {
            0.0
        };
        for i in 0..len {
            let offset = (self.frames % self.interval as u64) as usize;
            if offset == 0 {
                self.start_block(lookup, character);
            }
            while self.unit < UNITS && self.due[self.unit] <= offset {
                self.run_unit();
                self.unit += 1;
            }
            let slot = self.frames as usize & self.mask;
            let (l, r) = (scrub_input(input.left[i]), scrub_input(input.right[i]));
            self.in_ring[0][slot] = l;
            self.in_ring[1][slot] = r;
            self.peak = (self.peak * PEAK_DECAY).max(l.abs()).max(r.abs());
            let filling = (self.frames / self.interval as u64) as usize % 4;
            self.interval_peaks[filling] = self.interval_peaks[filling].max(l.abs()).max(r.abs());
            let limit = OUTPUT_LIMIT.max(2.0 * self.peak);
            for (c, out) in [&mut *out_l, &mut *out_r].into_iter().enumerate() {
                let v = std::mem::take(&mut self.out_ring[c][self.frames as usize & self.out_mask]);
                out[i] = if v.is_finite() {
                    v.clamp(-limit, limit)
                } else {
                    0.0
                };
            }
            self.frames += 1;
        }
    }

    /// The ratio the phase step averages with this block's: the previous block's.
    fn turn_previous_ratio(&self, current: f32) -> f32 {
        #[cfg(test)]
        if self.turn_by_current_ratio {
            return current;
        }
        let _ = current;
        self.ratio_prev
    }

    /// Starts a block: the correction at its centre and the parameters its units use.
    fn start_block(&mut self, lookup: Lookup, character_st: f32) {
        let centre = self.frames.saturating_sub(self.n as u64 / 2);
        let (ratio, f0, voiced) = lookup(centre);
        self.ratio_prev = self.ratio;
        self.ratio = if voiced && ratio.is_finite() {
            ratio.clamp(*RATIO_RANGE.start(), *RATIO_RANGE.end())
        } else {
            1.0
        };
        self.smoothing_hz = if voiced && USABLE_F0_HZ.contains(&f0) {
            f0
        } else {
            FIXED_SMOOTHING_HZ
        };
        self.formant = 2f32.powf(character_st / 12.0);
        // The accumulated turns go back to unit only after a whole stretch of unvoiced
        // blocks, never because the ratio is 1 (Hold's dead zone, Amount 0 and a vowel
        // near pitch all make exactly 1 while voiced blocks still overlap).
        self.unvoiced_blocks = if voiced {
            0
        } else {
            (self.unvoiced_blocks + 1).min(RESET_AFTER_UNVOICED)
        };
        let window_peak = self.interval_peaks.iter().fold(0.0f32, |m, &p| m.max(p));
        // The next interval starts a fresh slot (the oldest one's).
        self.interval_peaks[(self.frames / self.interval as u64) as usize % 4] = 0.0;
        self.voiced_level = if voiced {
            window_peak.max(self.voiced_level * VOICED_LEVEL_DECAY)
        } else {
            self.voiced_level * VOICED_LEVEL_DECAY
        };
        let quiet = window_peak < QUIET_SHARE * self.voiced_level || window_peak < SILENT_PEAK;
        if self.unvoiced_blocks == RESET_AFTER_UNVOICED && quiet {
            self.turned.fill(UNIT);
            self.shifted = false;
        } else if self.ratio != 1.0 {
            self.shifted = true;
        }
        self.job_start = self.frames;
        self.unit = 0;
    }

    /// At ratio 1 and Character 0 the spectra pass through unmapped, once no shift is
    /// left to carry (`shifted`); until then ratio 1 runs the mapping with no displacement,
    /// which keeps every lobe's turn and so the phase the earlier blocks wrote.
    fn identity(&self) -> bool {
        self.ratio == 1.0 && self.formant == 1.0 && !self.shifted
    }

    /// One piece of the block's work; `unit` counts through `UNITS`.
    fn run_unit(&mut self) {
        let bands = self.bands;
        let chunk = |i: usize, of: usize, len: usize| (i * len / of)..((i + 1) * len / of);
        let mut u = self.unit;
        if u == 0 {
            std::mem::swap(&mut self.spectrum, &mut self.spectrum_prev);
            self.analyse();
            self.map_peak = 0;
            return;
        }
        u -= 1;
        if u < 2 {
            if !self.identity() {
                if u == 0 {
                    self.find_peaks();
                } else {
                    self.find_envelope();
                }
            }
            return;
        }
        u -= 2;
        if u < MAP_CHUNKS {
            self.map(chunk(u, MAP_CHUNKS, bands));
            return;
        }
        u -= MAP_CHUNKS;
        if self.identity() && u < VERTICAL_CHUNKS {
            return;
        }
        let step = Step {
            long: 4,
            time_factor: 1.0,
            random: false,
        };
        if u < VERTICAL_CHUNKS {
            let mut state = PhaseState {
                input: &self.input,
                // The vertical step reads no previous spectrum.
                prev: &[],
                energy: &self.energy,
                output: &mut self.output,
                pred_energy: &mut self.pred_energy,
            };
            predict_vertical(
                &mut state,
                2,
                step,
                chunk(u, VERTICAL_CHUNKS, bands),
                &mut self.rng,
            );
            return;
        }
        self.synthesise();
    }

    /// The spectra of the block ending at the newest input, both channels in one FFT, with
    /// the block centre as phase zero.
    fn analyse(&mut self) {
        let (n, h, bands) = (self.n, self.n / 2, self.bands);
        let end = self.job_start as i64;
        for m in 0..n {
            let j = (m + h) & (n - 1);
            let abs = end - n as i64 + j as i64;
            if abs < 0 {
                self.re[m] = 0.0;
                self.im[m] = 0.0;
            } else {
                let slot = abs as usize & self.mask;
                self.re[m] = self.in_ring[0][slot] * self.window[j];
                self.im[m] = self.in_ring[1][slot] * self.window[j];
            }
        }
        fft_in_place_with_twiddles(&mut self.re, &mut self.im, &self.twiddles);
        for k in 0..bands {
            let m = (n - k) & (n - 1);
            let (zr, zi, mr, mi) = (self.re[k], self.im[k], self.re[m], self.im[m]);
            self.spectrum[k] = C {
                re: 0.5 * (zr + mr),
                im: 0.5 * (zi - mi),
            };
            self.spectrum[bands + k] = C {
                re: 0.5 * (zi + mi),
                im: -0.5 * (zr - mr),
            };
        }
    }

    /// The formant envelope: the summed power smoothed by a triangle one f0 wide.
    fn find_envelope(&mut self) {
        let bands = self.bands;
        let half = ((self.smoothing_hz * self.n as f32 / self.sample_rate / 2.0).round() as usize)
            .clamp(2, bands / 4);
        smooth_triangle(
            &self.power,
            half,
            &mut self.prefix,
            &mut self.prefix_2,
            &mut self.envelope,
        );
        let env_max = self.envelope.iter().fold(0.0f32, |m, &e| m.max(e));
        self.map_eps = env_max * GAIN_FLOOR + 1e-18;
    }

    /// Fills `input`, `output` and `energy` for the output bins `range` with the spectra moved
    /// by the ratio and the envelope moved by the Character; `range`s run in ascending order.
    fn map(&mut self, range: std::ops::Range<usize>) {
        let bands = self.bands;
        let identity = self.identity();
        let (ratio, a, eps) = (self.ratio, self.formant, self.map_eps);
        let last = (bands - 1) as f32;
        for b in range {
            if identity {
                // No shift since the turns were last unit: they still are.
                for c in 0..2 {
                    let i = c * bands + b;
                    self.input[i] = self.spectrum[i];
                    self.energy[i] = self.input[i].norm();
                    // The predictions are skipped: the output is the input, as from a fresh
                    // state, so what a shifted passage left in `output` never colours it.
                    self.output[i] = self.input[i];
                    self.pred_energy[i] = self.energy[i];
                }
                continue;
            }
            // The peak whose region holds the bin this one would be before the shift.
            let u = b as f32 / ratio;
            if u > last {
                // Above the input's own top: nothing there to move up, so silence.
                self.turned[b] = UNIT;
                for c in 0..2 {
                    let i = c * bands + b;
                    self.input[i] = C::default();
                    self.energy[i] = 0.0;
                    self.output[i] = C::default();
                    self.pred_energy[i] = 0.0;
                }
                continue;
            }
            while self.map_peak + 1 < self.peaks.len() && u >= self.peaks[self.map_peak].hi as f32 {
                self.map_peak += 1;
            }
            let (s, after) = match self.peaks.get(self.map_peak) {
                Some(p) => (
                    (b as f32 - p.shift).clamp(p.lo as f32, p.hi as f32),
                    p.after,
                ),
                None => (b as f32, UNIT),
            };
            let s = s.min(last);
            let formant = (b as f32 / a).min(last);
            let gain = ((lerp(&self.envelope, formant) + eps) / (lerp(&self.envelope, s) + eps))
                .min(MAX_GAIN_POWER)
                .sqrt();
            self.turned[b] = after;
            for c in 0..2 {
                let i = c * bands + b;
                let bins = c * bands..(c + 1) * bands;
                let input = fractional(&self.spectrum[bins.clone()], s).mul(after);
                // The level is the interpolated power, not the norm of interpolated bins:
                // two independent (noise) bins would lose 3 dB at a half step.
                let power = fractional_power(&self.spectrum[bins.clone()], s);
                let keep = (power / input.norm().max(1e-30)).sqrt().min(2.0) * gain;
                self.input[i] = input.scale(keep);
                self.energy[i] = power * gain * gain;
                self.output[i] = self.input[i].scale(1.0 / (self.energy[i] + NOISE_FLOOR));
                self.pred_energy[i] = self.energy[i];
            }
        }
    }

    /// The peaks of `power`, each with its frequency, region and displacement.
    fn find_peaks(&mut self) {
        let (bands, ratio) = (self.bands, self.ratio);
        for k in 0..bands {
            self.power[k] = self.spectrum[k].norm() + self.spectrum[bands + k].norm();
        }
        self.peaks.clear();
        let max = self.power.iter().fold(0.0f32, |m, &p| m.max(p));
        let floor = max * 1e-9 + 1e-18;
        for k in 1..bands - 1 {
            let p = self.power[k];
            if p <= floor {
                continue;
            }
            let (lo, hi) = (k.saturating_sub(PEAK_SPAN), (k + PEAK_SPAN).min(bands - 1));
            // Ties go to the lower bin.
            let top =
                (lo..k).all(|j| self.power[j] < p) && (k + 1..=hi).all(|j| self.power[j] <= p);
            if !top {
                continue;
            }
            let (lo, hi) = (
                k.saturating_sub(PEAK_REACH),
                (k + PEAK_REACH).min(bands - 1),
            );
            let loudest = self.power[lo..=hi].iter().fold(0.0f32, |m, &v| m.max(v));
            if p < PEAK_FLOOR * loudest || self.peaks.len() == self.peaks.capacity() {
                continue;
            }
            let freq = self.peak_frequency(k);
            let shift = (ratio - 1.0) * freq;
            // exp(i pi d / 2), the turn a quarter-block interval makes of a shift of d bins,
            // reduced in f64 so a big d keeps its phase.
            // Overlapping blocks stay phase-coherent only if the step uses the mean of
            // their two shifts when the ratio changes between them.
            let previous = self.turn_previous_ratio(ratio);
            let turn_shift = (0.5 * (ratio + previous) - 1.0) * freq;
            let turns = (turn_shift as f64 / 4.0).fract();
            let (sin, cos) = (turns * std::f64::consts::TAU).sin_cos();
            let turn = C {
                re: cos as f32,
                im: sin as f32,
            };
            // The lobe lands at `ratio * freq`: the turn already there is its history.
            let before = self.turned[((ratio * freq).round() as usize).min(bands - 1)];
            let after = before.mul(turn);
            self.peaks.push(Peak {
                bin: k as u32,
                lo: 0,
                hi: 0,
                after: after.scale(1.0 / after.norm().sqrt().max(1e-30)),
                shift,
            });
        }
        // Regions run valley to valley.
        let count = self.peaks.len();
        for i in 0..count {
            let lo = if i == 0 { 0 } else { self.peaks[i - 1].hi };
            let hi = if i + 1 == count {
                (bands - 1) as u32
            } else {
                let (a, b) = (self.peaks[i].bin as usize, self.peaks[i + 1].bin as usize);
                (a..=b)
                    .min_by(|&x, &y| self.power[x].total_cmp(&self.power[y]))
                    .unwrap_or(a) as u32
            };
            self.peaks[i].lo = lo;
            self.peaks[i].hi = hi;
        }
    }

    /// The frequency in bins of the peak at `k`: its bin, plus the phase advance since the
    /// block an interval earlier, less the advance the bin's own frequency would make, in
    /// quarter turns (the advance is known modulo four bins, so only a peak's own lobe, a
    /// bin or two wide, can use it).
    fn peak_frequency(&self, k: usize) -> f32 {
        let bands = self.bands;
        let c = if self.spectrum[k].norm() >= self.spectrum[bands + k].norm() {
            0
        } else {
            1
        };
        let (now, before) = (
            self.spectrum[c * bands + k],
            self.spectrum_prev[c * bands + k],
        );
        let turn = now.mul_conj(before);
        if turn.norm() <= 0.0 {
            return k as f32;
        }
        let expected = (k % 4) as f32 * (PI / 2.0);
        let off = turn.im.atan2(turn.re) - expected;
        let wrapped = off - TAU * (off / TAU).round();
        (k as f32 + wrapped / (PI / 2.0)).clamp(k as f32 - 1.0, k as f32 + 1.0)
    }

    /// Inverse FFT of the output spectra, windowed and overlap-added at the output position.
    fn synthesise(&mut self) {
        let (n, h, bands) = (self.n, self.n / 2, self.bands);
        fill_inverse(
            &self.output[..bands],
            Some(&self.output[bands..]),
            &mut self.re,
            &mut self.im,
        );
        fft_in_place_with_twiddles(&mut self.re, &mut self.im, &self.twiddles);
        let scale = 1.0 / n as f32;
        // One interval after the block ends: the units ran over that interval.
        let t = self.job_start as usize + self.interval;
        for m in 0..n {
            let j = (m + h) & (n - 1);
            let w = self.window[j] * scale;
            let slot = (t + j) & self.out_mask;
            self.out_ring[0][slot] += self.re[m] * w;
            self.out_ring[1][slot] -= self.im[m] * w;
        }
    }
}

fn scrub_input(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-INPUT_LIMIT, INPUT_LIMIT)
    } else {
        0.0
    }
}

/// The power of `bins` at a fractional bin: linear between the two neighbours' powers.
fn fractional_power(bins: &[C], x: f32) -> f32 {
    let i = x as usize;
    let f = x - i as f32;
    let a = bins[i.min(bins.len() - 1)].norm();
    let b = bins[(i + 1).min(bins.len() - 1)].norm();
    a + (b - a) * f
}

/// `v` at a fractional index, linear, held at the ends.
fn lerp(v: &[f32], x: f32) -> f32 {
    let x = x.clamp(0.0, (v.len() - 1) as f32);
    let i = x as usize;
    let f = x - i as f32;
    v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * f
}

/// `src` smoothed by a triangle of half-width `2 * half` bins (two boxes), which on a line
/// spectrum a triangle's half-width apart interpolates the lines linearly. `prefix` and
/// `prefix_2` hold `src.len() + 1` running sums in f64.
fn smooth_triangle(
    src: &[f32],
    half: usize,
    prefix: &mut [f64],
    prefix_2: &mut [f64],
    dst: &mut [f32],
) {
    let len = src.len();
    let at = |i: isize| i.clamp(0, len as isize) as usize;
    prefix[0] = 0.0;
    for (i, &v) in src.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v as f64;
    }
    // First box over [k - half, k + half), kept as running sums for the second.
    prefix_2[0] = 0.0;
    let half = half as isize;
    for k in 0..len as isize {
        let box_sum = prefix[at(k + half)] - prefix[at(k - half)];
        prefix_2[k as usize + 1] = prefix_2[k as usize] + box_sum;
    }
    // Second box over [k - half + 1, k + half].
    for k in 0..len as isize {
        dst[k as usize] = (prefix_2[at(k + half + 1)] - prefix_2[at(k - half + 1)]) as f32;
    }
}

#[cfg(test)]
mod tests;
