//! Chaos oscillators: seven chaotic systems played as stereo oscillators
//! (normalized X to the left channel, Y to the right), plus the
//! phase-distortion skew the same "freedom" control applies to the basic six
//! waveforms.
//!
//! Freedom `m` (0..1): at 0 every generator is tuned to the note; at 1 it
//! runs freely. How each family gets there:
//! - continuous flows (Lorenz, Rössler, Chua; `flow.rs`):
//!   phase-time integration, the model advanced each sample by however much
//!   time its rotation plane needs to turn 2π·f0/fs, so every orbit lasts
//!   one note period; the tuned output is that plane. `m` blends toward
//!   plain time scaling at the mean orbit time and crossfades to the raw
//!   X/Y (lobe switches and all).
//! - maps (Hénon, logistic, standard map; `table.rs`): every cycle is read
//!   from a ring of N breakpoints, iterates of the map; `m` sets how many
//!   breakpoints a new iterate replaces per cycle, and at the top end
//!   jitters the cycle length.
//! - Duffing (`duffing.rs`): driven at the note, so tuned by construction;
//!   `m` raises the drive into the chaotic regime.

pub mod analysis;
pub mod basic;
mod chua;
mod duffing;
mod flow;
mod henon;
mod logistic;
mod lorenz;
mod output;
mod rossler;
mod standard_map;
mod table;

use flow::{Calib, FlowOsc};
use output::Stats;
use std::sync::OnceLock;
use table::TableOsc;

pub use output::TARGET_RMS;

/// One chaos oscillator voice.
pub trait ChaosOsc: Send {
    /// The note's fundamental in Hz.
    fn set_note(&mut self, f0: f64);
    /// Freedom, 0 (tuned) to 1 (free running).
    fn set_freedom(&mut self, m: f64);
    /// A fresh start at a seed-dependent point on the attractor.
    fn reset(&mut self, seed: u64);
    /// One stereo sample, both channels within -1..1.
    fn next(&mut self) -> (f32, f32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Lorenz,
    Rossler,
    Henon,
    Chua,
    Logistic,
    Duffing,
    StandardMap,
}

impl Kind {
    /// Tamest first, as measured (`examples/wildness.rs`: the mean rank of
    /// harmonic share, spectral flatness and periodicity at A3, freedom
    /// 0.5).
    pub const ALL: [Kind; 7] = [
        Kind::Duffing,
        Kind::Rossler,
        Kind::Chua,
        Kind::Lorenz,
        Kind::Henon,
        Kind::Logistic,
        Kind::StandardMap,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Lorenz => "Lorenz",
            Kind::Rossler => "Rössler",
            Kind::Henon => "Hénon",
            Kind::Chua => "Chua",
            Kind::Logistic => "Logistic",
            Kind::Duffing => "Duffing",
            Kind::StandardMap => "Standard map",
        }
    }
}

/// Any one generator, held by value: a voice can keep one per oscillator
/// with no allocation, and switch kinds by assignment.
#[derive(Clone, Copy)]
pub enum AnyChaos {
    Lorenz(FlowOsc<lorenz::Lorenz>),
    Rossler(FlowOsc<rossler::Rossler>),
    Chua(FlowOsc<chua::Chua>),
    Henon(TableOsc<henon::Henon>),
    Logistic(TableOsc<logistic::Logistic>),
    StandardMap(TableOsc<standard_map::StandardMap>),
    Duffing(duffing::DuffingOsc),
}

macro_rules! each {
    ($self:expr, $o:ident => $body:expr) => {
        match $self {
            AnyChaos::Lorenz($o) => $body,
            AnyChaos::Rossler($o) => $body,
            AnyChaos::Chua($o) => $body,
            AnyChaos::Henon($o) => $body,
            AnyChaos::Logistic($o) => $body,
            AnyChaos::StandardMap($o) => $body,
            AnyChaos::Duffing($o) => $body,
        }
    };
}

impl AnyChaos {
    /// A new voice of `kind` at sample rate `fs`, reset with `seed`,
    /// playing 220 Hz at freedom 0 until told otherwise. Never calibrates:
    /// that is [`prepare`]'s, which the `calibrations` come from.
    pub fn new(kind: Kind, fs: f64, seed: u64, calibrations: &'static Calibrations) -> Self {
        let mut osc = Self::unstarted(kind, fs, calibrations);
        osc.reset(seed);
        osc
    }

