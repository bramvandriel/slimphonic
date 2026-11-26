//! Every per-plugin preference, in one place: who hides a plugin from the Browser (the
//! Editor's catalogue list, the user's own Hide and Unhide), which category it is filed under
//! (the user's override, the catalogue's curated row, its own metadata), which kind it is
//! (instrument, audio effect or MIDI effect, in the same three layers) and the scale its
//! native GUI is created at (the wrapper bar's choice; Auto follows the display). All of them are
//! keyed by `PluginKey` and looked up the same way (`lookup`): the plugin's own key first, then
//! its other format's key through `FormatAliases`, so a setting made on a VST3 row still holds
//! once the same plugin's CLAP is installed and listed in its place. Nothing here changes how
//! a plugin loads or plays, but for one bundled plugin's own row: the Slicer method and knobs a
//! new Sampler starts from.

use std::collections::{HashMap, HashSet};

use crate::app_web_catalog::dedupe_formats;
use crate::plugin_category::{metadata_category, resolve, EffectGroup, PluginCategory};
use crate::plugin_format::{HostedKind, PluginFormat};
use crate::plugin_key::PluginKey;
use crate::settings;
use crate::web_catalog::manifest::{Catalog, FormatAliases, PluginKind};
use crate::AnyPluginInfo;

/// The native-GUI scales the wrapper bar offers, in percent; `None` is Auto (the display
/// scale, `pixels_per_point`).
pub(crate) const GUI_SCALE_CHOICES: [Option<u16>; 4] = [None, Some(100), Some(125), Some(150)];

/// How long a Slicer change rests before it is written: a knob drag is one write, not one
/// per frame.
const SLICING_REST_SECS: f64 = 0.5;

/// The saved scales this build uses; a hand-edited file may hold anything.
const GUI_SCALE_RANGE: std::ops::RangeInclusive<u16> = 50..=300;

/// Who hid a plugin from the Browser's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HiddenBy {
    User,
    Editor,
}

impl HiddenBy {
    /// The last line of a hidden row's hover text.
    pub(crate) fn hover_note(self) -> &'static str {
        match self {
            HiddenBy::User => "Hidden by you.",
            HiddenBy::Editor => "Hidden by the Editor.",
        }
    }
}

#[derive(Default)]
pub(crate) struct PluginPrefs {
    /// VST3-to-CLAP ids of the catalogue, built once: the Browser dedupes every frame.
    aliases: FormatAliases,
    /// The catalogue's Editor-hidden keys; keys that do not parse were already refused by
    /// `validate`.
    editor_hidden: HashSet<PluginKey>,
    /// The user's own Hide clicks, and their Unhide of an Editor-hidden plugin
    /// (`settings::PluginPrefsState`, kept in step with the file).
    user_hidden: HashSet<PluginKey>,
    unhidden: HashSet<PluginKey>,
    /// The catalogue's curated categories.
    curated: HashMap<PluginKey, PluginCategory>,
    /// The user's own category choices, stored under the key of the row they were made on.
    overrides: HashMap<PluginKey, PluginCategory>,
    /// The user's own Effects-tab group choices, stored under the key of the row they were made on.
    effect_overrides: HashMap<PluginKey, EffectGroup>,
    /// The catalogue's curated kinds: its `midi-effect` entries, which a scan cannot always
    /// tell (a VST3 has no MIDI effect class).
    curated_kinds: HashMap<PluginKey, HostedKind>,
    /// The user's own kind choices, stored under the key of the row they were made on.
    kind_overrides: HashMap<PluginKey, HostedKind>,
    /// The user's native-GUI scale per plugin, in percent.
    gui_scales: HashMap<PluginKey, u16>,
    /// Plugins whose wrapper's keyboard pill is selected: letters, digits and Space go to the
    /// plugin's own GUI.
    keys_to_plugin: HashSet<PluginKey>,
    /// Plugins that must not be put to sleep when silent (`plugin_sleep.rs`); the default,
    /// sleeping allowed, needs no row.
    never_sleep: HashSet<PluginKey>,
    /// Plugins the user keeps on one core (the wrapper's checkbox); the default, the
    /// built-in list's verdict (`app_tracks::KEEP_ON_ONE_CORE`), needs no row.
    keep_on_one_core: HashSet<PluginKey>,
    /// Plugins the user runs in a child process (`plugin_sandbox::hosting_for`); the default,
    /// in-process, needs no row.
    sandboxed: HashSet<PluginKey>,
    /// The Sampler's Slicer method and knobs as last set in any Sampler, as the file holds
    /// them (a row this build cannot read stays until a new choice replaces it).
    sampler_slicing: Option<settings::SlicingSetting>,
    /// The `ui_time` of a Slicer change not yet written: a knob drag changes it every frame,
    /// so the file is written once it has rested (`write_rested_slicing`).
    slicing_unwritten_since: Option<f64>,
    /// Saved rows this build can't read (a key or a category from a newer build), written back
    /// unchanged so that build still has them.
    unread: settings::PluginPrefsState,
}

impl PluginPrefs {
    /// The catalogue's part: aliases, the Editor's hidden list and the curated categories.
    /// Rows `validate` let through always parse; anything else is dropped.
    pub(crate) fn from_catalog(catalog: &Catalog) -> Self {
        PluginPrefs {
            aliases: FormatAliases::from_catalog(catalog),
            editor_hidden: parse_keys(catalog.hidden.iter().map(|h| &h.key)),
            curated: catalog
                .categories
                .iter()
                .filter_map(|row| {
                    Some((
                        PluginKey::parse(&row.key)?,
                        PluginCategory::from_id(&row.category)?,
                    ))
                })
                .collect(),
            curated_kinds: curated_kinds(catalog),
            ..Default::default()
        }
    }

