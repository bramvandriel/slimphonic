//! Chaos on the basic waveforms: analog character. At Chaos 0 a basic
//! waveform is today's clean digital one, bit for bit (the caller takes
//! [`crate::basic::waveform_sample`] then); with Chaos each waveform takes
//! on what an analog circuit does to it, growing in one straight line
//! (`analog_character::Feature`) to a caricature of one overdue for
//! service at 100 %:
//!
//! - **Sine:** an orbit read from two directions, L and R. At Chaos 0 both
//!   read the same line (L = R = sin θ, mono); Chaos turns them apart
//!   (L = sin(θ − φ), R = sin(θ + φ): a stable stereo tone), then makes the
//!   orbit an ellipse traversed with Kepler's timing (its harmonics; the
//!   period, so the pitch, stays exact), lets the ellipse precess slowly,
//!   and adds a moon: an epicycle at twice the orbit rate whose phase
//!   wanders. All are formulas of the phase; Kepler's equation is solved by
//!   a closed guess and one Halley step, no simulation.
//! - **Saw:** a curved ramp (a capacitor charging along a curve, not a
//!   line) and a finite reset (a steep slope, not a jump).
//! - **Block:** an imprecise pulse width (50/50 toward 45/55, per note and
//!   drifting) and tilt: coupling capacitors high-pass it, so the flat tops
//!   sag, most on low notes.
//! - **Triangle:** both slopes curved and slightly unequal in length.
//! - **Saw-Block:** today's shape with the saw's curved ramp and the
//!   block's tilt and imprecise plateau end.
//! - **Every waveform:** per-note slop (each note's oscillators a little
//!   different: a few cents of tuning, its own shape offsets), a tiny random
//!   change of the period at every cycle (jitter), a slow drift of the shape
//!   (pulse width, curve, symmetry, stereo offset; not the pitch, which the
//!   LFO and Osc 3's Unison cover) with a part shared by the voice's
//!   oscillators, as a circuit's temperature, and a slight stereo width
//!   (the right channel read a little later in the cycle).
//!
//! Band-limiting is kept: every step gets a PolyBLEP and every corner a
//! PolyBLAMP correction; nothing adds a hard jump. Drift steps on a grid
//! counted from the note's start and jitter at cycle wraps, never per host
//! block, so the output does not depend on the buffer size.
//!
//! [`CALIBRATION`]'s table is the one place for the numbers.

use std::f64::consts::{FRAC_2_PI, FRAC_PI_2, TAU};

use analog_character::{Draws, Drift, DriftRate, Feature};

use crate::basic::{
    floor, poly_blamp, poly_blep, waveform_sample, wrap_once, wrap_phase, BasicWave,
    SAW_BLOCK_MEAN, SAW_BLOCK_RISE_END,
};

/// Every number the analog character uses, by feature: off below `start`,
/// rising in one straight line to `max` at Chaos 1. Bram tunes these by
/// ear.
pub struct Calibration {
    /// Each note's oscillator detuned by up to this many cents (fixed for
    /// the note).
    pub tune_slop_cents: Feature,
    /// The period of each cycle changed by up to this share.
    pub period_jitter: Feature,
    /// The ramps' curve: a ramp u + k·u·(1 − u), k this much.
    pub ramp_bend: Feature,
    /// The triangle's curve, as `ramp_bend`.
    pub triangle_bend: Feature,
    /// The saw's reset time, in seconds (at least two samples).
    pub reset_secs: Feature,
    /// How far the block's pulse width (and the saw-block's plateau end)
    /// moves from 50 %, at most.
    pub pulse_width: Feature,
    /// The coupling capacitors' high-pass, in Hz: the tops' sag.
    pub tilt_hz: Feature,
    /// How far the triangle's rise share moves from 50 %, at most.
    pub triangle_asymmetry: Feature,
    /// How much later in the cycle the right channel reads, at most.
    pub stereo_cycles: Feature,
    /// The sine's two read directions turned apart, radians each way.
    pub orbit_angle: Feature,
    /// The sine orbit's eccentricity.
    pub orbit_eccentricity: Feature,
    /// The sine orbit's precession, turns per second.
    pub precession_hz: Feature,
    /// The moon's orbit radius, as a share of the planet's.
    pub moon_radius: Feature,
    /// How fast the moon's phase wanders, turns per second.
    pub moon_hz: Feature,
    /// The drift's time constant, seconds.
    pub drift_secs: f64,
    /// How much of an oscillator's drift is the voice's shared temperature.
    pub temperature_share: f64,
    /// How much of a shape offset is the note's fixed slop; the rest
    /// drifts.
    pub slop_share: f64,
}

