//! The Slim Piano's parameters: ids, the one spec table every `params_*` function and the
//! initial values read, and the text a value shows. Ids are dense, in this order; a saved
//! project stores them by id.

use clap_plugin_support::ParamSpec;

pub(crate) const PARAM_TONE: usize = 0;
pub(crate) const PARAM_TOUCH: usize = 1;
pub(crate) const PARAM_RESONANCE: usize = 2;
pub(crate) const PARAM_MECHANICS: usize = 3;
pub(crate) const PARAM_WIDTH: usize = 4;
pub(crate) const PARAM_LEVEL: usize = 5;
pub(crate) const PARAM_TUNE: usize = 6;
pub(crate) const PARAM_POLYPHONY: usize = 7;
pub(crate) const PARAM_PEDAL: usize = 8;
/// Which set new notes play: 0 the grand, 1 the electric piano (stepped).
pub(crate) const PARAM_SOUND: usize = 9;
/// The electric piano's three effects (0 is a bit-exact bypass each) and the tremolo's rate.
pub(crate) const PARAM_TREMOLO: usize = 10;
pub(crate) const PARAM_CHORUS: usize = 11;
pub(crate) const PARAM_DRIVE: usize = 12;
pub(crate) const PARAM_TREMOLO_RATE: usize = 13;
pub(crate) const PARAM_COUNT: usize = 14;

/// Sound's two values.
pub(crate) const SOUND_ELECTRIC: f64 = 1.0;

/// The Polyphony range: the engine's cap is built from it at `activate`.
pub(crate) const MIN_POLYPHONY: f64 = 16.0;
pub(crate) const MAX_POLYPHONY: f64 = 128.0;
pub(crate) const DEFAULT_POLYPHONY: f64 = 64.0;

/// Pedal's two values: CC64 as a continuous pedal, or as a switch (64 and up is down).
pub(crate) const PEDAL_SWITCH: f64 = 1.0;

pub(crate) static PARAM_SPECS: [ParamSpec; PARAM_COUNT] = [
    ParamSpec::new("Tone", 0.0, 1.0, 0.5),
    ParamSpec::new("Dynamics", 0.0, 1.0, 0.5),
    ParamSpec::new("Resonance", 0.0, 1.0, 0.5),
    ParamSpec::new("Mechanics", 0.0, 1.0, 0.3),
    ParamSpec::new("Width", 0.0, 1.3, 1.0),
    ParamSpec::new("Level", -24.0, 6.0, 0.0),
    ParamSpec::new("Tune", -50.0, 50.0, 0.0),
    ParamSpec::new("Polyphony", MIN_POLYPHONY, MAX_POLYPHONY, DEFAULT_POLYPHONY).stepped(),
    ParamSpec::new("Pedal", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Sound", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Tremolo", 0.0, 1.0, 0.0),
    ParamSpec::new("Chorus", 0.0, 1.0, 0.0),
    ParamSpec::new("Drive", 0.0, 1.0, 0.0),
    ParamSpec::new("Tremolo rate", 1.0, 10.0, 4.5),
];

/// The Polyphony value as a note count (a NaN or out-of-range value is clamped into range).
pub(crate) fn polyphony_of(value: f64) -> usize {
    if value.is_nan() {
        return DEFAULT_POLYPHONY as usize;
    }
    value.round().clamp(MIN_POLYPHONY, MAX_POLYPHONY) as usize
}

/// What the host shows for `value` of param `id`.
pub(crate) fn value_text(id: usize, value: f64) -> String {
    match id {
        PARAM_LEVEL => format!("{value:.1} dB"),
        PARAM_TUNE => format!("{value:.0} ct"),
        PARAM_POLYPHONY => format!("{}", polyphony_of(value)),
        PARAM_PEDAL if value >= PEDAL_SWITCH => "Switch".into(),
        PARAM_PEDAL => "Continuous".into(),
        PARAM_SOUND if value >= SOUND_ELECTRIC => "Electric".into(),
        PARAM_SOUND => "Grand".into(),
        PARAM_TREMOLO_RATE => format!("{value:.1} Hz"),
        _ => format!("{value:.2}"),
    }
}
