//! How a parameter's knob travel maps onto its value. A knob's 0..1
//! position and the parameter's native value are two different things
//! for a frequency (equal travel per octave) or an envelope time (an
//! ease-in curve); this is the one mapping the knobs, the automation
//! pass and a new automation clip's starting level all share, so a
//! straight automation ramp turns the knob at an even rate. CLAP and VST3
//! carry no taper, so the host decides it from the panel that draws the
//! parameter (`ui::seed_control_tapers`); anything no panel tapers is
//! linear.

/// A knob's position-to-value mapping. Every variant maps `0.0` to `min`
/// and `1.0` to `max`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Taper {
    #[default]
    Linear,
    /// Equal ratio per unit of travel: `min * (max / min)^t`, so a
    /// frequency knob gives each octave the same share. Linear for a
    /// non-positive `min`, where no ratio exists.
    Log,
    /// The envelope time knobs' ease-in curve, `min + (max - min) *
    /// t^ADSR_TIME_EXPONENT`.
    AdsrTime,
}

/// The envelope time knobs' curve exponent. Linear travel was "too
/// sensitive around 0 and stretches too long": useful times are not
/// evenly distributed, so an ease-in curve compresses the low end and
/// spreads the rest out to a larger max. 4.25 is a loose power-law fit to
/// a hand-specified reference table (0/0.08/2.0/10/32s at 0/25/50/75/100%),
/// not force-fit, so one exponent serves any plugin's bounds.
const ADSR_TIME_EXPONENT: f32 = 4.25;

impl Taper {
    /// `value` in `min..=max` to its 0..1 knob position.
    pub(crate) fn position_of(self, value: f32, min: f32, max: f32) -> f32 {
        if max <= min {
            return 0.0;
        }
        match self {
            Taper::Log if min > 0.0 => {
                ((value.max(min) / min).ln() / (max / min).ln()).clamp(0.0, 1.0)
            }
            Taper::AdsrTime => ((value - min) / (max - min))
                .clamp(0.0, 1.0)
                .powf(1.0 / ADSR_TIME_EXPONENT),
            Taper::Linear | Taper::Log => ((value - min) / (max - min)).clamp(0.0, 1.0),
        }
    }

    /// A 0..1 knob position to its value in `min..=max`. One `powf` at
    /// most: cheap enough for the audio thread's per-block automation.
    pub(crate) fn value_at(self, t: f32, min: f32, max: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if max <= min {
            return min;
        }
        match self {
            Taper::Log if min > 0.0 => (min * (max / min).powf(t)).clamp(min, max),
            Taper::AdsrTime => min + (max - min) * t.powf(ADSR_TIME_EXPONENT),
            Taper::Linear | Taper::Log => min + (max - min) * t,
        }
    }

    /// For `effects::ControlRange`'s atomic.
    pub(crate) fn to_bits(self) -> u8 {
        match self {
            Taper::Linear => 0,
            Taper::Log => 1,
            Taper::AdsrTime => 2,
        }
    }

    pub(crate) fn from_bits(bits: u8) -> Option<Self> {
        match bits {
            0 => Some(Taper::Linear),
            1 => Some(Taper::Log),
            2 => Some(Taper::AdsrTime),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Taper; 3] = [Taper::Linear, Taper::Log, Taper::AdsrTime];

    #[test]
    fn every_taper_spans_min_to_max_and_round_trips() {
        for taper in ALL {
            let (min, max) = (20.0, 20_000.0);
            assert_eq!(taper.value_at(0.0, min, max), min);
            assert!((taper.value_at(1.0, min, max) - max).abs() < 0.01);
            for step in 0..=20 {
                let t = step as f32 / 20.0;
                let back = taper.position_of(taper.value_at(t, min, max), min, max);
                assert!((back - t).abs() < 1e-4, "{taper:?} at {t}: {back}");
            }
        }
    }

    /// The knob's middle on 20 Hz..20 kHz is the geometric mean, ~632 Hz.
    #[test]
    fn log_mid_position_is_the_geometric_mean() {
        let mid = Taper::Log.value_at(0.5, 20.0, 20_000.0);
        assert!((mid - (20.0f32 * 20_000.0).sqrt()).abs() < 0.1, "{mid}");
    }

    #[test]
    fn log_falls_back_to_linear_without_a_positive_min() {
        assert_eq!(Taper::Log.value_at(0.5, 0.0, 10.0), 5.0);
        assert_eq!(Taper::Log.position_of(5.0, 0.0, 10.0), 0.5);
    }

    #[test]
    fn bits_round_trip() {
        for taper in ALL {
            assert_eq!(Taper::from_bits(taper.to_bits()), Some(taper));
        }
        assert_eq!(Taper::from_bits(u8::MAX), None);
    }
}
