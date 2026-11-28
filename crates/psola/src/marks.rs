//! Pitch marks: where in the input one period ends and the next begins. The next mark is
//! the last plus the detected period, snapped to the best normalised cross-correlation with
//! the segment behind the last (the window ends just past the mark, so a mark can be placed
//! as soon as the input has reached that): searched on the tracker's 12 kHz signal, then at
//! full rate.

use crate::history::History;

/// How far the snap may move a mark from last + period, in periods.
pub(crate) const SNAP_PERIODS: f32 = 0.25;
/// Half the correlation window, in periods (the window is `2 * half` long and ends
/// `CORR_AHEAD_PERIODS` past the mark).
pub(crate) const CORR_HALF_PERIODS: f32 = 0.4;
/// How far past the mark the window reaches, in periods: far enough to hold the pulse the mark
/// sits on (a window ending at the mark would see only what rings before it, and place the
/// mark by the rounding of that) and about a cycle of the first formant's ringing after it
/// (0.12 to 0.33 periods for 300 to 800 Hz formants on 100 to 200 Hz voices). The search
/// reach, and with it the latency, grows with this past 0.22: that is the longest window
/// that costs nothing, and the best of 0.18 to 0.22 on breathy and jittery vowels over 12
/// noise seeds (`marks_on_a_breathy_vowel_do_not_hunt`).
const CORR_AHEAD_PERIODS: f32 = 0.22;
/// The full-rate pass searches this many lags either side of the coarse winner: the coarse
/// search steps `decimation` frames, so the true lag lies up to half a step from its winner.
fn fine_lags(decimation: i64) -> i64 {
    (decimation / 2).max(2)
}
const MARKS: usize = 8;
/// A mark is off the pulses when the loudest sample within `ON_PULSE_REACH_PERIODS` of it is
/// below this share of the loudest one within half a period of the nominal position: it is
/// reseeded there. The reach is a window, not the mark's own sample: breath or noise on a
/// voiced signal puts a single sample under half the maximum most of the time.
const ON_PULSE_SHARE: f32 = 0.5;
const ON_PULSE_REACH_PERIODS: f32 = 0.1;

/// The newest marks (input frames, fractional), oldest first.
#[derive(Default)]
pub(crate) struct Marks {
    pos: [f64; MARKS],
    len: usize,
}

impl Marks {
    pub fn last(&self) -> Option<f64> {
        self.len.checked_sub(1).map(|i| self.pos[i])
    }

    pub fn push(&mut self, mark: f64) {
        if self.len == MARKS {
            self.pos.copy_within(1.., 0);
            self.len -= 1;
        }
        self.pos[self.len] = mark;
        self.len += 1;
    }

