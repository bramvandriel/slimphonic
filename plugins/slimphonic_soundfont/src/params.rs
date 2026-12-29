//! The parameters. Their ids are saved state and automation: fixed for ever.

use clap_abi::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN};
use clap_plugin_support::{parse_leading_number, ParamSpec};

/// Times the file's envelope times, stored as the power of ten: -1..1 is x 0.1 to x 10.
pub(crate) const ATTACK: u32 = 0;
pub(crate) const RELEASE: u32 = 1;
/// The low pass after the voices; 1 is open.
pub(crate) const TONE: u32 = 2;
/// Cents.
pub(crate) const TUNE: u32 = 3;
/// dB.
pub(crate) const LEVEL: u32 = 4;
pub(crate) const KNOBS: u32 = 5;
/// Controller `n` is id `CC_BASE + n`.
pub(crate) const CC_BASE: u32 = 100;
pub(crate) const CONTROLLERS: u32 = 128;
pub(crate) const COUNT: usize = (KNOBS + CONTROLLERS) as usize;

const KNOB_SPECS: [ParamSpec; KNOBS as usize] = [
    ParamSpec::new("Attack", -1.0, 1.0, 0.0),
    ParamSpec::new("Release", -1.0, 1.0, 0.0),
    ParamSpec::new("Tone", 0.0, 1.0, 1.0),
    ParamSpec::new("Tune", -100.0, 100.0, 0.0),
    ParamSpec::new("Level", -24.0, 6.0, 0.0),
];

pub(crate) fn id_at(index: u32) -> Option<u32> {
    match index {
        i if i < KNOBS => Some(i),
        i if i < COUNT as u32 => Some(CC_BASE + i - KNOBS),
        _ => None,
    }
}

/// Where id `id`'s value is kept.
pub(crate) fn index_of(id: u32) -> Option<usize> {
    let index = match id {
        i if i < KNOBS => i,
        _ => KNOBS + cc_of(id)? as u32,
    };
    Some(index as usize)
}

pub(crate) fn cc_of(id: u32) -> Option<u8> {
    (CC_BASE..CC_BASE + CONTROLLERS)
        .contains(&id)
        .then(|| (id - CC_BASE) as u8)
}

pub(crate) fn spec(id: u32) -> Option<ParamSpec> {
    match cc_of(id) {
        // Shown only once a file names it (`Shared::info`).
        Some(_) => Some(
            ParamSpec::new("Controller", 0.0, 1.0, 0.0)
                .with_flags(CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN),
        ),
        None => KNOB_SPECS.get(id as usize).cloned(),
    }
}

/// Tone's cutoff: 200 Hz at 0, 20 kHz open.
const TONE_LOW_HZ: f64 = 200.0;
const TONE_SPAN: f64 = 100.0;

/// Tone's cutoff at `value`, 0 to 1.
pub(crate) fn tone_hz(value: f64) -> f64 {
    TONE_LOW_HZ * TONE_SPAN.powf(value)
}

pub(crate) fn value_to_text(id: u32, value: f64) -> Option<String> {
    Some(match id {
        ATTACK | RELEASE => format!("x {:.2}", 10f64.powf(value)),
        TONE => format!("{:.0} Hz", tone_hz(value)),
        TUNE => format!("{value:.0} ct"),
        LEVEL => format!("{value:.1} dB"),
        _ => spec(id)?.text(value),
    })
}

pub(crate) fn text_to_value(id: u32, text: &str) -> Option<f64> {
    match id {
        ATTACK | RELEASE => {
            let factor = parse_leading_number(text.trim().trim_start_matches('x').trim_start())?;
            (factor > 0.0).then(|| factor.log10())
        }
        TONE => {
            let hz = parse_leading_number(text.trim())?;
            (hz > 0.0).then(|| (hz / TONE_LOW_HZ).log(TONE_SPAN))
        }
        _ => spec(id)?.value_of(text),
    }
}