    /// A refreshed catalogue's part replaces the old one; the user's part stays.
    pub(crate) fn replace_catalog(&mut self, catalog: &Catalog) {
        let fresh = Self::from_catalog(catalog);
        self.aliases = fresh.aliases;
        self.editor_hidden = fresh.editor_hidden;
        self.curated = fresh.curated;
        self.curated_kinds = fresh.curated_kinds;
    }

    /// The user's part, as the settings file holds it; a key that does not parse or a
    /// category this build does not know is ignored here, and kept for the next save.
    pub(crate) fn apply_saved(&mut self, saved: &settings::PluginPrefsState) {
        self.user_hidden = parse_keys(&saved.hidden);
        self.unhidden = parse_keys(&saved.unhidden);
        self.overrides = saved
            .categories
            .iter()
            .filter_map(|(key, id)| Some((PluginKey::parse(key)?, PluginCategory::from_id(id)?)))
            .collect();
        self.effect_overrides = saved
            .effect_categories
            .iter()
            .filter_map(|(key, id)| Some((PluginKey::parse(key)?, EffectGroup::from_id(id)?)))
            .collect();
        self.kind_overrides = saved
            .kinds
            .iter()
            .filter_map(|(key, label)| {
                Some((PluginKey::parse(key)?, HostedKind::from_label(label)?))
            })
            .collect();
        self.gui_scales = saved
            .gui_scales
            .iter()
            .filter(|(_, percent)| GUI_SCALE_RANGE.contains(percent))
            .filter_map(|(key, percent)| Some((PluginKey::parse(key)?, *percent)))
            .collect();
        self.keys_to_plugin = parse_keys(&saved.keys_to_plugin);
        self.never_sleep = parse_keys(&saved.never_sleep);
        self.keep_on_one_core = parse_keys(&saved.keep_on_one_core);
        self.sandboxed = parse_keys(&saved.sandboxed);
        self.sampler_slicing = saved.sampler_slicing.clone();
        let unread = |keys: &[String]| -> Vec<String> {
            keys.iter()
                .filter(|k| PluginKey::parse(k).is_none())
                .cloned()
                .collect()
        };
        self.unread = settings::PluginPrefsState {
            hidden: unread(&saved.hidden),
            unhidden: unread(&saved.unhidden),
            categories: saved
                .categories
                .iter()
                .filter(|(key, id)| {
                    PluginKey::parse(key).is_none() || PluginCategory::from_id(id).is_none()
                })
                .map(|(key, id)| (key.clone(), id.clone()))
                .collect(),
            effect_categories: saved
                .effect_categories
                .iter()
                .filter(|(key, id)| {
                    PluginKey::parse(key).is_none() || EffectGroup::from_id(id).is_none()
                })
                .map(|(key, id)| (key.clone(), id.clone()))
                .collect(),
            kinds: saved
                .kinds
                .iter()
                .filter(|(key, label)| {
                    PluginKey::parse(key).is_none() || HostedKind::from_label(label).is_none()
                })
                .map(|(key, label)| (key.clone(), label.clone()))
                .collect(),
            gui_scales: saved
                .gui_scales
                .iter()
                .filter(|(key, percent)| {
                    PluginKey::parse(key).is_none() || !GUI_SCALE_RANGE.contains(percent)
                })
                .map(|(key, percent)| (key.clone(), *percent))
                .collect(),
            keys_to_plugin: unread(&saved.keys_to_plugin),
            never_sleep: unread(&saved.never_sleep),
            keep_on_one_core: unread(&saved.keep_on_one_core),
            sandboxed: unread(&saved.sandboxed),
            sampler_slicing: None,
        };
    }

    /// The user's part as the settings file holds it, sorted for a stable file.
    /// The rows this build couldn't read go back as they came.
    fn saved_state(&self) -> settings::PluginPrefsState {
        let sorted = |keys: &HashSet<PluginKey>, unread: &[String]| {
            let mut texts: Vec<String> = keys.iter().map(PluginKey::to_string).collect();
            texts.extend_from_slice(unread);
            texts.sort();
            texts
        };
        let mut categories = self.unread.categories.clone();
        categories.extend(
            self.overrides
                .iter()
                .map(|(key, category)| (key.to_string(), category.id().to_string())),
        );
        let mut effect_categories = self.unread.effect_categories.clone();
        effect_categories.extend(
            self.effect_overrides
                .iter()
                .map(|(key, group)| (key.to_string(), group.id().to_string())),
        );
        let mut kinds = self.unread.kinds.clone();
        kinds.extend(
            self.kind_overrides
                .iter()
                .map(|(key, kind)| (key.to_string(), kind.label().to_string())),
        );
        let mut gui_scales = self.unread.gui_scales.clone();
        gui_scales.extend(
            self.gui_scales
                .iter()
                .map(|(key, percent)| (key.to_string(), *percent)),
        );
        settings::PluginPrefsState {
            hidden: sorted(&self.user_hidden, &self.unread.hidden),
            unhidden: sorted(&self.unhidden, &self.unread.unhidden),
            categories,
            effect_categories,
            kinds,
            gui_scales,
            keys_to_plugin: sorted(&self.keys_to_plugin, &self.unread.keys_to_plugin),
            never_sleep: sorted(&self.never_sleep, &self.unread.never_sleep),
            keep_on_one_core: sorted(&self.keep_on_one_core, &self.unread.keep_on_one_core),
            sandboxed: sorted(&self.sandboxed, &self.unread.sandboxed),
            sampler_slicing: self.sampler_slicing.clone(),
        }
    }

    fn save(&self) -> Result<(), String> {
        settings::save_plugin_prefs(&self.saved_state())
    }

