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

use crate::platform::os::Os;
use crate::plugin_category::EffectGroup;
use crate::plugin_key::PluginKey;
use crate::plugin_library::{Rescan, ScanSafety};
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
pub(crate) fn current_formats() -> &'static [&'static FormatSpec] {
    formats(Os::CURRENT)
}

/// The folders a `$..._PATH` variable lists; a relative entry is skipped (it would depend on
/// the working directory).
pub(crate) fn listed_folders(value: Option<&OsStr>) -> Vec<PathBuf> {
    value
        .map(|v| {
            std::env::split_paths(v)
                .filter(|p| p.is_absolute())
                .collect()
        })
        .unwrap_or_default()
}

/// `folders` in their order, each once.
pub(crate) fn each_once(mut folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    folders.retain(|f| seen.insert(f.clone()));
    folders
}

/// The registry for one system. A table over `Os`, so both arms are tested on Linux.
pub(crate) fn formats(os: Os) -> &'static [&'static FormatSpec] {
    static WITH_LADSPA: [&FormatSpec; 3] = [&LADSPA, &CLAP, &VST3];
    static WITHOUT_LADSPA: [&FormatSpec; 2] = [&CLAP, &VST3];
    match os {
        Os::Linux => &WITH_LADSPA,
        // WINDOWS: LADSPA stays absent (decision 3).
        Os::Windows | Os::MacOs => &WITHOUT_LADSPA,
    }
}

/// The format whose key prefix is `prefix` on `os`, `None` for an unlisted one.
pub(crate) fn spec_for_prefix(os: Os, prefix: &str) -> Option<&'static FormatSpec> {
    formats(os).iter().copied().find(|s| s.key_prefix == prefix)
}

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
    pub scan: fn(&ScanSafety) -> PluginScan,
    /// Forgets the format's cached scan, so the next `scan` walks the disk again.
    pub invalidate_scan: fn(Rescan),
    /// `scan` over exactly these folders, uncached.
    #[cfg(test)]
    pub scan_dirs: fn(&[PathBuf], &ScanSafety) -> PluginScan,
    /// Every plugin one library file holds.
    pub plugins_in_file: fn(&Path) -> Result<Vec<AnyPluginInfo>, String>,
    /// The binary inside a bundle directory (`plugin_library::bundle_binaries`); `None` for a
    /// format without bundles.
    pub bundle_binary_extension: Option<fn(Os) -> Option<&'static str>>,
    /// The facts hover's note on what the format does not tell the host.
    pub facts_note: Option<&'static str>,
    /// The plugin has a GUI of its own that can move its parameters, so the param poll reads
    /// them back.
    pub has_own_gui: bool,
    /// How the web catalogue's catalogue installs this format; `None` when it lists none.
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
    /// The format's entry in `formats`.
    pub(crate) fn spec(self) -> &'static FormatSpec {
        match self {
            PluginFormat::Ladspa => &LADSPA,
            PluginFormat::Clap => &CLAP,
            PluginFormat::Vst3 => &VST3,
        }
    }

    /// The formats the catalogue installs, in preference order.
    pub(crate) fn catalogue_formats() -> impl Iterator<Item = PluginFormat> {
        current_formats()
            .iter()
            .filter(|s| s.catalogue.is_some())
            .map(|s| s.format)
    }

    /// Where it sits in `current_formats`: a lower rank is preferred.
    pub(crate) fn rank(self) -> usize {
        current_formats()
            .iter()
            .position(|s| s.format == self)
            .unwrap_or(usize::MAX)
    }
}

/// Every plugin of every format, and every library file that could not be loaded: the one
/// scan chain (start-up and `SlimphonicApp::rescan_plugins` both use it).
pub(crate) fn scan_all_plugins(safety: &ScanSafety) -> PluginScan {
    let mut all = PluginScan::default();
    for spec in current_formats() {
        let scan = (spec.scan)(safety);
        all.plugins.extend(scan.plugins);
        all.unloadable.extend(scan.unloadable);
    }
    all
}

/// What a scan found: the plugins, and the library files it could not list plugins from.
#[derive(Clone, Default)]
pub(crate) struct PluginScan {
    pub plugins: Vec<AnyPluginInfo>,
    pub unloadable: Vec<UnloadablePlugin>,
}

/// A library file in a format's scan folders that could not be loaded (no entry symbol, a
/// refused init, another architecture, a quarantined web install): the Browser lists it
/// greyed under "Hidden" with `reason` on hover. Whether it held instruments or effects is
/// unknown, so both tabs list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnloadablePlugin {
    pub format: PluginFormat,
    pub path: PathBuf,
    /// The row's name: the file's (a bundle's) name.
    pub name: String,
    pub reason: String,
}

impl UnloadablePlugin {
    pub(crate) fn new(format: PluginFormat, path: PathBuf, reason: String) -> Self {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        UnloadablePlugin {
            format,
            path,
            name,
            reason,
        }
    }