pub const CALIBRATION: Calibration = Calibration {
    tune_slop_cents: Feature::new(0.0, 6.0),
    period_jitter: Feature::new(0.0, 0.004),
    ramp_bend: Feature::new(0.0, 0.5),
    triangle_bend: Feature::new(0.0, 0.3),
    reset_secs: Feature::new(0.0, 90e-6),
    pulse_width: Feature::new(0.0, 0.12),
    tilt_hz: Feature::new(0.0, 140.0),
    triangle_asymmetry: Feature::new(0.0, 0.1),
    stereo_cycles: Feature::new(0.0, 0.012),
    orbit_angle: Feature::new(0.0, 0.8),
    orbit_eccentricity: Feature::new(0.2, 0.5),
    precession_hz: Feature::new(0.4, 0.5),
    moon_radius: Feature::new(0.6, 0.2),
    moon_hz: Feature::new(0.6, 0.9),
    drift_secs: 3.0,
    temperature_share: 0.35,
    slop_share: 0.6,
};

/// The moon circles at this multiple of the orbit's rate: a harmonic, so
/// the tone stays a tone.
const MOON_RATIO: f64 = 2.0;
/// The orbit's eccentricity and the moon fade out between these phase
/// steps per sample (a fundamental from about 1 kHz to 3.8 kHz at 48 kHz),
/// so their harmonics stay below Nyquist.
const ORBIT_FADE: (f64, f64) = (0.02, 0.08);
/// How much a shape's offsets move its curve, relative to the curve.
const BEND_SPREAD: f64 = 0.3;

/// One oscillator's analog settings for a block, from its Chaos amount.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogSettings {
    chaos: f64,
    /// ln 2 / 1200 times the tune slop in cents: a rate offset per unit
    /// slop (exact enough at a few cents).
    tune: f64,
    jitter: f64,
    ramp_bend: f64,
    triangle_bend: f64,
    /// The reset time in samples.
    reset_samples: f64,
    pulse_width: f64,
    /// The tilt high-pass's coefficient (1 passes everything but DC).
    tilt_keep: f64,
    triangle_asymmetry: f64,
    stereo_cycles: f64,
    orbit_angle: f64,
    orbit_eccentricity: f64,
    /// Radians per sample.
    precession_step: f64,
    moon_radius: f64,
    moon_step: f64,
    drift: DriftRate,
}

impl AnalogSettings {
    /// The settings at Chaos `chaos` (0..1; NaN and below 0 are off) and
    /// sample rate `fs`. A few `exp` calls: once per block, not per sample.
    pub fn new(chaos: f64, fs: f64) -> Self {
        let c = if chaos > 0.0 { chaos.min(1.0) } else { 0.0 };
        let k = &CALIBRATION;
        Self {
            chaos: c,
            tune: k.tune_slop_cents.at(c) * std::f64::consts::LN_2 / 1200.0,
            jitter: k.period_jitter.at(c),
            ramp_bend: k.ramp_bend.at(c),
            triangle_bend: k.triangle_bend.at(c),
            reset_samples: k.reset_secs.at(c) * fs,
            pulse_width: k.pulse_width.at(c),
            tilt_keep: (-TAU * k.tilt_hz.at(c) / fs).exp(),
            triangle_asymmetry: k.triangle_asymmetry.at(c),
            stereo_cycles: k.stereo_cycles.at(c),
            orbit_angle: k.orbit_angle.at(c),
            orbit_eccentricity: k.orbit_eccentricity.at(c),
            precession_step: TAU * k.precession_hz.at(c) / fs,
            moon_radius: k.moon_radius.at(c),
            moon_step: TAU * k.moon_hz.at(c) / fs,
            drift: DriftRate::new(k.drift_secs, fs),
        }
    }

