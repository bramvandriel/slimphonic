//! A one-knob "warmth" stage for a bus or a synth voice: gentle low-order
//! saturation plus a soft top-end roll-off, level-matched so the knob
//! changes the colour, not the volume.
//!
//! Per sample, with `a` the smoothed amount (0..1):
//! 1. **Tilt**: `x - TILT_DEPTH·a·(x - lowpass(x))`, a high shelf made by
//!    blending a fixed one-pole low-pass, so turning the knob never
//!    recomputes a coefficient (down to about -4.4 dB above
//!    [`TILT_HZ`] at full amount).
//! 2. **Saturation**: a biased `tanh` (odd *and* even harmonics, the
//!    tape/tube mix "warm" usually means) at drive `d = MAX_DRIVE·a`,
//!    divided by its own small-signal slope, so a quiet signal passes at
//!    unity whatever the drive (the analytic half of the compensation;
//!    the old Drum Kit warmth lacked it and got up to +15 dB louder).
//!    Only the nonlinear *residual* (curve minus its tangent line) goes
//!    through first-order ADAA and the DC blocker, so the dry part
//!    passes undelayed and the stage fades continuously into a bypass.
//! 3. **Level match**: what saturation takes off a loud signal is put
//!    back by a slow follower, the ratio of the dry and wet signal's
//!    smoothed, roughly loudness-weighted energies (both over the same [`LEVEL_MS`] window, so in a
//!    gap between hits they decay together and the gain holds: no
//!    pumping). Stereo-linked, so the image doesn't move. The detectors and the energy sums
//!    run per sample; the energy one-poles, the `sqrt`, the division and the gain smoothing run
//!    once per [`MAKEUP_GRID`] frames (counted from [`Warmth::reset`], so a block split anywhere
//!    gives the same bits) and the applied gain ramps linearly between grid points, so it never
//!    steps. Against the per-sample follower (pink noise and drums, amounts 0.05..1, plain and 2x)
//!    the output differs by at most 1e-4 (-66 dB re peak) after the first half second and the
//!    loudness by under 0.001 dB; the first 80 ms of a start differ more (up to 1.2e-2 at 2x,
//!    where the delayed wet meets the undelayed dry in a cell).
//!
//! Offline renders can run the saturation 2x oversampled
//! ([`Warmth::set_oversampled`]): the residual goes through
//! `waveshaping::OfflineAdaaOversampler2x` and the rest of the signal is delayed to
//! match, so the stage reports [`Warmth::latency_samples`] (0 otherwise)
//! and the bypass delays by the same amount.
//!
//! Amount `0` is an exact bypass (output bit-identical to input). The
//! amount is smoothed per sample, so a jumping knob or block-granular
//! parameter events don't click. No allocation, no locks: safe on the
//! audio thread. Reuse: own one [`Warmth`] per stereo bus (or per mono
//! voice), call [`Warmth::set_sample_rate`] at activate and
//! [`Warmth::reset`] on a transport reset, and feed `amount` 0..1 per
//! block; the host side draws it with `ui::widgets::warmth_knob`.

use waveshaping::{LatencyDelay, OfflineAdaaOversampler2x};

/// The latency of the oversampled stage, in samples.
pub const OVERSAMPLED_LATENCY: u32 = OfflineAdaaOversampler2x::latency_samples();

/// The knob's per-sample smoothing time constant.
const AMOUNT_SMOOTH_MS: f32 = 20.0;
/// Pre-gain into the curve at full amount (about +9.5 dB).
const MAX_DRIVE: f64 = 3.0;
/// The curve's offset: the even-harmonic share. Fixed, not user-facing.
const BIAS: f64 = 0.25;
/// The tilt's one-pole corner and its depth at full amount.
const TILT_HZ: f32 = 3500.0;
const TILT_DEPTH: f32 = 0.4;
/// Removes the DC the biased curve adds (residual path only).
const DC_BLOCK_HZ: f32 = 10.0;
/// The level follower's energy window: long enough to average a bar of
/// drum hits, short enough to settle within about a second of a turn.
const LEVEL_MS: f32 = 400.0;
/// The follower hears roughly as the ear does (a crude K-weighting: a
/// high shelf of about +4 dB above [`DETECTOR_HZ`]), so the tilt's lost
/// treble isn't made up by louder bass.
const DETECTOR_HZ: f32 = 1500.0;
const DETECTOR_BOOST: f32 = 0.6;
/// Smooths the make-up gain itself, so its target never steps.
const GAIN_MS: f32 = 80.0;
/// The make-up range: saturation only removes level, but the tilt and a
/// pathological input (DC, full-scale square) are kept sane.
const MIN_MAKEUP: f64 = 0.5;
const MAX_MAKEUP: f64 = 4.0;
/// The make-up follower's grid, in frames: 0.67 ms at 48 kHz, far inside its 80 ms smoothing.
const MAKEUP_GRID: u32 = 32;
/// Make-up fades in (smoothstep, so the gain has no kink) over the first
/// part of the knob, so the stage meets the bypass at unity even when the
/// follower is holding a stale ratio through silence.
const MAKEUP_FADE_AMOUNT: f32 = 0.1;
/// Below this the smoothed amount counts as zero (bypass).
const SILENT_AMOUNT: f32 = 1e-5;
/// Keeps the energy ratio defined in silence (`floor/floor == 1`).
const ENERGY_FLOOR: f64 = 1e-20;
/// Below this ADAA's finite difference is ill-conditioned; evaluate the
/// residual at the midpoint instead.
const ADAA_MIN_DELTA: f64 = 1e-6;

