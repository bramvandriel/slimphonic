//! The Fast pitch shifter: time-domain pitch-synchronous overlap-add (TD-PSOLA).
//!
//! The input is cut into grains around pitch marks, each grain two output periods long and
//! read at `a = 2^(Character / 12)` times real time (that moves the formants), and laid
//! back at `period / ratio` spacing under a Hann overlap-add that sums to one (a grain read
//! faster than real time is cut to one input period either side of its mark, and the pair's
//! window sum divided out). A voiced
//! stream carries the grains; an unvoiced one is the delayed input (or, with Character
//! away from 0, short jittered grains), and a 5 ms crossfade joins the two at every
//! voicing change. The caller owns the pitch detector and the ratio: this crate takes a
//! lookup from an input frame to `(ratio, f0, voiced)` and never sees the tracker.
//!
//! Output frame `t` shows input frame `t - latency`; [`latency_frames`] is the one place
//! that number comes from, and a test asserts no grain reads past the newest input.
//!
//! Real-time: everything is sized in [`Shifter::new`]; `process` allocates nothing and its
//! output does not depend on how the stream is cut into blocks.
//!
//! Calls: the caller feeds the tracker and then the shifter the same frames, in calls of at
//! most [`Config::max_call_frames`] (`PitchTracker::max_call_frames()`), so the tracker's
//! decimated history reaches back to the previous call. A longer call is a `debug_assert!`
//! failure in debug builds and a zero-filled gap in the coarse mark search in release.
//! The lookup is asked, in order, about every frame the grains and marks need, so it must be
//! a pure function of the frame for frames the tracker has already stamped; a frame between
//! two stamps takes the newer estimate (`pitch_detect`'s module doc). It is never asked past
//! the output position less the estimate lag and a hop (`lookup_lag_frames`): a frame the
//! grains want beyond that holds the estimate at that frame forward, so the correction lands
//! up to one output period later than the audio it describes, and the latency does not have to
//! cover the tracker's worst-case lag. That bound depends on the output position alone, never
//! on how the stream is cut into calls, which keeps the output cut-independent; it is the
//! newest stamped frame the tracker guarantees at that position.
//!
//! Delay of the voiced path: the latency, plus a constant-per-seed offset within plus or
//! minus half a period, because each output grain takes the mark nearest its nominal input
//! position and a mark is repeated or skipped whenever the ratio is not 1 (inherent to
//! PSOLA). The 5 ms voicing crossfade mixes the voiced and the unvoiced stream, whose copies
//! of the input are offset by up to that much.

mod history;
mod marks;
#[cfg(test)]
mod tests;

use biquad::{BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use history::History;
use marks::{next_mark, search_reach, seed_mark, Marks};
use resampling::anti_alias_cutoff_hz;
use std::f64::consts::PI;
use xorshift::XorShift64Star;

/// The correction clamp: the ratio read from the lookup stays within this many cents.
pub const MAX_CORRECTION_CENTS: f32 = 400.0;
/// Character's range in semitones, either way.
pub const MAX_CHARACTER_ST: f32 = 6.0;

/// The cubic interpolator reads two frames past the one it floors to.
const CUBIC_AHEAD: u64 = 2;
const CROSSFADE_SECONDS: f32 = 0.005;
/// Half an unvoiced grain, and how far its centre may jitter, as a share of that half.
const UNVOICED_HALF_SECONDS: f32 = 0.004;
const UNVOICED_JITTER: f64 = 0.25;
const JITTER_SEED: u64 = 0x005e_ed0f_f1ce;

/// What the shifter is built for.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub sample_rate: u32,
    /// The detector's floor (100 Hz in Fast): the longest period the lookup may report.
    pub floor_hz: f32,
    /// The detector's ceiling (1000 Hz).
    pub ceiling_hz: f32,
    /// `PitchTracker::hop_frames()`: estimates arrive this often.
    pub hop_frames: usize,
    /// `PitchTracker::decimation()`.
    pub decimation: usize,
    /// `PitchTracker::estimate_lag_frames()`: how far its newest stamp trails the input.
    pub estimate_lag_frames: usize,
    /// `PitchTracker::decimated_lag_samples()`: how far the decimated history trails the input.
    pub decimated_lag_samples: usize,
    /// `PitchTracker::max_call_frames()`: the longest call `process` accepts.
    pub max_call_frames: usize,
}

