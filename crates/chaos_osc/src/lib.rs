//! Chaos oscillators: five chaotic systems played as stereo oscillators
//! (normalized X to the left channel, Y to the right, levelled to sit in
//! the middle; Duffing's turned 45°, see "Stereo"), plus the Triadic
//! Synth's basic waveforms and what the same Freedom control does to them
//! ([`basic`]: a phase-distortion skew, and for Noise a spectral slope),
//! and the one list of them all ([`waveform`]: names, order, which
//! oscillators reach which, what Freedom is called on each).
//!
//! # Freedom
//!
//! Freedom `m` (0..1): at 0 every generator is tuned to the note; at 1 it
//! runs freely. A non-finite value is ignored (the last one stays). Per
//! family:
//!
//! - **Continuous flows** (Lorenz, Rössler; `flow.rs`), tuned by
//!   *phase-time integration*: the model is advanced each sample by however
//!   much model time its rotation plane needs to turn 2π·f0/fs, so every
//!   orbit lasts one note period. What a sample misses (ω changing within
//!   it, the floor on ω, the integrator's error) is measured as the angle
//!   actually turned and fed back as lag, worked off over about a quarter
//!   cycle. There is no Poincaré-section PLL anywhere: the pitch comes from
//!   the plane's angle alone. Freedom does two things: the speed blends
//!   from the plane's own ω toward the mean ω̄ (Δt = Δφ/(ω^(1−m)·ω̄^m)) with
//!   the lag feedback weighted 1 − m, and the output crossfades linearly
//!   from the tuned plane to the raw X/Y (adding Lorenz's untuned lobe
//!   switches). At 0.5: half the plane, half raw, the speed ω^½·ω̄^½.
//!   The planes:
//!   - Lorenz (σ = 10, ρ = 28, β = 8/3): ẋ = σ(y − x), ẏ = x(ρ − z) − y,
//!     ż = xy − βz; the lobe-local plane (√(x² + y²) − 12, z − 27), which
//!     every loop of either wing turns around once.
//!   - Rössler (a = b = 0.2, c = 5.7): ẋ = −y − z, ẏ = x + ay,
//!     ż = b + z(x − c); the plane (x, y), phase-coherent.
//! - **Iterated maps** (Hénon a = 1.4, b = 0.3; two logistic maps at
//!   r = 3.9 and 3.904; `table.rs`):
//!   tuned by construction, as *per-cycle breakpoint waveforms*: each
//!   channel reads a ring of 16 iterates once per note period, Catmull-Rom
//!   interpolated, and fresh iterates replace breakpoints half a cycle ahead
//!   of the reader. Freedom sets how many: 1/64 + (63/64)·m² per segment,
//!   one breakpoint every 4 cycles at 0 (a slowly evolving, tuned wave),
//!   about 4 per cycle at 0.5, all 16 every cycle at 1 (the raw iterate
//!   stream, a band around 16·f0); and it jitters each cycle's length by
//!   ±6 %·m³ times breakpoint 0 (clamped to ±1, sitting near ±0.3: about
//!   ±2 % at 1, ±0.2 % at 0.5).
//! - **Duffing** (`duffing.rs`), not a flow here: Ueda's form
//!   ẍ + 0.05ẋ + x³ = γ·cos t, *driven at the note* (model time scaled so
//!   one drive period lasts 1/f0, the drive's phase the oscillator's own
//!   phasor), so tuned by construction at any Freedom. Freedom raises the
//!   drive: γ = 5 + 2.5·m, periodic at γ = 5 (measured r = 1.00) to Ueda's
//!   chaotic attractor at 7.5, whose line at f0 stays.
//!
//! # Level
//!
//! Each generator's raw output is normalized by its spread, measured once
//! (the flows' plane and raw X/Y each, the maps' iterates, Duffing's x and
//! ẋ mid-range), to [`TARGET_RMS`] (0.3 per channel), then goes through
//! `output.rs`'s stage: a 5 Hz DC block, a 0.15 s stereo-linked AGC toward
//! 0.3 RMS (gain 0.25..4, updated every 16 samples), and a soft clip that
//! reaches ±1 at ±3.
//!
//! # Stereo
//!
//! Before that stage each generator's two outputs go through its
//! `StereoBalance` (`output.rs`, measured by `balance.rs` in [`prepare`]):
//! both brought to the same K-weighted loudness (ITU-R BS.1770, the
//! weighting Noise's slope is levelled by), measured at A2 and A4 and at
//! Freedom 0, 0.5 and 1 and interpolated between those, so L and R are
//! within 0.5 dB at any of them. Duffing's x and ẋ are then turned 45°,
//! L = (a + b)/√2 and R = (a − b)/√2: ẋ is much the brighter (245 Hz RMS
//! frequency against x's 144 at A2), so Duffing sounded panned right; x
//! and ẋ don't correlate, so the turned pair is equally loud and equally
//! bright on both sides and keeps its width. The others are not turned:
//! Rössler's x and y are alike, Lorenz's raw x and y correlate (turning
//! them would load the left), the maps' channels are the same kind of
//! signal. Measured before, K-weighted L − R: Lorenz +1.1 dB tuned and
//! −1.1 free, Duffing +0.7/−0.7; after, all within ±0.5 (Lorenz free at A2
//! the widest, −0.48: its balance moves 0.7 dB between A2 and A4).
//!
//! # Starts
//!
//! [`prepare`] (about 0.14 s, once per process, never on the audio thread)
//! runs every calibration, measures the stereo balances (one thread per
//! generator) and stores the starts a note begins from, all on
//! the attractor, so a note is tuned from its first cycle and a reset
//! costs 0.1-0.16 µs: a flow's 256 points 7.38 orbits apart over its
//! 2000-orbit RK4 calibration run; a map's 256 states, each with the table
//! its iterates filled; Duffing's 32 per drive level at nine levels over
//! the Freedom range. A reset copies a seed-chosen one and nudges it by
//! about 1e-6, so notes differ while renders stay reproducible.
//!
//! # Step sizes and escape guards
//!
//! The flows integrate with the midpoint rule, Duffing with RK4, at most 8
//! steps per sample; each module's top comment gives its step bound and up
//! to which note one step per sample suffices. Above the cap a high note
//! keeps its pitch and loses only shape accuracy. A state that leaves
//! bounds several times its attractor's extent (only a step too large to
//! be stable gets there, as under heavy FM on a high note) is reseeded from
//! a stored start and the output crossfades into it over 2 ms, so the
//! guard never clicks; a map that leaves its basin is reseeded at one
//! breakpoint, which the curve passes through without a jump.

