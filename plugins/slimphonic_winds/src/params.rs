//! The Slim Wind Instruments' parameters: ids, the one spec table every `params_*` function and
//! the initial values read, and the text a value shows. Ids are dense, in this order, and a saved
//! project stores them by id. The order and the list may still change until the panel (stage S3).

use clap_plugin_support::ParamSpec;

/// Which instrument new notes play: an index into `INSTRUMENT_NAMES` (stepped).
pub(crate) const PARAM_INSTRUMENT: usize = 0;
pub(crate) const PARAM_BREATH: usize = 1;
pub(crate) const PARAM_LEVEL: usize = 2;
pub(crate) const PARAM_TUNE: usize = 3;
pub(crate) const PARAM_COUNT: usize = 4;

/// The instruments, in the order of the engines and of the sets' folders.
pub(crate) const INSTRUMENT_NAMES: [&str; INSTRUMENT_COUNT] = ["Trumpet", "Tenor sax"];
pub(crate) const INSTRUMENT_COUNT: usize = 2;

pub(crate) static PARAM_SPECS: [ParamSpec; PARAM_COUNT] = [
    ParamSpec::choice("Instrument", &INSTRUMENT_NAMES, 0),
    ParamSpec::new("Breath", 0.0, 1.0, 0.0),
    ParamSpec::new("Level", -24.0, 6.0, 0.0),
    ParamSpec::new("Tune", -50.0, 50.0, 0.0),
];

/// The instrument an Instrument value picks (a NaN is the trumpet, an out-of-range value the
/// nearest end).
pub(crate) fn instrument_of(value: f64) -> usize {
    if value.is_nan() {
        return 0;
    }
    value.round().clamp(0.0, (INSTRUMENT_COUNT - 1) as f64) as usize
}

/// The keys `lowest..=highest` as `com.slimphonic.key-range`'s two words (none when
/// `lowest > highest`).
pub(crate) fn key_mask(lowest: u8, highest: u8) -> [u64; 2] {
    let keys = (lowest..=highest.min(127)).fold(0u128, |mask, key| mask | 1 << key);
    [keys as u64, (keys >> 64) as u64]
}

/// What the host shows for `value` of param `id`.
pub(crate) fn value_text(id: usize, value: f64) -> String {
    match id {
        PARAM_LEVEL => format!("{value:.1} dB"),
        PARAM_TUNE => format!("{value:.0} ct"),
        _ => PARAM_SPECS[id].text(value),
    }
}
