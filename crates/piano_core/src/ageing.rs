//! What a looped voice does after its loop begins: the two-stage decay of the manifest applied
//! to the (flattened) loop, and a one-pole low-pass whose cutoff falls with the time since the
//! loop began, so the partials of a frozen stretch do not stay as bright as at the loop start.
//!
//! The decay runs on the file's own clock (frames read, over the file's rate): a re-pitched
//! note ages as fast as its recording would at that pitch. It is kept as two running
//! exponentials in `f64`, one multiply each per frame, no `exp` in the render loop.

use crate::grid::GRID;
use crate::manifest::Decay;
use biquad::{Biquad, BiquadCoeffs};

/// A voice ends when its decay and damper bring it this far (-90 dB) below its start level.
pub const END_GAIN: f64 = 3.162_277_660_168_379_5e-5;
/// The time constant of the decay a looped sample without a fitted one gets (-60 dB in 27 s).
pub const DEFAULT_TAU_SECS: f32 = 4.0;
/// The cutoff before the loop begins and at its start: the top of the band, where a
/// first-order low-pass is transparent to within a hundredth of a dB at 10 kHz.
const OPEN_CUTOFF_RATIO: f32 = 0.499;

/// How the low-pass falls for a key: from the top of the band the cutoff halves every
/// `half_life_secs`, never below `floor_hz`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    pub half_life_secs: f32,
    pub floor_hz: f32,
}

/// Register anchors of the half-life in seconds (A0, C2, C4, C6, C8), fitted against the
/// spectral centroid of the full source notes (`ageing_fit_tests.rs`), interpolated in key.
const ANCHORS: [(f32, f32); 5] = [
    (21.0, 8.0),
    (36.0, 1.0),
    (60.0, 0.35),
    (84.0, 8.0),
    (108.0, 8.0),
];
/// The cutoff never falls below this many times the key's own frequency: the fundamental stays.
const FLOOR_PARTIALS: f32 = 3.0;

/// The ageing of the key `key`.
pub(crate) fn rate(key: u8) -> Rate {
    let k = f32::from(key);
    let f0 = 440.0 * 2f32.powf((k - 69.0) / 12.0);
    let i = ANCHORS
        .iter()
        .rposition(|&(a, _)| a <= k)
        .unwrap_or(0)
        .min(ANCHORS.len() - 2);
    let ((k0, h0), (k1, h1)) = (ANCHORS[i], ANCHORS[i + 1]);
    let t = ((k - k0) / (k1 - k0)).clamp(0.0, 1.0);
    Rate {
        half_life_secs: (h0.ln() + t * (h1.ln() - h0.ln())).exp(),
        floor_hz: FLOOR_PARTIALS * f0,
    }
}

/// What holds a unison voice at its designed level against its note: the note's decay and
/// pace, and the decay of the file the unison reads (which it follows in its own pace, `Plan::step`).
#[derive(Clone, Copy, Debug)]
pub struct Cap {
    pub main: Decay,
    pub main_step: f64,
    pub own: Decay,
}

/// A decay as two running exponentials per output frame, in `f64`.
#[derive(Clone, Copy)]
struct Running {
    a: f64,
    d1: f64,
    d2: f64,
    e1: f64,
    e2: f64,
}

impl Running {
    fn new(d: Decay, step: f64, file_rate: f64) -> Self {
        let decay_per_frame = |tau: f32| (-step / (file_rate * f64::from(tau))).exp();
        Self {
            a: f64::from(d.a),
            d1: decay_per_frame(d.tau1_secs),
            d2: decay_per_frame(d.tau2_secs),
            e1: 1.0,
            e2: 1.0,
        }
    }

    fn level(&self) -> f64 {
        self.a * self.e1 + (1.0 - self.a) * self.e2
    }

    fn advance(&mut self) {
        self.e1 *= self.d1;
        self.e2 *= self.d2;
    }
}

/// What `Ageing::new` needs.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The note's decay: the nearer layer's, so a blend pair is one note with one decay;
    /// `None` for an unlooped sample without one (the file ends by itself).
    pub decay: Option<Decay>,
    /// The frame of the file where the loop starts.
    pub loop_start: Option<f64>,
    /// How the low-pass falls (`rate`, per key).
    pub rate: Rate,
    /// Frames of the file advanced per output frame.
    pub step: f64,
    pub file_rate: f64,
    pub host_rate: f64,
    /// A unison voice's cap against its note (`Cap`); `None` for every other voice.
    pub cap: Option<Cap>,
}

