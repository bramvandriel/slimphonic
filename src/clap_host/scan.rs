//! Plugin search paths, the scan and its descriptors.

use super::*;
use crate::platform::os::Os;
use crate::plugin_category::EffectGroup;
use crate::plugin_format::{
    each_once, listed_folders, HostedKind, InFileId, PluginFormat, ScannedPlugin,
};
use crate::plugin_library::{KnownLibraries, LibraryScan, Rescan, ScanCache, ScanSafety};
use crate::plugin_source::PluginSource;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// The bundled plugins' directories (their `.clap` binaries are committed
/// there, not installed in a system CLAP dir). The test probe is
/// deliberately not scanned.
fn bundled_plugin_dirs() -> Vec<PathBuf> {
    crate::plugin_library::BUNDLED
        .iter()
        .map(|plugin| crate::plugin_library::bundled_plugin_dir(plugin.dir))
        .collect()
}

/// Whether `path` is one of the bundled plugins' own binaries: it lies in
/// a bundled plugin's directory. By where it is, not what it calls itself,
/// so a third-party plugin named "Slim ..." (or with a `com.slimphonic.`
/// id) is never taken for one.
pub fn is_bundled_plugin_path(path: &std::path::Path) -> bool {
    bundled_plugin_dirs()
        .iter()
        .any(|dir| path.starts_with(dir))
}

/// Where installed CLAP plugins usually live, in scan order: the system dirs, the bundled
/// dirs, `$CLAP_PATH` (CLAP's `entry.h`: in addition to the default folders), then the user
/// folder; each folder once. Order matters: `scan_dirs` keeps the first copy of an id, and
/// our own plugins load from the bundled folders.
pub fn scan_roots() -> Vec<PathBuf> {
    let path_of = |name| std::env::var_os(name).map(PathBuf::from);
    roots_for(
        Os::CURRENT,
        std::env::var_os("CLAP_PATH").as_deref(),
        &UserDirs {
            home: path_of("HOME").as_deref(),
            common_program_files: path_of("COMMONPROGRAMFILES").as_deref(),
            local_app_data: path_of("LOCALAPPDATA").as_deref(),
        },
    )
}

/// The environment folders the per-OS tables are built from.
struct UserDirs<'a> {
    home: Option<&'a std::path::Path>,
    common_program_files: Option<&'a std::path::Path>,
    local_app_data: Option<&'a std::path::Path>,
}

/// The CLAP folders before the bundled ones and after them, per system (CLAP's `entry.h`).
/// The Windows folders are from memory: the Windows session confirms them.
fn system_roots(os: Os, dirs: &UserDirs) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let join = |base: Option<&std::path::Path>, rest: &str| base.map(|b| b.join(rest));
    match os {
        Os::Linux => (
            vec!["/usr/lib/clap".into(), "/usr/local/lib/clap".into()],
            dirs.home.map(|h| h.join(".clap")).into_iter().collect(),
        ),
        Os::Windows => (
            join(dirs.common_program_files, "CLAP")
                .into_iter()
                .collect(),
            join(dirs.local_app_data, "Programs\\Common\\CLAP")
                .into_iter()
                .collect(),
        ),
        Os::MacOs => (
            vec!["/Library/Audio/Plug-Ins/CLAP".into()],
            join(dirs.home, "Library/Audio/Plug-Ins/CLAP")
                .into_iter()
                .collect(),
        ),
    }
}

/// `scan_roots` with its environment passed in, so the rule is testable
/// without touching the process environment.
fn roots_for(os: Os, clap_path: Option<&std::ffi::OsStr>, dirs: &UserDirs) -> Vec<PathBuf> {
    let (system, user) = system_roots(os, dirs);
    let mut paths = system;
    paths.extend(bundled_plugin_dirs());
    paths.extend(listed_folders(clap_path));
    paths.extend(user);
    each_once(paths)
}