impl Config {
    fn periods(&self) -> (f32, f32) {
        let sr = self.sample_rate as f32;
        (sr / self.ceiling_hz, sr / self.floor_hz)
    }
}

fn ratio_range() -> (f32, f32) {
    let r = |cents: f32| 2f32.powf(cents / 1200.0);
    (r(-MAX_CORRECTION_CENTS), r(MAX_CORRECTION_CENTS))
}

/// The longest output period (a floor period at the lowest ratio) and the shortest.
fn output_periods(cfg: &Config) -> (f64, f64) {
    let (pmin, pmax) = cfg.periods();
    let (r_lo, r_hi) = ratio_range();
    ((pmin / r_hi) as f64, (pmax / r_lo).ceil() as f64)
}

/// The frames the newest estimate trails the newest input by, hop included: a frame at least
/// this far behind the output position is covered by a stamped estimate, however the stream
/// is cut into calls.
fn lookup_lag_frames(cfg: &Config) -> u64 {
    cfg.estimate_lag_frames as u64 + cfg.hop_frames as u64
}

/// The terms the latency is the largest of, in frames.
#[derive(Clone, Copy, Debug)]
struct LatencyBounds {
    /// The marks near a grain's nominal input position exist. A segment starts when the
    /// previous grain's centre is output; the next grain's nominal input centre is then up to
    /// the longest output period ahead of that moment's input position less the latency. The
    /// newest mark trails the input by up to `search_reach` (the next one cannot be placed
    /// sooner), and a mark within `(0.5 + snap)` periods of the position serves it.
    marks: u64,
    /// The lookup a grain asks for is already stamped, so the correction is at most one
    /// output period late (it holds forward from `t - lookup_lag`, see `Shifter::look`).
    lookup: u64,
    /// No grain reads past the newest input: a voiced grain's mark is up to `(0.5 + snap)`
    /// periods ahead of nominal, then it reads `a` times real time until its taper ends one
    /// input period from the mark (so `period * (1 - 1 / a)` ahead of real time); an unvoiced
    /// one starts a jitter ahead and reads `a` times real time for half its length.
    reads: u64,
}

impl LatencyBounds {
    fn of(cfg: &Config) -> Self {
        let (_, pmax) = cfg.periods();
        let (_, l_max) = output_periods(cfg);
        let a_max = 2f64.powf(MAX_CHARACTER_ST as f64 / 12.0);
        let mark_ahead = ((0.5 + marks::SNAP_PERIODS) * pmax).ceil() as u64;
        let reach = marks::search_reach(pmax, cfg.decimation, cfg.decimated_lag_samples);
        let jitter = UNVOICED_JITTER * UNVOICED_HALF_SECONDS as f64 * cfg.sample_rate as f64;
        let half = UNVOICED_HALF_SECONDS as f64 * cfg.sample_rate as f64;
        let voiced = mark_ahead as f64 + pmax as f64 * (1.0 - 1.0 / a_max);
        let unvoiced = jitter + (a_max - 1.0) * half;
        LatencyBounds {
            marks: (l_max as u64 + reach).saturating_sub(mark_ahead) + CUBIC_AHEAD,
            lookup: lookup_lag_frames(cfg) + CUBIC_AHEAD,
            reads: voiced.max(unvoiced).ceil() as u64 + CUBIC_AHEAD,
        }
    }

    fn latency(&self) -> u64 {
        self.marks.max(self.lookup).max(self.reads)
    }
}

/// The shifter's latency in frames: output frame `t` is input frame `t - latency` at ratio
/// 1 and Character 0. A pure function of the construction constants, so a plugin reports
/// exactly what the shifter does.
pub fn latency_frames(cfg: &Config) -> usize {
    LatencyBounds::of(cfg).latency() as usize
}

/// A block's input. Frames count from 0 at the shifter's construction (or `reset`), the same
/// as the tracker's.
pub struct Input<'a> {
    pub left: &'a [f32],
    pub right: &'a [f32],
    /// `PitchTracker::decimated_history()` after the tracker has processed these frames. It
    /// must reach back to the previous call's end, which holds while a call's frames are at
    /// most [`Config::max_call_frames`] (a gap reads as silence for the coarse search only).
    pub decimated: &'a [f32],
    /// The input frame of the newest decimated sample (the second value of the same call).
    pub decimated_newest_frame: u64,
    /// Formant shift in semitones, -6..+6 (clamped).
    pub character_st: f32,
}

