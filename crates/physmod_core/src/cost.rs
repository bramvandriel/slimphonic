//! The CPU budget (plan 21.1): nanoseconds of audio-thread time per host
//! sample, not grid points. Every voice is priced at note-on from the
//! constants below, measured on the target machine (Ryzen 7 6800HS, one
//! core, release, SSE2 baseline): the string-network figures by
//! `examples/spike.rs cost`, the instrument's by timing `Instrument` with
//! 0, 4, 8 and 16 sustained plucks (161, 557, 893, 1609 ns per sample).
//! Re-measure when the hardware or the inner loops change, and update
//! this table — nothing else holds these numbers.
//!
//! At the default budget that is 16 plucked voices (the polyphony) and 4
//! bowed ones on the High tier: a bowed waveguide voice prices at ~540 ns
//! (plan 21.2 expected 4-6 bowed voices; the phase-1 default of 1200 ns
//! would hold one).

/// Default budget at 48 kHz: ~11.5 % of one core at full load.
pub const DEFAULT_BUDGET_NS_AT_48K: f64 = 2400.0;
/// One FDTD grid point, per sample.
pub const FDTD_POINT_NS: f64 = 1.3;
/// One waveguide string (lines, loss, dispersion and tuning filters) plus
/// its junction and port, per sample.
pub const WAVEGUIDE_STRING_NS: f64 = 59.0;
/// The second polarisation (one more waveguide) per excited string.
pub const SECONDARY_NS: f64 = 31.0;
/// The elasto-plastic bow solve, per bowed string: 410-480 ns since the
/// bristle solve starts from its bracket's secant (plan 21's 1050 ns was
/// the phase-0 solver, which bisected when the root sat at an edge).
pub const BOW_NS: f64 = 450.0;
/// A hammer or pick collision solve, only while in contact (a few ms per
/// note), so not part of a voice's price.
pub const CONTACT_NS: f64 = 65.0;
/// A placed sympathetic string: its waveguide plus its node's solve and
/// segment (plan 6.1), always running while placed.
pub const SYMPATHETIC_NS: f64 = WAVEGUIDE_STRING_NS + 20.0;
/// One background resonator (plan 6.2), per sample (a coupled-form
/// rotation and a multiply-add).
pub const BACKGROUND_MODE_NS: f64 = 1.5;
/// The instance's fixed network with no voice sounding: main-node solve,
/// body bank, mic, voice bookkeeping.
pub const NETWORK_NS: f64 = 160.0;

/// A budget given at 48 kHz, per host sample at `sample_rate` (the same
/// share of a core at any rate: fewer nanoseconds per sample as the rate
/// rises).
pub fn budget_ns(budget_at_48k: f64, sample_rate: f64) -> f64 {
    budget_at_48k * 48_000.0 / sample_rate.max(1.0)
}

/// The Eco tier's table bow, per bowed string (spike: 13 ns balanced).
pub const TABLE_BOW_NS: f64 = 13.0;

/// Which bow, for pricing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bowing {
    None,
    Table,
    ElastoPlastic,
}

/// What one voice costs per host sample: `strings` excited strings on
/// FDTD (`fdtd_points` grid points in total) or the waveguide, with
/// their second polarisations if `secondary` (the High tier), plus its
/// bow.
pub fn voice_ns(strings: usize, fdtd_points: usize, bowing: Bowing, secondary: bool) -> f64 {
    let strings = strings as f64;
    let string_cost = if fdtd_points > 0 {
        fdtd_points as f64 * FDTD_POINT_NS
    } else {
        strings * WAVEGUIDE_STRING_NS
    };
    let bow = strings
        * match bowing {
            Bowing::None => 0.0,
            Bowing::Table => TABLE_BOW_NS,
            Bowing::ElastoPlastic => BOW_NS,
        };
    let second = if secondary {
        strings * SECONDARY_NS
    } else {
        0.0
    };
    string_cost + second + bow
}
