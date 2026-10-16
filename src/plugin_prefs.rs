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
    /// (`settings::PluginPrefsState`, kept in step with the file).
    user_hidden: HashSet<PluginKey>,
    unhidden: HashSet<PluginKey>,
    /// The catalogue's curated categories.
    curated: HashMap<PluginKey, PluginCategory>,
    /// The user's own category choices, stored under the key of the row they were made on.
    overrides: HashMap<PluginKey, PluginCategory>,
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
            ..Default::default()
        }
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
        settings::PluginPrefsState {
            hidden: sorted(&self.user_hidden, &self.unread.hidden),
            unhidden: sorted(&self.unhidden, &self.unread.unhidden),
            categories,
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

    /// The user's own category for this plugin, if they picked one.
    pub(crate) fn category_override(&self, plugin: &AnyPluginInfo) -> Option<PluginCategory> {
        self.lookup(|k| self.overrides.get(k), &plugin.key())
            .copied()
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