/// The pitch correction at an input frame: `(ratio, f0_hz, voiced)`. The ratio is clamped
/// to the correction range where it is read, the period to the detector's range; a voiced
/// frame with no usable f0 counts as unvoiced at ratio 1.
pub type Lookup<'a> = &'a dyn Fn(u64) -> (f32, f32, bool);

#[derive(Clone, Copy)]
struct Grain {
    /// The input frame of the grain's centre, and the output frame it lands on.
    m: f64,
    t_c: f64,
    /// The read speed (`2^(Character / 12)`) the grain started with: a Character change
    /// leaves the grains already sounding alone and shapes the next ones.
    a: f64,
    /// The input period at the mark; 0 for a grain that has none (unvoiced).
    period: f64,
}

impl Grain {
    /// A voiced grain read faster than real time spans more than two input periods, and the
    /// neighbouring pulses enter at a fifth of their weight (a comb on the envelope): it is
    /// cut to one pulse's neighbourhood, a Hann window of half-width one input period.
    fn tapered(&self) -> bool {
        self.a > 1.0 && self.period > 0.0
    }

    /// The taper at output frame `t` (the grain's read offset from its mark is `a * (t - t_c)`).
    fn taper_at(&self, t: f64) -> f32 {
        let x = self.a * (t - self.t_c) / self.period;
        if x.abs() >= 1.0 {
            0.0
        } else {
            (0.5 + 0.5 * (PI * x).cos()) as f32
        }
    }
}

/// The least the two overlapping tapered windows' sum is divided by. Their sum falls under 1
/// where the grains' spacing in input time passes one period (Voice up with the ratio down),
/// and dividing by a small sum would turn the gap's few frames into noise: under the floor the
/// output fades with the sum instead.
const TAPER_SUM_FLOOR: f32 = 0.15;

/// Two grains crossing over one segment: the first falls and the second rises over the
/// frames between their centres, the Hann halves summing to one whatever their lengths.
#[derive(Clone, Copy, Default)]
struct Pair {
    cur: Option<Grain>,
    next: Option<Grain>,
    start: f64,
    end: f64,
    active: bool,
    /// The last grain is falling out; nothing follows it.
    closing: bool,
}

impl Pair {
    fn sample(&self, h: &History, t: u64) -> [f32; 2] {
        if !self.active {
            return [0.0; 2];
        }
        let tf = t as f64;
        let u = ((tf - self.start) / (self.end - self.start)).clamp(0.0, 1.0);
        let w = (0.5 - 0.5 * (PI * u).cos()) as f32;
        let read = |g: Grain| h.read(g.m + g.a * (tf - g.t_c), g.a > 1.0);
        if self.cur.is_some_and(|g| g.tapered()) || self.next.is_some_and(|g| g.tapered()) {
            // A grain's weight is its taper, or the crossfade's half where it has none; the
            // pair's sum then is not one, so it is divided out.
            let weigh = |g: Option<Grain>, crossfade: f32| match g {
                Some(g) if g.tapered() => (g.taper_at(tf), Some(g)),
                Some(g) => (crossfade, Some(g)),
                None => (0.0, None),
            };
            let (wc, c) = weigh(self.cur, 1.0 - w);
            let (wn, n) = weigh(self.next, w);
            let mut sum = [0.0f32; 2];
            for (weight, g) in [(wc, c), (wn, n)] {
                if let (true, Some(g)) = (weight > 0.0, g) {
                    let x = read(g);
                    sum[0] += weight * x[0];
                    sum[1] += weight * x[1];
                }
            }
            let divisor = (wc + wn).max(TAPER_SUM_FLOOR);
            return [sum[0] / divisor, sum[1] / divisor];
        }
        match (self.cur.map(read), self.next.map(read)) {
            (Some(c), Some(n)) => [(1.0 - w) * c[0] + w * n[0], (1.0 - w) * c[1] + w * n[1]],
            // The first grain after a gap has no rising half, the last no falling one:
            // nothing to overlap, so the missing side is the other's whole.
            (None, Some(n)) => n,
            (Some(c), None) => [(1.0 - w) * c[0], (1.0 - w) * c[1]],
            (None, None) => [0.0; 2],
        }
    }
}

