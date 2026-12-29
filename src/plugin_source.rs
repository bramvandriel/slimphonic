//! A loaded plugin's identity and saved state, whatever its format:
//! `PluginSource` (which plugin, in which library: what an effect slot, an
//! instrument slot, undo and the project file name a plugin by) and
//! `SavedPluginState` (its whole state beyond its parameter values: a
//! synth's patch, the Drum Kit's pads). A plugin format brings a variant of
//! each and its arms here (instantiating with a saved state, decoding one
//! from a file) plus `NativeGui::save_state`; the session model, the undo
//! snapshots and the project file's load and save paths never branch on
//! the format.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::audio::AudioBuffer;
use crate::effects::{BundledEffectKind, Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::instrument::Instrument;
use crate::plugin_format::PluginFormat;
use crate::plugin_gui::NativeGui;
use crate::plugin_key::PluginKey;
use crate::plugin_readouts::PluginReadouts;
use crate::{clap_host, ladspa, vst3_host};

/// The most state a plugin may hand the host through a stream (CLAP `clap.state` save, VST3
/// `IBStream`): a runaway or hostile plugin must not exhaust memory with one write or seek.
pub(crate) const MAX_PLUGIN_STATE_BYTES: usize = 1 << 30;

/// Where a plugin came from: dispatches a bundled plugin to its own panel
/// and reconstructs the plugin on project reload or undo. The serde shape is the plugin
/// sandbox's wire to its host child only; the project file has its own (`project.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum PluginSource {
    Ladspa {
        path: PathBuf,
        index: u64,
    },
    Clap {
        path: PathBuf,
        plugin_id: String,
    },
    /// The raw 16-byte VST3 `TUID`.
    Vst3 {
        so_path: PathBuf,
        class_id: [u8; 16],
    },
}

/// A plugin's whole saved state, in its format's own shape. Absent (not an
/// empty variant) for a plugin that has none, such as every LADSPA plugin:
/// its parameter values are then all there is.
#[derive(Clone)]
pub(crate) enum SavedPluginState {
    /// The `clap.state` blob.
    Clap(Vec<u8>),
    /// Component and controller state (`getState`).
    Vst3(vst3_host::Vst3SavedState),
}