fn time_coeff(ms: f32, sample_rate: f32) -> f32 {
    1.0 - (-1000.0 / (ms * sample_rate)).exp()
}

/// A one-pole's coefficient for [`MAKEUP_GRID`] steps at once, exact for a constant input.
fn grid_coeff(per_sample: f32) -> f64 {
    1.0 - (1.0 - f64::from(per_sample)).powi(MAKEUP_GRID as i32)
}

/// `ln(cosh(v))` without overflow for large `|v|`.
fn ln_cosh(v: f64) -> f64 {
    let a = v.abs();
    a + (-2.0 * a).exp().ln_1p() - std::f64::consts::LN_2
}

/// The curve `tanh(u + BIAS) - tanh(BIAS)` minus its tangent at 0.
fn residual(u: f64, tanh_bias: f64, slope: f64) -> f64 {
    (u + BIAS).tanh() - tanh_bias - slope * u
}

/// The antiderivative of [`residual`].
fn residual_antiderivative(u: f64, tanh_bias: f64, slope: f64) -> f64 {
    ln_cosh(u + BIAS) - tanh_bias * u - 0.5 * slope * u * u
}

/// Sample-rate-derived constants, shared by both channels.
#[derive(Clone, Copy, Debug)]
struct Coeffs {
    amount: f32,
    tilt: f32,
    /// f64 like the blocker's state: a 10 Hz pole sits at 1 - 1e-3 and f32 rounding of it is
    /// low-frequency noise.
    dc_pole: f64,
    detector: f32,
    /// The energy and gain one-poles' coefficients for one grid step (`MAKEUP_GRID` frames of a
    /// constant input).
    level: f64,
    gain: f64,
    tanh_bias: f64,
    /// The curve's slope at 0, `1 - tanh²(BIAS)`.
    slope: f64,
}

impl Coeffs {
    fn new(sample_rate: f32) -> Self {
        let tanh_bias = BIAS.tanh();
        Self {
            amount: time_coeff(AMOUNT_SMOOTH_MS, sample_rate),
            tilt: 1.0 - (-std::f32::consts::TAU * TILT_HZ / sample_rate).exp(),
            dc_pole: (-std::f64::consts::TAU * f64::from(DC_BLOCK_HZ) / f64::from(sample_rate))
                .exp(),
            detector: 1.0 - (-std::f32::consts::TAU * DETECTOR_HZ / sample_rate).exp(),
            level: grid_coeff(time_coeff(LEVEL_MS, sample_rate)),
            gain: grid_coeff(time_coeff(GAIN_MS, sample_rate)),
            tanh_bias,
            slope: 1.0 - tanh_bias * tanh_bias,
        }
    }
}

/// One channel's filter and ADAA state.
#[derive(Clone, Copy, Debug, Default)]
struct Channel {
    tilt_lp: f32,
    u_prev: f64,
    /// `residual_antiderivative(u_prev)`, so each sample evaluates it once.
    anti_prev: f64,
    primed: bool,
    dc_x1: f64,
    dc_y1: f64,
    dry_detector_lp: f32,
    wet_detector_lp: f32,
}

impl Channel {
    /// The tilted, saturated sample before make-up. `oversampled` carries
    /// the 2x path's oversampler and the delay that lines the dry part up
    /// with it.
    #[inline]
    fn process(
        &mut self,
        x: f32,
        amount: f32,
        c: &Coeffs,
        oversampled: Option<(&mut OfflineAdaaOversampler2x, &mut LatencyDelay)>,
    ) -> f32 {
        self.tilt_lp += c.tilt * (x - self.tilt_lp);
        let t = x - TILT_DEPTH * amount * (x - self.tilt_lp);

        let (shaped, dry) = match oversampled {
            None => (self.residual(t, amount, c), t),
            Some((os, delay)) => (
                os.process(t, |s| self.residual(s, amount, c)),
                delay.push(t),
            ),
        };

        let shaped = f64::from(shaped);
        let blocked = shaped - self.dc_x1 + c.dc_pole * self.dc_y1;
        self.dc_x1 = shaped;
        self.dc_y1 = blocked;
        dry + blocked as f32
    }