    /// True when Chaos is above 0: the analog models play. At 0 the caller
    /// plays the clean waveform.
    #[inline]
    pub fn is_on(&self) -> bool {
        self.chaos > 0.0
    }

    /// The shape at its nominal values (no slop, drift or tilt; the moon and
    /// the precession at their start): for a stacked FM modulator copy,
    /// which has no state of its own, and for the panel's still picture.
    fn nominal(&self, dt: f64) -> ShapeParams {
        ShapeParams {
            ramp_bend: self.ramp_bend,
            triangle_bend: self.triangle_bend,
            reset: self.reset_samples * dt,
            pulse_width: 0.5,
            rise: 0.5,
            orbit: Orbit {
                angle: self.orbit_angle,
                eccentricity: self.orbit_eccentricity,
                precession: 0.0,
                moon_radius: self.moon_radius,
                moon_phase: 0.0,
            },
        }
    }

    /// One mono sample of `wave` at its nominal shape (the sine's (L + R)/2);
    /// the clean waveform at Chaos 0. Noise is played clean (its Chaos is
    /// its slope, `basic::NoiseSlope`).
    #[inline]
    pub fn nominal_sample(&self, wave: BasicWave, phase: f64, dt: f64) -> f32 {
        if !self.is_on() || wave == BasicWave::Noise {
            return waveform_sample(wave, phase, dt);
        }
        let shape = self.nominal(dt);
        if wave == BasicWave::Sine {
            let (l, r) = orbit_sample(wrap_phase(phase), dt, &shape.orbit);
            (0.5 * (l + r)) as f32
        } else {
            cycle_sample(wave, wrap_phase(phase), dt, &shape) as f32
        }
    }
}

/// One cycle's shape at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShapeParams {
    ramp_bend: f64,
    triangle_bend: f64,
    /// The saw's reset, in cycles.
    reset: f64,
    /// Block's high share; Saw-Block's plateau end.
    pulse_width: f64,
    /// Triangle's rise share.
    rise: f64,
    orbit: Orbit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Orbit {
    angle: f64,
    eccentricity: f64,
    precession: f64,
    moon_radius: f64,
    moon_phase: f64,
}

/// A ramp from 0 to 1 over u in [0, 1], curved like a charging capacitor:
/// slope 1 + k at the start, 1 − k at the end.
#[inline(always)]
fn bend(u: f64, k: f64) -> f64 {
    u + k * u * (1.0 - u)
}

/// How much of the orbit's harmonics a note at phase step `dt` keeps.
#[inline(always)]
fn orbit_fade(dt: f64) -> f64 {
    ((ORBIT_FADE.1 - dt) / (ORBIT_FADE.1 - ORBIT_FADE.0)).clamp(0.0, 1.0)
}

/// (sin x, cos x) by two short polynomials, within 4e-6, for the few turns
/// the orbit's angles span. Branchless and a fraction of libm's cost, which
/// every stacked copy pays several times a sample.
#[inline(always)]
fn sin_cos(x: f64) -> (f64, f64) {
    let quarter = (x * FRAC_2_PI).round_ties_even();
    let r = x - quarter * FRAC_PI_2;
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 - r2 / 5040.0)));
    let c = 1.0 + r2 * (-0.5 + r2 * (1.0 / 24.0 - r2 / 720.0));
    let q = quarter as i64 as u64;
    let (a, b) = if q & 1 == 0 { (s, c) } else { (c, s) };
    let sign = |v: f64, q: u64| f64::from_bits(v.to_bits() ^ ((q & 2) << 62));
    (sign(a, q), sign(b, q.wrapping_add(1)))
}

/// (sin (a + d), cos (a + d)) from (sin a, cos a), for `d` within ±0.7.
#[inline(always)]
fn turn((s, c): (f64, f64), d: f64) -> (f64, f64) {
    let d2 = d * d;
    let sd = d * (1.0 + d2 * (-1.0 / 6.0 + d2 / 120.0));
    let cd = 1.0 + d2 * (-0.5 + d2 * (1.0 / 24.0 - d2 / 720.0));
    (s * cd + c * sd, c * cd - s * sd)
}

