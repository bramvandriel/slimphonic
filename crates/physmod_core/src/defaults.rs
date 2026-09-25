//! Init-patch defaults and the voicing / velocity laws (plan 4.2, 18,
//! 19.11), in one place so the spike, the tests and later the plugin
//! agree on what "default" means.

use crate::engine::MAX_STRINGS;
use crate::exciters::hammer::HammerParams;
use crate::exciters::plectrum::PlectrumParams;
use crate::fdtd_string::StringParams;
use crate::units;

pub const TENSION_N: f64 = 600.0;
pub const LENGTH_A4_M: f64 = 0.35;
pub const STIFFNESS_A4: f64 = 0.0005;
pub const STIFFNESS_SLOPE: f64 = 0.9;
pub const DAMPING_T60_S: f64 = 4.0;
pub const BRIGHTNESS: f64 = 0.6;
pub const BEND_RANGE_ST: f64 = 2.0;
/// Hammer mass at A4 (kg); m_h(f0) = m_A4 (440 / f0)^0.3.
pub const HAMMER_MASS_A4_KG: f64 = 0.006;
/// *Hardness* default: force at 1 mm, N (log knob 20..400, mid ~90).
pub const HAMMER_F1MM_N: f64 = 80.0;
pub const HAMMER_FELT: f64 = 0.5;
/// Pick protrusion at A4 (m); P(f0) = P_A4 (440 / f0)^PROTRUSION_SLOPE.
pub const PROTRUSION_A4_M: f64 = 0.002;
/// The pick's voicing law exponent (plan 4.2 proposed 0.5). Measured by
/// test 3 on the waveguide pluck: 0.5 left the bass 7.5 dB louder than
/// the treble in bridge-force RMS, 0.3 keeps MIDI 36..96 within 2.4 dB.
pub const PROTRUSION_SLOPE: f64 = 0.3;
pub const PICK_STIFFNESS_N_PER_M: f64 = 1500.0;
/// Pick position (Init: 0.18 L).
pub const PICK_POSITION: f64 = 0.18;
/// Piano strike point ~1/8.
pub const HAMMER_POSITION: f64 = 0.125;
/// Unison micro-spread (total, cents) and strength unevenness (plan
/// 19.11), fixed so a unison at Age 0 still double-decays.
pub const UNISON_SPREAD_CENTS: f64 = 0.7;
pub const UNISON_STRENGTH_SPREAD: f64 = 0.03;

/// The Init string at `f0`.
pub fn init_string(f0: f64) -> StringParams {
    StringParams {
        f0,
        tension: TENSION_N,
        length_a4: LENGTH_A4_M,
        stiffness: units::stiffness_at(f0, STIFFNESS_A4, STIFFNESS_SLOPE),
        t60: DAMPING_T60_S,
        brightness: BRIGHTNESS,
        bend_range: BEND_RANGE_ST,
    }
}

/// MIDI velocity (1..127) to a 0..1 strength.
fn strength(velocity: u8) -> f64 {
    (velocity.clamp(1, 127) as f64 - 1.0) / 126.0
}

/// Hammer strike speed: 0.2..6 m/s, log across the velocity range.
pub fn hammer_velocity(velocity: u8) -> f64 {
    0.2 * 30f64.powf(strength(velocity))
}

/// Pick hand speed: 0.1..1 m/s, log.
pub fn pick_velocity(velocity: u8) -> f64 {
    0.1 * 10f64.powf(strength(velocity))
}

/// Bow speed: 0.05..0.6 m/s, log.
pub fn bow_speed(velocity: u8) -> f64 {
    0.05 * 12f64.powf(strength(velocity))
}

pub fn hammer(f0: f64, velocity: u8) -> HammerParams {
    HammerParams {
        mass: HAMMER_MASS_A4_KG * (440.0 / f0).powf(0.3),
        velocity: hammer_velocity(velocity),
        force_at_1mm: HAMMER_F1MM_N,
        felt: HAMMER_FELT,
    }
}

pub fn plectrum(f0: f64, velocity: u8) -> PlectrumParams {
    PlectrumParams {
        protrusion: PROTRUSION_A4_M * (440.0 / f0).powf(PROTRUSION_SLOPE),
        stiffness: PICK_STIFFNESS_N_PER_M,
        hand_velocity: pick_velocity(velocity),
    }
}

/// Detunes (cents) and strength factors for `n` unison strings.
pub fn unison(n: usize) -> ([f64; MAX_STRINGS], [f64; MAX_STRINGS]) {
    let half = UNISON_SPREAD_CENTS / 2.0;
    let s = UNISON_STRENGTH_SPREAD;
    match n {
        0 | 1 => ([0.0; 3], [1.0; 3]),
        2 => ([-half, half, 0.0], [1.0 + s, 1.0 - s, 1.0]),
        _ => ([0.0, half, -half], [1.0, 1.0 + s, 1.0 - s]),
    }
}