impl SavedPluginState {
    /// The bytes of its file under `<project>/plugins/`; `PluginSource::
    /// decode_state` reads them back.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            SavedPluginState::Clap(bytes) => bytes.clone(),
            SavedPluginState::Vst3(state) => state.encode(),
        }
    }

    /// Tests only: the `clap.state` blob, `None` for another format.
    #[cfg(test)]
    pub fn into_clap(self) -> Option<Vec<u8>> {
        match self {
            SavedPluginState::Clap(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// That file's extension.
    pub fn file_extension(&self) -> &'static str {
        match self {
            SavedPluginState::Clap(_) => "clapstate",
            SavedPluginState::Vst3(_) => "vst3state",
        }
    }
}

/// A freshly instantiated plugin, not yet visible to the audio thread.
pub(crate) struct Instantiated<P> {
    pub plugin: P,
    pub controls: Vec<EffectControl>,
    /// A saved state was given and the plugin refused it, whole or in part.
    /// A state it took wins over the saved parameter values; these are the
    /// fallback.
    pub state_refused: bool,
    /// The main-thread half, `None` for a plugin that has none (LADSPA).
    pub native_gui: Option<Box<dyn NativeGui>>,
    pub facts: PluginFacts,
}

impl<P> Instantiated<P> {
    /// The same load, its plugin turned into `Q` (a sandbox child hosts either kind as one).
    pub(crate) fn map<Q>(self, f: impl FnOnce(P) -> Q) -> Instantiated<Q> {
        Instantiated {
            plugin: f(self.plugin),
            controls: self.controls,
            state_refused: self.state_refused,
            native_gui: self.native_gui,
            facts: self.facts,
        }
    }
}

/// What the app asks a loaded plugin before it is published, answered where the format is
/// known so nothing above `PluginSource::instantiate_*` names a concrete plugin type. A fact
/// a format or a plugin kind does not give stays at its default (`false`, silent readouts).
#[derive(Default)]
pub(crate) struct PluginFacts {
    /// The meters and curves its audio half writes for the GUI to draw.
    pub readouts: Arc<PluginReadouts>,
    pub has_sidechain_port: bool,
    pub has_note_port: bool,
    /// The plugin can be handed a file dropped on its window (`NativeGui::loads_files`).
    pub loads_files: bool,
    pub context_menu_supported: bool,
    /// The latency known at load, for a plugin whose main-thread half is not here to ask (a
    /// sandboxed one); a main-thread half's own answer wins.
    pub latency: u32,
}

/// Takes an effect's main-thread half and reads its facts. A plugin of no host format (a
/// test double) has neither.
pub(crate) fn detach_effect(
    plugin: &mut Box<dyn Effect>,
) -> (Option<Box<dyn NativeGui>>, PluginFacts) {
    if let Some(clap) = plugin.as_any_mut().downcast_mut::<clap_host::ClapEffect>() {
        let native_gui = clap.take_main_thread().map(|m| m as Box<dyn NativeGui>);
        let facts = PluginFacts {
            readouts: clap.readouts(),
            has_sidechain_port: clap.has_sidechain_port(),
            has_note_port: clap.has_note_port(),
            loads_files: clap.loads_files(),
            context_menu_supported: clap.context_menu_supported(),
            ..Default::default()
        };
        (native_gui, facts)
    } else if let Some(vst3) = plugin.as_any_mut().downcast_mut::<vst3_host::Vst3Effect>() {
        let gui = vst3.take_gui_state();
        let facts = PluginFacts {
            readouts: gui.as_ref().map(|g| g.readouts()).unwrap_or_default(),
            has_sidechain_port: vst3.has_sidechain_port(),
            has_note_port: vst3.has_event_in(),
            loads_files: gui.is_some(),
            ..Default::default()
        };
        (gui.map(|g| g as Box<dyn NativeGui>), facts)
    } else {
        (None, PluginFacts::default())
    }
}

/// `detach_effect` for an instrument; the track reads only its readouts and preset support.
pub(crate) fn detach_instrument(
    plugin: &mut Box<dyn Instrument>,
) -> (Option<Box<dyn NativeGui>>, PluginFacts) {
    let any = plugin.as_any_mut();
    if let Some(clap) = any.downcast_mut::<clap_host::ClapInstrument>() {
        let native_gui = clap.take_main_thread().map(|m| m as Box<dyn NativeGui>);
        let facts = PluginFacts {
            readouts: clap.readouts(),
            loads_files: clap.loads_files(),
            ..Default::default()
        };
        (native_gui, facts)
    } else if let Some(vst3) = any.downcast_mut::<vst3_host::Vst3Instrument>() {
        let gui = vst3.take_gui_state();
        let facts = PluginFacts {
            readouts: gui.as_ref().map(|g| g.readouts()).unwrap_or_default(),
            loads_files: gui.is_some(),
            ..Default::default()
        };
        (gui.map(|g| g as Box<dyn NativeGui>), facts)
    } else {
        (None, PluginFacts::default())
    }
}

fn loaded<P>(
    plugin: P,
    controls: Vec<EffectControl>,
    state_refused: bool,
    (native_gui, facts): (Option<Box<dyn NativeGui>>, PluginFacts),
) -> Instantiated<P> {
    Instantiated {
        plugin,
        controls,
        state_refused,
        native_gui,
        facts,
    }
}

/// The name to show for a plugin declared as `declared`: one of our bundled plugins loses its
/// leading "Slim " (it only ever truncated to "Slim..."), a third-party plugin that happens to
/// be named "Slim ..." keeps it. Code that finds a plugin keeps the declared name.
pub(crate) fn shown_name(declared: &str, bundled: bool) -> &str {
    if bundled {
        declared.strip_prefix("Slim ").unwrap_or(declared)
    } else {
        declared
    }
}

impl PluginSource {
    /// `shown_name` for a plugin loaded from this source, bundled by where its binary is.
    pub(crate) fn shown_name<'a>(&self, declared: &'a str) -> &'a str {
        shown_name(declared, clap_host::is_bundled_plugin_path(self.path()))
    }

    /// A CLAP plugin by library path and id.
    pub fn clap(path: &Path, plugin_id: &str) -> Self {
        PluginSource::Clap {
            path: path.to_path_buf(),
            plugin_id: plugin_id.to_string(),
        }
    }

    /// The CLAP plugin id (`None` for LADSPA/VST3), for panel dispatch.
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            PluginSource::Clap { plugin_id, .. } => Some(plugin_id),
            PluginSource::Ladspa { .. } | PluginSource::Vst3 { .. } => None,
        }
    }

    /// Which bundled effect this is, if any -- the one mapping every
    /// dispatch site (panel, window size, spectrum tap) matches on.
    pub fn bundled_kind(&self) -> Option<BundledEffectKind> {
        self.plugin_id().and_then(BundledEffectKind::from_plugin_id)
    }

    pub(crate) fn format(&self) -> PluginFormat {
        match self {
            PluginSource::Ladspa { .. } => PluginFormat::Ladspa,
            PluginSource::Clap { .. } => PluginFormat::Clap,
            PluginSource::Vst3 { .. } => PluginFormat::Vst3,
        }
    }

    /// Its `PluginKey`; `None` for LADSPA, whose source names a plugin by its index in the
    /// file, not its UniqueID.
    pub(crate) fn key(&self) -> Option<PluginKey> {
        match self {
            PluginSource::Ladspa { .. } => None,
            PluginSource::Clap { plugin_id, .. } => {
                Some(PluginKey::new(PluginFormat::Clap, plugin_id.as_str()))
            }
            PluginSource::Vst3 { class_id, .. } => Some(PluginKey::new(
                PluginFormat::Vst3,
                crate::plugin_key::vst3_class_id_hex(class_id),
            )),
        }
    }

    /// The plugin's own identity, the same on every machine: what a saved parameter
    /// reference names (`PluginKey` text, a LADSPA plugin by file name and index).
    pub(crate) fn identity(&self) -> String {
        match self {
            PluginSource::Ladspa { path, index } => format!(
                "ladspa:{}:{index}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            PluginSource::Clap { .. } | PluginSource::Vst3 { .. } => {
                self.key().map(|key| key.to_string()).unwrap_or_default()
            }
        }
    }

    /// The library file the plugin loads from.
    pub fn path(&self) -> &Path {
        match self {
            PluginSource::Ladspa { path, .. } | PluginSource::Clap { path, .. } => path,
            PluginSource::Vst3 { so_path, .. } => so_path,
        }
    }

    /// A `SavedPluginState::encode` file's bytes back; `None` when they
    /// don't decode, or the format keeps no state.
    pub fn decode_state(&self, bytes: Vec<u8>) -> Option<SavedPluginState> {
        match self {
            PluginSource::Ladspa { .. } => None,
            PluginSource::Clap { .. } => Some(SavedPluginState::Clap(bytes)),
            PluginSource::Vst3 { .. } => {
                vst3_host::Vst3SavedState::decode(&bytes).map(SavedPluginState::Vst3)
            }
        }
    }

    /// Loads the plugin as an effect in `role` at `sample_rate`, restoring
    /// `state` where the format restores one: VST3 inside its bring-up
    /// (before `setupProcessing`, as the spec orders it), CLAP on the
    /// main-thread half before the audio half is handed over. Only VST3
    /// loads differently by role (its event output); CLAP and LADSPA ignore it.
    pub fn instantiate_effect(
        &self,
        display_name: &str,
        sample_rate: u32,
        state: Option<&SavedPluginState>,
        role: crate::effects::EffectRole,
    ) -> Result<Instantiated<Box<dyn Effect>>, String> {
        match self {
            PluginSource::Ladspa { path, index } => {
                let info = ladspa::LadspaPluginInfo {
                    path: path.clone(),
                    index: *index,
                    // Only used to load by path and index; never listed, so never keyed.
                    unique_id: 0,
                    label: String::new(),
                    name: display_name.to_string(),
                    maker: String::new(),
                    audio_in_count: 0,
                    audio_out_count: 0,
                    control_count: 0,
                };
                let (plugin, controls) = ladspa::instantiate(&info, sample_rate, MAX_BLOCK_FRAMES)?;
                Ok(loaded(
                    plugin,
                    controls,
                    state.is_some(),
                    (None, PluginFacts::default()),
                ))
            }
            PluginSource::Clap { path, plugin_id } => {
                let info = clap_info(path, plugin_id, display_name);
                let (mut plugin, controls) =
                    clap_host::instantiate(&info, sample_rate, MAX_BLOCK_FRAMES)?;
                let main = plugin
                    .as_any_mut()
                    .downcast_mut::<clap_host::ClapEffect>()
                    .and_then(|effect| effect.main_thread_mut());
                let state_refused = restore_clap_state(main, state);
                let parts = detach_effect(&mut plugin);
                Ok(loaded(plugin, controls, state_refused, parts))
            }
            PluginSource::Vst3 { so_path, class_id } => {
                let info = vst3_info(so_path, *class_id, display_name, false);
                let vst3_state = vst3_state(state);
                let (mut plugin, controls) = vst3_host::instantiate_as(
                    &info,
                    sample_rate,
                    MAX_BLOCK_FRAMES,
                    vst3_state,
                    role,
                )?;
                let refused = plugin
                    .as_any_mut()
                    .downcast_mut::<vst3_host::Vst3Effect>()
                    .is_some_and(|effect| effect.take_saved_state_refused());
                let parts = detach_effect(&mut plugin);
                let state_refused = state.is_some() && (vst3_state.is_none() || refused);
                Ok(loaded(plugin, controls, state_refused, parts))
            }
        }
    }

    /// `instantiate_effect` for an instrument. `sample` is a sample to load
    /// after `state` (the bundled Sampler, through `clap.state`), so the
    /// project's own copy wins over any path inside the state; a format
    /// without sample loading ignores it.
    pub fn instantiate_instrument(
        &self,
        display_name: &str,
        sample_rate: u32,
        state: Option<&SavedPluginState>,
        sample: Option<&AudioBuffer>,
    ) -> Result<Instantiated<Box<dyn Instrument>>, String> {
        match self {
            PluginSource::Ladspa { .. } => Err(format!("{display_name} is not an instrument")),
            PluginSource::Clap { path, plugin_id } => {
                let info = clap_info(path, plugin_id, display_name);
                let (mut plugin, controls) =
                    clap_host::instantiate_instrument(&info, sample_rate, MAX_BLOCK_FRAMES)?;
                let mut main = plugin
                    .as_any_mut()
                    .downcast_mut::<clap_host::ClapInstrument>()
                    .and_then(|instrument| instrument.main_thread_mut());
                if crate::presets::preset_carries_state(plugin_id) {
                    if let Some(main) = main.as_deref_mut() {
                        main.remember_init_state();
                    }
                }
                let state_refused = restore_clap_state(main.as_deref_mut(), state);
                // A state may rename parameters; saved values find theirs by name.
                if let Some(main) = main.as_deref_mut() {
                    main.reread_after_state_load(&controls);
                }
                if let (Some(buffer), Some(main)) = (sample, main) {
                    main.load_sample(buffer);
                }
                let parts = detach_instrument(&mut plugin);
                Ok(loaded(plugin, controls, state_refused, parts))
            }
            PluginSource::Vst3 { so_path, class_id } => {
                let info = vst3_info(so_path, *class_id, display_name, true);
                let vst3_state = vst3_state(state);
                let (mut plugin, controls) = vst3_host::instantiate_instrument(
                    &info,
                    sample_rate,
                    MAX_BLOCK_FRAMES,
                    vst3_state,
                )?;
                let refused = plugin
                    .as_any_mut()
                    .downcast_mut::<vst3_host::Vst3Instrument>()
                    .is_some_and(|instrument| instrument.take_saved_state_refused());
                let parts = detach_instrument(&mut plugin);
                let state_refused = state.is_some() && (vst3_state.is_none() || refused);
                Ok(loaded(plugin, controls, state_refused, parts))
            }
        }
    }
}