/// A voice's decay and low-pass.
#[derive(Clone)]
pub struct Ageing {
    a: f64,
    /// Per output frame: the exponent of each stage's fall.
    s1: f64,
    s2: f64,
    d1: f64,
    d2: f64,
    e1: f64,
    e2: f64,
    from_strike: bool,
    loop_start: Option<f64>,
    /// Frames since the loop began; `None` before.
    since: Option<u64>,
    /// Divides the decay at the loop start so the span's gain is 1 there.
    norm: f64,
    /// The note's and the unison source's own decay, for a unison voice.
    cap: Option<[Running; 2]>,
    lp: [Biquad; 2],
    host_rate: f32,
    open_hz: f32,
    rate: Rate,
}

impl Ageing {
    pub(crate) fn new(p: Plan) -> Self {
        let d = p.decay.unwrap_or(Decay {
            a: 1.0,
            tau1_secs: DEFAULT_TAU_SECS,
            tau2_secs: DEFAULT_TAU_SECS,
            from_strike: false,
        });
        let exponent = |tau: f32| p.step / (p.file_rate * f64::from(tau));
        let (s1, s2) = (exponent(d.tau1_secs), exponent(d.tau2_secs));
        let open_hz = OPEN_CUTOFF_RATIO * p.host_rate as f32;
        Self {
            a: f64::from(d.a),
            s1,
            s2,
            d1: (-s1).exp(),
            d2: (-s2).exp(),
            e1: 1.0,
            e2: 1.0,
            from_strike: d.from_strike,
            loop_start: p.loop_start,
            since: None,
            norm: 1.0,
            cap: p.cap.map(|c| {
                [
                    Running::new(c.main, c.main_step, p.file_rate),
                    Running::new(c.own, p.step, p.file_rate),
                ]
            }),
            lp: [Biquad::new(BiquadCoeffs::first_order(
                false,
                open_hz,
                p.host_rate as f32,
            )); 2],
            host_rate: p.host_rate as f32,
            open_hz,
            rate: p.rate,
        }
    }

    /// Whether this voice has a low-pass to run (a loop to age).
    pub(crate) fn has_loop(&self) -> bool {
        self.loop_start.is_some()
    }

    fn level(&self) -> f64 {
        self.a * self.e1 + (1.0 - self.a) * self.e2
    }

    /// The decay's own fall in nepers per output frame right now (0: none known).
    pub(crate) fn natural_rate(&self) -> f64 {
        let level = self.level();
        if level > 0.0 {
            (self.a * self.e1 * self.s1 + (1.0 - self.a) * self.e2 * self.s2) / level
        } else {
            0.0
        }
    }

    /// The gain this frame (the decay's, applied from the strike or from the loop start) and
    /// the decay's level re the strike, for the voice's end; then one frame on. `pos` is the
    /// frame of the file about to be read.
    pub(crate) fn next(&mut self, pos: f64) -> (f64, f64) {
        if self.since.is_none() && self.loop_start.is_some_and(|ls| pos >= ls) {
            self.since = Some(0);
            self.norm = 1.0 / self.level().max(1e-300);
        }
        let level = self.level();
        let gain = if self.from_strike {
            level
        } else if self.since.is_some() {
            level * self.norm
        } else {
            1.0
        };
        // The unison never sounds louder against its note than the strike set it: where its own
        // file holds more of its strike than the note's, it is turned down by the difference.
        let gain = match &mut self.cap {
            Some([main, own]) => {
                let held = (main.level() / own.level().max(1e-300)).min(1.0);
                // From its loop start the unison follows the note's decay (the loop is divided
                // by it), so the ratio of the two files' own tails no longer grows: the cap
                // keeps the value it has there.
                if self.since.is_none() {
                    main.advance();
                    own.advance();
                }
                gain * held
            }
            None => gain,
        };
        self.e1 *= self.d1;
        self.e2 *= self.d2;
        if let Some(since) = &mut self.since {
            *since += 1;
            if *since % GRID == 0 {
                let secs = *since as f32 / self.host_rate;
                let hz = (self.open_hz * (-secs / self.rate.half_life_secs).exp2())
                    .max(self.rate.floor_hz)
                    .min(self.open_hz);
                let coeffs = BiquadCoeffs::first_order(false, hz, self.host_rate);
                self.lp.iter_mut().for_each(|b| b.set_coeffs(coeffs));
            }
        }
        (gain, level)
    }

    /// The two channels through the low-pass.
    pub(crate) fn filter(&mut self, l: f32, r: f32) -> (f32, f32) {
        (self.lp[0].process(l), self.lp[1].process(r))
    }
}
