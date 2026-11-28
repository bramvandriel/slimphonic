//! A streaming pitch tracker: [`PitchTracker`] takes a mono stream in blocks of any
//! size and reports one [`Estimate`] per hop. YIN's core (`yin.rs`, shared with the
//! offline `detect_root`) runs on a low-passed, decimated copy; four guards keep a
//! voice from jumping an octave; the buffers are sized in `new`, so `process` never
//! allocates and its estimates do not depend on how the stream is cut into blocks.

use crate::yin;
use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};

/// The rate the analysis runs at: the decimation factor is `round(sr / this)`, at least 1.
const DECIMATED_RATE_HZ: f32 = 12_000.0;
/// Estimates per second: a hop is 128 frames at 48 kHz (2.67 ms), the same time at any rate.
const HOPS_PER_SECOND: f32 = 375.0;
/// The decimator's corner as a share of the decimated rate, and its 12 dB/oct stages.
const DECIMATOR_CORNER: f32 = 0.35;
const DECIMATOR_STAGES: usize = 3;

/// The data one estimate looks at, in periods of the floor, while no note is tracked.
const ACQUIRE_PERIODS: f32 = 3.0;
/// The integration window once a note is tracked, in periods of that note (2.5-3), and its
/// lower clamp in seconds.
const TRACK_WINDOW_PERIODS: f32 = 2.75;
const MIN_WINDOW_SECONDS: f32 = 0.004;
/// The longest lag searched, as a share above the floor's period, so a tone at the floor
/// has both neighbours for the parabola. A voice below `floor / this` has no dip in range.
const LAG_MARGIN: f32 = 1.06;

/// A dip counts at or below this CMNDF depth (YIN's absolute threshold).
const DIP_THRESHOLD: f32 = 0.12;
/// Dips this close in depth to the first are told apart by continuity (guard 2).
const DIP_TIE: f32 = 0.03;
/// An octave jump is 1200 cents plus or minus this (guards 3 and 4).
const OCTAVE_TOLERANCE_CENTS: f32 = 80.0;
/// Hops before an octave jump is accepted when it is as confident as the note it leaves
/// (within `JUMP_CONFIDENCE_MARGIN`), and before it is accepted regardless.
const JUMP_CONFIDENT_HOPS: u32 = 4;
const JUMP_ANY_HOPS: u32 = 8;
const JUMP_CONFIDENCE_MARGIN: f32 = 0.03;

/// Voicing starts below `DIP_THRESHOLD` and above `VOICED_ON_DB`; it lasts while a dip
/// near the tracked period stays below `KEEP_THRESHOLD` and the level above `VOICED_OFF_DB`.
const VOICED_ON_DB: f32 = -50.0;
const VOICED_OFF_DB: f32 = -55.0;
const KEEP_THRESHOLD: f32 = 0.20;
/// How long the last period is still reported after voicing ends.
const HOLD_SECONDS: f32 = 0.020;
const MAX_DIPS: usize = 8;

/// What the tracker knows about the sound at one hop. No plugin types: a later
/// voice-to-MIDI controller reads the same record as the pitch corrector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// The absolute input frame the estimate describes: the analysed span's centre, less the
    /// decimator's group delay (the low-passed copy runs that much behind the input).
    pub frame: u64,
    /// The pitch in Hz after the guards; the last one held for 20 ms after voicing ends, 0
    /// when there is none.
    pub f0_hz: f32,
    /// 1 minus the CMNDF depth of the dip behind `f0_hz` (of the best lag when unvoiced), 0..1.
    pub confidence: f32,
    pub voiced: bool,
    /// Linear RMS of the newest analysis window of the low-passed signal.
    pub rms: f32,
}

#[derive(Clone, Copy)]
struct Dip {
    period: f32,
    depth: f32,
}

/// The note being tracked: its period in decimated samples and the confidence it was
/// accepted at.
#[derive(Clone, Copy)]
struct Note {
    period: f32,
    confidence: f32,
}