    #[cfg(test)]
    pub fn all(&self) -> &[f64] {
        &self.pos[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn nearest(&self, q: f64) -> Option<f64> {
        self.pos[..self.len]
            .iter()
            .copied()
            .min_by(|a, b| (a - q).abs().total_cmp(&(b - q).abs()))
    }
}

/// Half the correlation window in input frames.
pub(crate) fn corr_half(period: f32) -> i64 {
    ((CORR_HALF_PERIODS * period).round() as i64).max(4)
}

/// How far past a mark the correlation window ends, in frames.
fn corr_ahead(period: f32) -> i64 {
    ((CORR_AHEAD_PERIODS * period).round() as i64).max(2)
}

/// How many frames past a mark the search for the next one reads: the correlation windows
/// end just past the candidate, the recovery rule and the seed look half a period past the nominal
/// position. `decimated_lag` is the tracker's `decimated_lag_samples`: a decimated sample is
/// complete that many samples after its frame.
pub(crate) fn search_reach(period: f32, decimation: usize, decimated_lag: usize) -> u64 {
    let correlation = ((1.0 + SNAP_PERIODS) * period).ceil() as u64
        + corr_ahead(period) as u64
        + fine_lags(decimation as i64) as u64
        + (decimation * (1 + decimated_lag)) as u64;
    let recovery = (1.5 * period).ceil() as u64 + 1;
    correlation.max(recovery) + 2
}

/// Normalised cross-correlation of two windows of `2 * half` samples; `k` runs from
/// `-2 * half` to -1, so each window ends just before its own origin.
fn ncc(a: impl Fn(i64) -> f32, b: impl Fn(i64) -> f32, half: i64) -> f32 {
    let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
    for k in -2 * half..0 {
        let (x, y) = (a(k), b(k));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    let energy = aa * bb;
    if energy > 1e-20 {
        ab / energy.sqrt()
    } else {
        0.0
    }
}

/// The mark after `prev`, one `period` later give or take the snap. The history must hold
/// `search_reach(period, ..)` frames past `prev`.
///
/// The snap follows the previous grain, so a chain that starts off the pulses (a lookup that
/// said half the period for a while leaves one) would stay off them: the correlation is as
/// happy half a period out. A snapped mark with nothing loud
/// near it (against the loudest sample around the nominal position) is therefore replaced by
/// the seed rule's choice there, which walks the
/// chain back onto a pulse; a chain on the pulses never trips it.
///
/// The windows sit on whole frames, but the shift that best aligns them is found to a
/// fraction (a parabola through the correlation peak) and added to `prev` itself, so the
/// marks follow a period that is not a whole number of frames instead of drifting by the
/// rounding.
pub(crate) fn next_mark(h: &History, prev: f64, period: f32) -> f64 {
    let step = period.round() as i64;
    let spread = (SNAP_PERIODS * period).round() as i64;
    let half = corr_half(period);
    let dec = h.decimation();
    let half_d = (half / dec).max(2);
    let anchor = prev.round() as i64;
    let ahead = corr_ahead(period);
    let anchor_d = (anchor + dec / 2) / dec + (ahead / dec).max(1);
    // Start at zero: no positive correlation (silence, anti-phase) leaves the nominal mark.
    let mut best = (0.0f32, None);
    for lag in (step - spread) / dec..=(step + spread + dec - 1) / dec {
        let s = ncc(
            |k| h.decimated_at(anchor_d + k),
            |k| h.decimated_at(anchor_d + lag + k),
            half_d,
        );
        if s > best.0 {
            best = (s, Some(lag));
        }
    }
    let nominal = prev + period as f64;
    let Some(lag) = best.1 else {
        return nominal;
    };
    let coarse = anchor + lag * dec;
    let score = |c: i64| {
        ncc(
            |k| h.mono_at(anchor + ahead + k),
            |k| h.mono_at(c + ahead + k),
            half,
        )
    };
    let mut fine = (f32::MIN, coarse);
    let reach = fine_lags(dec);
    for c in coarse - reach..=coarse + reach {
        let s = score(c);
        if s > fine.0 {
            fine = (s, c);
        }
    }
    let (peak, c) = fine;
    let (before, after) = (score(c - 1), score(c + 1));
    let curve = before - 2.0 * peak + after;
    let delta = if curve < 0.0 {
        (0.5 * (before - after) / curve).clamp(-0.5, 0.5) as f64
    } else {
        0.0
    };
    let spread = spread as f64;
    let snapped = (prev + (c - anchor) as f64 + delta).clamp(nominal - spread, nominal + spread);
    let (top, _) = loudest(h, nominal.round() as i64, (period / 2.0).round() as i64);
    let (near, _) = loudest(
        h,
        snapped.round() as i64,
        (ON_PULSE_REACH_PERIODS * period).round() as i64,
    );
    if near < ON_PULSE_SHARE * top {
        #[cfg(test)]
        RESEEDS.with(|r| r.set(r.get() + 1));
        seed_mark(h, nominal, period)
    } else {
        snapped
    }
}

// How many marks the recovery rule reseeded on this thread (tests count them).
#[cfg(test)]
thread_local! {
    pub(crate) static RESEEDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The loudest sample within `half` frames of `centre`: its level and frame.
fn loudest(h: &History, centre: i64, half: i64) -> (f32, i64) {
    let mut best = (-1.0f32, centre);
    for i in centre - half..=centre + half {
        let s = h.mono_at(i).abs();
        if s > best.0 {
            best = (s, i);
        }
    }
    best
}

/// Where a new series of marks starts: the loudest frame within half a period of `q`,
/// refined to a fraction, so the marks sit on a pulse of the waveform (the Hann window of a
/// grain is then centred on it) rather than on an arbitrary phase of it.
pub(crate) fn seed_mark(h: &History, q: f64, period: f32) -> f64 {
    let (_, i) = loudest(h, q.round() as i64, (period / 2.0).round() as i64);
    let sign = if h.mono_at(i) < 0.0 { -1.0 } else { 1.0 };
    let (a, b, c) = (
        sign * h.mono_at(i - 1),
        sign * h.mono_at(i),
        sign * h.mono_at(i + 1),
    );
    let curve = a - 2.0 * b + c;
    let delta = if curve < 0.0 {
        (0.5 * (a - c) / curve).clamp(-0.5, 0.5) as f64
    } else {
        0.0
    };
    (i as f64 + delta).max(0.0)
}