    /// The one lookup rule of every per-plugin map: the key itself, then its alias.
    fn lookup<'m, V>(
        &self,
        map: impl Fn(&PluginKey) -> Option<&'m V>,
        key: &PluginKey,
    ) -> Option<&'m V> {
        map(key).or_else(|| self.aliases.alias(key).and_then(|alias| map(&alias)))
    }

    fn contains(&self, set: &HashSet<PluginKey>, key: &PluginKey) -> bool {
        self.lookup(|k| set.get(k), key).is_some()
    }

    /// `available` as the Browser and the pickers list it: a plugin installed in both
    /// formats shows as its CLAP.
    pub(crate) fn displayed_plugins(&self, available: &[AnyPluginInfo]) -> Vec<AnyPluginInfo> {
        dedupe_formats(available, &self.aliases)
    }

    /// Who hides this plugin, if anyone: the user's list wins, then the Editor's minus the
    /// user's overrides. Listing only: a hidden plugin still loads, drags and plays.
    pub(crate) fn hidden_by(&self, plugin: &AnyPluginInfo) -> Option<HiddenBy> {
        let key = plugin.key();
        if self.contains(&self.user_hidden, &key) {
            Some(HiddenBy::User)
        } else if self.contains(&self.editor_hidden, &key) && !self.contains(&self.unhidden, &key) {
            Some(HiddenBy::Editor)
        } else {
            None
        }
    }

    /// What the pickers offer: `displayed_plugins` without the hidden ones.
    pub(crate) fn visible_plugins(&self, available: &[AnyPluginInfo]) -> Vec<AnyPluginInfo> {
        self.partition_hidden(available).0
    }

    /// The Browser's two lists: the visible plugins and the hidden ones with who hid them,
    /// both in the order of `displayed_plugins`.
    pub(crate) fn partition_hidden(
        &self,
        available: &[AnyPluginInfo],
    ) -> (Vec<AnyPluginInfo>, Vec<(AnyPluginInfo, HiddenBy)>) {
        let mut visible = Vec::new();
        let mut hidden = Vec::new();
        for plugin in self.displayed_plugins(available) {
            match self.hidden_by(&plugin) {
                None => visible.push(plugin),
                Some(by) => hidden.push((plugin, by)),
            }
        }
        (visible, hidden)
    }

    /// Hide or Unhide, saved at once. Unhiding an Editor-hidden plugin records the override;
    /// hiding clears it, so the plugin is hidden by the user from then on. Both of a plugin's
    /// keys are cleared, so an Unhide on its CLAP row undoes a Hide made on its VST3 row.
    pub(crate) fn set_hidden(&mut self, key: &PluginKey, hide: bool) -> Result<(), String> {
        let keys: Vec<PluginKey> = std::iter::once(key.clone())
            .chain(self.aliases.alias(key))
            .collect();
        if hide {
            self.user_hidden.insert(key.clone());
            for k in &keys {
                self.unhidden.remove(k);
            }
        } else {
            for k in &keys {
                self.user_hidden.remove(k);
            }
            if self.contains(&self.editor_hidden, key) {
                self.unhidden.insert(key.clone());
            }
        }
        self.save()
    }

    /// Files the plugin with this key under `category`, or with `None` back under its
    /// default (both of its keys' choices go), saved at once.
    pub(crate) fn set_category(
        &mut self,
        key: &PluginKey,
        category: Option<PluginCategory>,
    ) -> Result<(), String> {
        if let Some(alias) = self.aliases.alias(key) {
            self.unread.categories.remove(&alias.to_string());
            self.overrides.remove(&alias);
        }
        // A newer build's category for this plugin is replaced by this choice.
        self.unread.categories.remove(&key.to_string());
        match category {
            Some(c) => self.overrides.insert(key.clone(), c),
            None => self.overrides.remove(key),
        };
        self.save()
    }

    /// Files the effect with this key under `group`, or with `None` back under its default
    /// (both of its keys' choices go), saved at once.
    pub(crate) fn set_effect_group(
        &mut self,
        key: &PluginKey,
        group: Option<EffectGroup>,
    ) -> Result<(), String> {
        if let Some(alias) = self.aliases.alias(key) {
            self.unread.effect_categories.remove(&alias.to_string());
            self.effect_overrides.remove(&alias);
        }
        // A newer build's group for this plugin is replaced by this choice.
        self.unread.effect_categories.remove(&key.to_string());
        match group {
            Some(g) => self.effect_overrides.insert(key.clone(), g),
            None => self.effect_overrides.remove(key),
        };
        self.save()
    }

    /// The user's own Effects-tab group for this plugin, if they picked one.
    pub(crate) fn effect_group_override(&self, plugin: &AnyPluginInfo) -> Option<EffectGroup> {
        self.lookup(|k| self.effect_overrides.get(k), &plugin.key())
            .copied()
    }

    /// The group an effect is listed under: the user's choice, else its metadata's.
    pub(crate) fn effect_group_of(&self, plugin: &AnyPluginInfo) -> EffectGroup {
        self.effect_group_override(plugin)
            .unwrap_or_else(|| plugin.effect_group())
    }

    /// The user's own category for this plugin, if they picked one.
    pub(crate) fn category_override(&self, plugin: &AnyPluginInfo) -> Option<PluginCategory> {
        self.lookup(|k| self.overrides.get(k), &plugin.key())
            .copied()
    }

    /// Lists and accepts the plugin with this key as `kind`, or with `None` as its default
    /// (both of its keys' choices go), saved at once.
    pub(crate) fn set_kind(
        &mut self,
        key: &PluginKey,
        kind: Option<HostedKind>,
    ) -> Result<(), String> {
        if let Some(alias) = self.aliases.alias(key) {
            self.unread.kinds.remove(&alias.to_string());
            self.kind_overrides.remove(&alias);
        }
        self.unread.kinds.remove(&key.to_string());
        match kind {
            Some(k) => self.kind_overrides.insert(key.clone(), k),
            None => self.kind_overrides.remove(key),
        };
        self.save()
    }

    /// The user's own kind for this plugin, if they picked one.
    pub(crate) fn kind_override(&self, plugin: &AnyPluginInfo) -> Option<HostedKind> {
        self.lookup(|k| self.kind_overrides.get(k), &plugin.key())
            .copied()
    }

    /// The kind without the user's choice: the curated kind, then the scan's.
    pub(crate) fn default_kind_of(&self, plugin: &AnyPluginInfo) -> HostedKind {
        self.lookup(|k| self.curated_kinds.get(k), &plugin.key())
            .copied()
            .unwrap_or_else(|| plugin.kind())
    }

    /// What the plugin is everywhere it is listed, dragged, dropped or replaced: the user's
    /// override, the curated kind, then the scan's.
    pub(crate) fn kind_of(&self, plugin: &AnyPluginInfo) -> HostedKind {
        self.kind_override(plugin)
            .unwrap_or_else(|| self.default_kind_of(plugin))
    }

    /// The scale this plugin's native GUI is created at, in percent; `None` is Auto.
    pub(crate) fn gui_scale(&self, key: &PluginKey) -> Option<u16> {
        self.lookup(|k| self.gui_scales.get(k), key).copied()
    }

    /// Sets the plugin's native-GUI scale (`None`: back to Auto) for both of its keys, saved
    /// at once.
    pub(crate) fn set_gui_scale(
        &mut self,
        key: &PluginKey,
        percent: Option<u16>,
    ) -> Result<(), String> {
        if let Some(alias) = self.aliases.alias(key) {
            self.unread.gui_scales.remove(&alias.to_string());
            self.gui_scales.remove(&alias);
        }
        self.unread.gui_scales.remove(&key.to_string());
        match percent {
            Some(p) => self.gui_scales.insert(key.clone(), p),
            None => self.gui_scales.remove(key),
        };
        self.save()
    }

    /// Whether the plugin's wrapper hands letters, digits and Space to the plugin's own GUI
    /// (its keyboard pill selected: "typing here"); off, the DAW takes them.
    pub(crate) fn keys_to_plugin(&self, key: &PluginKey) -> bool {
        self.contains(&self.keys_to_plugin, key)
    }

    /// Sets the plugin's keyboard pill for both of its keys, saved at once.
    pub(crate) fn set_keys_to_plugin(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        let keys: Vec<PluginKey> = std::iter::once(key.clone())
            .chain(self.aliases.alias(key))
            .collect();
        for k in &keys {
            self.keys_to_plugin.remove(k);
            let text = k.to_string();
            self.unread.keys_to_plugin.retain(|t| *t != text);
        }
        if on {
            self.keys_to_plugin.insert(key.clone());
        }
        self.save()
    }

    /// Whether the plugin may be put to sleep when silent (the wrapper's checkbox); on unless
    /// the user turned it off.
    pub(crate) fn may_sleep(&self, key: &PluginKey) -> bool {
        !self.contains(&self.never_sleep, key)
    }

    /// Sets the plugin's sleep checkbox for both of its keys, saved at once.
    pub(crate) fn set_may_sleep(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        let keys: Vec<PluginKey> = std::iter::once(key.clone())
            .chain(self.aliases.alias(key))
            .collect();
        for k in &keys {
            self.never_sleep.remove(k);
            let text = k.to_string();
            self.unread.never_sleep.retain(|t| *t != text);
        }
        if !on {
            self.never_sleep.insert(key.clone());
        }
        self.save()
    }

    /// Whether the user checked "Keep on one core" for the plugin.
    pub(crate) fn keeps_on_one_core(&self, key: &PluginKey) -> bool {
        self.contains(&self.keep_on_one_core, key)
    }

    /// Sets the plugin's "Keep on one core" for both of its keys, saved at once; off
    /// removes the row, back to the built-in list's verdict.
    pub(crate) fn set_keep_on_one_core(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        let keys: Vec<PluginKey> = std::iter::once(key.clone())
            .chain(self.aliases.alias(key))
            .collect();
        for k in &keys {
            self.keep_on_one_core.remove(k);
            let text = k.to_string();
            self.unread.keep_on_one_core.retain(|t| *t != text);
        }
        if on {
            self.keep_on_one_core.insert(key.clone());
        }
        self.save()
    }

    /// Whether the user runs the plugin in a child process of its own.
    pub(crate) fn sandboxed(&self, key: &PluginKey) -> bool {
        self.contains(&self.sandboxed, key)
    }

    /// Sets the plugin's sandbox for both of its keys, saved at once; off removes the row.
    pub(crate) fn set_sandboxed(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        let keys: Vec<PluginKey> = std::iter::once(key.clone())
            .chain(self.aliases.alias(key))
            .collect();
        for k in &keys {
            self.sandboxed.remove(k);
            let text = k.to_string();
            self.unread.sandboxed.retain(|t| *t != text);
        }
        if on {
            self.sandboxed.insert(key.clone());
        }
        self.save()
    }

    /// The Slicer method and knobs a new Sampler starts from: the last ones set in any
    /// Sampler, each knob kept in its range; `None` (the plugin's defaults) until one was set
    /// or when the saved method or grid is not one this build knows.
    pub(crate) fn remembered_slicing(
        &self,
    ) -> Option<(sample_asset::SliceMethod, sample_asset::SliceKnobs)> {
        let saved = self.sampler_slicing.as_ref()?;
        let method = sample_asset::SliceMethod::ALL
            .into_iter()
            .find(|m| slice_method_id(*m) == saved.method)?;
        let grid = sample_asset::BeatGrid::ALL
            .into_iter()
            .find(|g| beat_grid_id(*g) == saved.grid)?;
        // A table clamps what it is given; this is the one place the file's numbers enter.
        let mut table = sample_asset::SliceTable::default();
        table.set_knobs(sample_asset::SliceKnobs {
            count: saved.count,
            grid,
            sensitivity: saved.sensitivity,
            min_length_ms: saved.min_length_ms,
        });
        Some((method, table.knobs()))
    }

    /// Remembers the Slicer settings just set in a Sampler (at `now`, the app's `ui_time`);
    /// the file follows once they rest (`write_rested_slicing`).
    pub(crate) fn remember_slicing(
        &mut self,
        method: sample_asset::SliceMethod,
        knobs: sample_asset::SliceKnobs,
        now: f64,
    ) {
        let setting = settings::SlicingSetting {
            method: slice_method_id(method).to_string(),
            count: knobs.count,
            grid: beat_grid_id(knobs.grid).to_string(),
            sensitivity: knobs.sensitivity,
            min_length_ms: knobs.min_length_ms,
        };
        if self.sampler_slicing.as_ref() != Some(&setting) {
            self.sampler_slicing = Some(setting);
            self.slicing_unwritten_since = Some(now);
        }
    }

    /// Writes a remembered Slicer change once nothing changed it for `SLICING_REST_SECS`;
    /// `None` when there was nothing to write yet. Called every frame.
    pub(crate) fn write_rested_slicing(&mut self, now: f64) -> Option<Result<(), String>> {
        let since = self.slicing_unwritten_since?;
        if now - since < SLICING_REST_SECS {
            return None;
        }
        self.slicing_unwritten_since = None;
        Some(self.save())
    }

    /// The category without the user's choice: the curated row, then the metadata.
    pub(crate) fn default_category_of(&self, plugin: &AnyPluginInfo) -> PluginCategory {
        resolve(
            None,
            self.lookup(|k| self.curated.get(k), &plugin.key()).copied(),
            metadata_category(plugin),
        )
    }

    /// The group an instrument is listed under: the user's override, the curated row, then
    /// the plugin's own metadata. Cheap enough to run per row per frame.
    pub(crate) fn category_of(&self, plugin: &AnyPluginInfo) -> PluginCategory {
        self.category_override(plugin)
            .unwrap_or_else(|| self.default_category_of(plugin))
    }
}

