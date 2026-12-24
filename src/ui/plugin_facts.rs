//! What a wrapper window tells about the plugin it hosts: format, version and licence on one
//! line, vendor and file path on hover. Resolved from the scan and the embedded catalogue,
//! never from the plugin itself, so it is cheap to compute per frame.

use std::path::PathBuf;

use eframe::egui;

use crate::plugin_format::PluginFormat;
use crate::plugin_key::PluginKey;
use crate::plugin_source::PluginSource;
use crate::texts;
use crate::web_catalog::manifest::{Catalog, Entry};
use crate::AnyPluginInfo;

/// Every plugin id under this prefix ships with Slimphonic, its plugins dual-licensed.
const BUNDLED_ID_PREFIX: &str = "com.slimphonic.";
const BUNDLED_LICENCE: &str = "MIT OR Apache-2.0";

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct PluginFacts {
    /// The plugin's own name (descriptor or catalogue), first on the line.
    pub name: Option<String>,
    pub format: &'static str,
    pub version: Option<String>,
    pub licence: Option<String>,
    pub vendor: Option<String>,
    pub path: PathBuf,
    /// The format's `FormatSpec::facts_note`, for the hover.
    pub note: Option<&'static str>,
    /// The plugin's reported latency, which the wrapper fills from the loaded instance.
    pub latency_ms: Option<f32>,
    /// The plugin's host callbacks per second (flush, callback, rescan, restart, process),
    /// `None` while there are none (`PluginReadouts::host_calls`).
    pub host_calls: Option<[u32; 5]>,
    /// The patch's polyphony (`voice_info_readout`); `None` without `clap.voice-info`.
    pub voices: Option<(String, String)>,
    /// The Generic tab's "Keep on one core", which the wrapper fills; `None` hides it.
    pub one_core: Option<crate::app_tracks::OneCore>,
    /// The Generic tab's "Crash protection (sandbox)": whether this instance runs in a host
    /// child; `None` hides the row (bundled and LADSPA plugins).
    pub sandboxed: Option<bool>,
    /// The Generic tab's "Load preset file...": the plugin takes a file handed to it, and is
    /// not one of ours (which have a preset bar); the wrapper fills it.
    pub loads_files: bool,
    /// The Web catalogue entry that lists this plugin, for a missing plugin's Install.
    pub catalogue_id: Option<String>,
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

/// The catalogue entry listing `key` under its format.
fn catalogue_entry<'a>(catalog: &'a Catalog, key: &PluginKey) -> Option<&'a Entry> {
    let in_entry = key.format.spec().catalogue.as_ref()?.in_entry;
    catalog.plugins.iter().find(|e| {
        in_entry(e).is_some_and(|f| f.ids.iter().any(|id| id.eq_ignore_ascii_case(&key.id)))
    })
}

/// The `catalog_id` of the catalogue entry that lists `source`'s plugin id, if any.
pub(crate) fn catalogue_id_of(catalog: &Catalog, source: &PluginSource) -> Option<String> {
    let key = source.key()?;
    catalogue_entry(catalog, &key).map(|e| e.catalog_id.clone())
}

/// The entry Install is offered for: the one that lists `source`, unless the catalogue installs
/// it in another format.
pub(crate) fn installable_id_of(catalog: &Catalog, source: &PluginSource) -> Option<String> {
    let id = catalogue_id_of(catalog, source)?;
    let installs = catalog.entry(&id).and_then(PluginFormat::chosen_for);
    installs.is_none_or(|f| f == source.format()).then_some(id)
}

