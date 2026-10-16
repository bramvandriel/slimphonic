//! Chaos oscillators: eight chaotic systems played as stereo oscillators
//! (normalized X to the left channel, Y to the right), plus the
//! phase-distortion skew the same "freedom" control applies to the basic six
//! waveforms.
//!
//! Freedom `m` (0..1): at 0 every generator is tuned to the note; at 1 it
//! runs freely. How each family gets there:
//! - continuous flows (Lorenz, Rössler, double pendulum, Chua; `flow.rs`):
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
mod pendulum;
mod rossler;
mod standard_map;
mod table;

pub use flow::FlowOsc;
pub use table::TableOsc;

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
    DoublePendulum,
    Henon,
    Chua,
    Logistic,
    Duffing,
    StandardMap,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Lorenz,
        Kind::Rossler,
        Kind::DoublePendulum,
        Kind::Henon,
        Kind::Chua,
        Kind::Logistic,
        Kind::Duffing,
        Kind::StandardMap,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Lorenz => "Lorenz",
            Kind::Rossler => "Rössler",
            Kind::DoublePendulum => "Double pendulum",
            Kind::Henon => "Hénon",
            Kind::Chua => "Chua",
            Kind::Logistic => "Logistic",
            Kind::Duffing => "Duffing",
            Kind::StandardMap => "Standard map",
        }
    }

    /// A file-name-safe identifier.
    pub fn slug(self) -> &'static str {
        match self {
            Kind::Lorenz => "lorenz",
            Kind::Rossler => "rossler",
            Kind::DoublePendulum => "pendulum",
            Kind::Henon => "henon",
            Kind::Chua => "chua",
            Kind::Logistic => "logistic",
            Kind::Duffing => "duffing",
            Kind::StandardMap => "standard_map",
        }
    }
}

/// Any one generator, held by value: a voice can keep one per oscillator
/// with no allocation, and switch kinds by assignment.
#[derive(Clone, Copy)]
pub enum AnyChaos {
    Lorenz(FlowOsc<lorenz::Lorenz>),
    Rossler(FlowOsc<rossler::Rossler>),
    DoublePendulum(FlowOsc<pendulum::DoublePendulum>),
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
            AnyChaos::DoublePendulum($o) => $body,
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
    /// playing 220 Hz at freedom 0 until told otherwise. Cheap (a few µs)
    /// once [`prepare`] has run; the first construction of a kind otherwise
    /// runs its calibration (milliseconds).
    pub fn new(kind: Kind, fs: f64, seed: u64) -> Self {
        let mut osc = match kind {
            Kind::Lorenz => AnyChaos::Lorenz(FlowOsc::new(fs)),
            Kind::Rossler => AnyChaos::Rossler(FlowOsc::new(fs)),
            Kind::DoublePendulum => AnyChaos::DoublePendulum(FlowOsc::new(fs)),
            Kind::Chua => AnyChaos::Chua(FlowOsc::new(fs)),
            Kind::Henon => AnyChaos::Henon(TableOsc::new(fs)),
            Kind::Logistic => AnyChaos::Logistic(TableOsc::new(fs)),
            Kind::StandardMap => AnyChaos::StandardMap(TableOsc::new(fs)),
            Kind::Duffing => AnyChaos::Duffing(duffing::DuffingOsc::new(fs)),
        };
        osc.reset(seed);
        osc
    }

    pub fn kind(&self) -> Kind {
        match self {
            AnyChaos::Lorenz(_) => Kind::Lorenz,
            AnyChaos::Rossler(_) => Kind::Rossler,
            AnyChaos::DoublePendulum(_) => Kind::DoublePendulum,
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

/// Runs every generator's one-time calibration (a few ms in all), so no
/// later [`AnyChaos::new`] does: call it off the audio thread, at load.
pub fn prepare() {
    for kind in Kind::ALL {
        AnyChaos::new(kind, 48_000.0, 1);
    }
}

#[cfg(test)]
mod tests;