/// Every key of the catalogue's `midi-effect` entries, in both formats.
fn curated_kinds(catalog: &Catalog) -> HashMap<PluginKey, HostedKind> {
    let mut kinds = HashMap::new();
    for entry in catalog
        .plugins
        .iter()
        .filter(|e| e.kind == PluginKind::MidiEffect)
    {
        let clap = entry.formats.clap.iter().flat_map(|c| &c.plugin_ids);
        let vst3 = entry.formats.vst3.iter().flat_map(|v| &v.class_ids);
        let keys = clap
            .map(|id| PluginKey::new(PluginFormat::Clap, id.as_str()))
            .chain(vst3.map(|id| PluginKey::new(PluginFormat::Vst3, id.to_ascii_lowercase())));
        kinds.extend(keys.map(|key| (key, HostedKind::MidiEffect)));
    }
    kinds
}

/// The keys among `texts`; a hand-edited settings file may hold junk, which is dropped.
pub(crate) fn parse_keys<S: AsRef<str>>(texts: impl IntoIterator<Item = S>) -> HashSet<PluginKey> {
    texts
        .into_iter()
        .filter_map(|t| PluginKey::parse(t.as_ref()))
        .collect()
}

/// A Slicer method's id in `settings.json`.
fn slice_method_id(method: sample_asset::SliceMethod) -> &'static str {
    use sample_asset::SliceMethod as M;
    match method {
        M::Divisions => "divisions",
        M::Beats => "beats",
        M::Onsets => "onsets",
        M::Manual => "manual",
    }
}

