//! Every per-plugin preference the Browser lists by, in one place: who hides a plugin (the
//! Editor's catalogue list, the user's own Hide and Unhide) and which category it is filed
//! under (the user's override, the catalogue's curated row, its own metadata). All of them are
//! keyed by `PluginKey` and looked up the same way (`lookup`): the plugin's own key first, then
//! its other format's key through `FormatAliases`, so a setting made on a VST3 row still holds
//! once the same plugin's CLAP is installed and listed in its place. Listing only: nothing here
//! changes how a plugin loads or plays.

use std::collections::{HashMap, HashSet};

use crate::app_web_catalog::dedupe_formats;
use crate::plugin_category::{metadata_category, resolve, PluginCategory};
use crate::plugin_key::PluginKey;
use crate::settings;
use crate::web_catalog::manifest::{Catalog, FormatAliases};
use crate::AnyPluginInfo;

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
    /// (`settings::HiddenState`, kept in step with the file).
    user_hidden: HashSet<PluginKey>,
    unhidden: HashSet<PluginKey>,
    /// The catalogue's curated categories.
    curated: HashMap<PluginKey, PluginCategory>,
    /// The user's own category choices (none yet: the resolver already has the layer).
    overrides: HashMap<PluginKey, PluginCategory>,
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
            ..Default::default()
        }
    }

    /// The user's part, as the settings file holds it; junk keys are dropped.
    pub(crate) fn apply_saved(&mut self, saved: &settings::HiddenState) {
        self.user_hidden = parse_keys(&saved.hidden);
        self.unhidden = parse_keys(&saved.unhidden);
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
        let sorted = |keys: &HashSet<PluginKey>| {
            let mut texts: Vec<String> = keys.iter().map(PluginKey::to_string).collect();
            texts.sort();
            texts
        };
        settings::save_hidden_plugins(&settings::HiddenState {
            hidden: sorted(&self.user_hidden),
            unhidden: sorted(&self.unhidden),
        })
    }

    /// The group an instrument is listed under: the user's override, the curated row, then
    /// the plugin's own metadata. Cheap enough to run per row per frame.
    pub(crate) fn category_of(&self, plugin: &AnyPluginInfo) -> PluginCategory {
        let key = plugin.key();
        resolve(
            self.lookup(|k| self.overrides.get(k), &key).copied(),
            self.lookup(|k| self.curated.get(k), &key).copied(),
            metadata_category(plugin),
        )
    }
}

/// The keys among `texts`; a hand-edited settings file may hold junk, which is dropped.
pub(crate) fn parse_keys<S: AsRef<str>>(texts: impl IntoIterator<Item = S>) -> HashSet<PluginKey> {
    texts
        .into_iter()
        .filter_map(|t| PluginKey::parse(t.as_ref()))
        .collect()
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
        AnyPluginInfo::Clap(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: id.into(),
            name: id.into(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        }))
    }

    fn surge_vst3(sub_categories: &str) -> AnyPluginInfo {
        AnyPluginInfo::Vst3(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
            class_id: SURGE_VST3,
            name: "Surge XT".into(),
            is_instrument: true,
            sub_categories: sub_categories.into(),
        }))
    }

    #[test]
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
    fn a_vst3_face_finds_its_clap_row_with_the_clap_not_installed() {
        let prefs = prefs();
        // Its own metadata would only say "Other synths".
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
    fn the_override_layer_beats_the_curated_row_through_the_alias_too() {
        let mut prefs = prefs();
        prefs
            .overrides
            .insert(PluginKey::Clap(SURGE_CLAP.into()), PluginCategory::Modular);
        assert_eq!(prefs.category_of(&surge_vst3("")), PluginCategory::Modular);
    }

    #[test]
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
