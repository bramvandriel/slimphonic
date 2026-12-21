//! A streaming pitch tracker: [`PitchTracker`] takes a mono stream in blocks of any
//! size and reports one [`Estimate`] per hop. YIN's core (`yin.rs`, shared with the
//! offline `detect_root`) runs on a low-passed, decimated copy; four guards keep a
//! voice from jumping an octave; the buffers are sized in `new`, so `process` never
//! allocates and its estimates do not depend on how the stream is cut into blocks.
//!
//! The pitch range is `floor..ceiling`, each with a 6 % margin (a soprano's C6 at 1047 Hz is
//! tracked under a ceiling of 1000): a voice below the floor or above the ceiling is
//! unvoiced, never read at an octave. Known limit: a voice whose fundamental is more than
//! about 17 dB under its second harmonic (H1/H2 under about 0.14) is read at that harmonic,
//! an octave up, until the level or the timbre changes: its half-period dip is too shallow
//! to tell from the rounding of a clean voice (`OCTAVE_BELOW_MIN_DEPTH`).
//!
//! Stamps: every estimate's `frame` is strictly greater than the previous one's and never
//! past the input frame of the hop that produced it. The natural stamp is the centre of
//! the window the estimate looked at; the window is longer while acquiring than while
//! tracking, so the natural stamp jumps back when tracking is lost (and forward when it
//! starts). A stamp that would not pass the previous one is set one frame past it, and
//! the natural stamp takes over again within a few hops: while it catches up the stamp is
//! later than the moment described by at most the jump (at most the acquiring window's
//! reach less the tracking window's, about 12 ms at floor 100 and 19 ms at floor 70). A
//! consumer filling a ring by stamp writes every slot from the previous stamp to the new
//! one with the newer estimate; where the stamp jumped forward that is up to the same
//! 12 or 19 ms of slots carrying the newer value.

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
/// The shortest lag searched is the ceiling's period over this, the floor's 6 % the other
/// way: a soprano's C6 (1047 Hz) is voiced under a ceiling of 1000.
pub const CEILING_MARGIN: f32 = 1.06;

/// A dip counts at or below this CMNDF depth (YIN's absolute threshold).
const DIP_THRESHOLD: f32 = 0.12;
/// The dip depth, at its vertex, that marks a tone above the ceiling: looser than
/// `DIP_THRESHOLD`, because such a tone's period falls between two lags (a C7 dips only to
/// 0.165 at lag 6) while its multiple at 3T lands on one and would be read a twelfth down.
const ABOVE_CEILING_THRESHOLD: f32 = 0.2;
/// A first estimate (no note tracked yet, or an octave jump about to be accepted) looks one
/// octave down, at twice its lag, and takes that lag when its dip is under this share of the
/// first one's and the first one is at least this deep: a strong second harmonic dips at
/// half the period (as deep as the fundamental's share of the energy) but far less than at
/// the whole. A clean voice dips about equally at every multiple of its period; a rounded
/// pulse train measured 0.021 against 0.002 and a vibrato 0.053 against 0.0085, so the
/// ratio and the depth floor are set just outside those.
const OCTAVE_BELOW_RATIO: f32 = 0.1;
const OCTAVE_BELOW_MIN_DEPTH: f32 = 0.035;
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
/// While the level is above the ON threshold a note's voicing is kept by a dip up to twice
/// the note's running dip depth (a low voice with jitter dips shallower and wanders), but
/// never past this: noise has no dip near the tracked period under it.
const KEEP_CEILING: f32 = 0.35;
/// A note's running depth is its shallowest recent dip the strict threshold accepted (a
/// kept dip does not count), falling by this per hop (a time constant of about 0.27 s).
const DEPTH_DECAY: f32 = 0.99;
/// Hops in a row a kept dip may raise a note's running depth (about 32 ms).
const KEPT_FEED_HOPS: u32 = 12;
/// Consecutive hops with no dip near the tracked period (at a usable level) before voicing
/// ends: a breathy voice's CMNDF wanders about the keep threshold.
const UNVOICE_HOPS: u32 = 3;
/// How long the last period is still reported after voicing ends.
const HOLD_SECONDS: f32 = 0.020;
const MAX_DIPS: usize = 8;