/// Enough about one plugin (one `.clap` file can bundle several) to list
/// it in the Plugins tab and, on drop, load it for real. Serialized for the saved scan only
/// (`plugin_library::KnownLibraries`), which no other build reads.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ClapPluginInfo {
    pub path: PathBuf,
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    /// The descriptor's text fields; empty when it left one null.
    pub description: String,
    pub version: String,
    /// The descriptor's whole null-terminated `features` list, in order.
    pub features: Vec<String>,
}

impl ClapPluginInfo {
    /// `features` contains "note-effect": a MIDI effect, even when it also lists "instrument"
    /// (a note effect may say both); else "instrument": droppable on a track, never on an
    /// effect chain; else an audio effect.
    pub fn kind(&self) -> HostedKind {
        let has = |feature: &str| self.features.iter().any(|f| f == feature);
        if has("note-effect") {
            HostedKind::MidiEffect
        } else if has("instrument") {
            HostedKind::Instrument
        } else {
            HostedKind::Effect
        }
    }

    /// Browser hover: name, vendor and version, what it does (the category
    /// features as words) and the descriptor's description. The row adds the drag hint for
    /// the kind it is listed as.
    pub fn hover_text(&self) -> String {
        let mut text = self.display_name().to_string();
        let who: Vec<&str> = [self.vendor.as_str(), self.version.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if !who.is_empty() {
            text.push_str(&format!("\n{}", who.join(" ")));
        }
        let kind = match self.kind() {
            HostedKind::Instrument => crate::texts::text("plugin_facts.clap_instrument"),
            HostedKind::Effect => crate::texts::text("plugin_facts.clap_effect"),
            HostedKind::MidiEffect => crate::texts::text("plugin_facts.clap_midi_effect"),
        };
        let categories: Vec<String> = self
            .features
            .iter()
            .filter(|f| is_category_feature(f))
            .map(|f| f.replace('-', " "))
            .collect();
        if categories.is_empty() {
            text.push_str(&format!("\n{kind}"));
        } else {
            text.push_str(&format!("\n{kind}: {}", categories.join(", ")));
        }
        if !self.description.is_empty() {
            text.push_str(&format!("\n{}", self.description));
        }
        text
    }

    /// The first feature that is a CLAP category (`CATEGORY_FEATURES`), if
    /// the plugin names one.
    pub fn category(&self) -> Option<&str> {
        self.features
            .iter()
            .map(String::as_str)
            .find(|f| is_category_feature(f))
    }
}

impl ScannedPlugin for ClapPluginInfo {
    fn format(&self) -> PluginFormat {
        PluginFormat::Clap
    }
    fn path(&self) -> &std::path::Path {
        &self.path
    }
    fn in_file_id(&self) -> InFileId<'_> {
        InFileId::Text(&self.plugin_id)
    }
    fn key_id(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.plugin_id)
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn vendor(&self) -> &str {
        &self.vendor
    }
    fn version(&self) -> &str {
        &self.version
    }
    fn kind(&self) -> HostedKind {
        ClapPluginInfo::kind(self)
    }
    fn is_bundled(&self) -> bool {
        is_bundled_plugin_path(&self.path)
    }
    fn source(&self) -> PluginSource {
        PluginSource::clap(&self.path, &self.plugin_id)
    }
    fn hover_text(&self) -> String {
        ClapPluginInfo::hover_text(self)
    }
    fn features(&self) -> &[String] {
        &self.features
    }
    fn effect_group(&self) -> EffectGroup {
        category_group_label(self.category())
    }
}

