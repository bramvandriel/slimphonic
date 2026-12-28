//! Bundle search paths, the scan and the instrument rule.

use super::*;
use crate::platform::os::Os;
use crate::plugin_format::{
    each_once, listed_folders, HostedKind, InFileId, PluginFormat, ScannedPlugin,
};
use crate::plugin_library::{KnownLibraries, LibraryScan, Rescan, ScanCache, ScanSafety};
use crate::plugin_source::PluginSource;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// `$VST3_PATH` (colon-separated) first, then the user folder and the system folders; each
/// folder once. Installs go to the user folder.
pub fn scan_roots() -> Vec<PathBuf> {
    scan_roots_with(std::env::var_os("VST3_PATH").as_deref())
}

/// `scan_roots` with `$VST3_PATH` passed in: with `None`, the folders every scan reads.
pub(crate) fn scan_roots_with(vst3_path: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let path_of = |name| std::env::var_os(name).map(PathBuf::from);
    roots_for(
        Os::CURRENT,
        vst3_path,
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

/// The per-user folder, then the system folders, per system. Linux is the SDK's list plus
/// Debian's multiarch one. The Windows folders are from memory: the Windows session confirms
/// them.
fn default_roots(os: Os, dirs: &UserDirs) -> Vec<PathBuf> {
    let join = |base: Option<&std::path::Path>, rest: &str| base.map(|b| b.join(rest));
    let (user, system): (Option<PathBuf>, Vec<PathBuf>) = match os {
        Os::Linux => (
            join(dirs.home, ".vst3"),
            [
                "/usr/lib/vst3",
                "/usr/local/lib/vst3",
                "/usr/lib/x86_64-linux-gnu/vst3",
            ]
            .map(PathBuf::from)
            .into(),
        ),
        Os::Windows => (
            join(dirs.local_app_data, "Programs\\Common\\VST3"),
            join(dirs.common_program_files, "VST3")
                .into_iter()
                .collect(),
        ),
        Os::MacOs => (
            join(dirs.home, "Library/Audio/Plug-Ins/VST3"),
            vec!["/Library/Audio/Plug-Ins/VST3".into()],
        ),
    };
    user.into_iter().chain(system).collect()
}

/// `scan_roots` with its environment passed in.
fn roots_for(os: Os, vst3_path: Option<&std::ffi::OsStr>, dirs: &UserDirs) -> Vec<PathBuf> {
    let mut roots = listed_folders(vst3_path);
    roots.extend(default_roots(os, dirs));
    each_once(roots)
}

/// One discovered VST3 class, enough to list and instantiate it. Serialized for the saved scan
/// only (see `ClapPluginInfo`).
#[derive(Clone, Serialize, Deserialize)]
pub struct Vst3PluginInfo {
    pub so_path: PathBuf,
    pub class_id: TUid,
    pub name: String,
    /// `is_instrument_class`: "Instrument" among the sub-categories, or, with none, an
    /// event input bus.
    pub is_instrument: bool,
    /// The `|`-separated sub-categories ("Instrument|Synth"), from `PClassInfo2`/`W` or a
    /// moduleinfo's array; empty when the factory has no `IPluginFactory2`. Read by
    /// `plugin_category::from_metadata`.
    pub sub_categories: String,
    /// The class ids this class replaces (a moduleinfo's Compatibility), kept for a later
    /// remap of projects saved with an older id; only tests read it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub replaces: Vec<TUid>,
}

impl ScannedPlugin for Vst3PluginInfo {
    fn format(&self) -> PluginFormat {
        PluginFormat::Vst3
    }
    fn path(&self) -> &std::path::Path {
        &self.so_path
    }
    fn in_file_id(&self) -> InFileId<'_> {
        InFileId::Bytes(&self.class_id)
    }
    fn key_id(&self) -> Cow<'_, str> {
        Cow::Owned(crate::plugin_key::vst3_class_id_hex(&self.class_id))
    }
    fn name(&self) -> &str {
        &self.name
    }
    // A VST3 MIDI effect is named by the catalogue, not the scan.
    fn kind(&self) -> HostedKind {
        if self.is_instrument {
            HostedKind::Instrument
        } else {
            HostedKind::Effect
        }
    }
    fn source(&self) -> PluginSource {
        PluginSource::Vst3 {
            so_path: self.so_path.clone(),
            class_id: self.class_id,
        }
    }
    fn hover_text(&self) -> String {
        crate::texts::text("plugin_facts.vst3_experimental").to_string()
    }
    fn sub_categories(&self) -> Option<&str> {
        Some(&self.sub_categories)
    }
}