    /// The row's hover: the format, the path and why.
    pub(crate) fn hover_text(&self) -> String {
        format!(
            "{}\n{}",
            crate::texts::fill(
                "plugin_manager.unloadable",
                &[
                    ("format", &self.format.spec().label),
                    ("reason", &self.reason.trim_end_matches('.')),
                ],
            ),
            self.path.display()
        )
    }
}

fn scanned_libraries<T: ScannedPlugin>(
    format: PluginFormat,
    scan: crate::plugin_library::LibraryScan<T>,
) -> PluginScan {
    PluginScan {
        plugins: scanned(scan.plugins),
        unloadable: scan
            .failed
            .into_iter()
            .map(|f| UnloadablePlugin::new(format, f.path, f.reason))
            .collect(),
    }
}

/// What identifies a plugin inside its library file, borrowed from the scan.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum InFileId<'a> {
    Index(u64),
    Text(&'a str),
    Bytes(&'a [u8]),
}

/// What a scanned plugin is for: where the Browser lists it and which slot accepts it. A
/// MIDI effect (an arpeggiator, a chorder) is neither an instrument nor an audio effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostedKind {
    /// Droppable on a track as its instrument.
    Instrument,
    /// An audio effect, for an effect chain.
    Effect,
    /// Notes in, notes out: neither a track's instrument nor an audio chain's effect.
    MidiEffect,
}