/// The category features of `plugin-features.h` (`CLAP_PLUGIN_FEATURE_*`
/// from "synthesizer" to "mastering", plus "analyzer"). The type features
/// (instrument, audio-effect, note-*) and the channel layouts (mono,
/// stereo, ...) say nothing about what a plugin does.
pub const CATEGORY_FEATURES: &[&str] = &[
    "analyzer",
    "synthesizer",
    "sampler",
    "drum",
    "drum-machine",
    "filter",
    "phaser",
    "equalizer",
    "de-esser",
    "phase-vocoder",
    "granular",
    "frequency-shifter",
    "pitch-shifter",
    "distortion",
    "transient-shaper",
    "compressor",
    "expander",
    "gate",
    "limiter",
    "flanger",
    "chorus",
    "delay",
    "reverb",
    "tremolo",
    "glitch",
    "utility",
    "pitch-correction",
    "restoration",
    "multi-effects",
    "mixing",
    "mastering",
];

/// Features seen in the wild that CLAP's header does not list but that say what a plugin
/// does (TAL-Vocoder declares "vocoder"). Accepted beside `CATEGORY_FEATURES`, which stays the
/// header's mirror.
const EXTRA_CATEGORY_FEATURES: &[&str] = &["vocoder"];

fn is_category_feature(feature: &str) -> bool {
    CATEGORY_FEATURES.contains(&feature) || EXTRA_CATEGORY_FEATURES.contains(&feature)
}

/// The Browser's Effects-tab group a category belongs to, so a dozen
/// features do not become a dozen one-plugin sections. Plugins without a
/// category are Other.
pub(crate) fn category_group_label(category: Option<&str>) -> EffectGroup {
    match category {
        Some("reverb") => EffectGroup::Reverb,
        Some("delay") => EffectGroup::Delay,
        Some("equalizer") | Some("filter") => EffectGroup::EqAndFilters,
        Some("compressor")
        | Some("expander")
        | Some("gate")
        | Some("limiter")
        | Some("transient-shaper") => EffectGroup::Dynamics,
        Some("distortion") | Some("glitch") => EffectGroup::Distortion,
        Some("chorus") | Some("flanger") | Some("phaser") | Some("tremolo") => {
            EffectGroup::Modulation
        }
        Some("pitch-shifter")
        | Some("frequency-shifter")
        | Some("phase-vocoder")
        | Some("granular") => EffectGroup::PitchAndTime,
        Some("vocoder") | Some("pitch-correction") | Some("de-esser") => EffectGroup::Vocal,
        Some("utility")
        | Some("analyzer")
        | Some("restoration")
        | Some("mixing")
        | Some("mastering")
        | Some("multi-effects") => EffectGroup::UtilityAndMixing,
        _ => EffectGroup::Other,
    }
}

/// Walks a null-terminated string array.
unsafe fn descriptor_features(features: *const *const c_char) -> Vec<String> {
    let mut out = Vec::new();
    if features.is_null() {
        return out;
    }
    let mut i = 0isize;
    loop {
        let entry = *features.offset(i);
        if entry.is_null() {
            return out;
        }
        out.push(c_str_to_string(entry));
        i += 1;
    }
}

/// Cached process-wide: many tests construct a `SlimphonicApp`, each of
/// which would otherwise rescan. Clearable, so a rescan sees new files.
static SCAN_CACHE: ScanCache<ClapPluginInfo> = ScanCache::new(Some("plugin-scan-clap.json"));

/// Every plugin under `scan_roots()`, cached until `invalidate_scan_cache`: what a test
/// that needs a real plugin looks through (the app scans through `scan_plugins_safely`).
#[cfg(test)]
pub fn scan_plugins() -> Vec<ClapPluginInfo> {
    scan_plugins_safely(&ScanSafety::NONE).plugins
}

/// `scan_plugins` under `safety`: its `skip` libraries not loaded (a quarantined file must
/// not be loaded again; it is listed as failed), its `arm` held around each load. A scan with
/// a skip list is never cached (`ScanCache`).
pub(crate) fn scan_plugins_safely(safety: &ScanSafety) -> LibraryScan<ClapPluginInfo> {
    SCAN_CACHE.get_or_scan_changed(safety, |known| scan_libraries(&scan_roots(), safety, known))
}

