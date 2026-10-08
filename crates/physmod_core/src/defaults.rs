//! Init-patch defaults and the voicing / velocity laws (plan 4.2, 18,
//! 19.11), in one place so the spike, the tests and later the plugin
//! agree on what "default" means.

use crate::engine::MAX_STRINGS;
use crate::exciters::hammer::{HammerParams, HammerRest};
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
/// Hammer mass at A4 (kg).
pub const HAMMER_MASS_A4_KG: f64 = 0.006;
/// The instrument's hammer across the keys, measured by test 3 (plan
/// 4.2 proposed m_A4 (440 / f0)^0.3, which left the treble 8 dB under the
/// middle): an almost constant mass (slope -0.1) and felt that hardens
/// toward the treble, F_1mm (f0 / 440)^1, as a voicer hardens it, bring
/// MIDI 36..96 to 4.4 dB. The rest is a one-octave dip (MIDI 71..79)
/// that no hardness, felt or mass law moved but the strike position
/// does: the contact against the reflection from the bridge, not the
/// head; the Key follow macro is the knob for it.
pub const HAMMER_MASS_SLOPE: f64 = -0.1;
pub const HAMMER_HARDNESS_SLOPE: f64 = 1.0;
/// The instrument's strike speed at v100 (m/s): a real piano hammer's
/// (its mezzo-forte is 1-2 m/s), whose short contact time keeps the upper
/// partials. The level a hammered note then has over a plucked one is taken
/// back as the hammer rows of `instrument::OUTPUT_TRIM_DB`, a gain outside
/// the bridge solve (-17.1 dB on Eco, -13.8 on High).
pub const HAMMER_SPEED_V100: f64 = 1.5;
/// The bow's speed across the keys, (f0 / 440)^0.45 (test 3): the
/// string impedance's f0^-0.3 in the bridge force, plus the node's
/// low modes loading the bass notes.
pub const BOW_SPEED_SLOPE: f64 = 0.45;
/// *Hardness* default: force at 1 mm, N (log knob 20..400, mid ~90).
pub const HAMMER_F1MM_N: f64 = 80.0;
pub const HAMMER_FELT: f64 = 0.5;
/// Pick protrusion at A4 (m); P(f0) = P_A4 (440 / f0)^PROTRUSION_SLOPE.
pub const PROTRUSION_A4_M: f64 = 0.002;
/// The pick's voicing law exponent (plan 4.2 proposed 0.5). Measured by
/// test 3 on the waveguide pluck: 0.5 left the bass 7.5 dB louder than
/// the treble in bridge-force RMS; 0.18 with `release_compensation` keeps
/// MIDI 36..96 within 2.4 dB.
/// (Phase 1 had 0.3 while its pick contact chattered, which lifted the
/// treble.)
pub const PROTRUSION_SLOPE: f64 = 0.18;
/// A voicer's compensation for how long a pick takes to let go, against
/// the string's period: sqrt(1 + (1.25 f0 t_release)^2). A release lasting a
/// good part of a short string's period throws less of its fundamental
/// (the top octave fell ~5 dB at a 0.4 ms release, test 3), so the pick
/// digs deeper there; below ~600 Hz it is within 1 dB of none.
pub fn release_compensation(f0: f64, release_time: f64) -> f64 {
    (1.0 + (1.25 * f0 * release_time).powi(2)).sqrt()
}

/// The finger's law runs the other way: with the pick's 0.3 the finger
/// fell 1.9 dB per octave toward the treble (test 3), because its wide,
/// soft pad rolls off a short string's fundamental; digging a little
/// deeper up the neck (-0.25) evens it to 3.6 dB, the rest being the
/// node's own key-to-key unevenness, which the soft pad feels more.
pub const FINGER_DEPTH_SLOPE: f64 = -0.25;
/// Init Pick stiffness (plan 18 said 1500; 1000 leans warmer, plan 23.1).
pub const PICK_STIFFNESS_N_PER_M: f64 = 1000.0;
/// Pick position (Init: 0.18 L).
pub const PICK_POSITION: f64 = 0.18;
/// Piano strike point ~1/8.
pub const HAMMER_POSITION: f64 = 0.125;
/// The Init *Unison detune* (total spread, cents; `params::UNISON_DETUNE`)
/// and the strings' strength unevenness (plan 19.11), so a unison at Age
/// 0 still double-decays.
pub const UNISON_SPREAD_CENTS: f64 = 1.2;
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
        rest: HammerRest::Piano,
    }
}

pub fn plectrum(f0: f64, velocity: u8) -> PlectrumParams {
    PlectrumParams {
        protrusion: PROTRUSION_A4_M * (440.0 / f0).powf(PROTRUSION_SLOPE),
        stiffness: PICK_STIFFNESS_N_PER_M,
        hand_velocity: pick_velocity(velocity),
        finger: false,
        release_cap: f64::INFINITY,
    }
}

/// Detunes (cents) and strength factors for `n` unison strings at the
/// Init spread.
pub fn unison(n: usize) -> ([f64; MAX_STRINGS], [f64; MAX_STRINGS]) {
    unison_spread(n, UNISON_SPREAD_CENTS)
}

/// Detunes (cents) and strength factors for `n` unison strings
/// `spread_cents` apart in all.
pub fn unison_spread(n: usize, spread_cents: f64) -> ([f64; MAX_STRINGS], [f64; MAX_STRINGS]) {
    let half = spread_cents / 2.0;
    let s = UNISON_STRENGTH_SPREAD;
    match n {
        0 | 1 => ([0.0; 3], [1.0; 3]),
        2 => ([-half, half, 0.0], [1.0 + s, 1.0 - s, 1.0]),
        _ => ([0.0, half, -half], [1.0, 1.0 + s, 1.0 - s]),
    }
}