impl HostedKind {
    /// Its name in the probe child's report, as the manifest spells kinds.
    pub(crate) fn label(self) -> &'static str {
        match self {
            HostedKind::Instrument => "instrument",
            HostedKind::Effect => "effect",
            HostedKind::MidiEffect => "midi-effect",
        }
    }

    pub(crate) fn from_label(label: &str) -> Option<HostedKind> {
        [Self::Instrument, Self::Effect, Self::MidiEffect]
            .into_iter()
            .find(|k| k.label() == label)
    }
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
    /// The name the plugin declares: what code finds it by.
    fn name(&self) -> &str;
    /// The name the app shows (`plugin_source::shown_name`): a bundled plugin without its
    /// "Slim " prefix.
    fn display_name(&self) -> &str {
        crate::plugin_source::shown_name(self.name(), self.is_bundled())
    }
    fn vendor(&self) -> &str {
        ""
    }
    fn version(&self) -> &str {
        ""
    }
    /// Instrument, audio effect or MIDI effect.
    fn kind(&self) -> HostedKind;
    /// One of Slimphonic's own bundled plugins ("Slim <Name>"), known by where its binary is.
    fn is_bundled(&self) -> bool {
        false
    }
    /// Which plugin this is, as a loaded slot names it.
    fn source(&self) -> PluginSource;
    /// The Browser row's hover, without the drag hint: the row adds the one for the kind it
    /// lists the plugin as (`PluginPrefs::kind_of`).
    fn hover_text(&self) -> String;
    /// CLAP-style feature strings, for the instrument categories and the probe.
    fn features(&self) -> &[String] {
        &[]
    }
    /// VST3-style `|`-separated sub-categories, for the instrument categories and the probe.
    fn sub_categories(&self) -> Option<&str> {
        None
    }
    /// The Effects tab's group before the user's choice.
    fn effect_group(&self) -> EffectGroup {
        EffectGroup::Other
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
    scan: |safety| scanned_libraries(PluginFormat::Ladspa, ladspa::scan_libraries_cached(safety)),
    invalidate_scan: ladspa::invalidate_scan_cache,
    #[cfg(test)]
    scan_dirs: |roots, safety| {
        scanned_libraries(PluginFormat::Ladspa, ladspa::scan_libraries(roots, safety))
    },
    plugins_in_file: |path| ladspa::plugins_in_file(path).map(scanned),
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
    scan: |safety| scanned_libraries(PluginFormat::Clap, clap_host::scan_plugins_safely(safety)),
    invalidate_scan: clap_host::invalidate_scan_cache,
    #[cfg(test)]
    scan_dirs: |roots, safety| {
        let known = &mut crate::plugin_library::KnownLibraries::read(None);
        let scan = clap_host::scan_libraries(roots, safety, known);
        scanned_libraries(PluginFormat::Clap, scan)
    },
    plugins_in_file: |path| clap_host::plugins_in_file(path).map(scanned),
    bundle_binary_extension: Some(|_| Some("clap")),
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
    scan: |safety| scanned_libraries(PluginFormat::Vst3, vst3_host::scan_plugins_safely(safety)),
    invalidate_scan: vst3_host::invalidate_scan_cache,
    #[cfg(test)]
    scan_dirs: |roots, safety| {
        let known = &mut crate::plugin_library::KnownLibraries::read(None);
        let scan = vst3_host::scan_libraries(roots, safety, known);
        scanned_libraries(PluginFormat::Vst3, scan)
    },
    plugins_in_file: |path| vst3_host::plugins_in_file(&vst3_binary(path)?).map(scanned),
    bundle_binary_extension: Some(|os| crate::plugin_library::bundle_binary(os).extension),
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
    crate::plugin_library::vst3_bundle_binaries(path)
        .into_iter()
        .next()
        .ok_or_else(|| format!("no binary in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_each_format_once_and_spec_finds_its_own_entry() {
        for spec in current_formats().iter().copied() {
            assert!(std::ptr::eq(spec.format.spec(), spec), "{}", spec.label);
            let same_prefix = current_formats()
                .iter()
                .filter(|s| s.key_prefix == spec.key_prefix);
            assert_eq!(same_prefix.count(), 1, "{}", spec.key_prefix);
        }
    }

    #[test]
    fn every_format_invalidates_its_own_scan_cache() {
        let mut invalidators: Vec<usize> = current_formats()
            .iter()
            .map(|s| s.invalidate_scan as usize)
            .collect();
        invalidators.sort_unstable();
        invalidators.dedup();
        assert_eq!(invalidators.len(), current_formats().len());
    }

    #[test]
    fn the_registry_lists_ladspa_on_linux_only() {
        let formats_of =
            |os| -> Vec<PluginFormat> { formats(os).iter().map(|s| s.format).collect() };
        assert_eq!(
            formats_of(Os::Linux),
            [PluginFormat::Ladspa, PluginFormat::Clap, PluginFormat::Vst3]
        );
        for os in [Os::Windows, Os::MacOs] {
            assert_eq!(formats_of(os), [PluginFormat::Clap, PluginFormat::Vst3]);
        }
    }

    #[test]
    fn a_ladspa_key_off_linux_is_an_error_naming_the_format() {
        let prefix = PluginFormat::Ladspa.spec().key_prefix;
        assert!(spec_for_prefix(Os::Linux, prefix).is_some());
        // The key stays unparsable, and the format keeps its name for the missing-input report.
        assert!(spec_for_prefix(Os::Windows, prefix).is_none());
        assert_eq!(PluginFormat::Ladspa.spec().label, "LADSPA");
    }

    #[test]
    fn the_catalogue_prefers_clap_to_vst3() {
        let formats: Vec<PluginFormat> = PluginFormat::catalogue_formats().collect();
        assert_eq!(formats, [PluginFormat::Clap, PluginFormat::Vst3]);
        assert!(PluginFormat::Clap.rank() < PluginFormat::Vst3.rank());
    }

    /// Every format's scan of one folder: a `.clap` that is no library, a `.so` without
    /// `ladspa_descriptor`, a `.vst3` bundle without a binary and a quarantined `.clap` are
    /// each listed once, by the format that owns the extension, with why; a good plugin
    /// beside them is not.
    #[test]
    // Linux only: LADSPA exists on Linux only (docs/windows-port.md, decision 3).
    #[cfg(target_os = "linux")]
    fn every_format_lists_the_files_it_could_not_load_with_why() {
        let root =
            std::env::temp_dir().join(format!("slimphonic_unloadable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Empty.vst3")).unwrap();
        let bundled = |dir: &str, file: &str| crate::plugin_library::bundled_clap(dir, file);
        std::fs::write(root.join("Broken.clap"), b"this is not an ELF file").unwrap();
        // A real shared library, but a CLAP one: no LADSPA entry point.
        std::fs::copy(
            bundled("slimphonic_gate", "gate.clap"),
            root.join("NotLadspa.so"),
        )
        .unwrap();
        std::fs::copy(
            bundled("slimphonic_delay", "delay.clap"),
            root.join("Delay.clap"),
        )
        .unwrap();
        std::fs::copy(
            bundled("slimphonic_limiter", "limiter.clap"),
            root.join("Crashed.clap"),
        )
        .unwrap();
        let skip = [root.join("Crashed.clap")];
        let safety = ScanSafety {
            skip: &skip,
            arm: ScanSafety::NONE.arm,
        };

        let mut plugins = Vec::new();
        let mut unloadable = Vec::new();
        for spec in current_formats() {
            let scan = (spec.scan_dirs)(std::slice::from_ref(&root), &safety);
            plugins.extend(scan.plugins);
            unloadable.extend(scan.unloadable);
        }
        let reason_of = |name: &str| -> (PluginFormat, String) {
            let found: Vec<&UnloadablePlugin> =
                unloadable.iter().filter(|u| u.name == name).collect();
            assert_eq!(found.len(), 1, "{name} once: {unloadable:?}");
            assert_eq!(found[0].path, root.join(name));
            (found[0].format, found[0].reason.clone())
        };
        let (format, reason) = reason_of("Broken.clap");
        assert_eq!(format, PluginFormat::Clap);
        assert!(!reason.is_empty());
        let (format, reason) = reason_of("NotLadspa.so");
        assert_eq!(format, PluginFormat::Ladspa);
        assert!(reason.contains("ladspa_descriptor"), "{reason}");
        let (format, reason) = reason_of("Empty.vst3");
        assert_eq!(format, PluginFormat::Vst3);
        assert!(reason.contains("no binary for this system"), "{reason}");
        let (format, reason) = reason_of("Crashed.clap");
        assert_eq!(format, PluginFormat::Clap);
        assert_eq!(reason, crate::plugin_library::QUARANTINED_REASON);
        assert_eq!(unloadable.len(), 4, "{unloadable:?}");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].path(), root.join("Delay.clap"));
        let _ = std::fs::remove_dir_all(&root);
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