    /// The nonlinear residual of `t` through first-order ADAA, scaled to
    /// the unity-slope curve.
    #[inline]
    fn residual(&mut self, t: f32, amount: f32, c: &Coeffs) -> f32 {
        let drive = MAX_DRIVE * amount as f64;
        let u = drive * t as f64;
        let anti = residual_antiderivative(u, c.tanh_bias, c.slope);
        let delta = u - self.u_prev;
        let r = if !self.primed {
            residual(u, c.tanh_bias, c.slope)
        } else if delta.abs() > ADAA_MIN_DELTA {
            (anti - self.anti_prev) / delta
        } else {
            residual(0.5 * (u + self.u_prev), c.tanh_bias, c.slope)
        };
        self.u_prev = u;
        self.anti_prev = anti;
        self.primed = true;
        // `f(u) / (drive·slope) == t + residual / (drive·slope)`.
        if drive > 1e-9 {
            (r / (drive * c.slope)) as f32
        } else {
            0.0
        }
    }

    /// The detector-weighted energies of a dry/wet pair.
    #[inline]
    fn weighted_energy(&mut self, dry: f32, wet: f32, c: &Coeffs) -> (f64, f64) {
        self.dry_detector_lp += c.detector * (dry - self.dry_detector_lp);
        self.wet_detector_lp += c.detector * (wet - self.wet_detector_lp);
        let d = dry + DETECTOR_BOOST * (dry - self.dry_detector_lp);
        let w = wet + DETECTOR_BOOST * (wet - self.wet_detector_lp);
        ((d * d) as f64, (w * w) as f64)
    }
}

/// The warmth stage: see the crate docs. Mono or stereo; one instance
/// per signal path.
#[derive(Clone, Debug)]
pub struct Warmth {
    coeffs: Coeffs,
    channels: [Channel; 2],
    /// The smoothed knob, 0..1.
    amount: f32,
    /// The detector energies summed over the current grid cell, and the one-poled averages.
    dry_sum: f64,
    wet_sum: f64,
    dry_energy: f64,
    wet_energy: f64,
    /// The follower's gain at the last grid point, the gain being applied (ramping towards it
    /// by `makeup_step` per frame) and the frames into the cell.
    makeup_grid: f64,
    makeup: f64,
    makeup_step: f64,
    phase: u32,
    /// Set while bypassed, so the state is reset once on entry.
    idle: bool,
    /// The 2x path's oversamplers (one per channel), when on.
    oversampled: Option<[OfflineAdaaOversampler2x; 2]>,
    delays: [LatencyDelay; 2],
}