/// A Beats grid's id in `settings.json`, the note value the dropdown shows.
fn beat_grid_id(grid: sample_asset::BeatGrid) -> &'static str {
    use sample_asset::BeatGrid as G;
    match grid {
        G::Bar => "1/1",
        G::Half => "1/2",
        G::Quarter => "1/4",
        G::Eighth => "1/8",
        G::Sixteenth => "1/16",
        G::ThirtySecond => "1/32",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_safety::LoadWarnings;
    use std::sync::Arc;

    /// Surge XT in both formats, as the vendored catalogue pairs them.
    const SURGE_CLAP: &str = "org.surge-synth-team.surge-xt";
    const SURGE_VST3: [u8; 16] = [
        0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67, 0x58,
        0x54,
    ];

    fn prefs() -> PluginPrefs {
        let mut warnings = LoadWarnings::default();
        PluginPrefs::from_catalog(&Catalog::embedded(&mut warnings))
    }

    fn clap(id: &str, features: &[&str]) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: id.into(),
            name: id.into(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        }))
    }

    fn surge_vst3(sub_categories: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
            class_id: SURGE_VST3,
            name: "Surge XT".into(),
            is_instrument: true,
            sub_categories: sub_categories.into(),
            replaces: Vec::new(),
        }))
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn curated_rows_beat_metadata() {
        let prefs = prefs();
        let aeolus = clap(
            "com.ArthurBenilov.Aeolus",
            &["instrument", "virtual analog"],
        );
        assert_eq!(prefs.category_of(&aeolus), PluginCategory::Keys);
        let unknown = clap("org.x.y", &["instrument", "virtual analog"]);
        assert_eq!(prefs.category_of(&unknown), PluginCategory::Subtractive);
        let bundled = clap("com.slimphonic.luthier", &["instrument"]);
        assert_eq!(prefs.category_of(&bundled), PluginCategory::Physical);
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_vst3_face_finds_its_clap_row_with_the_clap_not_installed() {
        let prefs = prefs();
        // Its own metadata ("Instrument|Synth") would only say Other.
        assert_eq!(
            prefs.category_of(&surge_vst3("Instrument|Synth")),
            PluginCategory::Subtractive
        );
        assert_eq!(
            prefs.category_of(&clap(SURGE_CLAP, &["instrument"])),
            PluginCategory::Subtractive
        );
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn the_override_beats_the_curated_row_and_use_default_removes_it() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs();
            let vst3 = surge_vst3("");
            // Set on the VST3 row, it holds for the CLAP row through the alias.
            prefs
                .set_category(&vst3.key(), Some(PluginCategory::Modular))
                .unwrap();
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert_eq!(prefs.category_of(&clap), PluginCategory::Modular);
            assert_eq!(
                prefs.default_category_of(&clap),
                PluginCategory::Subtractive
            );
            assert_eq!(
                crate::settings::load_plugin_prefs().categories,
                [(vst3.key().to_string(), "modular".to_string())].into()
            );
            // A choice on the CLAP row replaces the VST3 row's.
            prefs
                .set_category(&clap.key(), Some(PluginCategory::Fm))
                .unwrap();
            assert_eq!(prefs.category_of(&vst3), PluginCategory::Fm);
            assert_eq!(crate::settings::load_plugin_prefs().categories.len(), 1);
            // "Use default" from either row removes it.
            prefs.set_category(&vst3.key(), None).unwrap();
            assert_eq!(prefs.category_override(&clap), None);
            assert_eq!(prefs.category_of(&clap), PluginCategory::Subtractive);
            assert!(crate::settings::load_plugin_prefs().categories.is_empty());
        });
    }

    fn surge_vst3_effect() -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
            class_id: SURGE_VST3,
            name: "Surge XT".into(),
            is_instrument: false,
            sub_categories: "Fx".into(),
            replaces: Vec::new(),
        }))
    }

    #[test]
    fn a_vst3_effect_can_be_filed_under_a_group() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs();
            let vst3 = surge_vst3_effect();
            let clap = clap(SURGE_CLAP, &["audio-effect"]);
            assert_eq!(prefs.effect_group_of(&vst3), EffectGroup::Other);
            prefs
                .set_effect_group(&vst3.key(), Some(EffectGroup::Vocal))
                .unwrap();
            assert_eq!(prefs.effect_group_of(&vst3), EffectGroup::Vocal);
            assert_eq!(
                prefs.effect_group_of(&clap),
                EffectGroup::Vocal,
                "the other face"
            );
            assert_eq!(
                crate::settings::load_plugin_prefs().effect_categories.len(),
                1
            );
            // A choice on the CLAP face replaces the VST3 face's.
            prefs
                .set_effect_group(&clap.key(), Some(EffectGroup::Reverb))
                .unwrap();
            assert_eq!(prefs.effect_group_of(&vst3), EffectGroup::Reverb);
            assert_eq!(
                crate::settings::load_plugin_prefs().effect_categories.len(),
                1
            );
            prefs.set_effect_group(&vst3.key(), None).unwrap();
            assert_eq!(prefs.effect_group_override(&clap), None);
            assert!(crate::settings::load_plugin_prefs()
                .effect_categories
                .is_empty());
        });
    }

    #[test]
    fn saved_effect_rows_with_an_unknown_group_survive_a_save() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs();
            prefs.apply_saved(&settings::PluginPrefsState {
                effect_categories: [
                    ("clap:org.x.z".to_string(), "karaoke".to_string()),
                    ("clap:org.x.y".to_string(), "reverb".to_string()),
                ]
                .into(),
                ..Default::default()
            });
            assert_eq!(prefs.effect_overrides.len(), 1);
            prefs
                .set_hidden(&clap("org.q.r", &["audio-effect"]).key(), true)
                .unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.effect_categories["clap:org.x.z"], "karaoke");
            assert_eq!(file.effect_categories["clap:org.x.y"], "reverb");
            // A choice made here replaces the row it was made on.
            let newer = clap("org.x.z", &["audio-effect"]);
            prefs
                .set_effect_group(&newer.key(), Some(EffectGroup::Vocal))
                .unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.effect_categories["clap:org.x.z"], "vocal");
        });
    }

    #[test]
    fn saved_overrides_load_and_bad_rows_are_ignored() {
        let mut prefs = prefs();
        prefs.apply_saved(&settings::PluginPrefsState {
            categories: [
                ("clap:org.x.y".to_string(), "keys".to_string()),
                ("clap:org.x.z".to_string(), "chiptune".to_string()),
                ("nonsense".to_string(), "fm".to_string()),
            ]
            .into(),
            ..Default::default()
        });
        assert_eq!(prefs.overrides.len(), 1);
        assert_eq!(
            prefs.category_of(&clap("org.x.y", &["instrument"])),
            PluginCategory::Keys
        );
        assert_eq!(
            prefs.category_of(&clap("org.x.z", &["instrument"])),
            PluginCategory::Other
        );
    }

    /// Rows a newer build wrote (a category this build doesn't know, a key it can't parse)
    /// survive a save made here; a choice made here for the same plugin replaces its row.
    #[test]
    fn rows_from_a_newer_build_survive_a_save() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs();
            let saved = settings::PluginPrefsState {
                hidden: vec!["lv2:urn:x".to_string(), "clap:org.a.b".to_string()],
                unhidden: vec!["au:x".to_string()],
                categories: [
                    ("clap:org.x.z".to_string(), "chiptune".to_string()),
                    ("lv2:urn:y".to_string(), "fm".to_string()),
                    ("clap:org.x.y".to_string(), "keys".to_string()),
                ]
                .into(),
                effect_categories: Default::default(),
                kinds: [("lv2:urn:k".to_string(), "effect".to_string())].into(),
                gui_scales: [("lv2:urn:z".to_string(), 125)].into(),
                keys_to_plugin: vec!["lv2:urn:k".to_string()],
                never_sleep: Vec::new(),
                keep_on_one_core: Vec::new(),
                sandboxed: Vec::new(),
                sampler_slicing: None,
            };
            prefs.apply_saved(&saved);
            let plain = clap("org.q.r", &["instrument"]);
            prefs.set_hidden(&plain.key(), true).unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(
                file.hidden,
                ["clap:org.a.b", "clap:org.q.r", "lv2:urn:x"],
                "the unknown key kept"
            );
            assert_eq!(file.unhidden, ["au:x"]);
            assert_eq!(file.categories, saved.categories, "every category row kept");
            assert_eq!(
                file.gui_scales, saved.gui_scales,
                "the unknown key's scale kept"
            );
            assert_eq!(file.keys_to_plugin, ["lv2:urn:k"]);
            assert_eq!(file.kinds, saved.kinds, "the unknown key's kind kept");

            let newer = clap("org.x.z", &["instrument"]);
            prefs
                .set_category(&newer.key(), Some(PluginCategory::Keys))
                .unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.categories["clap:org.x.z"], "keys", "replaced here");
            prefs.set_category(&newer.key(), None).unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert!(!file.categories.contains_key("clap:org.x.z"), "and gone");
            assert_eq!(file.categories["lv2:urn:y"], "fm");
        });
    }

    /// The wrapper bar's scale is the app's, saved under the plugin's key in the settings
    /// file: set on the VST3 row it holds for the CLAP row, a fresh start reads it back, a
    /// saved scale out of range is ignored (and kept), and Auto removes both rows.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_gui_scale_is_saved_per_plugin_and_holds_for_its_other_format() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert_eq!(first.gui_scale(&clap.key()), None, "Auto by default");
            first.set_gui_scale(&vst3.key(), Some(125)).unwrap();
            assert_eq!(first.gui_scale(&clap.key()), Some(125));
            let mut file = crate::settings::load_plugin_prefs();
            assert_eq!(
                file.gui_scales,
                [(vst3.key().to_string(), 125)].into(),
                "keyed by the plugin"
            );

            file.gui_scales.insert("clap:org.x.y".to_string(), 1000);
            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert_eq!(restarted.gui_scale(&vst3.key()), Some(125));
            assert_eq!(
                restarted.gui_scale(&clap_key("org.x.y")),
                None,
                "out of range"
            );

            restarted.set_gui_scale(&clap.key(), None).unwrap();
            assert_eq!(restarted.gui_scale(&vst3.key()), None);
            assert_eq!(
                crate::settings::load_plugin_prefs().gui_scales,
                [("clap:org.x.y".to_string(), 1000)].into(),
                "only the unread row is left"
            );
        });
    }

    /// The wrapper's keyboard pill is the app's, saved under the plugin's key in the settings
    /// file: selected on the VST3 row it holds for the CLAP row, a fresh start reads it back,
    /// and deselecting it on the CLAP row removes the row.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn keys_to_the_plugin_are_saved_per_plugin_and_hold_for_its_other_format() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert!(
                !first.keys_to_plugin(&clap.key()),
                "keys to the DAW by default"
            );
            first.set_keys_to_plugin(&vst3.key(), true).unwrap();
            assert!(first.keys_to_plugin(&clap.key()));
            assert!(
                !first.keys_to_plugin(&clap_key("org.x.y")),
                "only that plugin"
            );
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(
                file.keys_to_plugin,
                [vst3.key().to_string()],
                "keyed by the plugin"
            );

            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert!(restarted.keys_to_plugin(&vst3.key()));
            restarted.set_keys_to_plugin(&clap.key(), false).unwrap();
            assert!(!restarted.keys_to_plugin(&vst3.key()));
            assert!(crate::settings::load_plugin_prefs()
                .keys_to_plugin
                .is_empty());
        });
    }

    /// "Keep on one core" is per plugin, saved under its key, off by default; unchecking
    /// removes the row and it holds for the plugin's other format.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn keep_on_one_core_is_saved_per_plugin_and_unchecking_removes_the_row() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert!(!first.keeps_on_one_core(&clap.key()), "off by default");
            first.set_keep_on_one_core(&vst3.key(), true).unwrap();
            assert!(first.keeps_on_one_core(&clap.key()));
            assert!(
                !first.keeps_on_one_core(&clap_key("org.x.y")),
                "only that plugin"
            );
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.keep_on_one_core, [vst3.key().to_string()]);

            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert!(restarted.keeps_on_one_core(&vst3.key()));
            restarted.set_keep_on_one_core(&clap.key(), false).unwrap();
            assert!(!restarted.keeps_on_one_core(&vst3.key()));
            assert!(crate::settings::load_plugin_prefs()
                .keep_on_one_core
                .is_empty());
        });
    }

    /// The sandbox pref is per plugin, saved under its key, off by default; unchecking removes
    /// the row and it holds for the plugin's other format.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn sandboxed_is_saved_per_plugin_and_unchecking_removes_the_row() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert!(!first.sandboxed(&clap.key()), "off by default");
            first.set_sandboxed(&vst3.key(), true).unwrap();
            assert!(first.sandboxed(&clap.key()));
            assert!(!first.sandboxed(&clap_key("org.x.y")), "only that plugin");
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.sandboxed, [vst3.key().to_string()]);

            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert!(restarted.sandboxed(&vst3.key()));
            restarted.set_sandboxed(&clap.key(), false).unwrap();
            assert!(!restarted.sandboxed(&vst3.key()));
            assert!(crate::settings::load_plugin_prefs().sandboxed.is_empty());
        });
    }

    /// The sleep checkbox is per plugin, saved under its key; sleeping is allowed by default
    /// and an off setting holds for the plugin's other format.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn the_sleep_checkbox_is_saved_per_plugin_and_defaults_to_on() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            assert!(first.may_sleep(&clap.key()), "sleeping allowed by default");
            first.set_may_sleep(&vst3.key(), false).unwrap();
            assert!(!first.may_sleep(&clap.key()));
            assert!(first.may_sleep(&clap_key("org.x.y")), "only that plugin");
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(file.never_sleep, [vst3.key().to_string()]);

            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert!(!restarted.may_sleep(&vst3.key()));
            restarted.set_may_sleep(&clap.key(), true).unwrap();
            assert!(restarted.may_sleep(&vst3.key()));
            assert!(crate::settings::load_plugin_prefs().never_sleep.is_empty());
        });
    }

    /// Surge XT filed as a MIDI effect by the catalogue: its scan says instrument.
    #[cfg(target_os = "linux")]
    fn prefs_with_surge_a_midi_effect() -> PluginPrefs {
        PluginPrefs::from_catalog(&Catalog::embedded_with_midi_effect("surge-xt"))
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn the_users_kind_beats_the_curated_kind_which_beats_the_scan() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs_with_surge_a_midi_effect();
            let surge = clap(SURGE_CLAP, &["instrument"]);
            assert_eq!(surge.kind(), HostedKind::Instrument, "the scan's answer");
            assert_eq!(prefs.default_kind_of(&surge), HostedKind::MidiEffect);
            assert_eq!(prefs.kind_of(&surge), HostedKind::MidiEffect);
            assert_eq!(
                prefs.kind_of(&surge_vst3("Instrument|Synth")),
                HostedKind::MidiEffect,
                "the VST3 face is curated too"
            );
            let unlisted = clap("org.x.y", &["instrument"]);
            assert_eq!(prefs.kind_of(&unlisted), HostedKind::Instrument);

            prefs
                .set_kind(&surge.key(), Some(HostedKind::Effect))
                .unwrap();
            assert_eq!(prefs.kind_override(&surge), Some(HostedKind::Effect));
            assert_eq!(prefs.kind_of(&surge), HostedKind::Effect);
            assert_eq!(prefs.default_kind_of(&surge), HostedKind::MidiEffect);
            assert_eq!(
                prefs.kind_of(&unlisted),
                HostedKind::Instrument,
                "only that one"
            );
        });
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn clearing_the_kind_override_returns_to_the_default() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs_with_surge_a_midi_effect();
            let surge = clap(SURGE_CLAP, &["instrument"]);
            prefs
                .set_kind(&surge.key(), Some(HostedKind::Instrument))
                .unwrap();
            assert_eq!(prefs.kind_of(&surge), HostedKind::Instrument);
            prefs.set_kind(&surge.key(), None).unwrap();
            assert_eq!(prefs.kind_override(&surge), None);
            assert_eq!(prefs.kind_of(&surge), HostedKind::MidiEffect);
            assert!(crate::settings::load_plugin_prefs().kinds.is_empty());
        });
    }

    /// Set on the VST3 row, the kind is saved under that key, read back by a fresh start
    /// and holds for the CLAP row; a choice on the CLAP row then replaces it.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_kind_override_survives_a_reload_and_follows_the_other_format() {
        crate::settings::with_temp_config_home(|| {
            let mut first = prefs();
            let vst3 = surge_vst3("Instrument|Synth");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            first
                .set_kind(&vst3.key(), Some(HostedKind::MidiEffect))
                .unwrap();
            let file = crate::settings::load_plugin_prefs();
            assert_eq!(
                file.kinds,
                [(vst3.key().to_string(), "midi-effect".to_string())].into()
            );

            let mut restarted = prefs();
            restarted.apply_saved(&file);
            assert_eq!(restarted.kind_of(&clap), HostedKind::MidiEffect);
            restarted
                .set_kind(&clap.key(), Some(HostedKind::Effect))
                .unwrap();
            assert_eq!(restarted.kind_of(&vst3), HostedKind::Effect);
            assert_eq!(crate::settings::load_plugin_prefs().kinds.len(), 1);
        });
    }

    #[test]
    fn junk_in_the_saved_kinds_is_dropped() {
        let mut prefs = prefs();
        prefs.apply_saved(&settings::PluginPrefsState {
            kinds: [
                ("clap:org.x.y".to_string(), "midi-effect".to_string()),
                ("clap:org.x.z".to_string(), "synth".to_string()),
                ("nonsense".to_string(), "effect".to_string()),
            ]
            .into(),
            ..Default::default()
        });
        assert_eq!(prefs.kind_overrides.len(), 1);
        assert_eq!(
            prefs.kind_of(&clap("org.x.y", &["instrument"])),
            HostedKind::MidiEffect
        );
        assert_eq!(
            prefs.kind_of(&clap("org.x.z", &["instrument"])),
            HostedKind::Instrument
        );
    }

    fn clap_key(id: &str) -> PluginKey {
        PluginKey::new(crate::plugin_format::PluginFormat::Clap, id)
    }

    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_hide_on_the_vst3_face_holds_once_the_clap_is_listed() {
        crate::settings::with_temp_config_home(|| {
            let mut prefs = prefs();
            let vst3 = surge_vst3("");
            let clap = clap(SURGE_CLAP, &["instrument"]);
            prefs.set_hidden(&vst3.key(), true).unwrap();
            assert_eq!(prefs.hidden_by(&clap), Some(HiddenBy::User));
            // Unhide on the CLAP row undoes the VST3 row's Hide.
            prefs.set_hidden(&clap.key(), false).unwrap();
            assert_eq!(prefs.hidden_by(&clap), None);
            assert_eq!(prefs.hidden_by(&vst3), None);
        });
    }
}