/// What a load by path and id needs; the rest of a scanned
/// `ClapPluginInfo` is for the Browser.
fn clap_info(path: &Path, plugin_id: &str, display_name: &str) -> clap_host::ClapPluginInfo {
    clap_host::ClapPluginInfo {
        path: path.to_path_buf(),
        plugin_id: plugin_id.to_string(),
        name: display_name.to_string(),
        ..Default::default()
    }
}

fn vst3_info(
    so_path: &Path,
    class_id: [u8; 16],
    display_name: &str,
    is_instrument: bool,
) -> vst3_host::Vst3PluginInfo {
    vst3_host::Vst3PluginInfo {
        so_path: so_path.to_path_buf(),
        class_id,
        name: display_name.to_string(),
        is_instrument,
        sub_categories: String::new(),
        replaces: Vec::new(),
    }
}

fn vst3_state(state: Option<&SavedPluginState>) -> Option<&vst3_host::Vst3SavedState> {
    match state? {
        SavedPluginState::Vst3(state) => Some(state),
        SavedPluginState::Clap(_) => None,
    }
}

/// Loads a CLAP `state` into its main-thread half; whether one was given
/// and refused (another format's state counts as refused).
fn restore_clap_state(
    main: Option<&mut clap_host::ClapMainThread>,
    state: Option<&SavedPluginState>,
) -> bool {
    match state {
        None => false,
        Some(SavedPluginState::Clap(bytes)) => !main.is_some_and(|main| main.load_state(bytes)),
        Some(_) => true,
    }
}

#[cfg(test)]
mod facts_tests;