struct Look {
    ratio: f32,
    period: f32,
    voiced: bool,
}

struct Plan {
    q: u64,
    l: f64,
    voiced: bool,
    period: f32,
}

pub struct Shifter {
    sample_rate: f32,
    pmin: f32,
    pmax: f32,
    ratio: (f32, f32),
    l_min: f64,
    l_max: f64,
    latency: u64,
    lookup_lag: u64,
    max_call: usize,
    decimation: usize,
    decimated_lag: usize,
    crossfade_step: f32,
    unvoiced_half: f64,
    h: History,
    marks: Marks,
    voiced: Pair,
    unvoiced: Pair,
    /// How much of the unvoiced stream is the jittered grains rather than the exact delayed
    /// input: 0 while Character is exactly 0, ramped over the voicing crossfade's length
    /// either way, so leaving 0 does not jump to a grain's jittered read position.
    unvoiced_grains: f32,
    rng: XorShift64Star,
    /// The period of the newest lookup that had a usable f0, held through unvoiced frames
    /// (the voiced stream's grains go on at it while it fades out). The lookups run in
    /// frame order whatever the block cut, so what it holds does not depend on the cut.
    held_period: f32,
    gain: f32,
    character_bits: u32,
    a: f64,
}

fn anti_alias(a: f32, sample_rate: f32) -> BiquadCoeffs {
    BiquadCoeffs::from_params(
        &FilterParams {
            kind: FilterKind::LowPass,
            freq_hz: anti_alias_cutoff_hz(a, sample_rate),
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        },
        sample_rate,
    )
}

impl Shifter {
    pub fn new(cfg: Config) -> Self {
        let sr = cfg.sample_rate as f32;
        let (pmin, pmax) = cfg.periods();
        let (l_min, l_max) = output_periods(&cfg);
        let latency = latency_frames(&cfg) as u64;
        let capacity = latency as usize + 8 * pmax.ceil() as usize + 64;
        Shifter {
            sample_rate: sr,
            pmin,
            pmax,
            ratio: ratio_range(),
            l_min,
            l_max,
            latency,
            lookup_lag: lookup_lag_frames(&cfg),
            max_call: cfg.max_call_frames,
            decimation: cfg.decimation.max(1),
            decimated_lag: cfg.decimated_lag_samples,
            crossfade_step: 1.0 / (CROSSFADE_SECONDS * sr),
            unvoiced_half: (UNVOICED_HALF_SECONDS * sr).round() as f64,
            h: History::new(
                capacity,
                cfg.decimation,
                cfg.decimated_lag_samples,
                anti_alias(1.0, sr),
            ),
            marks: Marks::default(),
            voiced: Pair::default(),
            unvoiced: Pair::default(),
            unvoiced_grains: 0.0,
            rng: XorShift64Star::new(JITTER_SEED),
            held_period: pmax,
            gain: 0.0,
            character_bits: 0f32.to_bits(),
            a: 1.0,
        }
    }

    pub fn latency_frames(&self) -> usize {
        self.latency as usize
    }

    /// The longest call `process` accepts (the tracker's, as given in the `Config`).
    pub fn max_call_frames(&self) -> usize {
        self.max_call
    }

    /// Back to the state of a new shifter; frames count from 0 again.
    pub fn reset(&mut self) {
        self.h.reset();
        self.marks.clear();
        self.voiced = Pair::default();
        self.unvoiced = Pair::default();
        self.unvoiced_grains = 0.0;
        self.rng = XorShift64Star::new(JITTER_SEED);
        self.held_period = self.pmax;
        self.gain = 0.0;
        self.set_character(0.0);
    }

    /// Reads of frames the stream had not reached (always 0 when the latency geometry holds).
    pub fn reads_past_newest(&self) -> u64 {
        self.h.late_reads()
    }