/// Forgets the cached scan, so the next `scan_plugins` walks the disk again.
pub(crate) fn invalidate_scan_cache(rescan: Rescan) {
    SCAN_CACHE.invalidate(rescan);
}

/// The `.clap` files under `dir` (`plugin_library::plugins_under`), plus the binaries inside
/// each `*.clap` bundle directory (`plugin_library::bundle_binaries`: Cardinal's
/// one `.clap` per plugin at the bundle root, or Firefly Synth 2's in
/// `Contents/x86_64-linux/`).
fn clap_files_in(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in crate::plugin_library::plugins_under(dir, "clap") {
        if path.is_dir() {
            files.extend(crate::plugin_library::bundle_binaries(&path, "clap"));
        } else {
            files.push(path);
        }
    }
    files
}

/// Walks exactly `roots` and their subfolders (no environment), opening what is not `known`.
/// An unloadable file is listed as failed with its reason. Deduped on the
/// spec-unique plugin id, first root wins (a bundled directory and
/// `~/.clap`, symlinked by `tools/install_clap_plugins.sh`, can list the
/// same plugin; a system copy hides a user copy).
pub(crate) fn scan_libraries(
    roots: &[PathBuf],
    safety: &ScanSafety,
    known: &mut KnownLibraries<ClapPluginInfo>,
) -> LibraryScan<ClapPluginInfo> {
    let mut scan = LibraryScan::default();
    for dir in roots {
        for path in clap_files_in(dir) {
            scan.record(&path, known.load(safety, &path, plugins_in_file));
        }
    }
    let mut seen_ids = std::collections::HashSet::new();
    scan.plugins
        .retain(|p| seen_ids.insert(p.plugin_id.clone()));
    scan.plugins
        .sort_by_key(|a| a.display_name().to_lowercase());
    scan
}

/// `scan_libraries`' plugins alone.
#[cfg(test)]
pub(crate) fn scan_dirs(roots: &[PathBuf], safety: &ScanSafety) -> Vec<ClapPluginInfo> {
    scan_libraries(roots, safety, &mut KnownLibraries::read(None)).plugins
}

/// Every plugin exported by one `.clap` file, or why it could not be
/// loaded (the dlopen/dlerror text, or what was wrong with the entry).
/// Goes through `open_library` (opened and entered once per process) and
/// leaves `entry.deinit()` to `deinit_entries`: a scan-scoped load that `dlclose`d
/// on return crashed intermittently inside Vital (see `LeakedLibrary`).
pub fn plugins_in_file(path: &std::path::Path) -> Result<Vec<ClapPluginInfo>, String> {
    if path.extension().and_then(|e| e.to_str()) != Some("clap") {
        return Err("not a .clap file".into());
    }
    let mut found = Vec::new();
    // The factory's calls, like the entry's, are serialized.
    let _entry = crate::plugin_library::lock_module_entry();
    let library = open_library(path).map_err(|e| e.message(None))?;
    let factory_ptr = library.factory;
    if factory_ptr.is_null() {
        return Ok(found);
    }
    unsafe {
        let factory = &*factory_ptr;
        let count = (factory.get_plugin_count)(factory_ptr);
        for i in 0..count {
            let desc_ptr = (factory.get_plugin_descriptor)(factory_ptr, i);
            if desc_ptr.is_null() {
                continue;
            }
            let desc = &*desc_ptr;
            found.push(ClapPluginInfo {
                path: path.to_path_buf(),
                plugin_id: c_str_to_string(desc.id),
                name: c_str_to_string(desc.name),
                vendor: c_str_to_string(desc.vendor),
                description: c_str_to_string(desc.description),
                version: c_str_to_string(desc.version),
                features: descriptor_features(desc.features),
            });
        }
    }
    Ok(found)
}

/// The test probe (`plugins/slimphonic_test_probe`) is a fixture, not a
/// product: it must never reach the Browser. The scan walks fixed
/// directories, so it stays out as long as none of them is the probe's.
#[cfg(test)]
mod test_probe_hidden_tests {
    use super::*;