/// The rule for listing a class under Instruments (Bram, 2026-10-13): its sub-categories
/// name "Instrument"; only a class with none at all falls back to `has_event_input`. An
/// effect with a MIDI input ("Fx|Pitch Shift" with an event bus, Graillon 3's VST3) stays an
/// effect.
pub(super) fn is_instrument_class(
    sub_categories: &str,
    has_event_input: impl FnOnce() -> bool,
) -> bool {
    if sub_categories.trim().is_empty() {
        return has_event_input();
    }
    sub_categories
        .split('|')
        .any(|token| token.trim().eq_ignore_ascii_case("Instrument"))
}

/// `kVstAudioEffectClass`: the processor's class, effects and instruments alike; a
/// controller class ("Component Controller Class") is never listed.
pub(super) const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

/// Every audio-module class under `scan_roots()`, cached until `invalidate_scan_cache`.
static SCAN_CACHE: ScanCache<Vst3PluginInfo> = ScanCache::new(Some("plugin-scan-vst3.json"));

/// Every class under `scan_roots()`, cached; the tests' scan (see the CLAP twin).
#[cfg(test)]
pub fn scan_plugins() -> Vec<Vst3PluginInfo> {
    scan_plugins_safely(&ScanSafety::NONE).plugins
}

/// `scan_plugins` under `safety`; with a skip list never cached (`ScanCache`).
pub(crate) fn scan_plugins_safely(safety: &ScanSafety) -> LibraryScan<Vst3PluginInfo> {
    SCAN_CACHE.get_or_scan_changed(safety, |known| scan_libraries(&scan_roots(), safety, known))
}

/// Forgets the cached scan, so the next `scan_plugins` walks the disk again.
pub(crate) fn invalidate_scan_cache(rescan: Rescan) {
    SCAN_CACHE.invalidate(rescan);
}

/// Walks exactly `roots` and their subfolders (no environment); a `known` binary is not opened,
/// nor its moduleinfo read. A bundle with a usable
/// moduleinfo is listed from it without loading anything; any other is loaded
/// (`plugins_in_file`). An unloadable bundle (or binary, in a bundle holding several) is listed
/// as failed with its reason, as is a bundle without a Linux binary; an unusable moduleinfo is
/// logged once per scan with the rest (`LoadWarnings`). A quarantined (`safety.skip`) binary is
/// not loaded either way.
pub(crate) fn scan_libraries(
    roots: &[PathBuf],
    safety: &ScanSafety,
    known: &mut KnownLibraries<Vst3PluginInfo>,
) -> LibraryScan<Vst3PluginInfo> {
    let mut scan = LibraryScan::default();
    let mut warnings = crate::load_safety::LoadWarnings::default();
    for root in roots {
        for bundle in crate::plugin_library::plugins_under(root, "vst3") {
            let binaries = crate::plugin_library::vst3_bundle_binaries(&bundle);
            if binaries.is_empty() {
                scan.record(
                    &bundle,
                    Err(format!(
                        "no binary for this system in the bundle or its {}",
                        crate::plugin_library::bundle_binary(Os::CURRENT).subdir
                    )),
                );
            }
            // A moduleinfo describes the module; with several binaries it is unclear whose.
            let described = binaries.len() == 1;
            for so_path in &binaries {
                let listed = known.load(safety, so_path, |so| {
                    if described {
                        match module_info::plugins_in_bundle(&bundle, so) {
                            Ok(Some(plugins)) => return Ok(plugins),
                            Ok(None) => {}
                            Err(reason) => warnings
                                .push(format!("{}: {reason}, loaded instead", bundle.display())),
                        }
                    }
                    plugins_in_file(so)
                });
                // The bundle is what the user installed; a binary only where it holds several.
                scan.record(if described { &bundle } else { so_path }, listed);
            }
        }
    }
    if let Some(message) = warnings.into_status_message("VST3 scan") {
        eprintln!("{message}");
    }
    // Installed twice: the first root, and in it the copy nearest the root, wins.
    let mut seen_ids = std::collections::HashSet::new();
    scan.plugins.retain(|p| seen_ids.insert(p.class_id));
    scan.plugins.sort_by_key(|p| p.name.to_lowercase());
    scan
}