/// The sine orbit at phase `p` (wrapped): (L, R).
#[inline(always)]
fn orbit_sample(p: f64, dt: f64, orbit: &Orbit) -> (f64, f64) {
    let fade = orbit_fade(dt);
    let e = orbit.eccentricity * fade;
    // The precession turns the ellipse's shape, not the tone's phase: the
    // orbit runs `precession` behind and is turned forward by it, so a
    // circle (e = 0) reads sin(2πp) at any precession, the clean sine's
    // zero crossing at the cycle's start, and Chaos rising from 0 never
    // jumps the phase.
    let m = TAU * p - orbit.precession;
    // Kepler's equation M = E − e·sin E: the series up to e³ (E = M + ahead),
    // then one Halley step. Both moves are small, so E's sine and cosine turn
    // from M's.
    let (sm, cm) = sin_cos(m);
    let ahead = e * sm * (1.0 + e * (cm + e * (1.5 * cm * cm - 0.5)));
    let (s, c) = turn((sm, cm), ahead);
    let (f, df) = (ahead - e * s, 1.0 - e * c);
    let d = f * df / (df * df - 0.5 * f * e * s);
    let (s, c) = turn((s, c), -d);
    // Centred so the orbit's time average is 0 (cos E averages −e/2 over
    // Kepler time); the minor axis √(1 − e²).
    let x = c + 0.5 * e;
    let y = (1.0 - e * e).sqrt() * s;
    let (ps, pc) = sin_cos(orbit.precession);
    let (mut ox, mut oy) = (x * pc - y * ps, x * ps + y * pc);
    let moon = orbit.moon_radius * fade;
    if moon > 0.0 {
        let (ms, mc) = sin_cos(MOON_RATIO * TAU * p + orbit.moon_phase);
        ox += moon * mc;
        oy += moon * ms;
    }
    let (as_, ac) = sin_cos(orbit.angle);
    (oy * ac - ox * as_, oy * ac + ox * as_)
}

/// One sample of a cycle waveform (not Sine or Noise) at phase `p`
/// (wrapped), band-limited.
fn cycle_sample(wave: BasicWave, p: f64, dt: f64, s: &ShapeParams) -> f64 {
    // A corner where the slope jumps by `ds` (value per cycle) gets
    // ds·dt/2 of PolyBLAMP; a step of height h gets h/2 of PolyBLEP.
    let half_dt = 0.5 * dt;
    match wave {
        BasicWave::Saw => {
            let k = s.ramp_bend;
            if s.reset < 2.0 * dt {
                // A reset shorter than two samples is heard as a jump: the
                // clean saw's PolyBLEP step, with the curve's corner at it.
                let q = wrap_once(p + 0.5);
                let mut v = -1.0 + 2.0 * bend(q, k) - k / 3.0;
                v -= poly_blep(q, dt);
                v += half_dt * 4.0 * k * poly_blamp(q, dt);
                return v;
            }
            let r = s.reset.min(0.5);
            let rise = 1.0 - r;
            // The reset centred where the clean saw jumps, so a little Chaos
            // moves nothing in time.
            let q = wrap_once(wrap_once(p + 0.5) - 0.5 * r + 1.0);
            // The curve lifts the ramp's mean by k/3: taken out.
            let mut v = if q < rise {
                -1.0 + 2.0 * bend(q / rise, k)
            } else {
                1.0 - 2.0 * (q - rise) / r
            } - rise * k / 3.0;
            let top = -2.0 / r - 2.0 * (1.0 - k) / rise;
            let bottom = 2.0 * (1.0 + k) / rise + 2.0 / r;
            v += half_dt
                * (bottom * poly_blamp(q, dt) + top * poly_blamp(wrap_once(q - rise + 1.0), dt));
            v
        }
        BasicWave::Triangle => {
            let k = s.triangle_bend;
            let a = s.rise.clamp(0.25, 0.75);
            let q = wrap_once(p + 0.25);
            // Unequal slopes' curves leave (2a − 1)·k/3 of DC: taken out.
            let mut v = if q < a {
                -1.0 + 2.0 * bend(q / a, k)
            } else {
                1.0 - 2.0 * bend((q - a) / (1.0 - a), k)
            } - (2.0 * a - 1.0) * k / 3.0;
            let valley = 2.0 * (1.0 + k) / a + 2.0 * (1.0 - k) / (1.0 - a);
            let peak = -2.0 * (1.0 + k) / (1.0 - a) - 2.0 * (1.0 - k) / a;
            v += half_dt
                * (valley * poly_blamp(q, dt) + peak * poly_blamp(wrap_once(q - a + 1.0), dt));
            v
        }
        BasicWave::Block => {
            // Capped at the middle so the clamp's bounds never cross, whatever `dt`. Not
            // `clamp`: a NaN `dt` must not become a NaN bound (`max` and `min` drop it).
            #[allow(clippy::manual_clamp)]
            let edge = (2.0 * dt).max(0.05).min(0.5);
            let w = s.pulse_width.clamp(edge, 1.0 - edge);
            let mut v = if p < w { 1.0 } else { -1.0 };
            v += poly_blep(p, dt);
            v -= poly_blep(wrap_once(p - w + 1.0), dt);
            // A pulse of duty w carries 2w − 1 of DC: taken out.
            v - (2.0 * w - 1.0)
        }
        BasicWave::SawBlock => {
            const RISE_END: f64 = SAW_BLOCK_RISE_END;
            let k = s.ramp_bend;
            // `max` keeps the bounds ordered for any `dt`, a NaN one included.
            let latest = (1.0 - 2.0 * dt).max(0.0);
            let end = s
                .pulse_width
                .clamp((RISE_END + 2.0 * dt).min(latest), latest);
            let q = wrap_once(p + 0.5 * RISE_END);
            let mut v = if q < RISE_END {
                -1.0 + 2.0 * bend(q / RISE_END, k)
            } else if q < end {
                1.0
            } else {
                -1.0
            };
            v -= poly_blep(wrap_once(q - end + 1.0), dt);
            let start = 2.0 * (1.0 + k) / RISE_END;
            let top = -2.0 * (1.0 - k) / RISE_END;
            v += half_dt
                * (start * poly_blamp(q, dt) + top * poly_blamp(wrap_once(q - RISE_END + 1.0), dt));
            v
        }
        BasicWave::Sine | BasicWave::Noise => waveform_sample(wave, p, dt) as f64,
    }
}