pub struct PitchTracker {
    decimation: usize,
    dec_rate: f32,
    lowpass: Option<BiquadCascade>,
    /// The low-pass's delay at low frequencies, in input frames.
    group_delay: f32,
    /// Sizes below are in decimated samples.
    hop: usize,
    tau_min: usize,
    tau_max: usize,
    acquire_window: usize,
    min_window: usize,
    hold: u64,
    on_rms: f32,
    off_rms: f32,

    frame: u64,
    decimated: u64,
    hist: Vec<f32>,
    fill: usize,
    d: Vec<f32>,
    dn: Vec<f32>,
    note: Option<Note>,
    voiced: bool,
    last_voiced: u64,
    jump_hops: u32,
    jump_up: bool,
}

impl PitchTracker {
    /// `floor_hz` (70 or 100) is the lowest tracked pitch; a voice below it is unvoiced,
    /// never read at its octave. `ceiling_hz` is 1000.
    pub fn new(sample_rate: u32, floor_hz: f32, ceiling_hz: f32) -> Self {
        let sr = sample_rate as f32;
        let decimation = ((sr / DECIMATED_RATE_HZ).round() as usize).max(1);
        let dec_rate = sr / decimation as f32;
        let (lowpass, group_delay) = if decimation > 1 {
            let coeffs = BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::LowPass,
                    freq_hz: DECIMATOR_CORNER * dec_rate,
                    gain_db: 0.0,
                    q: BUTTERWORTH_Q,
                },
                sr,
            );
            let stage = (coeffs.b1 + 2.0 * coeffs.b2) / (coeffs.b0 + coeffs.b1 + coeffs.b2)
                - (coeffs.a1 + 2.0 * coeffs.a2) / (1.0 + coeffs.a1 + coeffs.a2);
            (
                Some(BiquadCascade::new(coeffs, DECIMATOR_STAGES)),
                stage as f32 * DECIMATOR_STAGES as f32,
            )
        } else {
            (None, 0.0)
        };
        let longest = dec_rate / floor_hz;
        let tau_max = (LAG_MARGIN * longest).ceil() as usize + 2;
        let tau_min = ((dec_rate / ceiling_hz) as usize).max(2);
        let span = (ACQUIRE_PERIODS * longest).ceil() as usize;
        assert!(
            span > tau_max && tau_max > tau_min + 3,
            "floor and ceiling too close"
        );
        PitchTracker {
            decimation,
            dec_rate,
            lowpass,
            group_delay,
            hop: ((dec_rate / HOPS_PER_SECOND).round() as usize).max(1),
            tau_min,
            tau_max,
            acquire_window: span - tau_max,
            min_window: (MIN_WINDOW_SECONDS * dec_rate) as usize,
            hold: (HOLD_SECONDS * dec_rate) as u64,
            on_rms: decibel::db_to_gain(VOICED_ON_DB),
            off_rms: decibel::db_to_gain(VOICED_OFF_DB),
            frame: 0,
            decimated: 0,
            hist: vec![0.0; 4 * span],
            fill: 0,
            d: vec![0.0; tau_max + 1],
            dn: vec![1.0; tau_max + 1],
            note: None,
            voiced: false,
            last_voiced: 0,
            jump_hops: 0,
            jump_up: false,
        }
    }

    /// Feed the next block of the mono stream; `out` gets every estimate whose hop ends
    /// inside it (none until the first window is full).
    pub fn process(&mut self, mono: &[f32], mut out: impl FnMut(Estimate)) {
        for &x in mono {
            let x = if x.is_finite() { x } else { 0.0 };
            let y = match &mut self.lowpass {
                Some(f) => f.process(x),
                None => x,
            };
            if self.frame.is_multiple_of(self.decimation as u64) {
                self.push(y);
                if self.decimated.is_multiple_of(self.hop as u64) {
                    if let Some(e) = self.analyse() {
                        out(e);
                    }
                }
            }
            self.frame += 1;
        }
    }

    /// Input frames per hop.
    pub fn hop_frames(&self) -> usize {
        self.hop * self.decimation
    }

    /// The decimation factor and the rate of the signal the analysis runs on.
    pub fn decimation(&self) -> usize {
        self.decimation
    }

    pub fn decimated_rate(&self) -> f32 {
        self.dec_rate
    }

    /// The low-passed, decimated signal the last `process` call left, oldest first (at least
    /// the acquiring span once the stream is that long), and the input frame of its newest
    /// sample. A shifter's coarse mark search reads this instead of decimating again.
    pub fn decimated_history(&self) -> (&[f32], u64) {
        let newest = self.decimated.saturating_sub(1) * self.decimation as u64;
        (&self.hist[..self.fill], newest)
    }

    fn push(&mut self, y: f32) {
        if self.fill == self.hist.len() {
            let keep = self.hist.len() / 4;
            self.hist.copy_within(self.fill - keep.., 0);
            self.fill = keep;
        }
        self.hist[self.fill] = y;
        self.fill += 1;
        self.decimated += 1;
    }

    fn analyse(&mut self) -> Option<Estimate> {
        let w = match self.note {
            Some(n) => ((TRACK_WINDOW_PERIODS * n.period).round() as usize)
                .clamp(self.min_window, self.acquire_window),
            None => self.acquire_window,
        };
        if self.fill < w + self.tau_max {
            return None;
        }
        let hist = &self.hist[..self.fill];
        let energy: f32 = hist[hist.len() - w..].iter().map(|x| x * x).sum();
        let rms = (energy / w as f32).sqrt();

        let mut dips = [Dip {
            period: 0.0,
            depth: 1.0,
        }; MAX_DIPS];
        let mut count = 0;
        let mut best = 1.0f32;
        if rms > self.off_rms {
            yin::difference(hist, w, &mut self.d);
            yin::cmndf(&self.d, &mut self.dn);
            best = self.dn[self.tau_min..self.tau_max]
                .iter()
                .fold(1.0, |a, &b| a.min(b));
            let mut from = self.tau_min;
            while count < MAX_DIPS {
                let Some(t) = yin::next_dip(&self.dn, from, self.tau_max, DIP_THRESHOLD) else {
                    break;
                };
                from = t + 1;
                // A dip still falling at the edge of the lag range is a tone below the
                // floor, whose period lies beyond it: not a dip.
                if self.dn[t + 1] < self.dn[t] || t + 1 >= self.tau_max {
                    break;
                }
                dips[count] = Dip {
                    period: yin::parabolic(&self.d, t),
                    depth: self.dn[t],
                };
                count += 1;
                while from < self.tau_max && self.dn[from] < DIP_THRESHOLD {
                    from += 1;
                }
            }
        }

        let prior = if self.voiced { self.note } else { None };
        let found = if count > 0 && (self.voiced || rms > self.on_rms) {
            Some(self.guard(&dips[..count], prior))
        } else if let Some(n) = prior {
            self.keep(n).map(|d| (d.period, d.depth, false))
        } else {
            None
        };

        let reference = self
            .note
            .map_or(self.tau_max as f32 / LAG_MARGIN, |n| n.period);
        let (f0_hz, confidence, voiced, tau) = match found {
            Some((period, depth, held)) => {
                self.voiced = true;
                self.last_voiced = self.decimated;
                let confidence = (1.0 - depth).clamp(0.0, 1.0);
                if !held {
                    self.note = Some(Note { period, confidence });
                } else if let Some(n) = &mut self.note {
                    n.period = period;
                }
                (self.dec_rate / period, confidence, true, period)
            }
            None => {
                self.voiced = false;
                self.jump_hops = 0;
                if self.decimated - self.last_voiced > self.hold {
                    self.note = None;
                }
                let f0 = self.note.map_or(0.0, |n| self.dec_rate / n.period);
                (f0, (1.0 - best).clamp(0.0, 1.0), false, reference)
            }
        };
        Some(Estimate {
            frame: self.stamp(w, tau),
            f0_hz,
            confidence,
            voiced,
            rms,
        })
    }

    /// Guards 1-4 over the dips below the threshold, oldest lag first: the period, its
    /// depth, and whether a pending octave jump made it a held value.
    fn guard(&mut self, dips: &[Dip], prior: Option<Note>) -> (f32, f32, bool) {
        // Guard 1: the FIRST dip below the threshold, never the global minimum: a
        // periodic signal also dips at every multiple of its period, and a strong
        // harmonic can dip deeper at half of it.
        let first = dips[0];
        let Some(note) = prior else {
            self.jump_hops = 0;
            return (first.period, first.depth, false);
        };
        // Guard 2: among dips nearly as deep as the first, the one nearest the previous
        // period, so two near-equal candidates do not flip from hop to hop.
        let away = |p: f32| (p / note.period).log2().abs();
        let mut pick = first;
        for d in &dips[1..] {
            if d.depth <= first.depth + DIP_TIE && away(d.period) < away(pick.period) {
                pick = *d;
            }
        }
        // Guard 3: a first dip an octave from the note is a jump to prove, not to follow:
        // accepted after 4 hops when it is as confident as the note, after 8 regardless.
        let accepted = match octave(first.period, note.period) {
            Some(up) => {
                self.jump_hops = if self.jump_hops > 0 && up == self.jump_up {
                    self.jump_hops + 1
                } else {
                    1
                };
                self.jump_up = up;
                let as_sure = 1.0 - first.depth >= note.confidence - JUMP_CONFIDENCE_MARGIN;
                self.jump_hops >= JUMP_ANY_HOPS
                    || (self.jump_hops >= JUMP_CONFIDENT_HOPS && as_sure)
            }
            None => {
                self.jump_hops = 0;
                false
            }
        };
        if accepted {
            self.jump_hops = 0;
            return (first.period, first.depth, false);
        }
        // Guard 4: whatever is reported is moved by an octave toward the previous pitch
        // unless guard 3 accepted the jump, so a one-hop slip never reaches the estimates.
        let mut period = pick.period;
        if let Some(up) = octave(period, note.period) {
            period *= if up { 2.0 } else { 0.5 };
        }
        (period, pick.depth, self.jump_hops > 0)
    }

    /// Hysteresis: no dip under the threshold, but one under `KEEP_THRESHOLD` close to the
    /// tracked period keeps the voicing.
    fn keep(&self, note: Note) -> Option<Dip> {
        let spread = (OCTAVE_TOLERANCE_CENTS / 1200.0).exp2();
        let lo = ((note.period / spread) as usize).max(self.tau_min);
        let hi = ((note.period * spread).ceil() as usize).min(self.tau_max - 1);
        let t = (lo..=hi).min_by(|&a, &b| self.dn[a].total_cmp(&self.dn[b]))?;
        (self.dn[t] < KEEP_THRESHOLD).then(|| Dip {
            period: yin::parabolic(&self.d, t),
            depth: self.dn[t],
        })
    }

    /// The input frame at the centre of what the estimate looked at: `w` samples compared
    /// with themselves `tau` earlier, less the low-pass's delay.
    fn stamp(&self, w: usize, tau: f32) -> u64 {
        let newest = self.decimated.saturating_sub(1) * self.decimation as u64;
        let back = (w as f32 + tau - 1.0) * 0.5 * self.decimation as f32 + self.group_delay;
        newest.saturating_sub(back.round() as u64)
    }
}

/// Whether `period` is an octave from `reference`: `Some(true)` when it is an octave up
/// (half the period), `Some(false)` an octave down.
fn octave(period: f32, reference: f32) -> Option<bool> {
    let cents = 1200.0 * (reference / period).log2();
    if (cents.abs() - 1200.0).abs() <= OCTAVE_TOLERANCE_CENTS {
        Some(cents > 0.0)
    } else {
        None
    }
}

#[cfg(test)]
#[path = "tracker_tests.rs"]
mod tests;
