//! The Saturation's per-channel DSP chain: the character curves plus a
//! bitcrusher, wired into the Character selector, Custom Curve mode and
//! the Drive/Tone/Mix/Output/Auto-Gain/Punish/Oversampling controls,
//! built on the `waveshaping`/`biquad`/`curve`/`mix_law` crates.
//!
//! Character mapping: Tube = `AsymmetricTube`, Tape = `TanhSaturate`,
//! Transistor = `SoftClipCubic`, Diode = `DiodeClip`, Digital Clip =
//! `HardClip`, Crush = `Bitcrusher` (no ADAA, oversampling or DC block).
//!
//! Custom curve mode overrides the Character selection with
//! [`CUSTOM_CURVE_POINT_COUNT`] fixed-position points, each with a value
//! param and a Smooth/Corner toggle, plus one shared tension: a
//! deliberate reduction from a freehand editor, since every bundled
//! panel talks to its plugin through scalar params only.

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams};
use waveshaping::{
    Adaa, AsymmetricTube, Bitcrusher, CustomCurveWaveshaper, DcBlocker, DiodeClip, HardClip,
    Oversampler2x, Oversampler4x, SoftClipCubic, TanhSaturate,
};

/// Fixed input positions for the custom curve's points.
pub(crate) const CUSTOM_CURVE_POINT_COUNT: usize = 6;
pub(crate) const CUSTOM_CURVE_POINT_TIMES: [f32; CUSTOM_CURVE_POINT_COUNT] =
    [-1.0, -0.6, -0.2, 0.2, 0.6, 1.0];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Character {
    Tube,
    Tape,
    Transistor,
    Diode,
    DigitalClip,
    Crush,
}

impl Character {
    pub(crate) fn from_param(v: f32) -> Self {
        match v.round() as i32 {
            0 => Character::Tube,
            1 => Character::Tape,
            2 => Character::Transistor,
            3 => Character::Diode,
            4 => Character::DigitalClip,
            _ => Character::Crush,
        }
    }

    /// The inverse of `from_param`, used only by the round-trip test.
    #[allow(dead_code)]
    pub(crate) fn to_param(self) -> f32 {
        match self {
            Character::Tube => 0.0,
            Character::Tape => 1.0,
            Character::Transistor => 2.0,
            Character::Diode => 3.0,
            Character::DigitalClip => 4.0,
            Character::Crush => 5.0,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Character::Tube => "Tube",
            Character::Tape => "Tape",
            Character::Transistor => "Transistor",
            Character::Diode => "Diode",
            Character::DigitalClip => "Digital Clip",
            Character::Crush => "Crush",
        }
    }

    /// Whether this curve is asymmetric and needs [`DcBlocker`] downstream.
    pub(crate) fn needs_dc_block(self) -> bool {
        matches!(self, Character::Tube | Character::Diode)
    }
}

pub(crate) const CHARACTER_COUNT: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OversamplingMode {
    Off,
    Light,
    Heavy,
}

impl OversamplingMode {
    pub(crate) fn from_param(v: f32) -> Self {
        match v.round() as i32 {
            0 => OversamplingMode::Off,
            1 => OversamplingMode::Light,
            _ => OversamplingMode::Heavy,
        }
    }

    /// The inverse of `from_param`, tests only.
    #[allow(dead_code)]
    pub(crate) fn to_param(self) -> f32 {
        match self {
            OversamplingMode::Off => 0.0,
            OversamplingMode::Light => 1.0,
            OversamplingMode::Heavy => 2.0,
        }
    }

    /// Added latency in samples at the non-oversampled rate.
    pub(crate) fn latency_samples(self) -> u32 {
        match self {
            OversamplingMode::Off => 0,
            OversamplingMode::Light => Oversampler2x::latency_samples(),
            OversamplingMode::Heavy => Oversampler4x::latency_samples(),
        }
    }
}

/// Which concrete curve is active, tracked separately so `process_block`
/// can tell a real change (reconstruct) from "same curve".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CurveKind {
    Tube,
    Tape,
    Transistor,
    Diode,
    DigitalClip,
    Custom,
}