/// One oscillator copy's analog state (one per oscillator per unison voice
/// per note): its fixed slop, its drift, this cycle's jitter, the tilt
/// filter's memory and the orbit's slow angles. `Copy`, no allocation.
#[derive(Clone, Copy, Debug)]
pub struct AnalogOsc {
    draws: Draws,
    /// The note's fixed offsets, each in [-1, 1).
    slop_tune: f64,
    slop_shape: f64,
    slop_stereo: f64,
    slop_speed: f64,
    drift: Drift,
    /// This cycle's period change, and the cycle it was drawn for.
    jitter: f64,
    cycle: f64,
    /// The phase-rate factor the last sample used (jitter and slop).
    rate: f64,
    /// The tilt high-pass per channel: last input, last output.
    tilt: [(f64, f64); 2],
    precession: f64,
    moon_phase: f64,
}

impl Default for AnalogOsc {
    /// The copy seed 0 draws (a rate of 1 until it first samples).
    fn default() -> Self {
        Self::start(0)
    }
}

impl AnalogOsc {
    /// A copy for a new note, from its seed (`analog_character::seed`).
    pub fn start(seed: u64) -> Self {
        let mut draws = Draws::new(seed);
        let slop_tune = draws.bipolar();
        let slop_shape = draws.bipolar();
        let slop_stereo = draws.bipolar();
        let slop_speed = draws.bipolar();
        let drift = Drift::start(&mut draws);
        // The orbit has been turning a while, as the circuit has been on.
        let precession = TAU * (0.5 + 0.5 * draws.bipolar());
        let moon_phase = TAU * (0.5 + 0.5 * draws.bipolar());
        Self {
            draws,
            slop_tune,
            slop_shape,
            slop_stereo,
            slop_speed,
            drift,
            jitter: 0.0,
            cycle: f64::NAN,
            rate: 1.0,
            tilt: [(0.0, 0.0); 2],
            precession,
            moon_phase,
        }
    }