/// The facts of the loaded plugin `source`: what the scan knows of it (a VST3 scan keeps no
/// vendor or version), else what its catalogue entry says.
pub(crate) fn plugin_facts(
    source: &PluginSource,
    plugins: &[AnyPluginInfo],
    catalog: &Catalog,
) -> PluginFacts {
    let spec = source.format().spec();
    let key = source.key();
    let scanned = key.as_ref().and_then(|key| {
        plugins
            .iter()
            .filter(|p| p.format() == key.format && p.key_id() == key.id)
            // The same id can sit in two files: prefer the one that was loaded.
            .min_by_key(|p| p.path() != source.path())
    });
    let entry = key.as_ref().and_then(|key| catalogue_entry(catalog, key));
    let licence = if key
        .as_ref()
        .is_some_and(|k| k.id.starts_with(BUNDLED_ID_PREFIX))
    {
        Some(BUNDLED_LICENCE.to_string())
    } else {
        entry.and_then(|e| non_empty(&e.license.spdx))
    };
    let scanned_or_entry = |of_scan: fn(&AnyPluginInfo) -> &str, of_entry: fn(&Entry) -> &str| {
        scanned
            .and_then(|p| non_empty(of_scan(p)))
            .or_else(|| entry.and_then(|e| non_empty(of_entry(e))))
    };
    PluginFacts {
        name: scanned_or_entry(|p| p.display_name(), |e| &e.name),
        format: spec.label,
        version: scanned.and_then(|p| non_empty(p.version())),
        licence,
        vendor: scanned_or_entry(|p| p.vendor(), |e| &e.vendor),
        path: source.path().to_path_buf(),
        note: spec.facts_note,
        latency_ms: None,
        host_calls: None,
        voices: None,
        one_core: None,
        sandboxed: None,
        loads_files: false,
        catalogue_id: installable_id_of(catalog, source),
    }
}

/// `plugin_facts`, worked out once per `revision` of the web catalogue (which moves with
/// every scan and install) for each loaded plugin, not once per frame per open editor: the
/// lookup walks the whole scan and the catalogue.
pub(crate) fn plugin_facts_memo(
    ctx: &egui::Context,
    revision: u64,
    source: &PluginSource,
    plugins: &[AnyPluginInfo],
    catalog: &Catalog,
) -> PluginFacts {
    let id = egui::Id::new(("plugin_facts", source.path(), source.key()));
    let cached = ctx.data(|d| d.get_temp::<(u64, PluginFacts)>(id));
    if let Some((_, facts)) = cached.filter(|(at, _)| *at == revision) {
        return facts;
    }
    #[cfg(test)]
    FACTS_BUILDS.with(|n| n.set(n.get() + 1));
    let facts = plugin_facts(source, plugins, catalog);
    ctx.data_mut(|d| d.insert_temp(id, (revision, facts.clone())));
    facts
}