/// What the tracker knows about the sound at one hop. No plugin types: a later
/// voice-to-MIDI controller reads the same record as the pitch corrector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// The absolute input frame the estimate describes: the analysed span's centre, less the
    /// decimator's group delay (the low-passed copy runs that much behind the input), made
    /// strictly increasing (see the module doc).
    pub frame: u64,
    /// The pitch in Hz after the guards; the last one held for 20 ms after voicing ends, 0
    /// when there is none. Read `voiced`, not `f0_hz > 0`: the held pitch is not a voice.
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
    /// The depth of the shallowest recent strictly accepted dip behind this note, decaying.
    depth: f32,
    /// Hops in a row the relaxed keep alone has held this note.
    kept_hops: u32,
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
    /// The ceiling's shortest period with its margin, in decimated samples: a dip at a lag
    /// below it is a tone above the ceiling.
    ceiling_lag: f32,
    tau_max: usize,
    /// The floor's period in decimated samples: the longest period ever reported.
    longest: f32,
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
    misses: u32,
    last_stamp: Option<u64>,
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
        let ceiling_lag = dec_rate / (CEILING_MARGIN * ceiling_hz);
        let tau_min = (ceiling_lag as usize).max(2);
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
            ceiling_lag,
            tau_max,
            longest,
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
            misses: 0,
            last_stamp: None,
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

    /// Back to the state of a new tracker (frames count from 0 again), allocating nothing:
    /// the plugin's `reset` runs on the audio thread.
    pub fn reset(&mut self) {
        if let Some(f) = &mut self.lowpass {
            f.reset();
        }
        self.frame = 0;
        self.decimated = 0;
        self.hist.fill(0.0);
        self.fill = 0;
        self.d.fill(0.0);
        self.dn.fill(1.0);
        self.note = None;
        self.voiced = false;
        self.last_voiced = 0;
        self.jump_hops = 0;
        self.jump_up = false;
        self.misses = 0;
        self.last_stamp = None;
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
    /// sample, the same frame convention as `Estimate::frame`: the true input frame that
    /// sample describes, the decimator's group delay subtracted. A shifter's coarse mark
    /// search reads this instead of decimating again.
    pub fn decimated_history(&self) -> (&[f32], u64) {
        let newest = self.decimated.saturating_sub(1) * self.decimation as u64;
        let newest = newest.saturating_sub(self.group_delay.round() as u64);
        (&self.hist[..self.fill], newest)
    }

    /// The decimator's delay in decimated samples, rounded up: `decimated_history` ends this
    /// many samples behind the input frame it is read at (the low-pass runs that far behind),
    /// so a consumer reads only samples at least this far behind its own newest frame.
    pub fn decimated_lag_samples(&self) -> usize {
        (self.group_delay.round() as usize).div_ceil(self.decimation)
    }

    /// The longest `process` call, in input frames, after which `decimated_history` still
    /// reaches back to the end of the previous call: the history keeps at least the
    /// acquiring span (3 floor periods) after every call, and a call adds at most one
    /// sample per `decimation` frames. A consumer of the history (the Fast shifter) chunks
    /// tracker-then-shifter at or under this. At floor 100 / 70 Hz: 1320 / 1888 frames at
    /// 44.1 kHz, 1436 / 2056 at 48 kHz, 2872 / 4112 at 96 kHz.
    pub fn max_call_frames(&self) -> usize {
        (self.hist.len() / 4 - 1) * self.decimation
    }

    /// The most input frames by which the newest estimate's stamp trails the newest input
    /// frame at the moment the estimate is made: the analysed span's centre is that far
    /// behind its newest sample (the acquiring window plus the longest lag, halved), and the
    /// decimator's group delay comes on top. Estimates arrive every `hop_frames()`, which a
    /// consumer adds itself.
    pub fn estimate_lag_frames(&self) -> usize {
        let span = (self.acquire_window + self.tau_max) as f32;
        ((span - 1.0) * 0.5 * self.decimation as f32 + self.group_delay).ceil() as usize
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
        // Without a level there is nothing to read: d and dn are stale, so neither the
        // dips nor `keep` may look at them.
        let mut usable = rms > self.off_rms;
        if usable {
            yin::difference(hist, w, &mut self.d);
            yin::cmndf(&self.d, &mut self.dn);
            // A dip at a lag shorter than the ceiling's period is a tone above the ceiling,
            // whose own period is out of range: the dip the search finds would be its octave
            // below. (A tone at the ceiling itself only falls toward `tau_min`: no dip below.)
            usable = !(2..=self.tau_min).any(|t| {
                self.vertex_depth(t) < ABOVE_CEILING_THRESHOLD
                    && self.dn[t] <= self.dn[t - 1]
                    && self.dn[t + 1] > self.dn[t]
                    && yin::parabolic(&self.d, t) < self.ceiling_lag
            });
        }
        if usable {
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
                if t + 1 >= self.tau_max {
                    break;
                }
                let Some(dip) = self.dip_at(t) else {
                    break;
                };
                dips[count] = dip;
                count += 1;
                while from < self.tau_max && self.dn[from] < DIP_THRESHOLD {
                    from += 1;
                }
            }
        }

        let prior = self.note.filter(|_| self.voiced && usable);
        let mut found = if count > 0 && (self.voiced || rms > self.on_rms) {
            Some(self.guard(&dips[..count], prior))
        } else if let Some(n) = prior {
            self.keep(n, rms > self.on_rms)
                .map(|d| (d.period, d.depth, false))
        } else {
            None
        };
        if found.is_some() {
            self.misses = 0;
        } else if let Some(n) = prior.filter(|_| self.misses + 1 < UNVOICE_HOPS) {
            self.misses += 1;
            found = Some((n.period, 1.0 - n.confidence, true));
        }

        let reference = self
            .note
            .map_or(self.tau_max as f32 / LAG_MARGIN, |n| n.period);
        let (f0_hz, confidence, voiced, tau) = match found {
            Some((period, depth, held)) => {
                self.voiced = true;
                self.last_voiced = self.decimated;
                let confidence = (1.0 - depth).clamp(0.0, 1.0);
                if !held {
                    let (depth, kept_hops) =
                        running_depth(self.note.map(|n| (n.depth, n.kept_hops)), depth);
                    self.note = Some(Note {
                        period,
                        confidence,
                        depth,
                        kept_hops,
                    });
                } else if let Some(n) = &mut self.note {
                    n.period = period;
                }
                (self.dec_rate / period, confidence, true, period)
            }
            None => {
                self.voiced = false;
                self.jump_hops = 0;
                self.misses = 0;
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
            let first = self.octave_below_if_deeper(first);
            return (first.period, first.depth, false);
        };
        // Guard 2: among dips nearly as deep as the first, the one nearest the previous
        // period, so two near-equal candidates do not flip from hop to hop. Only an octave of
        // the first dip may replace it: a pure tone dips as deep at 3T, and a held 3T lock
        // (a twelfth down) would never be left.
        let away = |p: f32| (p / note.period).log2().abs();
        let mut pick = first;
        for d in &dips[1..] {
            if d.depth <= first.depth + DIP_TIE
                && octave(d.period, first.period).is_some()
                && away(d.period) < away(pick.period)
            {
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
            let first = self.octave_below_if_deeper(first);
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

    /// The dip at lag `t`, its period clamped to the floor's (the longest period reported);
    /// none when its vertex is past the lag margin, a voice more than 6 % under the floor.
    fn dip_at(&self, t: usize) -> Option<Dip> {
        let period = yin::parabolic(&self.d, t);
        (period <= LAG_MARGIN * self.longest).then(|| Dip {
            period: period.min(self.longest),
            depth: self.dn[t],
        })
    }

    /// A first estimate on a voice whose second harmonic dwarfs its fundamental dips at half
    /// the period; the dip at the whole period is then much deeper. Take that one.
    fn octave_below_if_deeper(&self, first: Dip) -> Dip {
        let t2 = 2 * first.period.round() as usize;
        if t2 + 2 >= self.tau_max {
            return first;
        }
        let u = (t2 - 1..=t2 + 1)
            .min_by(|&a, &b| self.dn[a].total_cmp(&self.dn[b]))
            .unwrap_or(t2);
        // Depths at the dips' vertices: a period that falls between two lags (a soprano's
        // C6 at 11 kHz is 10.5 samples) dips shallower at either lag than the tone does.
        let shallow = self.vertex_depth(first.period.round() as usize);
        let deeper = shallow >= OCTAVE_BELOW_MIN_DEPTH
            && self.vertex_depth(u) < shallow * OCTAVE_BELOW_RATIO;
        let is_dip = self.dn[u] < DIP_THRESHOLD && self.dn[u + 1] >= self.dn[u];
        if deeper && is_dip && u + 1 < self.tau_max {
            self.dip_at(u).unwrap_or(first)
        } else {
            first
        }
    }

    /// The depth of the parabola through the CMNDF at `t - 1..=t + 1`, at its vertex.
    fn vertex_depth(&self, t: usize) -> f32 {
        let (a, b, c) = (self.dn[t - 1], self.dn[t], self.dn[t + 1]);
        let curve = a - 2.0 * b + c;
        if curve > 0.0 {
            b - 0.125 * (a - c) * (a - c) / curve
        } else {
            b
        }
    }

    /// Hysteresis: no dip under the threshold, but one under `KEEP_THRESHOLD` close to the
    /// tracked period keeps the voicing. While `loud` (above the ON level) a dip up to twice
    /// the note's running depth counts, to `KEEP_CEILING`.
    fn keep(&self, note: Note, loud: bool) -> Option<Dip> {
        let limit = if loud {
            KEEP_THRESHOLD.max(2.0 * note.depth).min(KEEP_CEILING)
        } else {
            KEEP_THRESHOLD
        };
        let spread = (OCTAVE_TOLERANCE_CENTS / 1200.0).exp2();
        let lo = ((note.period / spread) as usize).max(self.tau_min);
        let hi = ((note.period * spread).ceil() as usize).min(self.tau_max - 1);
        let t = (lo..=hi).min_by(|&a, &b| self.dn[a].total_cmp(&self.dn[b]))?;
        // A dip is a local minimum, and not at the last lag (the acquire path's edge rule):
        // a minimum at the end of the range still falls past it, a voice under the floor.
        let dip = self.dn[t] < limit
            && t + 1 < self.tau_max
            && self.dn[t - 1] >= self.dn[t]
            && self.dn[t + 1] >= self.dn[t];
        dip.then(|| self.dip_at(t)).flatten()
    }

    /// The input frame at the centre of what the estimate looked at: `w` samples compared
    /// with themselves `tau` earlier, less the low-pass's delay.
    fn stamp(&mut self, w: usize, tau: f32) -> u64 {
        let newest = self.decimated.saturating_sub(1) * self.decimation as u64;
        let back = (w as f32 + tau - 1.0) * 0.5 * self.decimation as f32 + self.group_delay;
        let natural = newest.saturating_sub(back.round() as u64);
        let stamp = match self.last_stamp {
            Some(previous) if natural <= previous => previous + 1,
            _ => natural,
        };
        self.last_stamp = Some(stamp);
        stamp
    }
}

/// A note's running depth and its streak of hops held by the relaxed keep alone, after an
/// estimate of `depth`. A dip the strict threshold accepted joins the shallowest recent one
/// (decaying) and ends the streak. A kept dip does so too for the first `KEPT_FEED_HOPS` of
/// a streak, so a jittery low voice keeps its voicing through hops of shallow dips; past
/// them it only lets the depth decay, so the kept dips of a breath, a hum or a reverb tail
/// cannot hold the limit they themselves raised for ever.
fn running_depth(prior: Option<(f32, u32)>, depth: f32) -> (f32, u32) {
    match prior {
        Some((p, _)) if depth < DIP_THRESHOLD => (depth.max(p * DEPTH_DECAY), 0),
        Some((p, k)) if k < KEPT_FEED_HOPS => (depth.max(p * DEPTH_DECAY), k.saturating_add(1)),
        Some((p, k)) => (p * DEPTH_DECAY, k.saturating_add(1)),
        None => (depth, 0),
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