    #[test]
    fn no_search_path_leads_to_the_test_probe_and_the_scan_never_lists_it() {
        for dir in scan_roots() {
            assert!(
                !dir.to_string_lossy().contains("test_probe"),
                "{} would list the test probe",
                dir.display()
            );
        }
        assert!(
            scan_plugins()
                .iter()
                .all(|p| p.plugin_id != "com.slimphonic.test-probe"),
            "the test probe is in the scan"
        );
        assert!(
            include_str!("../../tools/install_clap_plugins.sh")
                .contains("== slimphonic_test_probe ]] && continue"),
            "the install script would link the test probe into ~/.clap"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled(name: &str) -> ClapPluginInfo {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("{name} is not in the scan"))
    }

    #[test]
    fn the_bundled_zuiver_is_shown_as_zuiver_pitch_correct() {
        let info = bundled("Slim Zuiver pitch-correct");
        assert_eq!(
            crate::plugin_source::shown_name(&info.name, true),
            "Zuiver pitch-correct"
        );
    }

    #[test]
    fn every_bundled_plugin_carries_its_features_and_category() {
        for (name, category) in [
            ("Slim Reverb", Some("reverb")),
            ("Slim Delay", Some("delay")),
            ("Slim Compressor", Some("compressor")),
            ("Slim Gate", Some("gate")),
            ("Slim Limiter", Some("limiter")),
            ("Slim Parametric EQ", Some("equalizer")),
            ("Slim Saturation", Some("distortion")),
            ("Slim Transient Shaper", Some("transient-shaper")),
            ("Slim Stereo Imager", Some("utility")),
            ("Slim Meter Bridge", Some("analyzer")),
            ("Slim Wummsgeber", Some("compressor")),
            ("Slim Drum Kit", Some("drum-machine")),
            ("Slim Sampler", Some("sampler")),
            ("Slim Luthier", Some("synthesizer")),
            ("Slim Triadic Synth", None),
        ] {
            let info = bundled(name);
            assert!(!info.features.is_empty(), "{name} lists no features");
            assert_eq!(info.category(), category, "{name}");
            assert_eq!(
                info.kind() == HostedKind::Instrument,
                info.features.contains(&"instrument".into())
            );
        }
        assert_eq!(bundled("Slim Luthier").kind(), HostedKind::Instrument);
        assert_eq!(bundled("Slim Reverb").kind(), HostedKind::Effect);
    }

    fn with_features(features: &[&str]) -> ClapPluginInfo {
        ClapPluginInfo {
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_note_effect_scans_as_a_midi_effect_even_when_it_also_lists_instrument() {
        for features in [
            &["note-effect"][..],
            &["instrument", "note-effect"],
            &["note-effect", "instrument", "synthesizer"],
        ] {
            assert_eq!(
                with_features(features).kind(),
                HostedKind::MidiEffect,
                "{features:?}"
            );
        }
        assert_eq!(
            with_features(&["instrument"]).kind(),
            HostedKind::Instrument
        );
        assert_eq!(
            with_features(&["instrument", "audio-effect"]).kind(),
            HostedKind::Instrument,
            "a plugin listing both is filed as an instrument"
        );
        assert_eq!(with_features(&["audio-effect"]).kind(), HostedKind::Effect);
        assert_eq!(with_features(&[]).kind(), HostedKind::Effect);
    }

    #[test]
    fn category_features_match_the_vendored_header() {
        let header = include_str!("../../third_party/clap/include/clap/plugin-features.h");
        let all: Vec<&str> = header
            .lines()
            .filter(|l| l.starts_with("#define CLAP_PLUGIN_FEATURE_"))
            .filter_map(|l| l.split('"').nth(1))
            .collect();
        // Everything between the type features and the channel layouts is a category.
        let first = all.iter().position(|f| *f == "analyzer").unwrap();
        let last = all.iter().position(|f| *f == "mastering").unwrap();
        let mut expected: Vec<&str> = all[first..=last].to_vec();
        let mut ours: Vec<&str> = CATEGORY_FEATURES.to_vec();
        expected.sort_unstable();
        ours.sort_unstable();
        assert_eq!(ours, expected);
    }

    #[test]
    fn category_is_the_first_category_feature_and_none_without_one() {
        let info = |features: &[&str]| ClapPluginInfo {
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        };
        assert_eq!(
            info(&["audio-effect", "stereo", "chorus", "delay"]).category(),
            Some("chorus")
        );
        assert_eq!(info(&["instrument", "stereo"]).category(), None);
        assert_eq!(info(&[]).category(), None);
    }

    #[test]
    fn hover_names_vendor_version_and_category() {
        let reverb = bundled("Slim Reverb");
        let hover = reverb.hover_text();
        assert!(
            hover.contains(&reverb.vendor) && !reverb.vendor.is_empty(),
            "{hover}"
        );
        assert!(
            hover.contains(&reverb.version) && !reverb.version.is_empty(),
            "{hover}"
        );
        assert!(hover.contains("reverb"), "{hover}");
        let synth = bundled("Slim Drum Kit").hover_text();
        assert!(synth.contains("CLAP instrument: drum machine"), "{synth}");
    }

    #[test]
    fn hover_leaves_out_what_the_descriptor_left_empty() {
        let info = ClapPluginInfo {
            name: "X".into(),
            ..Default::default()
        };
        assert_eq!(info.hover_text(), "X\nCLAP");
    }

    #[test]
    fn every_category_maps_to_a_listed_group() {
        for category in CATEGORY_FEATURES.iter().chain(EXTRA_CATEGORY_FEATURES) {
            let group = category_group_label(Some(category));
            assert!(EffectGroup::ALL.contains(&group), "{category} -> {group:?}");
        }
        assert_eq!(category_group_label(None), EffectGroup::Other);
        assert_eq!(EffectGroup::ALL.last(), Some(&EffectGroup::Other));
    }

    #[test]
    fn a_vocoder_pitch_corrector_and_de_esser_list_under_vocal() {
        let group = |features: &[&str]| {
            ClapPluginInfo {
                features: features.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            }
            .effect_group()
        };
        assert_eq!(group(&["audio-effect", "vocoder"]), EffectGroup::Vocal);
        assert_eq!(
            group(&["audio-effect", "mono", "stereo", "pitch-correction"]),
            EffectGroup::Vocal
        );
        assert_eq!(group(&["audio-effect", "de-esser"]), EffectGroup::Vocal);
        assert_eq!(group(&["audio-effect", "reverb"]), EffectGroup::Reverb);
    }

    #[test]
    fn every_bundled_plugin_search_path_exists_and_holds_a_clap_file() {
        for dir in bundled_plugin_dirs() {
            let has_clap = std::fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("{} must exist: {e}", dir.display()))
                .flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "clap"));
            assert!(has_clap, "{} holds no .clap file", dir.display());
        }
    }
}

