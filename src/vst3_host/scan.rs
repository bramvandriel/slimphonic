//! Bundle search paths, the scan and the instrument probe.

use super::*;

/// `~/.vst3` then the system dirs; no `VST3_PATH` yet.
pub fn scan_roots() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/usr/lib/vst3"),
        PathBuf::from("/usr/lib/x86_64-linux-gnu/vst3"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        paths.insert(0, PathBuf::from(home).join(".vst3"));
    }
    paths
}

/// Where a Linux `.vst3` bundle's binary lives.
const BUNDLE_SO_SUBDIR: &str = "Contents/x86_64-linux";

/// One discovered VST3 class, enough to list and instantiate it.
#[derive(Clone)]
pub struct Vst3PluginInfo {
    pub so_path: PathBuf,
    pub class_id: TUid,
    pub name: String,
    /// Whether the class has an event input bus (VST3's "wants notes"
    /// signal). Probed at scan time by briefly instantiating the
    /// component; `SCAN_CACHE` keeps that affordable.
    pub is_instrument: bool,
    /// `PClassInfo2::subCategories` ("Instrument|Synth"): empty when the factory has no
    /// `IPluginFactory2`. Read by `plugin_category::from_metadata`.
    pub sub_categories: String,
}

/// Every audio-module class under `scan_roots()`, cached for the process
/// until `invalidate_scan_cache`: the `is_instrument` probe instantiates
/// every class, by far the most expensive scan of the three formats, and
/// the test suite builds dozens of short-lived `SlimphonicApp`s.
static SCAN_CACHE: std::sync::Mutex<Option<Vec<Vst3PluginInfo>>> = std::sync::Mutex::new(None);

pub fn scan_plugins() -> Vec<Vst3PluginInfo> {
    SCAN_CACHE
        .lock_ignore_poison()
        .get_or_insert_with(|| scan_dirs(&scan_roots(), &[]))
        .clone()
}

/// `scan_plugins` leaving out the `skip` libraries; never cached (see the CLAP twin).
pub fn scan_plugins_skipping(skip: &[PathBuf]) -> Vec<Vst3PluginInfo> {
    if skip.is_empty() {
        scan_plugins()
    } else {
        scan_dirs(&scan_roots(), skip)
    }
}

/// Forgets the cached scan; the next `scan_plugins` walks the disk again.
pub fn invalidate_scan_cache() {
    *SCAN_CACHE.lock_ignore_poison() = None;
}

/// Walks exactly `roots` (no cache, no environment). An unloadable
/// bundle is skipped with one logged line.
pub fn scan_dirs(roots: &[PathBuf], skip: &[PathBuf]) -> Vec<Vst3PluginInfo> {
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("vst3") {
                continue;
            }
            let so_dir = path.join(BUNDLE_SO_SUBDIR);
            let Ok(so_entries) = std::fs::read_dir(&so_dir) else {
                continue;
            };
            for so_entry in so_entries.flatten() {
                let so_path = so_entry.path();
                if so_path.extension().and_then(|e| e.to_str()) != Some("so") {
                    continue;
                }
                if crate::plugin_library::is_skipped(&so_path, skip) {
                    continue;
                }
                match plugins_in_file(&so_path) {
                    Ok(plugins) => found.extend(plugins),
                    Err(reason) => {
                        eprintln!("VST3 scan: skipping {}: {reason}", so_path.display())
                    }
                }
            }
        }
    }
    found.sort_by_key(|p| p.name.to_lowercase());
    found
}

/// Whether this process already has `so_path` open (never replace it).
pub fn is_loaded(so_path: &std::path::Path) -> bool {
    crate::plugin_library::is_kept_open(so_path)
}