    /// Shifts one block. The four slices share a length.
    pub fn process(&mut self, input: &Input, lookup: Lookup, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = input
            .left
            .len()
            .min(input.right.len())
            .min(out_l.len())
            .min(out_r.len());
        debug_assert!(
            n <= self.max_call,
            "a call of {n} frames is past max_call_frames {}",
            self.max_call
        );
        self.h.ingest(input.decimated, input.decimated_newest_frame);
        self.set_character(input.character_st);
        for i in 0..n {
            self.h.push(input.left[i], input.right[i]);
            let t = self.h.newest();
            self.step_voiced(lookup, t);
            self.step_unvoiced(t);
            let v = self.voiced.sample(&self.h, t);
            let u = self.unvoiced_sample(t);
            self.fade(lookup, t);
            let g = self.gain;
            let mix = |v: f32, u: f32| {
                if g <= 0.0 {
                    u
                } else if g >= 1.0 {
                    v
                } else {
                    g * v + (1.0 - g) * u
                }
            };
            out_l[i] = mix(v[0], u[0]);
            out_r[i] = mix(v[1], u[1]);
        }
    }

    fn set_character(&mut self, st: f32) {
        let st = if st.is_finite() {
            st.clamp(-MAX_CHARACTER_ST, MAX_CHARACTER_ST)
        } else {
            0.0
        };
        if st.to_bits() == self.character_bits {
            return;
        }
        self.character_bits = st.to_bits();
        self.a = if st == 0.0 {
            1.0
        } else {
            2f64.powf(st as f64 / 12.0)
        };
        self.h.retune(anti_alias(self.a as f32, self.sample_rate));
    }

    /// The lookup at `frame`, sanitised, while the output is at input frame `t`. A frame the
    /// tracker has not stamped yet (past `t - lookup_lag`) holds the newest estimate forward:
    /// the correction for it lands up to one output period late, and the latency does not
    /// have to cover the tracker's worst-case lag. The clamp depends on `t` alone, never on
    /// the block, so the lookups (and the output) are the same however the stream is cut.
    fn look(&mut self, lookup: Lookup, t: u64, frame: u64) -> Look {
        // Nothing is stamped before the first estimate: unvoiced, the lookup not asked.
        let (ratio, f0, voiced) = match t.checked_sub(self.lookup_lag) {
            Some(known) => lookup(frame.min(known)),
            None => (1.0, 0.0, false),
        };
        let have_period = f0.is_finite() && f0 > 0.0;
        if have_period {
            self.held_period = (self.sample_rate / f0).clamp(self.pmin, self.pmax);
        }
        let voiced = voiced && have_period;
        let ratio = if voiced && ratio.is_finite() && ratio > 0.0 {
            ratio.clamp(self.ratio.0, self.ratio.1)
        } else {
            1.0
        };
        Look {
            ratio,
            period: self.held_period,
            voiced,
        }
    }

    /// The next grain of a segment starting at output frame `start`, the output being at
    /// input frame `t`: how long the segment runs, where its input centre is, and whether the
    /// frame there is voiced. `guess` is the segment length the lookup position is first worked
    /// out with (the previous segment's); extra passes settle it when there is none. The
    /// centre itself is placed with the segment's own length, so the mark chosen for it is the
    /// one nearest where the grain's centre really lands.
    fn plan(&mut self, lookup: Lookup, t: u64, start: f64, guess: f64, passes: usize) -> Plan {
        let mut l = guess.clamp(self.l_min, self.l_max);
        let mut plan = Plan {
            q: 0,
            l,
            voiced: false,
            period: self.held_period,
        };
        let latency = self.latency as f64;
        for _ in 0..passes {
            let q = start + l - latency;
            if q < 0.0 {
                return plan;
            }
            let look = self.look(lookup, t, q.round() as u64);
            l = (look.period as f64 / look.ratio as f64).clamp(self.l_min, self.l_max);
            plan = Plan {
                q: 0,
                l,
                voiced: look.voiced,
                period: look.period,
            };
        }
        let q = start + l - latency;
        if q < 0.0 {
            plan.voiced = false;
        } else {
            plan.q = q.round() as u64;
        }
        plan
    }

    /// The mark for a grain whose input centre is nominally `q`: the nearest one, or a new
    /// series seeded at `q` when none is within 1.5 periods.
    fn choose_mark(&mut self, q: u64, period: f32) -> f64 {
        let q = q as f64;
        match self.marks.nearest(q) {
            Some(m) if (m - q).abs() <= 1.5 * period as f64 => m,
            _ => {
                let seed = seed_mark(&self.h, q, period);
                self.marks.clear();
                self.marks.push(seed);
                seed
            }
        }
    }