// Where a lookup is counted: the tests assert it runs once, not per frame.
#[cfg(test)]
thread_local! {
    pub(crate) static FACTS_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A latency as the app writes it: one decimal, "0 ms" for none.
pub(crate) fn latency_text(ms: f32) -> String {
    if ms > 0.0 {
        format!("{ms:.1} ms")
    } else {
        "0 ms".to_string()
    }
}

/// `clap.voice-info` as `(label, tooltip)`: a static "voices N/M" (never a live count), "N voices"
/// when equal, the capacity alone for a count outside the spec's `1..=capacity`.
pub(crate) fn voice_info_readout(info: &clap_abi::ClapVoiceInfo) -> Option<(String, String)> {
    let (count, capacity) = (info.voice_count, info.voice_capacity);
    let plural = |n: u32| if n == 1 { "voice" } else { "voices" };
    if (1..=capacity).contains(&count) {
        let label = if count == capacity {
            format!("{count} {}", plural(count))
        } else {
            format!("voices {count}/{capacity}")
        };
        let tooltip = texts::fill(
            "plugin_facts.polyphony",
            &[
                ("count", &count),
                ("capacity", &capacity),
                ("voices", &plural(capacity)),
            ],
        );
        Some((label, tooltip))
    } else if capacity > 0 {
        Some((
            format!("{capacity} {}", plural(capacity)),
            texts::fill(
                "plugin_facts.polyphony_capacity",
                &[("capacity", &capacity), ("voices", &plural(capacity))],
            ),
        ))
    } else {
        None
    }
}

impl PluginFacts {
    /// These facts with the latency of `samples` at `sample_rate`.
    pub(crate) fn with_latency(mut self, samples: u32, sample_rate: u32) -> Self {
        self.latency_ms = Some(samples as f32 * 1000.0 / sample_rate.max(1) as f32);
        self
    }

    /// These facts with the plugin's host-call rates of the last second.
    pub(crate) fn with_host_calls(mut self, rates: Option<[u32; 5]>) -> Self {
        self.host_calls = rates;
        self
    }

    /// These facts with the polyphony `info` reports.
    pub(crate) fn with_voices(mut self, info: Option<clap_abi::ClapVoiceInfo>) -> Self {
        self.voices = info.and_then(|info| voice_info_readout(&info));
        self
    }

    /// These facts with the plugin's "Keep on one core" state.
    pub(crate) fn with_one_core(mut self, one_core: Option<crate::app_tracks::OneCore>) -> Self {
        self.one_core = one_core;
        self
    }

    /// These facts with whether the plugin runs in a host child.
    pub(crate) fn with_sandboxed(mut self, sandboxed: Option<bool>) -> Self {
        self.sandboxed = sandboxed;
        self
    }

    /// These facts with whether the Generic tab offers "Load preset file...".
    pub(crate) fn with_file_loading(mut self, loads_files: bool) -> Self {
        self.loads_files = loads_files;
        self
    }

    /// "Surge XT · CLAP · 1.3.4 · GPL-3.0"; a missing piece is left out, never replaced by
    /// a dash.
    pub(crate) fn line(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        parts.extend(self.name.as_deref());
        parts.push(self.format);
        parts.extend(self.version.as_deref());
        parts.extend(self.licence.as_deref());
        let mut line = parts.join(" · ");
        if self.sandboxed == Some(true) {
            line.push_str(", sandboxed");
        }
        if let Some(ms) = self.latency_ms {
            line.push_str(&format!(", latency {}", latency_text(ms)));
        }
        if let Some((label, _)) = &self.voices {
            line.push_str(&format!(", {label}"));
        }
        if let Some([flush, callback, rescan, restart, process]) = self.host_calls {
            line.push_str(&format!(
                ", host calls/s: flush {flush}, callback {callback}, rescan {rescan}, \
                 restart {restart}, process {process}"
            ));
        }
        line
    }

    pub(crate) fn hover(&self) -> String {
        let mut lines = Vec::new();
        if let Some(vendor) = &self.vendor {
            lines.push(texts::fill("plugin_facts.vendor", &[("vendor", vendor)]));
        }
        lines.extend(self.note.map(str::to_string));
        if self.sandboxed == Some(true) {
            lines.push(texts::text("plugin_facts.sandboxed").to_string());
        }
        if self.host_calls.is_some() {
            lines.push(texts::text("plugin_facts.host_calls").to_string());
        }
        lines.extend(self.voices.as_ref().map(|(_, tooltip)| tooltip.clone()));
        lines.push(texts::fill(
            "plugin_facts.file",
            &[("path", &self.path.display())],
        ));
        lines.join("\n")
    }
}

/// The facts line, in the surrounding text colour, with its hover; `truncate` keeps it inside
/// a row with little room.
pub(crate) fn draw_facts_line(ui: &mut egui::Ui, facts: &PluginFacts) -> egui::Response {
    ui.add(egui::Label::new(facts.line()).truncate())
        .on_hover_text(facts.hover())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_safety::LoadWarnings;
    use std::sync::Arc;

    #[test]
    fn host_call_rates_show_on_the_line_only_when_there_are_any() {
        let facts = PluginFacts {
            format: "CLAP",
            ..PluginFacts::default()
        };
        assert_eq!(facts.line(), "CLAP");
        assert!(!facts.hover().contains("Host calls per second"));
        let busy = facts.with_host_calls(Some([0, 2, 0, 0, 0]));
        assert_eq!(
            busy.line(),
            "CLAP, host calls/s: flush 0, callback 2, rescan 0, restart 0, process 0"
        );
        assert!(busy.hover().contains("Host calls per second"));
    }

    #[test]
    fn the_voices_show_on_the_line_as_count_of_capacity_or_the_capacity_alone() {
        // (count, capacity, label): a count outside the spec's `1 <= count <= capacity`
        // shows the capacity alone.
        let cases = [
            (4, 8, Some("voices 4/8")),
            (16, 16, Some("16 voices")),
            (1, 1, Some("1 voice")),
            (1, 64, Some("voices 1/64")),
            (0, 16, Some("16 voices")),
            (9, 8, Some("8 voices")),
            (0, 0, None),
        ];
        let info = |count, capacity| clap_abi::ClapVoiceInfo {
            voice_count: count,
            voice_capacity: capacity,
            flags: 0,
        };
        for (count, capacity, label) in cases {
            let label = label.map(str::to_string);
            let got = voice_info_readout(&info(count, capacity)).map(|(label, _)| label);
            assert_eq!(got, label, "{count}/{capacity}");
        }
        let facts = PluginFacts {
            format: "CLAP",
            ..PluginFacts::default()
        };
        let with = facts.clone().with_voices(Some(info(4, 8)));
        assert_eq!(with.line(), "CLAP, voices 4/8");
        assert!(with.hover().contains("Polyphony"));
        assert_eq!(facts.with_voices(None).line(), "CLAP");
    }

    fn clap_info(id: &str, path: &str, version: &str, vendor: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            path: PathBuf::from(path),
            plugin_id: id.to_string(),
            name: id.to_string(),
            vendor: vendor.to_string(),
            description: String::new(),
            version: version.to_string(),
            features: Vec::new(),
        }))
    }

    fn catalog() -> crate::web_catalog::manifest::Validated<Catalog> {
        Catalog::embedded(&mut LoadWarnings::default())
    }

    fn clap_source(id: &str, path: &str) -> PluginSource {
        PluginSource::Clap {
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
        assert_eq!(f.licence.as_deref(), Some("MIT OR Apache-2.0"));
        assert_eq!(f.vendor.as_deref(), Some("Slimphonic"));
        assert_eq!(
            f.line(),
            "com.slimphonic.delay · CLAP · 0.9.2 · MIT OR Apache-2.0"
        );
    }

    #[test]
    // Linux only: the catalogue exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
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
    // Linux only: the catalogue exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_vst3_class_id_finds_its_catalogue_licence_but_no_version() {
        let hex = "abcdef019182faeb4447534244657864";
        let mut class_id = [0u8; 16];
        for (i, b) in class_id.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
        }
        let source = PluginSource::Vst3 {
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
        let ladspa = PluginSource::Ladspa {
            path: PathBuf::from("/l.so"),
            index: 0,
        };
        assert_eq!(plugin_facts(&ladspa, &[], &catalog()).line(), "LADSPA");
    }

    #[test]
    fn the_line_ends_with_the_latency_when_it_is_known() {
        let mut f = PluginFacts {
            format: "CLAP",
            version: Some("2.0".into()),
            ..PluginFacts::default()
        };
        assert_eq!(f.line(), "CLAP · 2.0", "unchanged without a latency");
        f = f.with_latency(512, 48_000);
        assert_eq!(f.line(), "CLAP · 2.0, latency 10.7 ms");
        f = f.with_latency(0, 48_000);
        assert_eq!(f.line(), "CLAP · 2.0, latency 0 ms");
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

    #[test]
    fn the_facts_of_a_loaded_plugin_are_looked_up_once_per_catalogue_revision() {
        let ctx = crate::fonts::context();
        let plugins: Vec<AnyPluginInfo> = (0..500)
            .map(|i| clap_info(&format!("org.p{i}"), &format!("/p{i}.clap"), "1", "V"))
            .collect();
        let source = clap_source("org.p499", "/p499.clap");
        let catalog = catalog();
        FACTS_BUILDS.with(|n| n.set(0));
        for _ in 0..30 {
            let facts = plugin_facts_memo(&ctx, 7, &source, &plugins, &catalog);
            assert_eq!(facts.version.as_deref(), Some("1"));
        }
        assert_eq!(FACTS_BUILDS.with(|n| n.get()), 1);
        plugin_facts_memo(&ctx, 8, &source, &plugins, &catalog);
        assert_eq!(
            FACTS_BUILDS.with(|n| n.get()),
            2,
            "a new revision looks again"
        );
    }
}
