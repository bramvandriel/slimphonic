//! The plugin-format registry: one `FormatSpec` per format this host loads, holding the facts
//! and functions the format-neutral code differs on (the key syntax, the scan, the files the
//! Browser and the probe child open, the catalogue's install shape), and `ScannedPlugin`, what
//! a format's scanned plugin answers. `PluginKey`, the scan, the Browser, the catalogue
//! (`web_catalog/format.rs`), the probe child and the wrapper's facts line read these instead of
//! naming a format. A new format brings a `PluginFormat` variant, its `FormatSpec` here, a
//! `ScannedPlugin` impl in its host module and its arms in `plugin_source.rs`.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::plugin_key::PluginKey;
use crate::plugin_library::ScanSafety;
use crate::plugin_source::PluginSource;
use crate::web_catalog::manifest::Entry;
use crate::{clap_host, ladspa, vst3_host};

/// Which format a plugin is. The catalogue's install records store it by variant name
/// ("Clap", "Vst3").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum PluginFormat {
    Ladspa,
    Clap,
    Vst3,
}

/// Every format, in scan order (the Browser lists the scan in this order) and in preference
/// order where one plugin comes in several (the catalogue installs, and the Browser lists,
/// the earliest).
pub(crate) static FORMATS: [&FormatSpec; 3] = [&LADSPA, &CLAP, &VST3];

/// What the format-neutral code needs to know about one format.
pub(crate) struct FormatSpec {
    pub format: PluginFormat,
    /// The facts line's and the inspector's name for it.
    pub label: &'static str,
    /// `PluginKey`'s prefix: `<key_prefix>:<id>`.
    pub key_prefix: &'static str,
    /// A key's id in its one canonical spelling, or `None` when the text is not one (settings
    /// and the manifest are untrusted).
    pub canonical_key_id: fn(&str) -> Option<String>,
    /// The folders the scan reads, in order.
    pub scan_roots: fn() -> Vec<PathBuf>,
    /// Every plugin under `scan_roots`.
    pub scan: fn(&ScanSafety) -> Vec<AnyPluginInfo>,
    /// Every plugin one library file holds.
    pub plugins_in_file: fn(&Path) -> Result<Vec<AnyPluginInfo>, String>,
    /// The file extensions the Browser's "Browse for more" lists as this format's plugins.
    pub browse_extensions: &'static [&'static str],
    /// The binary inside a bundle directory (`plugin_library::bundle_binaries`); `None` for a
    /// format without bundles.
    pub bundle_binary_extension: Option<&'static str>,
    /// The facts hover's note on what the format does not tell the host.
    pub facts_note: Option<&'static str>,
    /// The plugin has a GUI of its own that can move its parameters, so the param poll reads
    /// them back.
    pub has_own_gui: bool,
    /// How the Web tab's catalogue installs this format; `None` when it lists none.
    pub catalogue: Option<CatalogueSpec>,
}

/// One catalogue entry's side of a format: its plugins' ids and its archive globs.
pub(crate) struct EntryFormat<'a> {
    pub ids: &'a [String],
    pub globs: &'a [String],
}

/// A library staged for the probe: its path and whether it is a directory.
pub(crate) type StagedLibrary = Result<(PathBuf, bool), String>;

pub(crate) struct CatalogueSpec {
    /// The entry's ids and globs for this format, `None` when it lists the format not at all.
    pub in_entry: for<'a> fn(&'a Entry) -> Option<EntryFormat<'a>>,
    /// The folder installs go to.
    pub target_dir: fn() -> Result<PathBuf, String>,
    /// Has this process opened the library file?
    pub is_loaded: fn(&Path) -> bool,
    /// The extensions the probe child loads as this format.
    pub probe_extensions: &'static [&'static str],
    /// The library files the probe checks for an extracted hit (a file or a directory).
    pub probe_libraries: fn(&Path, bool) -> Result<Vec<PathBuf>, String>,
    /// A vendor data folder's bare `.so` copied into this format's installed shape, named
    /// `product`, in `stage_dir`: the staged path and whether it is a directory.
    pub stage_library: fn(&Path, &OsStr, &Path) -> StagedLibrary,
}

impl PluginFormat {
    /// The format's entry in `FORMATS`.
    pub(crate) fn spec(self) -> &'static FormatSpec {
        match self {
            PluginFormat::Ladspa => &LADSPA,
            PluginFormat::Clap => &CLAP,
            PluginFormat::Vst3 => &VST3,
        }
    }

    /// The formats the catalogue installs, in preference order.
    pub(crate) fn catalogue_formats() -> impl Iterator<Item = PluginFormat> {
        FORMATS
            .iter()
            .filter(|s| s.catalogue.is_some())
            .map(|s| s.format)
    }

    /// Where it sits in `FORMATS`: a lower rank is preferred.
    pub(crate) fn rank(self) -> usize {
        FORMATS
            .iter()
            .position(|s| s.format == self)
            .unwrap_or(usize::MAX)
    }

    /// The format the Browser's "Browse for more" lists `path` as, by extension.
    pub(crate) fn for_browse_file(path: &Path) -> Option<PluginFormat> {
        let ext = path.extension()?.to_str()?;
        FORMATS
            .iter()
            .find(|s| {
                s.browse_extensions
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(ext))
            })
            .map(|s| s.format)
    }
}