    fn extend_marks(&mut self, lookup: Lookup, t: u64) {
        while let Some(prev) = self.marks.last() {
            let prev_frame = prev.ceil() as u64;
            let period = self.look(lookup, t, prev_frame).period;
            if t < prev_frame + search_reach(period, self.decimation, self.decimated_lag) {
                return;
            }
            let next = next_mark(&self.h, prev, period);
            self.marks.push(next);
        }
    }

    fn step_voiced(&mut self, lookup: Lookup, t: u64) {
        self.extend_marks(lookup, t);
        let tf = t as f64;
        if !self.voiced.active {
            let plan = self.plan(lookup, t, tf, self.l_max, 2);
            if plan.voiced {
                let m = self.choose_mark(plan.q, plan.period);
                let t_c = tf + plan.l;
                self.voiced = Pair {
                    cur: None,
                    next: Some(Grain {
                        m,
                        t_c,
                        a: self.a,
                        period: plan.period as f64,
                    }),
                    start: tf,
                    end: t_c,
                    active: true,
                    closing: false,
                };
            }
            return;
        }
        if tf < self.voiced.end {
            return;
        }
        let start = self.voiced.end;
        let finished = start - self.voiced.start;
        if self.voiced.closing {
            self.voiced = Pair::default();
            self.marks.clear();
            return;
        }
        self.voiced.cur = self.voiced.next;
        self.voiced.start = start;
        let plan = self.plan(lookup, t, start, finished, 1);
        // Grains go on while the voiced stream is still audible (the crossfade out), at the
        // held period and ratio 1.
        if plan.voiced || self.gain > 0.0 {
            let m = self.choose_mark(plan.q, plan.period);
            let t_c = start + plan.l;
            self.voiced.next = Some(Grain {
                m,
                t_c,
                a: self.a,
                period: plan.period as f64,
            });
            self.voiced.end = t_c;
        } else {
            self.voiced.next = None;
            self.voiced.end = start + finished;
            self.voiced.closing = true;
        }
    }

    /// Short grains at fixed spacing, while Character is away from 0 and for one crossfade
    /// after it returns there (at 0 the unvoiced stream is the delayed input itself).
    fn step_unvoiced(&mut self, t: u64) {
        let target = if self.a == 1.0 { 0.0 } else { 1.0 };
        self.unvoiced_grains = if target > self.unvoiced_grains {
            (self.unvoiced_grains + self.crossfade_step).min(1.0)
        } else {
            (self.unvoiced_grains - self.crossfade_step).max(target)
        };
        if self.a == 1.0 && self.unvoiced_grains == 0.0 {
            // The stream is the delayed input; a pair left over would restart from the past.
            self.unvoiced = Pair::default();
            return;
        }
        let tf = t as f64;
        let half = self.unvoiced_half;
        if self.unvoiced.active && tf < self.unvoiced.end {
            return;
        }
        let start = if self.unvoiced.active {
            self.unvoiced.end
        } else {
            tf
        };
        let t_c = start + half;
        let jitter = self.rng.next_bipolar() * UNVOICED_JITTER * half;
        let grain = Grain {
            m: t_c - self.latency as f64 + jitter,
            t_c,
            a: self.a,
            period: 0.0,
        };
        self.unvoiced = Pair {
            cur: self.unvoiced.next,
            next: Some(grain),
            start,
            end: t_c,
            active: true,
            closing: false,
        };
    }

    fn unvoiced_sample(&self, t: u64) -> [f32; 2] {
        let dry = |this: &Self| match t.checked_sub(this.latency) {
            Some(i) => this.h.raw_at(i),
            None => [0.0; 2],
        };
        let x = self.unvoiced_grains;
        if x <= 0.0 {
            return dry(self);
        }
        let grains = self.unvoiced.sample(&self.h, t);
        if x >= 1.0 {
            return grains;
        }
        let dry = dry(self);
        [
            (1.0 - x) * dry[0] + x * grains[0],
            (1.0 - x) * dry[1] + x * grains[1],
        ]
    }

    /// Moves the crossfade toward the voicing of the input frame now being output.
    fn fade(&mut self, lookup: Lookup, t: u64) {
        let target = match t.checked_sub(self.latency) {
            Some(frame) if self.voiced.active => self.look(lookup, t, frame).voiced,
            _ => false,
        };
        self.gain = if target {
            (self.gain + self.crossfade_step).min(1.0)
        } else {
            (self.gain - self.crossfade_step).max(0.0)
        };
    }
}
