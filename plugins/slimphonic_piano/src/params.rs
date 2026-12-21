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
/// Which set new notes play: 0 the grand, 1 the upright, 2 the electric piano, 3 the harpsichord (stepped).
pub(crate) const PARAM_SOUND: usize = 9;
/// The electric piano's three effects (0 is a bit-exact bypass each) and the tremolo's rate.
pub(crate) const PARAM_TREMOLO: usize = 10;
pub(crate) const PARAM_CHORUS: usize = 11;
pub(crate) const PARAM_DRIVE: usize = 12;
pub(crate) const PARAM_TREMOLO_RATE: usize = 13;
pub(crate) const PARAM_COUNT: usize = 14;

/// Sound's values, in the order of the engines and of the sets' folders.
pub(crate) const SOUND_GRAND: f64 = 0.0;
#[cfg(test)]
pub(crate) const SOUND_UPRIGHT: f64 = 1.0;
#[cfg(test)]
pub(crate) const SOUND_ELECTRIC: f64 = 2.0;
pub(crate) const SOUND_HARPSICHORD: f64 = 3.0;
/// Every Sound value (tests).
#[cfg(test)]
pub(crate) const SOUNDS: [f64; SOUND_COUNT] = [
    SOUND_GRAND,
    SOUND_UPRIGHT,
    SOUND_ELECTRIC,
    SOUND_HARPSICHORD,
];
pub(crate) const SOUND_COUNT: usize = 4;
pub(crate) const SOUND_NAMES: [&str; SOUND_COUNT] = ["Grand", "Upright", "Electric", "Harpsichord"];

/// The sound a Sound value picks (its index in `SOUND_NAMES`); a NaN is the grand, an
/// out-of-range value the nearest end.
pub(crate) fn sound_of(value: f64) -> usize {
    if value.is_nan() {
        return 0;
    }
    value.round().clamp(SOUND_GRAND, SOUND_HARPSICHORD) as usize
}

/// The keys `lowest..=highest` as `com.slimphonic.key-range`'s two words (none when
/// `lowest > highest`).
pub(crate) fn key_mask(lowest: u8, highest: u8) -> [u64; 2] {
    let keys = (lowest..=highest.min(127)).fold(0u128, |mask, key| mask | 1 << key);
    [keys as u64, (keys >> 64) as u64]
}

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
    ParamSpec::choice("Pedal", &["Continuous", "Switch"], 0),
    ParamSpec::choice("Sound", &SOUND_NAMES, SOUND_GRAND as usize),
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
        PARAM_TREMOLO_RATE => format!("{value:.1} Hz"),
        _ => PARAM_SPECS[id].text(value),
    }
}
