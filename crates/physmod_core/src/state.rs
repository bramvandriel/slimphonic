//! The Luthier's saved state, as the plugin's `clap.state` writes it and a
//! factory preset carries it (`PresetFile::state`): one writer for both,
//! so a preset holds exactly what the plugin would save from the same
//! instrument. JSON, a hand-written versioned shape (the project's
//! convention): every parameter by its fixed id, and the Key/Vel sliders
//! detached from their macro. The plugin parses it (serde); nothing here
//! allocates on the audio thread (the plugin saves on the main thread).

use crate::params::PARAMS;
use std::fmt::Write as _;

pub const FORMAT: &str = "slim-luthier";
pub const VERSION: u32 = 3;

/// The state for parameter values `value(i)` (indexed like `PARAMS`) and
/// the `detached` Key/Vel slider ids. Values print in their shortest
/// round-trip form, so they load back bit for bit.
pub fn encode(value: impl Fn(usize) -> f64, detached: impl IntoIterator<Item = u32>) -> String {
    let mut ids: Vec<(u32, f64)> = PARAMS
        .iter()
        .enumerate()
        .map(|(i, spec)| (spec.id, value(i)))
        .collect();
    ids.sort_by_key(|&(id, _)| id);
    let mut out = format!("{{\"format\":\"{FORMAT}\",\"version\":{VERSION},\"params\":{{");
    for (n, (id, v)) in ids.iter().enumerate() {
        let sep = if n == 0 { "" } else { "," };
        // Values are sanitised to their ranges: always finite.
        let _ = write!(out, "{sep}\"{id}\":{v:?}");
    }
    out += "},\"detached\":[";
    let mut detached: Vec<u32> = detached.into_iter().collect();
    detached.sort_unstable();
    for (n, id) in detached.iter().enumerate() {
        let sep = if n == 0 { "" } else { "," };
        let _ = write!(out, "{sep}{id}");
    }
    out += "]}";
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_every_param_once_in_id_order() {
        let text = encode(|i| PARAMS[i].default, [crate::params::KEY_VEL + 3]);
        assert!(text.starts_with("{\"format\":\"slim-luthier\",\"version\":3,\"params\":{"));
        assert!(text.ends_with(&format!(",\"detached\":[{}]}}", crate::params::KEY_VEL + 3)));
        assert_eq!(text.matches(':').count(), 4 + PARAMS.len());
        assert!(!text.contains("NaN") && !text.contains("inf"));
    }
}
