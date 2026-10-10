//! What a wrapper window tells about the plugin it hosts: format, version and licence on one
//! weak line, vendor and file path on hover. Resolved from the scan and the embedded catalogue,
//! never from the plugin itself, so it is cheap to compute per frame.

use std::path::PathBuf;

use eframe::egui;

use crate::effects::EffectSource;
use crate::web_catalog::manifest::{Catalog, Entry};
use crate::AnyPluginInfo;

/// Every plugin id under this prefix ships with Slimphonic, which is MIT-licensed.
const BUNDLED_ID_PREFIX: &str = "com.slimphonic.";
const BUNDLED_LICENCE: &str = "MIT";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PluginFacts {
    /// The plugin's own name (descriptor or catalogue), first on the line.
    pub name: Option<String>,
    pub format: &'static str,
    pub version: Option<String>,
    pub licence: Option<String>,
    pub vendor: Option<String>,
    pub path: PathBuf,
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

fn class_id_hex(class_id: &[u8; 16]) -> String {
    class_id.iter().map(|b| format!("{b:02x}")).collect()
}

fn entry_for_clap<'a>(catalog: &'a Catalog, plugin_id: &str) -> Option<&'a Entry> {
    catalog.plugins.iter().find(|e| {
        e.formats
            .clap
            .as_ref()
            .is_some_and(|c| c.plugin_ids.iter().any(|id| id == plugin_id))
    })
}

fn entry_for_vst3<'a>(catalog: &'a Catalog, hex: &str) -> Option<&'a Entry> {
    catalog.plugins.iter().find(|e| {
        e.formats
            .vst3
            .as_ref()
            .is_some_and(|v| v.class_ids.iter().any(|id| id.eq_ignore_ascii_case(hex)))
    })
}

/// The facts of the loaded plugin `source`. The VST3 scan keeps only a class name, so a VST3
/// plugin has no version and takes its vendor from the catalogue entry, if it has one.
pub(crate) fn plugin_facts(
    source: &EffectSource,
    plugins: &[AnyPluginInfo],
    catalog: &Catalog,
) -> PluginFacts {
    match source {
        EffectSource::Clap { path, plugin_id } => {
            let scanned = plugins
                .iter()
                .filter_map(|p| match p {
                    AnyPluginInfo::Clap(info) if info.plugin_id == *plugin_id => Some(info),
                    _ => None,
                })
                // The same id can sit in two files: prefer the one that was loaded.
                .min_by_key(|info| info.path != *path);
            let licence = if plugin_id.starts_with(BUNDLED_ID_PREFIX) {
                Some(BUNDLED_LICENCE.to_string())
            } else {
                entry_for_clap(catalog, plugin_id).and_then(|e| non_empty(&e.license.spdx))
            };
            PluginFacts {
                name: scanned.and_then(|i| non_empty(&i.name)),
                format: "CLAP",
                version: scanned.and_then(|i| non_empty(&i.version)),
                licence,
                vendor: scanned.and_then(|i| non_empty(&i.vendor)),
                path: path.clone(),
            }
        }
        EffectSource::Vst3 { so_path, class_id } => {
            let entry = entry_for_vst3(catalog, &class_id_hex(class_id));
            PluginFacts {
                name: entry.and_then(|e| non_empty(&e.name)),
                format: "VST3",
                version: None,
                licence: entry.and_then(|e| non_empty(&e.license.spdx)),
                vendor: entry.and_then(|e| non_empty(&e.vendor)),
                path: so_path.clone(),
            }
        }
        EffectSource::Ladspa { path, .. } => PluginFacts {
            format: "LADSPA",
            path: path.clone(),
            ..PluginFacts::default()
        },
    }
}

impl PluginFacts {
    /// "Surge XT · CLAP · 1.3.4 · GPL-3.0"; a missing piece is left out, never replaced by
    /// a dash.
    pub(crate) fn line(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        parts.extend(self.name.as_deref());
        parts.push(self.format);
        parts.extend(self.version.as_deref());
        parts.extend(self.licence.as_deref());
        parts.join(" · ")
    }

    pub(crate) fn hover(&self) -> String {
        let mut lines = Vec::new();
        if let Some(vendor) = &self.vendor {
            lines.push(format!("Vendor: {vendor}"));
        }
        if self.format == "VST3" {
            lines.push("VST3 reports no version to the host.".to_string());
        }
        lines.push(format!("File: {}", self.path.display()));
        lines.join("\n")
    }
}