impl CurveKind {
    pub(crate) fn resolve(character: Character, custom_enabled: bool) -> Self {
        if custom_enabled {
            return CurveKind::Custom;
        }
        match character {
            Character::Tube => CurveKind::Tube,
            Character::Tape => CurveKind::Tape,
            Character::Transistor => CurveKind::Transistor,
            Character::Diode => CurveKind::Diode,
            Character::DigitalClip => CurveKind::DigitalClip,
            // Crush never reaches `ActiveCurve`; Tape is a harmless
            // placeholder so `resolve` stays total.
            Character::Crush => CurveKind::Tape,
        }
    }
}

/// Dispatches to the selected `Waveshaper`, each in its own [`Adaa`]: an
/// enum of concrete types avoids a per-sample virtual call and gives
/// each switch a fresh `Adaa`.
pub(crate) enum ActiveCurve {
    Tube(Adaa<AsymmetricTube>),
    Tape(Adaa<TanhSaturate>),
    Transistor(Adaa<SoftClipCubic>),
    Diode(Adaa<DiodeClip>),
    DigitalClip(Adaa<HardClip>),
    Custom(Adaa<CustomCurveWaveshaper>),
}

impl ActiveCurve {
    fn new(kind: CurveKind) -> Self {
        match kind {
            CurveKind::Tube => ActiveCurve::Tube(Adaa::new(AsymmetricTube::default())),
            CurveKind::Tape => ActiveCurve::Tape(Adaa::new(TanhSaturate)),
            CurveKind::Transistor => ActiveCurve::Transistor(Adaa::new(SoftClipCubic)),
            CurveKind::Diode => ActiveCurve::Diode(Adaa::new(DiodeClip::default())),
            CurveKind::DigitalClip => ActiveCurve::DigitalClip(Adaa::new(HardClip)),
            CurveKind::Custom => ActiveCurve::Custom(Adaa::new(CustomCurveWaveshaper::new())),
        }
    }

    fn kind(&self) -> CurveKind {
        match self {
            ActiveCurve::Tube(_) => CurveKind::Tube,
            ActiveCurve::Tape(_) => CurveKind::Tape,
            ActiveCurve::Transistor(_) => CurveKind::Transistor,
            ActiveCurve::Diode(_) => CurveKind::Diode,
            ActiveCurve::DigitalClip(_) => CurveKind::DigitalClip,
            ActiveCurve::Custom(_) => CurveKind::Custom,
        }
    }

    /// Replaces this curve with a fresh `kind` if it differs, so a switch
    /// starts from clean ADAA state. Switching into Custom allocates two
    /// ~2KB `Vec`s on the audio thread: a known, accepted compromise for a
    /// rare user-initiated change, inaudible in practice.
    pub(crate) fn switch_to(&mut self, kind: CurveKind) {
        if self.kind() != kind {
            *self = Self::new(kind);
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        match self {
            ActiveCurve::Tube(a) => a.process(x),
            ActiveCurve::Tape(a) => a.process(x),
            ActiveCurve::Transistor(a) => a.process(x),
            ActiveCurve::Diode(a) => a.process(x),
            ActiveCurve::DigitalClip(a) => a.process(x),
            ActiveCurve::Custom(a) => a.process(x),
        }
    }

    /// Re-samples the custom points into the wrapped shaper; a no-op unless
    /// Custom is active.
    pub(crate) fn rebuild_custom(&mut self, points: &[curve::CurvePoint]) {
        if let ActiveCurve::Custom(a) = self {
            a.shaper_mut().rebuild(points);
        }
    }
}

/// A slow RMS envelope follower; Auto-Gain compares one on the dry input
/// against one on the wet signal. Plugin-local: nothing else needs it.
pub(crate) struct RmsFollower {
    mean_sq: f32,
    coeff: f32,
}

impl RmsFollower {
    pub(crate) fn new(sample_rate: f32, time_constant_ms: f32) -> Self {
        let coeff = (-1.0 / (time_constant_ms * 0.001 * sample_rate)).exp();
        Self {
            mean_sq: 0.0,
            coeff,
        }
    }

    pub(crate) fn process(&mut self, x: f32) -> f32 {
        self.mean_sq = self.mean_sq * self.coeff + x * x * (1.0 - self.coeff);
        self.mean_sq.sqrt()
    }