/// Every VST3 class exported by one bundle `.so`. Deliberately never
/// closes the library afterwards (same policy as `LeakedLibrary`): an
/// un-leaked load-then-close here produced intermittent test-suite
/// segfaults inside third-party plugin code, exactly as
/// `clap_host::plugins_in_file` did before its fix.
pub fn plugins_in_file(so_path: &std::path::Path) -> Result<Vec<Vst3PluginInfo>, String> {
    let mut found = Vec::new();
    // Held for the whole scan; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let lib = open_library_eager(so_path).map_err(|e| e.to_string())?;
        let module_entry = lib
            .get::<ModuleEntryFn>(b"ModuleEntry\0")
            .map_err(|e| e.to_string())?;
        // Must exist in a well-formed module, even though never called.
        if lib.get::<ModuleExitFn>(b"ModuleExit\0").is_err() {
            return Err("no ModuleExit symbol".into());
        }
        let get_factory = lib
            .get::<GetPluginFactoryFn>(b"GetPluginFactory\0")
            .map_err(|e| e.to_string())?;
        let raw = lib.into_raw();
        if !(module_entry)(raw) {
            // Init failed: nothing was activated, so closing is safe.
            let _ = libloading::os::unix::Library::from_raw(raw);
            return Err("ModuleEntry failed".into());
        }
        crate::plugin_library::note_kept_open(so_path);
        let factory_ptr = (get_factory)();
        if !factory_ptr.is_null() {
            let factory_obj = factory_ptr as *mut c_void;
            let vtbl = &*(*(factory_ptr as *const *const IPluginFactoryVtbl));
            let factory2 = query_factory2(vtbl, factory_obj);
            let count = (vtbl.count_classes)(factory_obj);
            for i in 0..count {
                let mut info: PClassInfo = std::mem::zeroed();
                if (vtbl.get_class_info)(factory_obj, i, &mut info) != K_RESULT_OK {
                    continue;
                }
                let category = c_str_from_bytes(&info.category);
                // "Audio Module Class" covers both effects and instruments.
                if category == "Audio Module Class" {
                    let is_instrument = class_has_event_input(vtbl, factory_obj, &info.cid);
                    found.push(Vst3PluginInfo {
                        so_path: so_path.to_path_buf(),
                        class_id: info.cid,
                        name: c_str_from_bytes(&info.name),
                        is_instrument,
                        sub_categories: factory2.map(|f| sub_categories(f, i)).unwrap_or_default(),
                    });
                }
            }
            if let Some(f) = factory2 {
                release(f);
            }
        }
        std::mem::forget(libloading::os::unix::Library::from_raw(raw));
    }
    Ok(found)
}

/// The factory's `IPluginFactory2` face (a counted reference the caller releases), or `None`
/// for a plain `IPluginFactory`.
unsafe fn query_factory2(
    vtbl: &IPluginFactoryVtbl,
    factory_obj: *mut c_void,
) -> Option<*mut c_void> {
    let mut obj: *mut c_void = std::ptr::null_mut();
    ((vtbl.query_interface)(factory_obj, &IID_IPLUGIN_FACTORY2, &mut obj) == K_RESULT_OK
        && !obj.is_null())
    .then_some(obj)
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
    let host_app = super::host_objects::new_host_application_raw();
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
        assert!(scan_dirs(std::slice::from_ref(&dir), &[]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `IPluginFactory2` on a real plugin: every installed VST3 instrument reports its
    /// sub-categories (Surge XT: "Instrument|Synth"). Needs installed VST3 instruments.
    #[test]
    #[ignore = "needs installed VST3 instruments"]
    fn installed_vst3_instruments_report_sub_categories() {
        let instruments: Vec<_> = scan_plugins()
            .into_iter()
            .filter(|p| p.is_instrument)
            .collect();
        assert!(!instruments.is_empty(), "no VST3 instrument installed");
        for p in &instruments {
            eprintln!("{}: {:?}", p.name, p.sub_categories);
            assert!(
                p.sub_categories.split('|').any(|t| t == "Instrument"),
                "{}: {:?}",
                p.name,
                p.sub_categories
            );
        }
    }
}