#[cfg(test)]
mod scan_dirs_tests {
    use super::*;
    use std::path::Path;

    use crate::plugin_library::bundled_clap;

    /// A fresh empty directory under the system temp dir.
    fn temp_root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_scan_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn copy_to(src: &Path, dest: &Path) {
        std::fs::copy(src, dest).unwrap();
    }

    fn ids(found: &[ClapPluginInfo]) -> Vec<&str> {
        let mut ids: Vec<&str> = found.iter().map(|p| p.plugin_id.as_str()).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn scan_dirs_sees_a_file_copied_in_after_an_earlier_scan() {
        let root = temp_root("late");
        copy_to(
            &bundled_clap("slimphonic_gate", "gate.clap"),
            &root.join("a.clap"),
        );
        let first = scan_dirs(std::slice::from_ref(&root), &ScanSafety::NONE);
        assert_eq!(first.len(), 1, "{:?}", ids(&first));
        copy_to(
            &bundled_clap("slimphonic_delay", "delay.clap"),
            &root.join("b.clap"),
        );
        let second = scan_dirs(std::slice::from_ref(&root), &ScanSafety::NONE);
        assert_eq!(second.len(), 2, "{:?}", ids(&second));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_dirs_skips_exactly_the_listed_path_and_lists_its_neighbours() {
        let root = temp_root("skip");
        copy_to(
            &bundled_clap("slimphonic_gate", "gate.clap"),
            &root.join("a.clap"),
        );
        copy_to(
            &bundled_clap("slimphonic_delay", "delay.clap"),
            &root.join("b.clap"),
        );
        let skip = [root.join("a.clap")];
        let safety = ScanSafety {
            skip: &skip,
            arm: ScanSafety::NONE.arm,
        };
        let found = scan_dirs(std::slice::from_ref(&root), &safety);
        assert_eq!(found.len(), 1, "{:?}", ids(&found));
        assert_eq!(found[0].path, root.join("b.clap"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_dirs_keeps_the_first_root_for_a_repeated_plugin_id() {
        let (first_root, second_root) = (temp_root("first"), temp_root("second"));
        let gate = bundled_clap("slimphonic_gate", "gate.clap");
        copy_to(&gate, &first_root.join("gate.clap"));
        copy_to(&gate, &second_root.join("gate.clap"));
        let found = scan_dirs(
            &[first_root.clone(), second_root.clone()],
            &ScanSafety::NONE,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, first_root.join("gate.clap"));
        let _ = std::fs::remove_dir_all(&first_root);
        let _ = std::fs::remove_dir_all(&second_root);
    }

    #[test]
    fn a_file_that_is_not_a_library_is_skipped_by_the_scan_and_explained_by_plugins_in_file() {
        let root = temp_root("garbage");
        let bad = root.join("bad.clap");
        std::fs::write(&bad, b"this is not an ELF file").unwrap();
        assert!(scan_dirs(std::slice::from_ref(&root), &ScanSafety::NONE).is_empty());
        let reason = plugins_in_file(&bad).err().expect("must fail");
        assert!(!reason.is_empty());
        assert!(plugins_in_file(&root.join("missing.txt")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plain_subfolders_are_searched_to_the_depth_bound_and_bundles_are_not_walked() {
        for (file, found) in [
            ("Vendor/x.clap", true),
            ("Vendor/Product/x.clap", true),
            ("Vendor/Product/1.0/x.clap", true),
            ("Vendor/Product/1.0/old/x.clap", false),
            ("Vendor/Fake.clap/x.clap", true),
            ("Fake.clap/plain/x.clap", false),
        ] {
            let root = test_tmp::TestDir::new("slimphonic_scan_depth");
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
            let expected = if found { vec![path] } else { vec![] };
            assert_eq!(clap_files_in(root.path()), expected, "{file}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_linked_plugin_file_is_found_and_a_linked_folder_is_not_searched() {
        let elsewhere = test_tmp::TestDir::new("slimphonic_scan_link_target");
        std::fs::write(elsewhere.join("x.clap"), b"").unwrap();
        let root = test_tmp::TestDir::new("slimphonic_scan_link");
        let link = root.join("linked.clap");
        std::os::unix::fs::symlink(elsewhere.join("x.clap"), &link).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), root.join("Vendor")).unwrap();
        assert_eq!(clap_files_in(root.path()), [link]);
    }

    #[test]
    fn a_clap_directory_is_a_bundle_scanned_one_level_deep() {
        let root = temp_root("bundle");
        let bundle = root.join("Fake.clap");
        std::fs::create_dir_all(bundle.join("deeper.clap")).unwrap();
        copy_to(
            &bundled_clap("slimphonic_gate", "gate.clap"),
            &bundle.join("Gate.clap"),
        );
        copy_to(
            &bundled_clap("slimphonic_delay", "delay.clap"),
            &bundle.join("Delay.clap"),
        );
        // Too deep to be found.
        copy_to(
            &bundled_clap("slimphonic_limiter", "limiter.clap"),
            &bundle.join("deeper.clap").join("Limiter.clap"),
        );
        copy_to(
            &bundled_clap("slimphonic_reverb", "reverb.clap"),
            &root.join("X.clap"),
        );
        let found = scan_dirs(std::slice::from_ref(&root), &ScanSafety::NONE);
        assert_eq!(found.len(), 3, "{:?}", ids(&found));
        let in_bundle = found.iter().filter(|p| p.path.starts_with(&bundle)).count();
        assert_eq!(in_bundle, 2);
        assert!(found.iter().any(|p| p.path == root.join("X.clap")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_loaded_turns_true_once_the_library_was_opened() {
        let root = temp_root("loaded");
        let path = root.join("limiter.clap");
        copy_to(&bundled_clap("slimphonic_limiter", "limiter.clap"), &path);
        assert!(!is_loaded(&path));
        assert_eq!(plugins_in_file(&path).unwrap().len(), 1);
        assert!(is_loaded(&path));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clap_path_adds_folders_after_the_bundled_ones_and_names_none_twice() {
        let home = Path::new("/home/someone");
        let dirs = UserDirs {
            home: Some(home),
            common_program_files: None,
            local_app_data: None,
        };
        let defaults = roots_for(Os::Linux, None, &dirs);
        assert_eq!(defaults.first(), Some(&PathBuf::from("/usr/lib/clap")));
        assert_eq!(defaults.last(), Some(&home.join(".clap")));
        assert_eq!(roots_for(Os::Linux, Some("".as_ref()), &dirs), defaults);
        // Absolute on the system the test runs on: Windows needs the drive.
        let added = if cfg!(windows) { "C:\\a" } else { "/a" };
        let set = std::env::join_paths([added, "/usr/lib/clap", "relative", added]).unwrap();
        let mut expected = defaults;
        expected.insert(expected.len() - 1, PathBuf::from(added));
        assert_eq!(roots_for(Os::Linux, Some(&set), &dirs), expected);
        let none = UserDirs {
            home: None,
            common_program_files: None,
            local_app_data: None,
        };
        assert!(roots_for(Os::Linux, None, &none)
            .iter()
            .all(|r| !r.ends_with(".clap")));
    }

    #[test]
    fn roots_for_the_three_systems() {
        let dirs = UserDirs {
            home: Some(Path::new("/Users/u")),
            common_program_files: Some(Path::new("C:\\Program Files\\Common Files")),
            local_app_data: Some(Path::new("C:\\Users\\u\\AppData\\Local")),
        };
        let own = |os| {
            let bundled = bundled_plugin_dirs();
            let roots = roots_for(os, None, &dirs);
            roots
                .into_iter()
                .filter(|r| !bundled.contains(r))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            own(Os::Linux),
            ["/usr/lib/clap", "/usr/local/lib/clap", "/Users/u/.clap"].map(PathBuf::from)
        );
        assert_eq!(
            own(Os::Windows),
            [
                Path::new("C:\\Program Files\\Common Files").join("CLAP"),
                Path::new("C:\\Users\\u\\AppData\\Local").join("Programs\\Common\\CLAP"),
            ]
        );
        assert_eq!(
            own(Os::MacOs),
            [
                "/Library/Audio/Plug-Ins/CLAP",
                "/Users/u/Library/Audio/Plug-Ins/CLAP"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn invalidating_the_cache_makes_the_next_scan_walk_the_disk_again() {
        let before = scan_plugins().len();
        invalidate_scan_cache(Rescan::Everything);
        assert_eq!(scan_plugins().len(), before);
    }
}
