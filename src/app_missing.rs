//! What the user can do with a missing plugin (`missing_plugin.rs`): Retry,
//! Locate, Install, Replace and Remove, on an instrument slot or an effect
//! slot, each one app undo step; and Restart, for a sandboxed plugin whose
//! process died. The buttons and dialogs are `ui/missing_plugin_ui.rs`; this
//! file is the session-model side.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::app_bake::BakeCasualty;
use crate::app_undo::RestoredEffect;
use crate::effects::SlotInput;
use crate::lock::LockIgnorePoison;
use crate::missing_plugin::{MissingPlugin, MissingReason};
use crate::parameters::ParameterOwner;
use crate::plugin_format::PluginFormat;
use crate::plugin_sandbox::Hosting;
use crate::plugin_source::PluginSource;
use crate::project::pieces::PieceName;
use crate::ui::missing_plugins_dialog::{ListedPlugin, MissingPluginsDialog};
use crate::{AnyPluginInfo, EffectChainId, InstrumentSlot, SlimphonicApp, TrackKind};

/// Which placeholder an action is about: an instrument slot (by track id) or an
/// effect slot (by chain and `EffectSlot::id`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MissingTarget {
    Instrument(u64),
    Effect(EffectChainId, u64),
}

impl MissingTarget {
    /// The piece of the song the placeholder is saved in.
    fn piece(self) -> PieceName {
        match self {
            MissingTarget::Effect(chain, _) => chain.piece(),
            MissingTarget::Instrument(track) => PieceName::Sound(track),
        }
    }