/// Every plugin of every format: the one scan chain (start-up and
/// `SlimphonicApp::rescan_plugins` both use it).
pub(crate) fn scan_all_plugins(safety: &ScanSafety) -> Vec<AnyPluginInfo> {
    FORMATS.iter().flat_map(|s| (s.scan)(safety)).collect()
}

/// What identifies a plugin inside its library file, borrowed from the scan.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum InFileId<'a> {
    Index(u64),
    Text(&'a str),
    Bytes(&'a [u8]),
}

/// A plugin a format's scan found: what the Browser, the keys, the catalogue and the probe
/// child ask of it.
pub(crate) trait ScannedPlugin: Send + Sync + 'static {
    fn format(&self) -> PluginFormat;
    /// The library file the plugin loads from.
    fn path(&self) -> &Path;
    /// With `format` and `path`: the Browser's identity of this plugin across scans.
    fn in_file_id(&self) -> InFileId<'_>;
    /// The id its `PluginKey` names it by.
    fn key_id(&self) -> Cow<'_, str>;
    fn name(&self) -> &str;
    fn vendor(&self) -> &str {
        ""
    }
    fn version(&self) -> &str {
        ""
    }
    /// An instrument (droppable on a track) rather than an effect.
    fn is_instrument(&self) -> bool;
    /// One of Slimphonic's own bundled plugins ("Slim <Name>"), known by where its binary is.
    fn is_bundled(&self) -> bool {
        false
    }
    /// Which plugin this is, as a loaded slot names it.
    fn source(&self) -> PluginSource;
    /// The Browser row's hover.
    fn hover_text(&self) -> String;
    /// CLAP-style feature strings, for the instrument categories and the probe.
    fn features(&self) -> &[String] {
        &[]
    }
    /// VST3-style `|`-separated sub-categories, for the instrument categories and the probe.
    fn sub_categories(&self) -> Option<&str> {
        None
    }
    /// The Effects tab's group (one of `clap_host::CATEGORY_GROUPS`).
    fn effect_group(&self) -> &'static str {
        "Other"
    }
}

/// A discovered plugin of any format, so the Browser and the drop logic treat them alike.
#[derive(Clone)]
pub(crate) struct AnyPluginInfo(Arc<dyn ScannedPlugin>);

impl AnyPluginInfo {
    pub(crate) fn new(info: impl ScannedPlugin) -> Self {
        AnyPluginInfo(Arc::new(info))
    }

    pub(crate) fn from_arc<T: ScannedPlugin>(info: Arc<T>) -> Self {
        AnyPluginInfo(info)
    }

    pub(crate) fn key(&self) -> PluginKey {
        PluginKey::new(self.format(), self.key_id())
    }
}

impl std::ops::Deref for AnyPluginInfo {
    type Target = dyn ScannedPlugin;
    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

/// Identity by format, path and in-file id, so the Browser's selection highlight survives
/// fresh scans.
impl PartialEq for AnyPluginInfo {
    fn eq(&self, other: &Self) -> bool {
        self.format() == other.format()
            && self.path() == other.path()
            && self.in_file_id() == other.in_file_id()
    }
}

/// Hashes the same identity `eq` compares.
impl Hash for AnyPluginInfo {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.format(), self.path(), self.in_file_id()).hash(state);
    }
}

fn scanned<T: ScannedPlugin>(plugins: Vec<T>) -> Vec<AnyPluginInfo> {
    plugins.into_iter().map(AnyPluginInfo::new).collect()
}

/// ".clap, .vst3 or .so": a list of extensions in prose.
pub(crate) fn extensions_in_prose(extensions: &[&str]) -> String {
    let dotted: Vec<String> = extensions.iter().map(|e| format!(".{e}")).collect();
    match dotted.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    }
}

// ---- LADSPA ----------------------------------------------------------------------------

static LADSPA: FormatSpec = FormatSpec {
    format: PluginFormat::Ladspa,
    label: "LADSPA",
    key_prefix: "ladspa",
    canonical_key_id: ladspa_key_id,
    scan_roots: ladspa::search_paths,
    scan: |_| scanned(ladspa::scan_plugins()),
    plugins_in_file: |path| Ok(scanned(ladspa::plugins_in_file(path))),
    browse_extensions: &["so"],
    bundle_binary_extension: None,
    facts_note: None,
    has_own_gui: false,
    catalogue: None,
};

/// The registered `UniqueID`, in decimal.
fn ladspa_key_id(text: &str) -> Option<String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok().map(|id| id.to_string())
}

// ---- CLAP ------------------------------------------------------------------------------