pub mod analysis;
mod balance;
pub mod basic;
mod duffing;
mod flow;
mod henon;
mod logistic;
mod lorenz;
pub mod loudness;
mod output;
mod rossler;
mod table;
pub mod waveform;

use balance::Balances;
use duffing::DuffingCalib;
use flow::{Calib, FlowOsc};
use std::sync::OnceLock;
use table::{MapCalib, TableOsc};

pub use output::TARGET_RMS;

/// One chaos oscillator voice.
pub trait ChaosOsc: Send {
    /// The note's fundamental in Hz.
    fn set_note(&mut self, f0: f64);
    /// Freedom, 0 (tuned) to 1 (free running).
    fn set_freedom(&mut self, m: f64);
    /// A fresh start from a seed-chosen point on the attractor, one of
    /// those [`prepare`] stored (Duffing's at the current freedom's drive,
    /// so set the freedom first), nudged by about 1e-6: a few loads, no
    /// integration or iterates, tuned from its first cycle.
    fn reset(&mut self, seed: u64);
    /// One stereo sample, both channels within -1..1.
    fn next(&mut self) -> (f32, f32);
}

/// A chaos generator. Its name and place in the order are
/// [`waveform::WAVEFORMS`]'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rossler,
    Duffing,
    Lorenz,
    Henon,
    Logistic,
}

impl Kind {
    /// Every generator, in [`waveform::WAVEFORMS`]' order.
    pub const ALL: [Kind; waveform::CHAOS_KINDS.len()] = waveform::CHAOS_KINDS;

    pub const fn name(self) -> &'static str {
        waveform::OscWave::Chaos(self).name()
    }
}

/// Any one generator, held by value: a voice can keep one per oscillator
/// with no allocation, and switch kinds by assignment.
#[derive(Clone, Copy)]
pub enum AnyChaos {
    Lorenz(FlowOsc<lorenz::Lorenz>),
    Rossler(FlowOsc<rossler::Rossler>),
    Henon(TableOsc<henon::Henon>),
    Logistic(TableOsc<logistic::Logistic>),
    Duffing(duffing::DuffingOsc),
}

macro_rules! each {
    ($self:expr, $o:ident => $body:expr) => {
        match $self {
            AnyChaos::Lorenz($o) => $body,
            AnyChaos::Rossler($o) => $body,
            AnyChaos::Henon($o) => $body,
            AnyChaos::Logistic($o) => $body,
            AnyChaos::Duffing($o) => $body,
        }
    };
}

