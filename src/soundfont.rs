//! The SoundFont Player seen from the app: picking a file and what the player says about itself,
//! through `com.slimphonic.soundfont` (`ClapMainThread`). Its knobs are ordinary parameters.

use crate::audio::TrackHandle;
use clap_abi::ClapSoundfontStatus;
use std::ffi::{c_char, CStr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a SoundFont Player says about itself, read by its panel once per frame.
#[derive(Debug, Default)]
pub(crate) struct SoundfontInfo {
    /// The file asked for, "" with none.
    pub path: PathBuf,
    /// 0 to 1 while a load runs.
    pub loading: Option<f32>,
    pub error: Option<String>,
    /// What its sounds take in memory, in bytes.
    pub memory: u64,
    pub missing: Vec<String>,
    /// Opcodes not played, with how many regions use each.
    pub unsupported: Vec<(String, u32)>,
    /// Key switches in key order, with the file's name for each ("" when it gives none).
    pub switches: Vec<(u8, String)>,
    /// The one in force.
    pub switch: Option<u8>,
    /// The playable keys, as `ClapPluginKeyRange` gives them.
    pub keys: [u64; 2],
    /// The controllers the file uses without naming them.
    pub unnamed: Vec<u8>,
}

impl SoundfontInfo {
    /// From the plugin's status and its description's lines.
    pub(crate) fn read(status: &ClapSoundfontStatus, description: &str) -> Self {
        let text = |chars: &[c_char]| {
            // SAFETY: the plugin ends what it writes with a NUL, and the zeroed last byte
            // stays.
            let text = unsafe { CStr::from_ptr(chars.as_ptr()) };
            text.to_string_lossy().into_owned()
        };
        let error = text(&status.error);
        let mut info = Self {
            loading: status
                .loading
                .then(|| (status.done as f32 / status.total.max(1) as f32).min(1.0)),
            error: (!error.is_empty()).then_some(error),
            memory: status.memory,
            switch: u8::try_from(status.switch).ok(),
            ..Self::default()
        };
        for line in description.lines() {
            let Some((kind, rest)) = line.split_once(' ') else {
                continue;
            };
            let (first, second) = rest.split_once(' ').unwrap_or((rest, ""));
            match kind {
                "p" => info.path = rest.into(),
                "m" => info.missing.push(rest.into()),
                "u" => {
                    if let Ok(regions) = first.parse() {
                        info.unsupported.push((second.into(), regions));
                    }
                }
                "s" => {
                    if let Ok(key) = first.parse() {
                        info.switches.push((key, second.into()));
                    }
                }
                "c" => info.unnamed.extend(first.parse::<u8>().ok()),
                "k" => info.keys = [first, second].map(|word| word.parse().unwrap_or(0)),
                _ => {}
            }
        }
        info
    }
}

/// What the track's player says, built anew only when that changed; `None` when its instrument
/// is no SoundFont Player.
pub(crate) fn info(track: &TrackHandle) -> Option<Arc<SoundfontInfo>> {
    track
        .with_clap_main_thread(|player| player.soundfont_info())
        .flatten()
}

/// Picks `path` for the track's player, the empty path unloading it. The old sound plays on
/// until the new one is complete.
pub(crate) fn load(track: &TrackHandle, path: &Path) -> Result<(), String> {
    track
        .with_clap_main_thread(|player| player.load_soundfont(path))
        .unwrap_or_else(|| Err("the track has no SoundFont Player".to_string()))
}

#[cfg(test)]
#[path = "soundfont_tests.rs"]
pub(crate) mod tests;