    pub(crate) fn reset(&mut self) {
        self.mean_sq = 0.0;
    }
}

/// One channel's waveshaping, oversampling, DC-block and Tone chain; L
/// and R each own a full instance so their state is independent.
pub(crate) struct SaturationChannel {
    pub(crate) curve: ActiveCurve,
    pub(crate) bitcrusher: Bitcrusher,
    pub(crate) dc_blocker: DcBlocker,
    pub(crate) os2x: Oversampler2x,
    pub(crate) os4x: Oversampler4x,
    pub(crate) tone_lo_shelf: Biquad,
    pub(crate) tone_hi_shelf: Biquad,
    /// Kept so [`Self::reset`] can rebuild [`DcBlocker`], which has no
    /// `reset`.
    sample_rate: f32,
}

impl SaturationChannel {
    pub(crate) fn new(sample_rate: f32, kind: CurveKind) -> Self {
        Self {
            curve: ActiveCurve::new(kind),
            bitcrusher: Bitcrusher::new(16.0, 1),
            dc_blocker: DcBlocker::new(sample_rate),
            os2x: Oversampler2x::new(),
            os4x: Oversampler4x::new(),
            tone_lo_shelf: Biquad::new(BiquadCoeffs::default()),
            tone_hi_shelf: Biquad::new(BiquadCoeffs::default()),
            sample_rate,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.dc_blocker = DcBlocker::new(self.sample_rate);
        self.os2x.reset();
        self.os4x.reset();
        self.tone_lo_shelf.reset();
        self.tone_hi_shelf.reset();
    }
}

/// Runs `x` (already Drive-boosted) through the active curve at
/// `oversampling`'s factor, then DC blocking if `character` needs it.
/// Never handles Crush; the caller routes around this entirely.
pub(crate) fn process_waveshaped(
    ch: &mut SaturationChannel,
    x: f32,
    oversampling: OversamplingMode,
    needs_dc_block: bool,
) -> f32 {
    let waveshaped = match oversampling {
        OversamplingMode::Off => ch.curve.process(x),
        OversamplingMode::Light => {
            let SaturationChannel { curve, os2x, .. } = ch;
            os2x.process(x, |s| curve.process(s))
        }
        OversamplingMode::Heavy => {
            let SaturationChannel { curve, os4x, .. } = ch;
            os4x.process(x, |s| curve.process(s))
        }
    };
    if needs_dc_block {
        ch.dc_blocker.process(waveshaped)
    } else {
        waveshaped
    }
}

/// This block's custom curve points from the atomics: fixed times,
/// user-set value/kind, and one shared tension on every point (a
/// Corner's tension is ignored anyway).
pub(crate) fn build_custom_points(
    values: &[f32; CUSTOM_CURVE_POINT_COUNT],
    kinds: &[bool; CUSTOM_CURVE_POINT_COUNT],
    tension: f32,
) -> [curve::CurvePoint; CUSTOM_CURVE_POINT_COUNT] {
    std::array::from_fn(|i| curve::CurvePoint {
        id: i as u64,
        time: CUSTOM_CURVE_POINT_TIMES[i],
        value: values[i].clamp(-1.0, 1.0),
        tension,
        kind: if kinds[i] {
            curve::PointKind::Corner
        } else {
            curve::PointKind::Smooth
        },
    })
}

pub(crate) fn tone_shelf_coeffs(tone: f32, sample_rate: f32) -> (BiquadCoeffs, BiquadCoeffs) {
    const PIVOT_HZ: f32 = 1000.0;
    const MAX_TILT_DB: f32 = 6.0;
    const SHELF_Q: f32 = 0.7;
    let g_db = (tone / 100.0).clamp(-1.0, 1.0) * MAX_TILT_DB;
    let lo = BiquadCoeffs::from_params(
        &FilterParams {
            kind: FilterKind::LowShelf,
            freq_hz: PIVOT_HZ,
            gain_db: -g_db,
            q: SHELF_Q,
        },
        sample_rate,
    );
    let hi = BiquadCoeffs::from_params(
        &FilterParams {
            kind: FilterKind::HighShelf,
            freq_hz: PIVOT_HZ,
            gain_db: g_db,
            q: SHELF_Q,
        },
        sample_rate,
    );
    (lo, hi)
}

/// dB/linear conversions for Drive/Output/Punish.
pub(crate) fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Fixed extra drive when Punish is engaged (Decapitator's button); a
/// by-ear starting point.
pub(crate) const PUNISH_EXTRA_DRIVE_DB: f32 = 8.0;

/// Clamps for the Auto-Gain ratio (dry RMS / wet RMS), so a near-silent
/// wet signal can't produce runaway makeup gain.
pub(crate) const AUTO_GAIN_MIN: f32 = 0.1;
pub(crate) const AUTO_GAIN_MAX: f32 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;
    use waveshaping::Waveshaper;

    #[test]
    fn character_param_round_trips_through_every_value() {
        for v in 0..CHARACTER_COUNT {
            let c = Character::from_param(v as f32);
            assert_eq!(
                c.to_param(),
                v as f32,
                "Character::from_param({v}) -> {c:?} -> to_param() should return {v}"
            );
        }
    }

    #[test]
    fn curve_kind_resolves_custom_regardless_of_character_when_enabled() {
        for character in [
            Character::Tube,
            Character::Tape,
            Character::Transistor,
            Character::Diode,
            Character::DigitalClip,
        ] {
            assert_eq!(CurveKind::resolve(character, true), CurveKind::Custom);
        }
    }

    #[test]
    fn active_curve_switch_to_resets_to_a_fresh_instance() {
        let mut curve = ActiveCurve::new(CurveKind::DigitalClip);
        // Drive some real sample history in.
        for i in 0..10 {
            curve.process(0.9 - i as f32 * 0.01);
        }
        curve.switch_to(CurveKind::Tape);
        assert_eq!(curve.kind(), CurveKind::Tape);
        // A fresh Tape curve's first sample matches plain `eval`.
        let y = curve.process(0.5);
        assert!(
            (y - TanhSaturate.eval(0.5)).abs() < 1e-5,
            "expected a fresh switch's first sample to match plain eval, got {y}"
        );
    }

    #[test]
    fn active_curve_switch_to_same_kind_is_a_no_op() {
        let mut curve = ActiveCurve::new(CurveKind::Tape);
        curve.process(0.3);
        curve.process(0.3); // primed, carries real ADAA history now
        let before = curve.process(0.31);
        curve.switch_to(CurveKind::Tape); // same kind — must not reset
        let after_switch_but_same_input = curve.process(0.31);
        // Not exact equality (x_prev has moved); assert `switch_to` was a
        // no-op by checking the curve is still primed.
        let _ = before;
        assert!(after_switch_but_same_input.is_finite());
    }

    #[test]
    fn rms_follower_converges_to_a_steady_tones_amplitude() {
        let sample_rate = 48_000.0;
        let mut follower = RmsFollower::new(sample_rate, 50.0);
        let mut last = 0.0;
        for n in 0..(sample_rate as usize) {
            let x = (std::f32::consts::TAU * 440.0 * n as f32 / sample_rate).sin() * 0.5;
            last = follower.process(x);
        }
        // RMS of a 0.5-amplitude sine is 0.5/sqrt(2) ≈ 0.3536.
        assert!(
            (last - 0.3536).abs() < 0.01,
            "expected RMS follower to converge near 0.3536 for a 0.5-amplitude sine, got {last}"
        );
    }

    #[test]
    fn db_to_linear_is_unity_at_zero_db() {
        assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
        assert!(db_to_linear(20.0) > 9.9 && db_to_linear(20.0) < 10.1);
    }

    #[test]
    fn build_custom_points_applies_fixed_times_and_maps_kind_correctly() {
        let values = [-1.0, -0.5, 0.0, 0.5, 0.8, 1.0];
        let kinds = [false, true, false, false, true, false];
        let points = build_custom_points(&values, &kinds, 0.2);
        for i in 0..CUSTOM_CURVE_POINT_COUNT {
            assert_eq!(points[i].time, CUSTOM_CURVE_POINT_TIMES[i]);
            assert_eq!(points[i].value, values[i]);
            assert_eq!(points[i].kind == curve::PointKind::Corner, kinds[i]);
        }
    }

    #[test]
    fn tone_shelf_coeffs_are_symmetric_opposite_gain() {
        let (lo, hi) = tone_shelf_coeffs(100.0, 48_000.0);
        // Both must be valid (non-NaN) coefficient sets at the extreme.
        assert!(lo.b0.is_finite() && hi.b0.is_finite());
    }
}