/// The weak facts line with its hover; `truncate` keeps it inside a row with little room.
pub(crate) fn draw_facts_line(ui: &mut egui::Ui, facts: &PluginFacts) -> egui::Response {
    ui.add(
        egui::Label::new(egui::RichText::new(facts.line()).weak())
            .truncate()
            .selectable(false),
    )
    .on_hover_text(facts.hover())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_safety::LoadWarnings;
    use std::sync::Arc;

    fn clap_info(id: &str, path: &str, version: &str, vendor: &str) -> AnyPluginInfo {
        AnyPluginInfo::Clap(Arc::new(crate::clap_host::ClapPluginInfo {
            path: PathBuf::from(path),
            plugin_id: id.to_string(),
            name: id.to_string(),
            vendor: vendor.to_string(),
            description: String::new(),
            version: version.to_string(),
            url: String::new(),
            manual_url: String::new(),
            support_url: String::new(),
            features: Vec::new(),
        }))
    }

    fn catalog() -> crate::web_catalog::manifest::Validated<Catalog> {
        Catalog::embedded(&mut LoadWarnings::default())
    }

    fn clap_source(id: &str, path: &str) -> EffectSource {
        EffectSource::Clap {
            path: PathBuf::from(path),
            plugin_id: id.to_string(),
        }
    }

    #[test]
    fn a_bundled_clap_is_mit_with_its_descriptors_version() {
        let plugins = [clap_info(
            "com.slimphonic.delay",
            "/p/d.clap",
            "0.9.2",
            "Slimphonic",
        )];
        let source = clap_source("com.slimphonic.delay", "/p/d.clap");
        let f = plugin_facts(&source, &plugins, &catalog());
        assert_eq!(f.format, "CLAP");
        assert_eq!(f.version.as_deref(), Some("0.9.2"));
        assert_eq!(f.licence.as_deref(), Some("MIT"));
        assert_eq!(f.vendor.as_deref(), Some("Slimphonic"));
        assert_eq!(f.line(), "com.slimphonic.delay · CLAP · 0.9.2 · MIT");
    }

    #[test]
    fn a_catalogue_clap_takes_its_licence_from_the_catalogue() {
        let plugins = [clap_info(
            "com.digital-suburban.dexed",
            "/p/Dexed.clap",
            "1.3.4",
            "DSP",
        )];
        let source = clap_source("com.digital-suburban.dexed", "/p/Dexed.clap");
        let f = plugin_facts(&source, &plugins, &catalog());
        assert_eq!(
            f.line(),
            "com.digital-suburban.dexed · CLAP · 1.3.4 · GPL-3.0"
        );
        assert!(f.hover().contains("/p/Dexed.clap") && f.hover().contains("DSP"));
    }

    #[test]
    fn the_loaded_file_wins_when_an_id_is_scanned_twice() {
        let plugins = [
            clap_info("x.y", "/a.clap", "1", ""),
            clap_info("x.y", "/b.clap", "2", ""),
        ];
        let f = plugin_facts(&clap_source("x.y", "/b.clap"), &plugins, &catalog());
        assert_eq!(f.version.as_deref(), Some("2"));
    }

    #[test]
    fn a_vst3_class_id_finds_its_catalogue_licence_but_no_version() {
        let hex = "abcdef019182faeb4447534244657864";
        let mut class_id = [0u8; 16];
        for (i, b) in class_id.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
        }
        let source = EffectSource::Vst3 {
            so_path: PathBuf::from("/p/Dexed.vst3/x.so"),
            class_id,
        };
        let f = plugin_facts(&source, &[], &catalog());
        assert_eq!(f.line(), "Dexed · VST3 · GPL-3.0");
        assert!(f.hover().contains("no version"));
    }

    #[test]
    fn an_unknown_plugin_is_just_its_format() {
        let f = plugin_facts(&clap_source("nobody.knows", "/q.clap"), &[], &catalog());
        assert_eq!(f.line(), "CLAP");
        let ladspa = EffectSource::Ladspa {
            path: PathBuf::from("/l.so"),
            index: 0,
        };
        assert_eq!(plugin_facts(&ladspa, &[], &catalog()).line(), "LADSPA");
    }

    #[test]
    fn the_line_leaves_out_what_is_missing() {
        let mut f = PluginFacts {
            format: "CLAP",
            version: Some("2.0".into()),
            ..PluginFacts::default()
        };
        assert_eq!(f.line(), "CLAP · 2.0");
        f.version = None;
        f.licence = Some("MIT".into());
        assert_eq!(f.line(), "CLAP · MIT");
    }
}
