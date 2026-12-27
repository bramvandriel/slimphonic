//! Every boolean `SLIMPHONIC_*` environment switch, read through here so one value table holds
//! (`1`, `true`, `on`, `yes` on; `0`, `false`, `off`, `no` off, any case).
//!
//! Named for what they turn on, on unless set to an off spelling (`read`):
//! `SLIMPHONIC_JACK_AUTO_RECONNECT`, `SLIMPHONIC_REALTIME`, `SLIMPHONIC_INHIBIT`,
//! `SLIMPHONIC_XDND_RELAY` (files dropped on a docked plugin window
//! reach the plugin through the XDND relay; `0` gives winit's own handling back).
//!
//! Off unless set to an on spelling (`read_off_by_default`): `SLIMPHONIC_SMOKE`, the debug
//! switches `SLIMPHONIC_PLUGIN_DEBUG`, `SLIMPHONIC_LATENCY_DEBUG`, `SLIMPHONIC_GUI_DEBUG`,
//! `SLIMPHONIC_KEYS_DEBUG`, `SLIMPHONIC_FRAME_LOG`, the Windows experiment
//! `SLIMPHONIC_GUI_FLOAT` (a plugin editor floats over its wrapper instead of being its child),
//! and `SLIMPHONIC_BENCH_COMPARE`.
//!
//! Value table: unset and empty (`SLIMPHONIC_X=`) both mean the switch's default, on for `read`,
//! off for `read_off_by_default`; an off spelling is off and an on spelling is on in both.
//!
//! Variables that carry a value (`SLIMPHONIC_SMOKE_SECS`, `_BACKEND`, `_COST_LOG`,
//! `_BENCH_BASELINE` ...) are read where they are used.

use std::ffi::OsStr;

/// A switch's value when it is on unless said otherwise: unset, empty, `1`, `true`, `on` or
/// `yes` is on; `0`, `false`, `off` or `no` is off, in any case. Anything else is `Err` with the
/// value as given.
pub(crate) fn parse(value: Option<&OsStr>) -> Result<bool, String> {
    let Some(value) = value else { return Ok(true) };
    let text = value.to_string_lossy();
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(text.into_owned()),
    }
}

/// `parse` for a switch that is off unless set: unset and empty are off, any other value reads
/// as in `parse`.
pub(crate) fn parse_off_by_default(value: Option<&OsStr>) -> Result<bool, String> {
    match value {
        Some(text) if !text.to_string_lossy().trim().is_empty() => parse(value),
        _ => Ok(false),
    }
}

/// Reads the switch `name` from the environment; meant to be called once per run. An unknown
/// value counts as on and is logged, so a typo never silently turns a feature off.
pub(crate) fn read(name: &str) -> bool {
    resolved(name, parse(std::env::var_os(name).as_deref()))
}

/// Reads the switch `name` that is off unless set. An unknown value counts as on and is
/// logged, as in `read`.
pub(crate) fn read_off_by_default(name: &str) -> bool {
    resolved(
        name,
        parse_off_by_default(std::env::var_os(name).as_deref()),
    )
}

fn resolved(name: &str, parsed: Result<bool, String>) -> bool {
    parsed.unwrap_or_else(|value| {
        eprintln!(
            "{name}={value:?} is neither on (1, true, on, yes) nor off (0, false, off, no); \
             taken as on"
        );
        true
    })
}

#[cfg(test)]
mod tests;
