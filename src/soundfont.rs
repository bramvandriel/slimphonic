//! The SoundFont Player seen from the app: picking a file and what the player says about itself,
//! through `com.slimphonic.soundfont` (`ClapMainThread`), what the Status bar says of a load and
//! whether one is still running. Its knobs are ordinary parameters.

use crate::audio::TrackHandle;
use crate::effects::EffectControl;
use crate::ui::preset_ui::PresetHost;
use crate::SlimphonicApp;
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

/// Whether the parameters of `track`'s instrument may be saved beside its state, read anew
/// first: not while a SoundFont Player has yet to take in the file asked for.
pub(crate) fn params_current(track: &TrackHandle, controls: &[EffectControl]) -> bool {
    track.with_clap_main_thread(|player| player.current_params(controls)) != Some(false)
}

/// An instrument's parameters by name, as they are saved beside its state; none while
/// [`params_current`] says no, so the reopened file has its own start values.
pub(crate) fn saved_params(track: &TrackHandle, controls: &[EffectControl]) -> Vec<(String, f32)> {
    if !params_current(track, controls) {
        return Vec::new();
    }
    let by_name = controls
        .iter()
        .map(|c| (c.name().to_string(), c.value.get()));
    by_name.collect()
}

/// [`load`] from the player's window: one step of its undo, which loads like a pick.
pub(crate) fn pick(host: &dyn PresetHost, track: &TrackHandle, path: &Path) -> Result<(), String> {
    let before = host.save_state();
    load(track, path)?;
    if let Some(before) = before {
        host.state_replaced(before);
    }
    Ok(())
}

/// What the Status bar has said about a player's latest load.
#[derive(Debug, Default)]
pub(crate) struct Said {
    path: PathBuf,
    memory: bool,
}

impl Said {
    /// The memory warning, if `info` calls for one that has not been given; `free` reads the
    /// memory the machine has left. A load's failure and missing sounds reach the Status bar
    /// through the plugin's log.
    pub(crate) fn news(
        &mut self,
        info: &SoundfontInfo,
        free: impl FnOnce() -> Option<u64>,
    ) -> Option<String> {
        if info.loading.is_none() || self.path != info.path {
            *self = Said {
                path: info.path.clone(),
                memory: false,
            };
        }
        if info.loading.is_none() || self.memory {
            return None;
        }
        let name = info.path.file_stem().unwrap_or_default().to_string_lossy();
        let warning = memory_warning(&name, info.memory, free()?);
        self.memory = warning.is_some();
        warning
    }
}

/// Said when a load needs more than half of what is free.
fn memory_warning(name: &str, need: u64, free: u64) -> Option<String> {
    let size = |bytes: u64| crate::ui::export_ui::megabytes(bytes as f64);
    (need > free / 2).then(|| {
        format!(
            "{name} needs {} of memory, {} is available. Loading it anyway.",
            size(need),
            size(free)
        )
    })
}

impl SlimphonicApp {
    /// Each frame: what the players have to say goes to the Status bar.
    pub(crate) fn report_soundfonts(&mut self) {
        for track in &self.tracks {
            let news = track.track.with_clap_main_thread(|player| {
                let info = player.soundfont_info()?;
                let free = crate::platform::memory::available_bytes;
                player.soundfont_said.news(&info, free)
            });
            if let Some(news) = news.flatten() {
                self.status.warn(news);
            }
        }
    }

    /// Whether a player is still loading: a render waits.
    pub(crate) fn soundfonts_loading(&self) -> bool {
        self.tracks
            .iter()
            .any(|track| info(&track.track).is_some_and(|i| i.loading.is_some()))
    }
}

#[cfg(test)]
#[path = "soundfont_tests.rs"]
pub(crate) mod tests;
