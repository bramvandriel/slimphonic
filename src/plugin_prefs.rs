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
use crate::texts;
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
            HiddenBy::User => texts::text("browser.hidden_by_you"),
            HiddenBy::Editor => texts::text("browser.hidden_by_editor"),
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
    /// them.
    sampler_slicing: Option<settings::SlicingSetting>,
    /// The `ui_time` of a Slicer change not yet written: a knob drag changes it every frame,
    /// so the file is written once it has rested (`write_rested_slicing`).
    slicing_unwritten_since: Option<f64>,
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
    /// category this build does not know is dropped.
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
    }

    /// The user's part as the settings file holds it, sorted for a stable file.
    fn saved_state(&self) -> settings::PluginPrefsState {
        let sorted = |keys: &HashSet<PluginKey>| {
            let mut texts: Vec<String> = keys.iter().map(PluginKey::to_string).collect();
            texts.sort();
            texts
        };
        settings::PluginPrefsState {
            hidden: sorted(&self.user_hidden),
            unhidden: sorted(&self.unhidden),
            categories: self
                .overrides
                .iter()
                .map(|(key, category)| (key.to_string(), category.id().to_string()))
                .collect(),
            effect_categories: self
                .effect_overrides
                .iter()
                .map(|(key, group)| (key.to_string(), group.id().to_string()))
                .collect(),
            kinds: self
                .kind_overrides
                .iter()
                .map(|(key, kind)| (key.to_string(), kind.label().to_string()))
                .collect(),
            gui_scales: self
                .gui_scales
                .iter()
                .map(|(key, percent)| (key.to_string(), *percent))
                .collect(),
            keys_to_plugin: sorted(&self.keys_to_plugin),
            never_sleep: sorted(&self.never_sleep),
            keep_on_one_core: sorted(&self.keep_on_one_core),
            sandboxed: sorted(&self.sandboxed),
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
        set_row(&mut self.overrides, key, self.aliases.alias(key), category);
        self.save()
    }

    /// Files the effect with this key under `group`, or with `None` back under its default
    /// (both of its keys' choices go), saved at once.
    pub(crate) fn set_effect_group(
        &mut self,
        key: &PluginKey,
        group: Option<EffectGroup>,
    ) -> Result<(), String> {
        set_row(
            &mut self.effect_overrides,
            key,
            self.aliases.alias(key),
            group,
        );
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
        set_row(&mut self.kind_overrides, key, self.aliases.alias(key), kind);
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
        set_row(&mut self.gui_scales, key, self.aliases.alias(key), percent);
        self.save()
    }

    /// Whether the plugin's wrapper hands letters, digits and Space to the plugin's own GUI
    /// (its keyboard pill selected: "typing here"); off, the DAW takes them.
    pub(crate) fn keys_to_plugin(&self, key: &PluginKey) -> bool {
        self.contains(&self.keys_to_plugin, key)
    }

    /// Sets the plugin's keyboard pill for both of its keys, saved at once.
    pub(crate) fn set_keys_to_plugin(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        set_member(&mut self.keys_to_plugin, key, self.aliases.alias(key), on);
        self.save()
    }

    /// Whether the plugin may be put to sleep when silent (the wrapper's checkbox); on unless
    /// the user turned it off.
    pub(crate) fn may_sleep(&self, key: &PluginKey) -> bool {
        !self.contains(&self.never_sleep, key)
    }

    /// Sets the plugin's sleep checkbox for both of its keys, saved at once.
    pub(crate) fn set_may_sleep(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        set_member(&mut self.never_sleep, key, self.aliases.alias(key), !on);
        self.save()
    }

    /// Whether the user checked "Keep on one core" for the plugin.
    pub(crate) fn keeps_on_one_core(&self, key: &PluginKey) -> bool {
        self.contains(&self.keep_on_one_core, key)
    }

    /// Sets the plugin's "Keep on one core" for both of its keys, saved at once; off
    /// removes the row, back to the built-in list's verdict.
    pub(crate) fn set_keep_on_one_core(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        set_member(&mut self.keep_on_one_core, key, self.aliases.alias(key), on);
        self.save()
    }

    /// Whether the user runs the plugin in a child process of its own.
    pub(crate) fn sandboxed(&self, key: &PluginKey) -> bool {
        self.contains(&self.sandboxed, key)
    }

    /// Sets the plugin's sandbox for both of its keys, saved at once; off removes the row.
    pub(crate) fn set_sandboxed(&mut self, key: &PluginKey, on: bool) -> Result<(), String> {
        set_member(&mut self.sandboxed, key, self.aliases.alias(key), on);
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

/// Sets or clears (`None`) a plugin's row under its key, and clears its alias's.
fn set_row<V>(
    map: &mut HashMap<PluginKey, V>,
    key: &PluginKey,
    alias: Option<PluginKey>,
    value: Option<V>,
) {
    if let Some(alias) = alias {
        map.remove(&alias);
    }
    map.remove(key);
    if let Some(value) = value {
        map.insert(key.clone(), value);
    }
}

/// Puts a plugin's key in the set (`present`) or takes it and its alias out.
fn set_member(
    set: &mut HashSet<PluginKey>,
    key: &PluginKey,
    alias: Option<PluginKey>,
    present: bool,
) {
    if let Some(alias) = alias {
        set.remove(&alias);
    }
    set.remove(key);
    if present {
        set.insert(key.clone());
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
    fn saved_overrides_load_and_bad_rows_are_ignored() {
        let mut prefs = prefs();
        prefs.apply_saved(&settings::PluginPrefsState {
            categories: [
                ("clap:org.x.y".to_string(), "keys".to_string()),
                ("clap:org.x.z".to_string(), "chiptune".to_string()),
                ("nonsense".to_string(), "fm".to_string()),
            ]
            .into(),
            effect_categories: [("clap:org.x.z".to_string(), "karaoke".to_string())].into(),
            ..Default::default()
        });
        assert_eq!(prefs.overrides.len(), 1);
        assert!(prefs.effect_overrides.is_empty());
        assert_eq!(
            prefs.category_of(&clap("org.x.y", &["instrument"])),
            PluginCategory::Keys
        );
        assert_eq!(
            prefs.category_of(&clap("org.x.z", &["instrument"])),
            PluginCategory::Other
        );
    }

    /// The wrapper bar's scale is the app's, saved under the plugin's key in the settings
    /// file: set on the VST3 row it holds for the CLAP row, a fresh start reads it back, a
    /// saved scale out of range is dropped, and Auto removes both rows.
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
            assert!(crate::settings::load_plugin_prefs().gui_scales.is_empty());
        });
    }

    /// Each wrapper checkbox is per plugin and saved under its key: set on the VST3 row it
    /// holds for the CLAP row and not for another plugin, a fresh start reads it back, and
    /// putting it back to its default on the CLAP row removes the row.
    #[test]
    // Linux only: the curated rows come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_checkbox_is_saved_per_plugin_and_holds_for_its_other_format() {
        type Set = fn(&mut PluginPrefs, &PluginKey, bool) -> Result<(), String>;
        type Get = fn(&PluginPrefs, &PluginKey) -> bool;
        type Rows = fn(&settings::PluginPrefsState) -> &[String];
        // Keys to the DAW, sleeping allowed and the rest off are the defaults.
        let table: [(Set, Get, Rows, bool); 4] = [
            (
                PluginPrefs::set_keys_to_plugin,
                PluginPrefs::keys_to_plugin,
                |s| &s.keys_to_plugin,
                false,
            ),
            (
                PluginPrefs::set_may_sleep,
                PluginPrefs::may_sleep,
                |s| &s.never_sleep,
                true,
            ),
            (
                PluginPrefs::set_keep_on_one_core,
                PluginPrefs::keeps_on_one_core,
                |s| &s.keep_on_one_core,
                false,
            ),
            (
                PluginPrefs::set_sandboxed,
                PluginPrefs::sandboxed,
                |s| &s.sandboxed,
                false,
            ),
        ];
        for (set, get, rows, default) in table {
            crate::settings::with_temp_config_home(|| {
                let mut first = prefs();
                let vst3 = surge_vst3("");
                let clap = clap(SURGE_CLAP, &["instrument"]);
                assert_eq!(get(&first, &clap.key()), default);
                set(&mut first, &vst3.key(), !default).unwrap();
                assert_eq!(get(&first, &clap.key()), !default);
                assert_eq!(
                    get(&first, &clap_key("org.x.y")),
                    default,
                    "only that plugin"
                );
                let file = crate::settings::load_plugin_prefs();
                assert_eq!(rows(&file), [vst3.key().to_string()], "keyed by the plugin");

                let mut restarted = prefs();
                restarted.apply_saved(&file);
                assert_eq!(get(&restarted, &vst3.key()), !default);
                set(&mut restarted, &clap.key(), default).unwrap();
                assert_eq!(get(&restarted, &vst3.key()), default);
                assert!(rows(&crate::settings::load_plugin_prefs()).is_empty());
            });
        }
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