static CLAP: FormatSpec = FormatSpec {
    format: PluginFormat::Clap,
    label: "CLAP",
    key_prefix: "clap",
    canonical_key_id: clap_key_id,
    scan_roots: clap_host::scan_roots,
    scan: |safety| scanned(clap_host::scan_plugins_safely(safety)),
    plugins_in_file: |path| clap_host::plugins_in_file(path).map(scanned),
    browse_extensions: &["clap"],
    bundle_binary_extension: Some("clap"),
    facts_note: None,
    has_own_gui: true,
    catalogue: Some(CatalogueSpec {
        in_entry: |entry| {
            entry.formats.clap.as_ref().map(|c| EntryFormat {
                ids: &c.plugin_ids,
                globs: &c.paths,
            })
        },
        target_dir: crate::web_catalog::format::clap_target_dir,
        is_loaded: clap_host::is_loaded,
        probe_extensions: &["clap"],
        probe_libraries: clap_probe_libraries,
        stage_library: crate::web_catalog::install::stage_clap_file,
    }),
};

/// Longest CLAP id a key accepts; a hand-edited settings file or manifest is untrusted.
const MAX_CLAP_ID: usize = 256;

fn clap_key_id(text: &str) -> Option<String> {
    (!text.is_empty() && text.len() <= MAX_CLAP_ID && !text.chars().any(char::is_control))
        .then(|| text.to_string())
}

/// A `.clap` file, or every `.clap` inside a bundle directory.
fn clap_probe_libraries(from: &Path, is_dir: bool) -> Result<Vec<PathBuf>, String> {
    if !is_dir {
        return Ok(vec![from.to_path_buf()]);
    }
    let inside = crate::plugin_library::bundle_binaries(from, "clap");
    if inside.is_empty() {
        return Err("no .clap file inside the folder".into());
    }
    Ok(inside)
}

// ---- VST3 ------------------------------------------------------------------------------

static VST3: FormatSpec = FormatSpec {
    format: PluginFormat::Vst3,
    label: "VST3",
    key_prefix: "vst3",
    canonical_key_id: vst3_key_id,
    scan_roots: vst3_host::scan_roots,
    scan: |safety| scanned(vst3_host::scan_plugins_safely(safety)),
    plugins_in_file: |path| vst3_host::plugins_in_file(&vst3_binary(path)?).map(scanned),
    browse_extensions: &[],
    bundle_binary_extension: Some("so"),
    facts_note: Some("VST3 reports no version to the host."),
    has_own_gui: true,
    catalogue: Some(CatalogueSpec {
        in_entry: |entry| {
            entry.formats.vst3.as_ref().map(|v| EntryFormat {
                ids: &v.class_ids,
                globs: &v.bundles,
            })
        },
        target_dir: crate::web_catalog::format::vst3_target_dir,
        is_loaded: vst3_host::is_loaded,
        probe_extensions: &["vst3", "so"],
        probe_libraries: |from, is_dir| {
            if is_dir {
                Ok(vec![from.to_path_buf()])
            } else {
                Err("a .vst3 must be a bundle folder".into())
            }
        },
        stage_library: crate::web_catalog::install::stage_vst3_bundle,
    }),
};

/// 32 lowercase hex digits of the class id.
fn vst3_key_id(text: &str) -> Option<String> {
    (text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| text.to_string())
}

/// A `.vst3` bundle directory's binary, or the `.so` itself.
fn vst3_binary(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    crate::plugin_library::bundle_binaries(path, "so")
        .into_iter()
        .next()
        .ok_or_else(|| format!("no .so in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_each_format_once_and_spec_finds_its_own_entry() {
        for spec in FORMATS {
            assert!(std::ptr::eq(spec.format.spec(), spec), "{}", spec.label);
            let same_prefix = FORMATS.iter().filter(|s| s.key_prefix == spec.key_prefix);
            assert_eq!(same_prefix.count(), 1, "{}", spec.key_prefix);
        }
    }

    #[test]
    fn the_catalogue_prefers_clap_to_vst3() {
        let formats: Vec<PluginFormat> = PluginFormat::catalogue_formats().collect();
        assert_eq!(formats, [PluginFormat::Clap, PluginFormat::Vst3]);
        assert!(PluginFormat::Clap.rank() < PluginFormat::Vst3.rank());
    }

    #[test]
    fn the_browser_opens_ladspa_and_clap_files_by_extension() {
        let format = |p: &str| PluginFormat::for_browse_file(Path::new(p));
        assert_eq!(format("/x/a.so"), Some(PluginFormat::Ladspa));
        assert_eq!(format("/x/a.CLAP"), Some(PluginFormat::Clap));
        assert_eq!(format("/x/a.vst3"), None);
        assert_eq!(format("/x/a"), None);
    }

    #[test]
    fn extensions_read_as_prose() {
        assert_eq!(extensions_in_prose(&["clap"]), ".clap");
        assert_eq!(
            extensions_in_prose(&["clap", "vst3", "so"]),
            ".clap, .vst3 or .so"
        );
    }
}