impl Warmth {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            coeffs: Coeffs::new(sample_rate.max(1.0)),
            channels: [Channel::default(); 2],
            amount: 0.0,
            dry_sum: 0.0,
            wet_sum: 0.0,
            dry_energy: 0.0,
            wet_energy: 0.0,
            makeup_grid: 1.0,
            makeup: 1.0,
            makeup_step: 0.0,
            phase: 0,
            idle: true,
            oversampled: None,
            delays: [LatencyDelay::default(); 2],
        }
    }

    /// Re-derives the coefficients; the state is cleared too, the
    /// oversampling option kept.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let oversampled = self.oversampled.is_some();
        *self = Self::new(sample_rate);
        self.set_oversampled(oversampled);
    }

    /// Runs the saturation 2x oversampled (for an offline render), or back
    /// to the plain path; clears the state. Nothing is allocated, but call
    /// it at activation: the latency changes with it.
    pub fn set_oversampled(&mut self, on: bool) {
        self.oversampled = on.then(|| {
            [
                OfflineAdaaOversampler2x::new(),
                OfflineAdaaOversampler2x::new(),
            ]
        });
        self.reset();
    }

    /// The samples the output lags the input: [`OVERSAMPLED_LATENCY`] while
    /// oversampled (bypass included), else 0.
    pub fn latency_samples(&self) -> u32 {
        if self.oversampled.is_some() {
            OVERSAMPLED_LATENCY
        } else {
            0
        }
    }

    /// Clears the filter, ADAA and follower state, and snaps the smoothed
    /// amount to 0 (it ramps back to the knob from there).
    pub fn reset(&mut self) {
        self.reset_dsp();
        self.delays = [LatencyDelay::default(); 2];
    }

    /// [`Self::reset`] without the latency delays, which the bypass keeps
    /// running through.
    fn reset_dsp(&mut self) {
        if let Some(os) = &mut self.oversampled {
            os.iter_mut().for_each(OfflineAdaaOversampler2x::reset);
        }
        self.channels = [Channel::default(); 2];
        self.amount = 0.0;
        self.dry_sum = 0.0;
        self.wet_sum = 0.0;
        self.dry_energy = 0.0;
        self.wet_energy = 0.0;
        self.makeup_grid = 1.0;
        self.makeup = 1.0;
        self.makeup_step = 0.0;
        self.phase = 0;
        self.idle = true;
    }

    /// The make-up gain currently applied (1 = none), for a meter or a
    /// test.
    pub fn makeup_gain(&self) -> f32 {
        self.makeup as f32
    }

    /// Processes a stereo block in place. `amount` 0..1 is the knob's
    /// target for this block (non-finite reads as 0).
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32], amount: f32) {
        let target = sanitize(amount);
        if self.bypassed(target) {
            if self.oversampled.is_some() {
                left.iter_mut().for_each(|s| *s = self.delays[0].push(*s));
                right.iter_mut().for_each(|s| *s = self.delays[1].push(*s));
            }
            return;
        }
        let c = self.coeffs;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let a = self.step_amount(target, &c);
            let (dry_l, dry_r) = (*l, *r);
            let [d0, d1] = &mut self.delays;
            let (os0, os1) = match &mut self.oversampled {
                Some([a, b]) => (Some((a, d0)), Some((b, d1))),
                None => (None, None),
            };
            let wet_l = self.channels[0].process(dry_l, a, &c, os0);
            let wet_r = self.channels[1].process(dry_r, a, &c, os1);
            let (dry_el, wet_el) = self.channels[0].weighted_energy(dry_l, wet_l, &c);
            let (dry_er, wet_er) = self.channels[1].weighted_energy(dry_r, wet_r, &c);
            let g = self.step_makeup(dry_el + dry_er, wet_el + wet_er, a, &c);
            *l = wet_l * g;
            *r = wet_r * g;
        }
    }

    /// Processes a mono block in place (channel 0's state).
    pub fn process_mono(&mut self, samples: &mut [f32], amount: f32) {
        let target = sanitize(amount);
        if self.bypassed(target) {
            if self.oversampled.is_some() {
                samples
                    .iter_mut()
                    .for_each(|s| *s = self.delays[0].push(*s));
            }
            return;
        }
        let c = self.coeffs;
        for s in samples.iter_mut() {
            let a = self.step_amount(target, &c);
            let dry = *s;
            let os = match &mut self.oversampled {
                Some([os, _]) => Some((os, &mut self.delays[0])),
                None => None,
            };
            let wet = self.channels[0].process(dry, a, &c, os);
            let (dry_e, wet_e) = self.channels[0].weighted_energy(dry, wet, &c);
            let g = self.step_makeup(dry_e, wet_e, a, &c);
            *s = wet * g;
        }
    }

    /// True (and the state cleared on entry) while the knob is at 0 and
    /// the smoothed amount has arrived there.
    fn bypassed(&mut self, target: f32) -> bool {
        if target == 0.0 && self.amount <= SILENT_AMOUNT {
            if !self.idle {
                self.reset_dsp();
            }
            return true;
        }
        self.idle = false;
        false
    }

    #[inline]
    fn step_amount(&mut self, target: f32, c: &Coeffs) -> f32 {
        self.amount += c.amount * (target - self.amount);
        self.amount
    }

    #[inline]
    fn step_makeup(&mut self, dry: f64, wet: f64, amount: f32, c: &Coeffs) -> f32 {
        self.dry_sum += dry;
        self.wet_sum += wet;
        self.phase += 1;
        if self.phase == MAKEUP_GRID {
            self.advance_grid(c);
        }
        self.makeup += self.makeup_step;
        let x = (amount / MAKEUP_FADE_AMOUNT).min(1.0) as f64;
        let fade = x * x * (3.0 - 2.0 * x);
        (1.0 + (self.makeup - 1.0) * fade) as f32
    }

    /// The once-per-cell follower: the cell's mean energies into the averages, their ratio into
    /// the gain, and the ramp that brings the applied gain there over the next cell.
    fn advance_grid(&mut self, c: &Coeffs) {
        let cell = f64::from(MAKEUP_GRID);
        self.dry_energy += c.level * (self.dry_sum / cell - self.dry_energy);
        self.wet_energy += c.level * (self.wet_sum / cell - self.wet_energy);
        self.dry_sum = 0.0;
        self.wet_sum = 0.0;
        self.phase = 0;
        let target = ((self.dry_energy + ENERGY_FLOOR) / (self.wet_energy + ENERGY_FLOOR))
            .sqrt()
            .clamp(MIN_MAKEUP, MAX_MAKEUP);
        self.makeup_grid += c.gain * (target - self.makeup_grid);
        self.makeup_step = (self.makeup_grid - self.makeup) / cell;
    }
}

fn sanitize(amount: f32) -> f32 {
    if amount.is_finite() {
        amount.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests;