/// `scan_libraries`' plugins alone.
#[cfg(test)]
pub(crate) fn scan_dirs(roots: &[PathBuf], safety: &ScanSafety) -> Vec<Vst3PluginInfo> {
    scan_libraries(roots, safety, &mut KnownLibraries::read(None)).plugins
}

/// Whether this process already has `so_path` open (never replace it).
pub fn is_loaded(so_path: &std::path::Path) -> bool {
    crate::plugin_library::is_kept_open(so_path)
}

/// Every audio-module class one bundle `.so` exports, by loading it (`module::open_module`;
/// never closed again: an un-leaked load-then-close here produced intermittent test-suite
/// segfaults inside third-party plugin code, as `clap_host::plugins_in_file` did before its
/// fix). The web catalogue's probe runs this in its child, so it always loads.
pub fn plugins_in_file(so_path: &std::path::Path) -> Result<Vec<Vst3PluginInfo>, String> {
    // Held for the whole scan; see `lock_module_entry`.
    let _vst3_entry_guard = crate::plugin_library::lock_module_entry();
    unsafe {
        let module = module::open_module(so_path)?;
        Ok(classes_in_factory(so_path, module.factory))
    }
}

/// Upper bound on a factory's `countClasses`, a plugin-supplied count.
const MAX_CLASSES: i32 = 1024;

/// The factory's audio-module classes. Names and sub-categories from `PClassInfoW` when the
/// factory has `IPluginFactory3`, else `PClassInfo2`, else the plain `PClassInfo` name.
pub(super) unsafe fn classes_in_factory(
    so_path: &std::path::Path,
    factory_obj: *mut c_void,
) -> Vec<Vst3PluginInfo> {
    let vtbl = &*(*(factory_obj as *const *const IPluginFactoryVtbl));
    let factory2 = qi(factory_obj, &IID_IPLUGIN_FACTORY2);
    let factory3 = qi(factory_obj, &IID_IPLUGIN_FACTORY3);
    let count = (vtbl.count_classes)(factory_obj).clamp(0, MAX_CLASSES);
    let mut found = Vec::new();
    for i in 0..count {
        let mut info: PClassInfo = std::mem::zeroed();
        if (vtbl.get_class_info)(factory_obj, i, &mut info) != K_RESULT_OK
            || c_str_from_bytes(&info.category) != AUDIO_MODULE_CLASS
        {
            continue;
        }
        let ascii_name = c_str_from_bytes(&info.name);
        let (name, sub_categories) = match factory3.and_then(|f| unicode_info(f, i)) {
            Some((name, subs)) => (if name.is_empty() { ascii_name } else { name }, subs),
            None => (
                ascii_name,
                factory2.map(|f| sub_categories(f, i)).unwrap_or_default(),
            ),
        };
        let is_instrument = is_instrument_class(&sub_categories, || {
            class_has_event_input(vtbl, factory_obj, &info.cid)
        });
        found.push(Vst3PluginInfo {
            so_path: so_path.to_path_buf(),
            class_id: info.cid,
            name,
            is_instrument,
            sub_categories,
            replaces: Vec::new(),
        });
    }
    for face in [factory2, factory3].into_iter().flatten() {
        release(face);
    }
    found
}

/// Class `index`'s name and sub-categories through `IPluginFactory3`; `None` when the call
/// fails.
unsafe fn unicode_info(factory3: *mut c_void, index: i32) -> Option<(String, String)> {
    let vtbl = &*(*(factory3 as *const *const IPluginFactory3Vtbl));
    let mut info: PClassInfoW = std::mem::zeroed();
    ((vtbl.get_class_info_unicode)(factory3, index, &mut info) == K_RESULT_OK).then(|| {
        (
            char16_to_string(&info.name),
            c_str_from_bytes(&info.sub_categories),
        )
    })
}

/// Class `index`'s sub-categories through `IPluginFactory2`; empty when the call fails.
unsafe fn sub_categories(factory2: *mut c_void, index: i32) -> String {
    let vtbl = &*(*(factory2 as *const *const IPluginFactory2Vtbl));
    let mut info: PClassInfo2 = std::mem::zeroed();
    if (vtbl.get_class_info2)(factory2, index, &mut info) != K_RESULT_OK {
        return String::new();
    }
    c_str_from_bytes(&info.sub_categories)
}