impl AnyChaos {
    /// A new voice of `kind` at sample rate `fs` and `freedom`, started
    /// with `seed` ([`ChaosOsc::reset`]: a copy of a stored start, no
    /// settling), playing 220 Hz until told otherwise. Never calibrates:
    /// that is [`prepare`]'s, which the `calibrations` come from.
    pub fn new(
        kind: Kind,
        fs: f64,
        freedom: f64,
        seed: u64,
        calibrations: &'static Calibrations,
    ) -> Self {
        let balances = calibrations.balances.get().unwrap_or(&Balances::IDENTITY);
        Self::with_balances(kind, fs, freedom, seed, calibrations, balances)
    }

    /// [`Self::new`] through `balances`: the measurement's way in.
    pub(crate) fn with_balances(
        kind: Kind,
        fs: f64,
        freedom: f64,
        seed: u64,
        calibrations: &'static Calibrations,
        balances: &Balances,
    ) -> Self {
        let c = calibrations;
        let mut osc = match kind {
            Kind::Lorenz => AnyChaos::Lorenz(FlowOsc::new(fs, &c.lorenz, balances.lorenz)),
            Kind::Rossler => AnyChaos::Rossler(FlowOsc::new(fs, &c.rossler, balances.rossler)),
            Kind::Henon => AnyChaos::Henon(TableOsc::new(fs, &c.henon, balances.henon)),
            Kind::Logistic => AnyChaos::Logistic(TableOsc::new(fs, &c.logistic, balances.logistic)),
            Kind::Duffing => {
                AnyChaos::Duffing(duffing::DuffingOsc::new(fs, &c.duffing, balances.duffing))
            }
        };
        osc.set_freedom(freedom);
        osc.reset(seed);
        osc
    }

    /// Puts a flow's or Duffing's state far outside its attractor, so the
    /// next sample escapes; a map is left alone.
    #[cfg(test)]
    pub(crate) fn throw_off_the_attractor(&mut self) {
        match self {
            AnyChaos::Lorenz(o) => o.throw_off_the_attractor(),
            AnyChaos::Rossler(o) => o.throw_off_the_attractor(),
            AnyChaos::Duffing(o) => o.throw_off_the_attractor(),
            _ => {}
        }
    }

    /// A flow's leftover lag; 0 for the others.
    #[cfg(test)]
    pub(crate) fn lag(&self) -> f64 {
        match self {
            AnyChaos::Lorenz(o) => o.lag(),
            AnyChaos::Rossler(o) => o.lag(),
            _ => 0.0,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            AnyChaos::Lorenz(_) => Kind::Lorenz,
            AnyChaos::Rossler(_) => Kind::Rossler,
            AnyChaos::Henon(_) => Kind::Henon,
            AnyChaos::Logistic(_) => Kind::Logistic,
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

/// Every generator's one-time measurements: each one's output spread and
/// the starts its notes begin from (on the attractor: the flows' along
/// their orbit, the maps' a state with its filled table, Duffing's per drive
/// level), plus the flows' mean orbit time and every generator's stereo
/// balance (`balance.rs`). Only [`prepare`] makes them,
/// so a generator, which needs them to be made, can never calibrate on the
/// thread that makes it.
pub struct Calibrations {
    pub(crate) lorenz: Calib,
    pub(crate) rossler: Calib,
    pub(crate) henon: MapCalib<henon::Henon>,
    pub(crate) logistic: MapCalib<logistic::Logistic>,
    pub(crate) duffing: DuffingCalib,
    /// Measured by rendering the generators, so set just after the rest.
    balances: OnceLock<Balances>,
}

/// Runs every generator's one-time calibration (about 0.14 s in all, once
/// per process; later calls return at once): call it off the audio thread,
/// at load or activation, and hand the result to [`AnyChaos::new`].
pub fn prepare() -> &'static Calibrations {
    static CALIBRATIONS: OnceLock<Calibrations> = OnceLock::new();
    let calibrations = CALIBRATIONS.get_or_init(|| Calibrations {
        lorenz: flow::calibrate(&lorenz::Lorenz),
        rossler: flow::calibrate(&rossler::Rossler),
        henon: table::calibrate(),
        logistic: table::calibrate(),
        duffing: duffing::calibrate(),
        balances: OnceLock::new(),
    });
    // Every caller waits here until the balances are in, so no generator made
    // after `prepare` returns plays without them.
    calibrations
        .balances
        .get_or_init(|| balance::measure(calibrations));
    calibrations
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