    /// The factor the caller multiplies this sample's phase step by: the
    /// note's tuning slop and this cycle's jitter.
    #[inline]
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// One drift step of the voice's shared temperature; the caller keeps
    /// one per voice and passes its level to [`Self::sample`].
    #[inline]
    pub fn temperature(drift: &mut Drift, draws: &mut Draws, set: &AnalogSettings) -> f64 {
        drift.next(&set.drift, draws)
    }

    /// One stereo sample of `wave` (not Noise) at `phase` (unwrapped), phase
    /// step `dt`; `temperature` is the voice's shared drift level. Moves
    /// this copy's drift, jitter, tilt and orbit on by one sample; call
    /// [`Self::rate`] after it for the phase step.
    pub fn sample(
        &mut self,
        wave: BasicWave,
        phase: f64,
        dt: f64,
        set: &AnalogSettings,
        temperature: f64,
    ) -> (f32, f32) {
        let k = &CALIBRATION;
        let own = self.drift.next(&set.drift, &mut self.draws);
        let drift = own * (1.0 - k.temperature_share) + temperature * k.temperature_share;
        let cycle = floor(phase);
        if cycle != self.cycle {
            self.cycle = cycle;
            self.jitter = set.jitter * self.draws.bipolar();
        }
        self.rate = 1.0 + self.jitter + self.slop_tune * set.tune;
        // A shape offset of spread about 1: the note's slop and the drift.
        let offset =
            (k.slop_share * self.slop_shape + (1.0 - k.slop_share) * drift).clamp(-1.5, 1.5);
        let shape = ShapeParams {
            ramp_bend: set.ramp_bend * (1.0 + BEND_SPREAD * offset),
            triangle_bend: set.triangle_bend * (1.0 + BEND_SPREAD * offset),
            reset: set.reset_samples * dt,
            pulse_width: 0.5 + set.pulse_width * offset,
            rise: 0.5 + set.triangle_asymmetry * offset,
            orbit: Orbit {
                angle: set.orbit_angle * (1.0 + 0.2 * offset),
                eccentricity: set.orbit_eccentricity,
                precession: self.precession,
                moon_radius: set.moon_radius,
                moon_phase: self.moon_phase,
            },
        };
        let p = wrap_phase(phase);
        let (l, r) = match wave {
            BasicWave::Sine => {
                let speed = 1.0 + 0.3 * self.slop_speed;
                self.precession = wrap_angle(self.precession + set.precession_step * speed);
                self.moon_phase =
                    wrap_angle(self.moon_phase + set.moon_step * speed * (1.0 + 0.5 * drift));
                orbit_sample(p, dt, &shape.orbit)
            }
            BasicWave::Noise => {
                let v = waveform_sample(wave, phase, dt) as f64;
                (v, v)
            }
            _ => {
                let l = cycle_sample(wave, p, dt, &shape);
                let delay = set.stereo_cycles * (0.5 * self.slop_stereo + 0.5 * drift);
                let r = if delay == 0.0 {
                    l
                } else {
                    cycle_sample(wave, wrap_phase(phase - delay), dt, &shape)
                };
                match wave {
                    BasicWave::Block => (
                        self.tilt_step(0, l, 0.0, set),
                        self.tilt_step(1, r, 0.0, set),
                    ),
                    BasicWave::SawBlock => (
                        self.tilt_step(0, l, SAW_BLOCK_MEAN, set),
                        self.tilt_step(1, r, SAW_BLOCK_MEAN, set),
                    ),
                    _ => (l, r),
                }
            }
        };
        (l as f32, r as f32)
    }

    /// The coupling capacitor: a one-pole high-pass, y = g·(y₋₁ + x − x₋₁),
    /// on the wave's AC part only: `dc` is the clean wave's own offset, which
    /// passes unchanged (a note starts at rest on it, with no bump).
    #[inline(always)]
    fn tilt_step(&mut self, ch: usize, x: f64, dc: f64, set: &AnalogSettings) -> f64 {
        let (x1, y1) = self.tilt[ch];
        let x = x - dc;
        let y = set.tilt_keep * (y1 + x - x1);
        self.tilt[ch] = (x, y);
        y + dc
    }
}

#[inline(always)]
fn wrap_angle(a: f64) -> f64 {
    if a >= TAU {
        a - TAU
    } else {
        a
    }
}

#[cfg(test)]
#[path = "analog_tests.rs"]
mod tests;