    /// A voice that [`ChaosOsc::reset`] or [`reset_all`] has yet to start:
    /// nothing but a copy (no iterates, no settling).
    pub fn unstarted(kind: Kind, fs: f64, calibrations: &'static Calibrations) -> Self {
        let c = calibrations;
        match kind {
            Kind::Lorenz => AnyChaos::Lorenz(FlowOsc::new(fs, &c.lorenz)),
            Kind::Rossler => AnyChaos::Rossler(FlowOsc::new(fs, &c.rossler)),
            Kind::Chua => AnyChaos::Chua(FlowOsc::new(fs, &c.chua)),
            Kind::Henon => AnyChaos::Henon(TableOsc::new(fs, &c.henon)),
            Kind::Logistic => AnyChaos::Logistic(TableOsc::new(fs, &c.logistic)),
            Kind::StandardMap => AnyChaos::StandardMap(TableOsc::new(fs, &c.standard_map)),
            Kind::Duffing => AnyChaos::Duffing(duffing::DuffingOsc::new(fs, &c.duffing)),
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            AnyChaos::Lorenz(_) => Kind::Lorenz,
            AnyChaos::Rossler(_) => Kind::Rossler,
            AnyChaos::Chua(_) => Kind::Chua,
            AnyChaos::Henon(_) => Kind::Henon,
            AnyChaos::Logistic(_) => Kind::Logistic,
            AnyChaos::StandardMap(_) => Kind::StandardMap,
            AnyChaos::Duffing(_) => Kind::Duffing,
        }
    }
}

impl ChaosOsc for AnyChaos {
    #[inline]
    fn set_note(&mut self, f0: f64) {
        each!(self, o => o.set_note(f0))
    }

    #[inline]
    fn set_freedom(&mut self, m: f64) {
        each!(self, o => o.set_freedom(m))
    }

    fn reset(&mut self, seed: u64) {
        each!(self, o => o.reset(seed))
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        each!(self, o => o.next())
    }
}

/// Resets each generator with its seed: the same as calling
/// [`ChaosOsc::reset`] on each in turn, bit for bit, but the Duffing ones
/// settle side by side, up to eight at once. One settling is a 1344-step
/// RK4 chain, latency-bound, so several run in about the time of one: a
/// chord's note-on block pays about a third as much. No allocation.
pub fn reset_all<'a>(oscs: impl IntoIterator<Item = (&'a mut AnyChaos, u64)>) {
    let mut lanes: [Option<&'a mut duffing::DuffingOsc>; duffing::SETTLE_LANES] =
        Default::default();
    let mut used = 0;
    for (osc, seed) in oscs {
        match osc {
            AnyChaos::Duffing(d) => {
                d.start(seed);
                lanes[used] = Some(d);
                used += 1;
                if used == lanes.len() {
                    duffing::settle(&mut lanes);
                    lanes = Default::default();
                    used = 0;
                }
            }
            other => other.reset(seed),
        }
    }
    duffing::settle(&mut lanes[..used]);
}

/// Every generator's one-time measurements: the flows' mean orbit time,
/// output spread and start points, the maps' and Duffing's output spread.
/// Only [`prepare`] makes them, so a generator, which needs them to be
/// made, can never calibrate on the thread that makes it.
pub struct Calibrations {
    pub(crate) lorenz: Calib,
    pub(crate) rossler: Calib,
    pub(crate) chua: Calib,
    pub(crate) henon: Stats,
    pub(crate) logistic: Stats,
    pub(crate) standard_map: Stats,
    pub(crate) duffing: Stats,
}

/// Runs every generator's one-time calibration (tens of ms in all, once per
/// process; later calls return at once): call it off the audio thread, at
/// load or activation, and hand the result to [`AnyChaos::new`].
pub fn prepare() -> &'static Calibrations {
    static CALIBRATIONS: OnceLock<Calibrations> = OnceLock::new();
    CALIBRATIONS.get_or_init(|| Calibrations {
        lorenz: flow::calibrate(&lorenz::Lorenz),
        rossler: flow::calibrate(&rossler::Rossler),
        chua: flow::calibrate(&chua::Chua),
        henon: table::measure::<henon::Henon>(),
        logistic: table::measure::<logistic::Logistic>(),
        standard_map: table::measure::<standard_map::StandardMap>(),
        duffing: duffing::measure_stats(),
    })
}

/// Calibrations run so far in this process (the tests prove only
/// [`prepare`] runs any).
#[cfg(test)]
static CALIBRATIONS_RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn count_calibration() {
    CALIBRATIONS_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests;