    /// The owner automation targets and controller links name the plugin by.
    fn owner(self) -> ParameterOwner {
        match self {
            MissingTarget::Instrument(track) => ParameterOwner::Instrument(track),
            MissingTarget::Effect(chain, slot) => chain.slot_owner(slot),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MissingAction {
    /// A crashed plugin (`PluginFailure`), not a missing one: "Reload plugin", from the
    /// last good state its main-thread half kept.
    Restart,
    Retry,
    Locate,
    Install,
    Replace,
    Remove,
}

impl MissingAction {
    /// Whether the action only concerns this machine, so a Sound another installation holds
    /// still allows it. Locate is not: it rebinds the slot's `PluginSource`, a path saved in
    /// the song, so it is refused on a held Sound until the owner decides where a located path
    /// lives.
    pub(crate) fn machine_local(self) -> bool {
        matches!(self, Self::Restart | Self::Retry | Self::Install)
    }
}

/// The file picker Locate opens: lists folders and plugin files from `dir`.
pub(crate) struct LocatePicker {
    pub target: MissingTarget,
    pub dir: PathBuf,
    /// Why the last pick was refused.
    pub refused: Option<String>,
}

/// The Replace flow: pick a plugin, then confirm what is cut.
pub(crate) struct ReplaceDialog {
    pub target: MissingTarget,
    pub chosen: Option<AnyPluginInfo>,
}

/// The dialogs the missing-plugin actions open (at most one of each).
#[derive(Default)]
pub(crate) struct MissingDialogs {
    pub locate: Option<LocatePicker>,
    pub replace: Option<ReplaceDialog>,
}

/// The plugin the scan has for `saved`: at its own path if listed there, else another copy with
/// the same format and id. LADSPA has no id: file name and index, when only one file fits.
fn scanned_source(scanned: &[AnyPluginInfo], saved: &PluginSource) -> Option<PluginSource> {
    let id = saved.identity();
    let mut fits: Vec<PluginSource> = (scanned.iter().map(|p| p.source()))
        .filter(|s| s.identity() == id)
        .collect();
    if fits.contains(saved) {
        return Some(saved.clone());
    }
    if fits.len() > 1 && saved.format() == PluginFormat::Ladspa {
        return None;
    }
    (!fits.is_empty()).then(|| fits.remove(0))
}

impl SlimphonicApp {
    /// Where to load a saved plugin from: `saved` if its file holds it, else the installed copy.
    pub(crate) fn installed_source(&self, saved: PluginSource) -> PluginSource {
        let id = saved.identity();
        // The scan keeps one copy of an id, so the saved file is asked itself. A quarantined
        // one is never loaded for that (the scan's copy is used); Crash protection and safe
        // mode keep it out of the app and take a file that exists at its word.
        let holds = || {
            let path = saved.path();
            if self.refuse_quarantined(path).is_err() {
                return false;
            }
            let sandboxed = (self.hosting_of(&saved)).is_ok_and(|(h, _)| h == Hosting::Sandboxed);
            if self.save.safe_mode || sandboxed {
                return path.exists();
            }
            (saved.format().spec().plugins_in_file)(path)
                .is_ok_and(|held| held.iter().any(|p| p.source().identity() == id))
        };
        match scanned_source(&self.available_plugins, &saved) {
            Some(found) if found != saved && !holds() => found,
            _ => saved,
        }
    }

    /// The placeholder `target` names, if it is still one.
    pub(crate) fn missing_at(&self, target: MissingTarget) -> Option<Arc<MissingPlugin>> {
        match target {
            MissingTarget::Instrument(id) => self
                .tracks
                .iter()
                .find(|t| t.id == id)?
                .slot
                .missing()
                .cloned(),
            MissingTarget::Effect(chain, slot) => self
                .effect_chain(chain)?
                .snapshot()
                .iter()
                .find(|s| s.id == slot)?
                .missing
                .clone(),
        }
    }

    /// Lists the song's missing plugins in the dialog, one entry each; none, no dialog.
    pub(crate) fn ask_about_missing_plugins(&mut self) {
        let mut plugins: Vec<ListedPlugin> = Vec::new();
        for target in self.missing_targets() {
            let Some(missing) = self.missing_at(target) else {
                continue;
            };
            let id = missing.source.identity();
            match plugins.iter_mut().find(|p| p.source.identity() == id) {
                Some(listed) => listed.places += 1,
                None => plugins.push(ListedPlugin {
                    source: missing.source.clone(),
                    name: missing.display_name.clone(),
                    places: 1,
                }),
            }
        }
        plugins.sort_by_key(|p| p.name.to_lowercase());
        if !plugins.is_empty() {
            // The install question would be asked in its window, under the dialog.
            self.web_tab.manager = None;
        }
        self.dialogs.missing_plugins = (!plugins.is_empty()).then(|| MissingPluginsDialog {
            plugins,
            queue: Vec::new(),
        });
    }

    /// Opens the dialog for a SoundFont that was not found, unless it is open.
    pub(crate) fn show_missing_dialog(&mut self) {
        (self.dialogs.missing_plugins).get_or_insert_with(|| MissingPluginsDialog {
            plugins: Vec::new(),
            queue: Vec::new(),
        });
    }

    /// The scan has the plugin, here or elsewhere.
    pub(crate) fn scan_has(&self, source: &PluginSource) -> bool {
        scanned_source(&self.available_plugins, source).is_some()
    }

    /// Every placeholder in the session: instruments, track chains and Master's.
    pub(crate) fn missing_targets(&self) -> Vec<MissingTarget> {
        let mut out = Vec::new();
        for track in &self.tracks {
            if track.slot.missing().is_some() {
                out.push(MissingTarget::Instrument(track.id));
            }
            for chain in track.track.effect_chains() {
                let id = EffectChainId::track(track.id, chain.role());
                out.extend(
                    chain
                        .snapshot()
                        .iter()
                        .filter(|s| s.missing.is_some())
                        .map(|s| MissingTarget::Effect(id, s.id)),
                );
            }
        }
        if let Some(audio) = &self.audio {
            out.extend(
                audio
                    .master_effects
                    .snapshot()
                    .iter()
                    .filter(|s| s.missing.is_some())
                    .map(|s| MissingTarget::Effect(EffectChainId::Master, s.id)),
            );
        }
        out
    }

    /// The Web catalogue entry Install is offered for on `missing`.
    pub(crate) fn install_entry_for(&self, missing: &MissingPlugin) -> Option<String> {
        crate::ui::plugin_facts::installable_id_of(&self.web_catalog.catalog, &missing.source)
    }

    /// Does `action` on `target`; Locate and Replace open their dialogs.
    pub(crate) fn apply_missing_action(&mut self, target: MissingTarget, action: MissingAction) {
        if !action.machine_local() && self.refuse_if_held(target.piece()) {
            return;
        }
        if action == MissingAction::Restart {
            self.run_busy(move |app, _| match target {
                MissingTarget::Effect(chain, slot) => app.reload_effect(chain, slot),
                MissingTarget::Instrument(track) => app.reload_instrument(track),
            });
            return;
        }
        let Some(missing) = self.missing_at(target) else {
            return;
        };
        match action {
            // Done above: a crashed plugin is no placeholder.
            MissingAction::Restart => {}
            // "Rescan and reload". A quarantined library is checked in the probe child first,
            // and the check's end rescans (`poll_web_catalog`).
            MissingAction::Retry if self.hosting_of(&missing.source).is_err() => {
                let name = &missing.display_name;
                if self.web_catalog.recheck_file(missing.source.path(), name) {
                    let line = crate::texts::fill("plugin.checking", &[("name", name)]);
                    self.status.info(line);
                }
            }
            MissingAction::Retry => self.run_busy(move |app, _| {
                app.rescan_plugins(crate::plugin_library::Rescan::Changed);
                app.retry_missing(target);
            }),
            MissingAction::Locate => {
                let start = missing
                    .source
                    .path()
                    .ancestors()
                    .find(|d| d.is_dir())
                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
                self.missing_dialogs.locate = Some(LocatePicker {
                    target,
                    dir: start,
                    refused: None,
                });
            }
            MissingAction::Install => {
                if let Some(id) = self.install_entry_for(&missing) {
                    self.open_plugin_manager_at(id);
                }
            }
            MissingAction::Replace => {
                self.missing_dialogs.replace = Some(ReplaceDialog {
                    target,
                    chosen: None,
                });
            }
            MissingAction::Remove => self.remove_missing(target),
        }
    }

    /// Loads the plugin again from where the placeholder says, with its saved
    /// state, under the same slot. One undo step; nothing changes (and no step
    /// is left) when it still does not load.
    pub(crate) fn retry_missing(&mut self, target: MissingTarget) -> bool {
        self.reload_missing(target, None)
    }

    /// Loads the placeholder's plugin from `rebind` when given (the path moved),
    /// else from its own source. With `rebind` the slot always changes: it
    /// ends up the live plugin, or a placeholder for the new path.
    fn reload_missing(&mut self, target: MissingTarget, rebind: Option<PluginSource>) -> bool {
        let Some(missing) = self.missing_at(target) else {
            return false;
        };
        // A state file that arrived since the open is read now, not replaced by the next save.
        let mut missing = (*missing).clone();
        if missing.saved.state.is_none() {
            missing.saved.state = crate::app_project_io::read_saved_state(
                self.save.home.dir(),
                &missing.source,
                missing.saved.state_path.as_deref(),
                &missing.display_name,
                &mut Default::default(),
            );
        }
        let source = rebind.clone().unwrap_or_else(|| missing.source.clone());
        self.push_app_undo();
        let result = match target {
            MissingTarget::Instrument(track) => {
                self.reload_missing_instrument(track, &missing, &source, rebind.is_some())
            }
            MissingTarget::Effect(chain, slot) => {
                self.reload_missing_effect(chain, slot, &missing, &source, rebind.is_some())
            }
        };
        match result {
            Ok(()) => {
                if self.missing_at(target).is_none() {
                    self.status
                        .info(format!("{} is back.", missing.display_name));
                }
                true
            }
            Err(why) => {
                self.cancel_pending_undo();
                self.status.warn(format!(
                    "{} is still missing ({}).",
                    missing.display_name,
                    MissingReason::of_failure(&source, why).describe()
                ));
                false
            }
        }
    }

    fn reload_missing_instrument(
        &mut self,
        track_id: u64,
        missing: &MissingPlugin,
        source: &PluginSource,
        keep_placeholder: bool,
    ) -> Result<(), String> {
        let idx = self
            .tracks
            .iter()
            .position(|t| t.id == track_id)
            .ok_or("the track is gone")?;
        let InstrumentSlot::Missing { sample_path, .. } = &self.tracks[idx].slot else {
            return Err("the instrument is not a placeholder".to_string());
        };
        let sample_path = sample_path.clone();
        let (editor_was_open, tab) = (
            self.tracks[idx].view.show_editor,
            self.tracks[idx].view.wrapper_tab,
        );
        // Its first load already reported the sample's warnings.
        let mut ignored = crate::load_safety::LoadWarnings::default();
        let loaded = self.try_load_instrument_onto_track(
            idx,
            source,
            &missing.display_name,
            &missing.saved.params,
            sample_path.as_deref().map(|p| (p, &mut ignored)),
            missing.saved.state.as_ref(),
        );
        match loaded {
            Ok(refused) => {
                let track = &mut self.tracks[idx];
                track.slot.keep_bar(&missing.saved.bar);
                track.view.wrapper_tab = tab;
                track.view.show_editor = editor_was_open;
                if refused {
                    self.status.warn(format!(
                        "{} refused its saved state; loaded its saved parameter values.",
                        missing.display_name
                    ));
                }
                Ok(())
            }
            Err(why) if keep_placeholder => {
                self.tracks[idx].slot = InstrumentSlot::Missing {
                    plugin: Arc::new(MissingPlugin::failed(
                        source,
                        &missing.display_name,
                        missing.saved.clone(),
                        why,
                    )),
                    sample_path,
                };
                Ok(())
            }
            Err(why) => Err(why),
        }
    }

    fn reload_missing_effect(
        &mut self,
        chain_id: EffectChainId,
        slot_id: u64,
        missing: &MissingPlugin,
        source: &PluginSource,
        keep_placeholder: bool,
    ) -> Result<(), String> {
        let chain = self.effect_chain(chain_id).ok_or("the track is gone")?;
        let old = chain
            .snapshot()
            .into_iter()
            .find(|s| s.id == slot_id)
            .ok_or("the effect is gone")?;
        let restored = RestoredEffect {
            id: old.id,
            source: source.clone(),
            display_name: missing.display_name.clone(),
            bypassed: old.is_bypassed(),
            sidechain_source: old.chosen(SlotInput::Sidechain),
            midi_source: old.chosen(SlotInput::Midi),
            follows: old.follows_reference(),
            params: missing.saved.params.clone(),
            state: missing.saved.state.clone(),
            state_path: missing.saved.state_path.clone(),
            missing: None,
        };
        let role = chain_id.role();
        let new = if keep_placeholder {
            self.restore_effect_slot(&chain, &restored, Default::default())
        } else {
            self.rebuild_effect_slot(&restored, role)?
        };
        self.swap_effect_slot(chain_id, &old, new);
        Ok(())
    }

    /// Puts `new` where `old` sits in chain `chain_id`, with `old`'s editor
    /// window state, and drops `old` after the swap.
    pub(crate) fn swap_effect_slot(
        &mut self,
        chain_id: EffectChainId,
        old: &Arc<crate::effects::EffectSlot>,
        new: Arc<crate::effects::EffectSlot>,
    ) {
        let Some(chain) = self.effect_chain(chain_id) else {
            return;
        };
        let editor_was_open = old.show_editor.load(Ordering::Relaxed);
        *new.wrapper_tab.lock_ignore_poison() = *old.wrapper_tab.lock_ignore_poison();
        old.close_editor();
        new.show_editor.store(editor_was_open, Ordering::Relaxed);
        if let Some(track) = chain.track() {
            Self::keep_for_incoming(track, &new.source, &self.web_catalog.prefs);
        }
        let old_id = old.id;
        let displaced = chain.edit(|slots| {
            let at = slots.iter().position(|s| s.id == old_id)?;
            Some(std::mem::replace(&mut slots[at], new))
        });
        // After `edit` released its locks.
        drop(displaced);
        // The new instance lists its own controls: lanes and links find their parameters by
        // identity again (an instrument's twin is `try_load_instrument_onto_track`).
        self.resolve_targets();
        // The new slot's picks are in effect now, not a frame later.
        self.stage_routes();
    }

    /// Once a rescan: retries every placeholder whose plugin the scan now
    /// finds (rebinding to the scanned file when it is not where the project
    /// says), as one undo step if any came back. Nothing in safe mode.
    pub(crate) fn retry_missing_found_by_scan(&mut self) {
        if self.save.safe_mode {
            return;
        }
        let found: Vec<(MissingTarget, PluginSource)> = self
            .missing_targets()
            .into_iter()
            .filter_map(|target| {
                let missing = self.missing_at(target)?;
                let source = scanned_source(&self.available_plugins, &missing.source)?;
                // A file found elsewhere rebinds the slot's path, a write to the song: not on
                // a piece another installation holds (a retry from the same path writes none).
                let rebinds = missing.source != source;
                if rebinds && self.edit_refusal(target.piece()).is_some() {
                    return None;
                }
                Some((target, source))
            })
            .collect();
        if found.is_empty() {
            return;
        }
        self.push_app_undo();
        let back = self.within_last_undo_step(|app| {
            found
                .into_iter()
                .filter(|(target, source)| {
                    let same = app.missing_at(*target).is_some_and(|m| m.source == *source);
                    app.reload_missing(*target, (!same).then(|| source.clone()))
                })
                .count()
        });
        if back == 0 {
            self.cancel_pending_undo();
        }
    }

    /// Locate: rebinds the placeholder to the plugin with its id inside `file`
    /// and loads it, keeping the slot id and saved state. Refused, with
    /// nothing changed, if `file` holds no plugin with that id.
    pub(crate) fn locate_missing(
        &mut self,
        target: MissingTarget,
        file: &Path,
    ) -> Result<(), String> {
        let missing = self
            .missing_at(target)
            .ok_or("The plugin is no longer missing.")?;
        let key = missing
            .source
            .key()
            .ok_or("This plugin has no id to look for in another file.")?;
        self.refuse_quarantined(file)?;
        let in_file = (missing.source.format().spec().plugins_in_file)(file)
            .map_err(|e| format!("{} could not be read: {e}", file.display()))?;
        let found = in_file
            .iter()
            .find(|p| p.key() == key)
            .ok_or_else(|| format!("{} holds no plugin with the id {}.", file.display(), key.id))?;
        self.reload_missing(target, Some(found.source()));
        Ok(())
    }

    /// What replacing `target` cuts: the automation targets and controller
    /// links aimed at the missing plugin, in the bake dialog's words.
    pub(crate) fn replace_casualties(&self, target: MissingTarget) -> Vec<BakeCasualty> {
        let owner = target.owner();
        let mut out = Vec::new();
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let count = track
                .automation_targets
                .iter()
                .filter(|t| t.saved.target.owner() == owner)
                .count();
            if count > 0 {
                out.push(BakeCasualty::AutomationTargets {
                    track: track.id,
                    count,
                });
            }
        }
        let links = self
            .links
            .iter()
            .filter(|l| l.saved.target.owner() == owner)
            .count();
        if links > 0 {
            out.push(BakeCasualty::ControllerLinks { count: links });
        }
        out
    }

    /// Replace, after the confirm: loads `plugin` in the placeholder's place
    /// (its saved state does not carry over) and removes the automation
    /// targets and links aimed at the old one. One undo step; nothing changes
    /// if `plugin` fails to load.
    pub(crate) fn replace_missing(
        &mut self,
        target: MissingTarget,
        plugin: &AnyPluginInfo,
    ) -> bool {
        if self.missing_at(target).is_none() {
            return false;
        }
        let owner = target.owner();
        let source = plugin.source();
        let name = plugin.display_name().to_string();
        // The targets cut with the placeholder live in the Lanes that hold them.
        let lanes = (self.tracks.iter())
            .filter(|t| {
                t.automation_targets
                    .iter()
                    .any(|a| a.saved.target.owner() == owner)
            })
            .map(|t| PieceName::Lane(t.id));
        let pieces: Vec<PieceName> = std::iter::once(target.piece()).chain(lanes).collect();
        if pieces.into_iter().any(|p| self.refuse_if_held(p)) {
            return false;
        }
        self.push_app_undo();
        let loaded: Result<(), String> = match target {
            MissingTarget::Instrument(track_id) => {
                let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
                    self.cancel_pending_undo();
                    return false;
                };
                self.try_load_instrument_onto_track(idx, &source, &name, &[], None, None)
                    .map(|_| {
                        self.open_editor_after_pick(idx);
                        self.resolve_targets();
                    })
            }
            MissingTarget::Effect(chain_id, slot_id) => {
                let old = self
                    .effect_chain(chain_id)
                    .and_then(|c| c.snapshot().into_iter().find(|s| s.id == slot_id));
                match old {
                    None => Err("the effect is gone".to_string()),
                    Some(old) => self
                        .instantiate_effect_slot(&source, &name, None, chain_id.role())
                        .map(|(new, _)| {
                            new.set_bypassed(old.is_bypassed());
                            let (sidechain, midi) = (SlotInput::Sidechain, SlotInput::Midi);
                            new.set_source(sidechain, old.chosen(sidechain));
                            new.set_source(midi, old.chosen(midi));
                            self.swap_effect_slot(chain_id, &old, new);
                        }),
                }
            }
        };
        if let Err(why) = loaded {
            self.cancel_pending_undo();
            self.status.error(format!("Failed to load {name}: {why}"));
            return false;
        }
        // What does not resolve to the new plugin is cut with the placeholder.
        for track in &mut self.tracks {
            track
                .automation_targets
                .retain(|t| t.id.is_some() || t.saved.target.owner() != owner);
        }
        self.links
            .retain(|l| l.active || l.saved.target.owner() != owner);
        self.links_dirty = true;
        true
    }

    /// Remove: the effect slot goes; an instrument slot becomes Empty. One undo
    /// step, which brings the placeholder back.
    pub(crate) fn remove_missing(&mut self, target: MissingTarget) {
        match target {
            MissingTarget::Effect(chain, slot) => self.remove_effect(chain, slot),
            MissingTarget::Instrument(track_id) => {
                let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
                    return;
                };
                if self.tracks[idx].slot.missing().is_none() {
                    return;
                }
                self.push_app_undo();
                let track = &mut self.tracks[idx];
                if track.reset_editor_for_new_instrument() {
                    self.any_gui_destroyed_at = Some(self.ui_time);
                }
                track.view.show_editor = false;
                track.slot = InstrumentSlot::Empty;
                // A Groovebox's pattern goes with its placeholder; the undo brings both back.
                track.groovebox = None;
                self.resolve_targets();
            }
        }
    }
}

#[cfg(test)]
mod tests;
