//! The CPU budget (plan 21.1): nanoseconds of audio-thread time per host
//! sample, not grid points. Every voice is priced at note-on from the
//! constants below. Re-measure when the hardware or the inner loops
//! change, and update this table — nothing else holds these numbers.
//!
//! Measured 2026-09-26 by `tests/bench.rs` (`bench_instrument_costs`) on
//! the target machine (Ryzen 7 6800HS, one core, release, SSE2 baseline)
//! in the **power-saver** profile (`powerprofilesctl get`), the only one
//! available that day; this laptop's clock swings up to 3x between
//! profiles, so the table errs expensive. Raw figures: idle network 223
//! ns; 16 plucks 153 ns per voice, 8 low (E1..B1) 207 vs 8 high (C6..G6)
//! 128 (the loop length: the guard's energy sum runs over the whole loop
//! once per 32 samples); Eco 80; a bowed voice 630; an extra unison
//! string 163; vibrato +30 % on 8 voices; a sympathetic string 92; a
//! background resonator 1.64; a fretted voice +43.
//!
//! The default budget rose from 2400 to 2600 ns with this table, so it
//! still holds 16 plucked voices (the polyphony, priced at A3) at 48 kHz;
//! bowed ones: 3 on the High tier (1 at 96 kHz).
//!
//! The FDTD figures are the spike's (`examples/spike.rs cost`); FDTD is
//! parked (plan 23) and only the spike uses them.

/// Default budget at 48 kHz: ~12.5 % of one core at full load.
pub const DEFAULT_BUDGET_NS_AT_48K: f64 = 2600.0;
/// One FDTD grid point, per sample.
pub const FDTD_POINT_NS: f64 = 1.3;
/// One waveguide polarisation (lines, loss, dispersion and tuning filters,
/// its junctions and port), per sample, before its loop's length ...
pub const WAVEGUIDE_STRING_NS: f64 = 62.0;
/// ... plus this per sample of its loop (fs / f0).
pub const LOOP_NS_PER_SAMPLE: f64 = 0.035;
/// The second polarisation, per excited string: one more waveguide.
pub const SECONDARY_NS: f64 = WAVEGUIDE_STRING_NS;
/// The elasto-plastic bow solve, per bowed string.
pub const BOW_NS: f64 = 485.0;
/// A hammer or pick collision solve, only while in contact (a few ms per
/// note), so not part of a voice's price.
pub const CONTACT_NS: f64 = 65.0;
/// A termination node (Fingered, Fretted) on both polarisations and the
/// fret's barrier, per string.
pub const TERMINATION_NS: f64 = 43.0;
/// The instance's fixed network with no voice sounding: main-node solve,
/// body bank, mic, voice bookkeeping.
pub const NETWORK_NS: f64 = 223.0;
/// A placed sympathetic string: its waveguide plus its node's solve and
/// segment (plan 6.1), always running while placed.
pub const SYMPATHETIC_NS: f64 = 92.0;
/// One background resonator (plan 6.2), per sample.
pub const BACKGROUND_MODE_NS: f64 = 1.64;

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

/// What one voice's strings are, for pricing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceShape {
    /// Excited strings (1..3).
    pub strings: usize,
    /// FDTD grid points in total (0: waveguide strings).
    pub fdtd_points: usize,
    /// Samples per period of the note (fs / f0): the loop's length.
    pub loop_samples: f64,
    pub bowing: Bowing,
    /// Second polarisations (the High tier).
    pub secondary: bool,
    /// A termination node at the nut.
    pub terminated: bool,
}

/// What one voice costs per host sample.
pub fn voice_ns(v: &VoiceShape) -> f64 {
    let strings = v.strings as f64;
    let polarisation = WAVEGUIDE_STRING_NS + LOOP_NS_PER_SAMPLE * v.loop_samples.max(0.0);
    let string_cost = if v.fdtd_points > 0 {
        v.fdtd_points as f64 * FDTD_POINT_NS
    } else {
        strings * polarisation
    };
    let bow = strings
        * match v.bowing {
            Bowing::None => 0.0,
            Bowing::Table => TABLE_BOW_NS,
            Bowing::ElastoPlastic => BOW_NS,
        };
    let second = if v.secondary {
        strings * polarisation
    } else {
        0.0
    };
    let termination = if v.terminated {
        strings * TERMINATION_NS
    } else {
        0.0
    };
    string_cost + second + bow + termination
}
