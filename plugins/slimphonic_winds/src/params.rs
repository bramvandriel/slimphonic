//! The Slim Wind Instruments' parameters: ids, the one spec table every `params_*` function and the initial
//! values read, and the text a value shows. Ids are dense, in this order, and a saved project
//! stores them by id; new ones append (the panel, `src/ui/winds_ui.rs`, looks them up by name).

use clap_abi::CLAP_PARAM_IS_STEPPED;
use clap_plugin_support::ParamSpec;

/// Which instrument new notes play: an index into `INSTRUMENT_NAMES` (stepped).
pub(crate) const PARAM_INSTRUMENT: usize = 0;
pub(crate) const PARAM_BREATH: usize = 1;
pub(crate) const PARAM_LEVEL: usize = 2;
pub(crate) const PARAM_TUNE: usize = 3;
/// Chords, Mono or Mono glide (`wind_core::Play`): an index into `PLAY_NAMES`.
pub(crate) const PARAM_PLAY: usize = 4;
/// How long a Mono glide's pitch takes to reach the new note, in ms (the panel does not show it).
pub(crate) const PARAM_GLIDE: usize = 5;
pub(crate) const PARAM_VIBRATO: usize = 6;
pub(crate) const PARAM_VIBRATO_RATE: usize = 7;
/// How many players a key is (`wind_core::Engine::set_section`).
pub(crate) const PARAM_SECTION: usize = 8;
pub(crate) const PARAM_COUNT: usize = 9;

pub(crate) const PLAY_NAMES: [&str; 3] = ["Chords", "Mono", "Mono glide"];
/// What each Play step is, in the order of `PLAY_NAMES`.
pub(crate) const PLAYS: [wind_core::Play; 3] = [
    wind_core::Play::Chords,
    wind_core::Play::Mono,
    wind_core::Play::MonoGlide,
];

/// The instruments, in the order of the engines and of the sets' folders.
pub(crate) const INSTRUMENT_NAMES: [&str; INSTRUMENT_COUNT] = [
    "Trumpet",
    "Sax",
    "Clarinet",
    "Flute",
    "Bassoon",
    "Oboe",
    "Horn",
    "Tuba",
    "Trombone",
    "Trumpet straight",
    "Trumpet Harmon",
];
pub(crate) const INSTRUMENT_COUNT: usize = 11;
/// Whose slur transition each instrument plays (`wind_core::Family`): the clarinet's is the
/// sax's key change (the bassoon's and the oboe's too), the flute's a clean, fast change, the
/// brass each their own fingering or slide-position table.
pub(crate) const FAMILIES: [wind_core::Family; INSTRUMENT_COUNT] = [
    wind_core::Family::Trumpet,
    wind_core::Family::Saxophone,
    wind_core::Family::Saxophone,
    wind_core::Family::Plain,
    wind_core::Family::Saxophone,
    wind_core::Family::Saxophone,
    wind_core::Family::Horn,
    wind_core::Family::Tuba,
    wind_core::Family::Trombone,
    wind_core::Family::Trumpet,
    wind_core::Family::Trumpet,
];
/// Per instrument its set's lowest and highest root (a test holds these to the committed sets):
/// the keys `com.slimphonic.key-range` answers, known before the set has loaded.
pub(crate) const KEY_RANGES: [(u8, u8); INSTRUMENT_COUNT] = [
    (53, 84),
    (44, 86),
    (50, 86),
    (60, 93),
    (34, 72),
    (58, 89),
    (33, 77),
    (34, 62),
    (41, 67),
    (58, 81),
    (58, 81),
];

/// Per instrument the gain in dB, part of its engine's notes (Level reads 0 on each): one
/// phrase is about as loud on all, the muted trumpets about 4.5 LU under the open one.
/// The tuba's is set on its low register, where bass lines are: higher up it is louder.
pub(crate) const TRIM_DB: [f64; INSTRUMENT_COUNT] =
    [-2.0, -2.0, -2.0, -3.5, -7.0, 5.0, 5.5, 2.5, 0.5, 0.5, 6.5];

pub(crate) static PARAM_SPECS: [ParamSpec; PARAM_COUNT] = [
    // Not automatable: a set is decoded on a worker, so a change never lands on its beat.
    ParamSpec::choice("Instrument", &INSTRUMENT_NAMES, 0).with_flags(CLAP_PARAM_IS_STEPPED),
    ParamSpec::new("Breath", 0.0, 1.0, 0.0),
    ParamSpec::new("Level", -24.0, 6.0, 0.0),
    ParamSpec::new("Tune", -50.0, 50.0, 0.0),
    ParamSpec::choice("Play", &PLAY_NAMES, 0),
    ParamSpec::new("Glide", 0.0, 60.0, 15.0),
    ParamSpec::new("Vibrato", 0.0, 1.0, 0.0),
    ParamSpec::new("Vibrato rate", 3.0, 8.0, 5.5),
    // The engine goes on to 6 (a detuned double of each player), which sounded artificial.
    ParamSpec::new("Section", 1.0, 3.0, 1.0).stepped(),
];

/// The instrument an Instrument value picks (a NaN is the trumpet, an out-of-range value the
/// nearest end).
pub(crate) fn instrument_of(value: f64) -> usize {
    if value.is_nan() {
        return 0;
    }
    value.round().clamp(0.0, (INSTRUMENT_COUNT - 1) as f64) as usize
}

/// What the host shows for `value` of param `id`.
pub(crate) fn value_text(id: usize, value: f64) -> String {
    match id {
        PARAM_LEVEL => format!("{value:.1} dB"),
        PARAM_TUNE => format!("{value:.0} ct"),
        PARAM_GLIDE => format!("{value:.0} ms"),
        PARAM_VIBRATO_RATE => format!("{value:.1} Hz"),
        _ => PARAM_SPECS[id].text(value),
    }
}
