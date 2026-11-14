//! Environment switches named for what they turn on (`SLIMPHONIC_JACK_AUTO_RECONNECT`), on unless
//! set to an off spelling. The older `SLIMPHONIC_NO_*` switches keep their own "anything but
//! empty or `0`" reading.

use std::ffi::OsStr;

/// A positively named switch's value: unset, empty, `1`, `true`, `on` or `yes` is on; `0`,
/// `false`, `off` or `no` is off, in any case. Anything else is `Err` with the value as given.
pub(crate) fn parse(value: Option<&OsStr>) -> Result<bool, String> {
    let Some(value) = value else { return Ok(true) };
    let text = value.to_string_lossy();
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(text.into_owned()),
    }
}

/// Reads the switch `name` from the environment; meant to be called once per run. An unknown
/// value counts as on and is logged, so a typo never silently turns a feature off.
pub(crate) fn read(name: &str) -> bool {
    parse(std::env::var_os(name).as_deref()).unwrap_or_else(|value| {
        eprintln!(
            "{name}={value:?} is neither on (1, true, on, yes) nor off (0, false, off, no); \
             taken as on"
        );
        true
    })
}
