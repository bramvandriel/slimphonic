//! Each generator's stereo balance ([`StereoBalance`]), measured once by
//! [`crate::prepare`]: its two outputs brought to equal K-weighted
//! loudness (`loudness::KWeighting`, the weighting Noise's slope is
//! levelled by) at every Freedom, and Duffing's turned 45°.
//!
//! Why Duffing alone turns: its outputs are x and ẋ, in quadrature (they
//! don't correlate, so the turned pair is as loud left as right) but ẋ is
//! much the brighter (an RMS frequency of 245 Hz against x's 144 at A2,
//! 977 against 576 at A4), and a brighter channel is heard as the louder
//! one: Duffing sounded panned right. Turned, both channels carry both.
//! Rössler's x and y are alike in brightness (within 10 %) and level;
//! Lorenz's raw x and y correlate (each wing has its own sign on both), so
//! turning them would put nearly all of it on the left: both only get the
//! level match (Lorenz's plane outputs were 1 dB apart, its raw X/Y up to
//! 1). The maps' two channels are the same kind of signal and get the
//! level match alone too.

use crate::loudness::KWeighting;
use crate::output::StereoBalance;
use crate::{AnyChaos, Calibrations, ChaosOsc, Kind};

/// Every generator's stereo balance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Balances {
    pub lorenz: StereoBalance,
    pub rossler: StereoBalance,
    pub henon: StereoBalance,
    pub logistic: StereoBalance,
    pub duffing: StereoBalance,
}

impl Balances {
    /// What the generators play through until [`measure`] has run (and
    /// what it measures through).
    pub const IDENTITY: Self = Self {
        lorenz: StereoBalance::IDENTITY,
        rossler: StereoBalance::IDENTITY,
        henon: StereoBalance::IDENTITY,
        logistic: StereoBalance::IDENTITY,
        duffing: StereoBalance::IDENTITY,
    };
}

/// The measurement: at 48 kHz, A2 and A4 (a flow's outputs can differ in
/// how much of them lies under the note, so their K-weighted balance moves
/// with it: Lorenz's raw X/Y by 0.7 dB over those two octaves), two notes
/// each, the first 0.1 s (the AGC settling) left out.
const FS: f64 = 48_000.0;
const NOTES_HZ: [f64; 2] = [110.0, 440.0];
const SECONDS: f64 = 0.5;
const SETTLE_SECONDS: f64 = 0.1;
const SEEDS: [u64; 2] = [1, 2];

/// `kind`'s two outputs' K-weighted levels in dB at Freedom `m`, as the
/// generator makes them: each note's level, averaged in dB over
/// [`NOTES_HZ`] (summed energies would lean toward the note the K-weighting
/// passes more of).
fn levels(kind: Kind, m: f64, calibrations: &'static Calibrations) -> [f64; 2] {
    let k = KWeighting::new(FS);
    let frames = (SECONDS * FS) as usize;
    let settle = (SETTLE_SECONDS * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let mut levels = [0.0f64; 2];
    for note in NOTES_HZ {
        let mut energy = [0.0f64; 2];
        for seed in SEEDS {
            let mut osc =
                AnyChaos::with_balances(kind, FS, m, seed, calibrations, &Balances::IDENTITY);
            osc.set_note(note);
            for (l, r) in l.iter_mut().zip(r.iter_mut()) {
                (*l, *r) = osc.next();
            }
            for (e, x) in energy.iter_mut().zip([&l, &r]) {
                *e += k.filter(x)[settle..].iter().map(|v| v * v).sum::<f64>();
            }
        }
        for (level, e) in levels.iter_mut().zip(energy) {
            *level += 10.0 * e.log10() / NOTES_HZ.len() as f64;
        }
    }
    levels
}

/// The Freedoms a balance is measured at; it is interpolated between them
/// (a flow crossfades its plane into its raw X/Y, and the pair's balance
/// halfway is neither end's: Lorenz's was 0.8 dB off at 0.5 with only the
/// ends measured).
const FREEDOMS: [f64; 3] = [0.0, 0.5, 1.0];

/// Measures every generator's balance, one thread per generator (about
/// 200 ms of work, so the wait is the slowest generator's share).
pub(crate) fn measure(calibrations: &'static Calibrations) -> Balances {
    let balance = |kind: Kind, rotate: bool| {
        move || StereoBalance::new(FREEDOMS.map(|m| levels(kind, m, calibrations)), rotate)
    };
    std::thread::scope(|scope| {
        let lorenz = scope.spawn(balance(Kind::Lorenz, false));
        let rossler = scope.spawn(balance(Kind::Rossler, false));
        let henon = scope.spawn(balance(Kind::Henon, false));
        let logistic = scope.spawn(balance(Kind::Logistic, false));
        let duffing = balance(Kind::Duffing, true)();
        let join = |h: std::thread::ScopedJoinHandle<StereoBalance>| {
            h.join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        };
        Balances {
            lorenz: join(lorenz),
            rossler: join(rossler),
            henon: join(henon),
            logistic: join(logistic),
            duffing,
        }
    })
}