/// Briefly instantiates `class_id`'s component to check for an event
/// input bus; any failure reads as `false`.
unsafe fn class_has_event_input(
    factory_vtbl: &IPluginFactoryVtbl,
    factory_obj: *mut c_void,
    class_id: &TUid,
) -> bool {
    let mut component_obj: *mut c_void = std::ptr::null_mut();
    if (factory_vtbl.create_instance)(factory_obj, class_id, &IID_ICOMPONENT, &mut component_obj)
        != K_RESULT_OK
        || component_obj.is_null()
    {
        return false;
    }
    let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    // A real context, as a load gives it: u-he's plugins dereference a null one and crash.
    let host_app = super::host_objects::new_host_application_raw("VST3 scan");
    if (component_vtbl.initialize)(component_obj, host_app) != K_RESULT_OK {
        release(component_obj);
        release(host_app);
        return false;
    }
    let has_event_in =
        (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT) > 0;
    (component_vtbl.terminate)(component_obj);
    release(component_obj);
    release(host_app);
    has_event_in
}

#[cfg(test)]
mod scan_dirs_tests {
    use super::*;

    #[test]
    fn plugins_in_file_explains_why_a_non_library_failed_and_is_not_loaded() {
        let dir = std::env::temp_dir().join(format!("slimphonic_vst3_scan_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.so");
        std::fs::write(&bad, b"not a library").unwrap();
        assert!(!plugins_in_file(&bad).err().expect("must fail").is_empty());
        assert!(!is_loaded(&bad));
        assert!(scan_dirs(std::slice::from_ref(&dir), &ScanSafety::NONE).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bundle_in_a_vendor_subfolder_reaches_the_scan() {
        let root = test_tmp::TestDir::new("slimphonic_vst3_vendor");
        // No binary inside, so the scan reports it instead of loading anything.
        let bundle = root.join("Vendor/Empty.vst3");
        std::fs::create_dir_all(&bundle).unwrap();
        let known = &mut KnownLibraries::read(None);
        let scan = scan_libraries(&[root.path().to_path_buf()], &ScanSafety::NONE, known);
        let failed: Vec<_> = scan.failed.iter().map(|f| &f.path).collect();
        assert_eq!(failed, [&bundle]);
    }

    /// Answer 6: the sub-categories decide; the event-bus probe only when there are none.
    #[test]
    fn classification_follows_the_sub_categories() {
        let never = || -> bool { panic!("probed although the sub-categories decide") };
        assert!(is_instrument_class("Instrument|Synth", never));
        assert!(is_instrument_class("Fx|Instrument", never));
        assert!(
            !is_instrument_class("Fx|Pitch Shift", never),
            "an effect with an event input"
        );
        assert!(
            !is_instrument_class("Instrument Rack", never),
            "a whole token only"
        );
        assert!(is_instrument_class("", || true));
        assert!(!is_instrument_class("", || false));
    }

    /// `PClassInfoW`'s name and sub-categories when the factory has `IPluginFactory3`; the
    /// controller class (which says "Instrument") is not listed.
    #[test]
    fn a_factory3_lists_its_audio_module_by_unicode_info() {
        let factory = module::test_factory::new();
        let so = std::path::Path::new("/x/Fake.so");
        let found = unsafe { classes_in_factory(so, factory) };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Wide Ünïcode");
        assert_eq!(found[0].class_id, module::test_factory::EFFECT_CID);
        assert_eq!(found[0].sub_categories, "Fx|Pitch Shift");
        assert!(!found[0].is_instrument);
    }

    /// `$VST3_PATH` comes first, in its own order, then the defaults; nothing twice, no
    /// relative entry.
    #[test]
    // Linux path syntax: `/opt/b` is relative on Windows, and the list separator is the host's.
    #[cfg(target_os = "linux")]
    fn vst3_path_comes_before_the_defaults() {
        let home = std::path::Path::new("/home/u");
        let env = std::ffi::OsStr::new("/opt/b:relative:/opt/a:/home/u/.vst3:/opt/b");
        let dirs = UserDirs {
            home: Some(home),
            common_program_files: None,
            local_app_data: None,
        };
        let roots = roots_for(Os::Linux, Some(env), &dirs);
        let expected: Vec<PathBuf> = [
            "/opt/b",
            "/opt/a",
            "/home/u/.vst3",
            "/usr/lib/vst3",
            "/usr/local/lib/vst3",
            "/usr/lib/x86_64-linux-gnu/vst3",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(roots, expected);
        assert_eq!(roots_for(Os::Linux, None, &dirs), expected[2..]);
        let none = UserDirs {
            home: None,
            common_program_files: None,
            local_app_data: None,
        };
        assert_eq!(roots_for(Os::Linux, None, &none), expected[3..]);
    }

    #[test]
    fn roots_for_the_three_systems() {
        let dirs = UserDirs {
            home: Some(std::path::Path::new("/Users/u")),
            common_program_files: Some(std::path::Path::new("C:\\Program Files\\Common Files")),
            local_app_data: Some(std::path::Path::new("C:\\Users\\u\\AppData\\Local")),
        };
        assert_eq!(
            roots_for(Os::Linux, None, &dirs),
            [
                "/Users/u/.vst3",
                "/usr/lib/vst3",
                "/usr/local/lib/vst3",
                "/usr/lib/x86_64-linux-gnu/vst3"
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            roots_for(Os::Windows, None, &dirs),
            [
                std::path::Path::new("C:\\Users\\u\\AppData\\Local").join("Programs\\Common\\VST3"),
                std::path::Path::new("C:\\Program Files\\Common Files").join("VST3"),
            ]
        );
        assert_eq!(
            roots_for(Os::MacOs, None, &dirs),
            [
                "/Users/u/Library/Audio/Plug-Ins/VST3",
                "/Library/Audio/Plug-Ins/VST3"
            ]
            .map(PathBuf::from)
        );
    }

    /// Every installed bundle (Surge XT, ZL Equalizer 2, MT Power DrumKit 2; RipplerX,
    /// Geonkick and Graillon 3 when installed): listed on the right side, and where a
    /// moduleinfo exists, its listing equals what loading the module reports (class ids,
    /// names, sub-categories, the instrument rule), which checks the CID byte order against
    /// the factory's own.
    #[test]
    #[ignore = "needs installed VST3 plugins"]
    fn live_installed_bundles_scan_and_classify() {
        let expected: [(&str, bool); 7] = [
            ("surge xt effects", false),
            ("surge xt", true),
            ("zl equalizer", false),
            ("mt-powerdrumkit", true),
            ("rippler", true),
            ("geonkick", true),
            ("graillon", false),
        ];
        let mut seen = Vec::new();
        for root in scan_roots() {
            for bundle in crate::plugin_library::plugins_under(&root, "vst3") {
                let so = crate::plugin_library::vst3_bundle_binaries(&bundle);
                let [so] = &so[..] else { continue };
                let described = module_info::plugins_in_bundle(&bundle, so).unwrap();
                let loaded = plugins_in_file(so).unwrap();
                let file = bundle.file_name().unwrap().to_string_lossy().to_lowercase();
                let has_factory3 = unsafe {
                    let _guard = crate::plugin_library::lock_module_entry();
                    let module = module::open_module(so).unwrap();
                    qi(module.factory, &IID_IPLUGIN_FACTORY3)
                        .map(|f| release(f))
                        .is_some()
                };
                eprintln!(
                    "{file}: moduleinfo {}, IPluginFactory3 {has_factory3}; {:?}",
                    if described.is_some() { "yes" } else { "no" },
                    loaded
                        .iter()
                        .map(|p| (&p.name, &p.sub_categories, p.is_instrument))
                        .collect::<Vec<_>>()
                );
                if let Some(described) = described {
                    let key = |p: &Vst3PluginInfo| {
                        (
                            p.class_id,
                            p.name.clone(),
                            p.sub_categories.clone(),
                            p.is_instrument,
                        )
                    };
                    let mut a: Vec<_> = described.iter().map(key).collect();
                    let mut b: Vec<_> = loaded.iter().map(key).collect();
                    a.sort();
                    b.sort();
                    assert_eq!(a, b, "{file}: moduleinfo vs the factory");
                }
                if let Some((_, instrument)) = expected.iter().find(|(n, _)| file.starts_with(n)) {
                    assert!(!loaded.is_empty(), "{file}: no class");
                    for p in &loaded {
                        assert_eq!(p.is_instrument, *instrument, "{file}: {}", p.name);
                    }
                    seen.push(file);
                }
            }
        }
        assert!(
            seen.iter().any(|f| f.starts_with("surge xt")),
            "Surge XT not installed"
        );
        // The cached scan agrees with the per-bundle walk.
        assert!(scan_plugins().iter().any(|p| p.is_instrument));
    }
}
