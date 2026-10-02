//! Bundle search paths, the scan and the instrument probe.

use super::*;

/// `~/.vst3` then the system dirs; no `VST3_PATH` yet.
fn default_search_paths() -> Vec<PathBuf> {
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
}

/// Every audio-module class under `default_search_paths`, cached for
/// the process: the `is_instrument` probe instantiates every class, by
/// far the most expensive scan of the three formats, and dozens of
/// short-lived `SlimphonicApp`s in the test suite used to each pay it.
static SCAN_CACHE: std::sync::OnceLock<Vec<Vst3PluginInfo>> = std::sync::OnceLock::new();

pub fn scan_plugins() -> Vec<Vst3PluginInfo> {
    SCAN_CACHE
        .get_or_init(|| {
            let mut found = Vec::new();
            for root in default_search_paths() {
                let Ok(entries) = std::fs::read_dir(&root) else {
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
                        if so_path.extension().and_then(|e| e.to_str()) == Some("so") {
                            found.extend(plugins_in_file(&so_path));
                        }
                    }
                }
            }
            found.sort_by_key(|p| p.name.to_lowercase());
            found
        })
        .clone()
}

/// Every VST3 class exported by one bundle `.so`. Deliberately never
/// closes the library afterwards (same policy as `LeakedLibrary`): an
/// un-leaked load-then-close here produced intermittent test-suite
/// segfaults inside third-party plugin code, exactly as
/// `clap_host::plugins_in_file` did before its fix.
pub fn plugins_in_file(so_path: &std::path::Path) -> Vec<Vst3PluginInfo> {
    let mut found = Vec::new();
    // Held for the whole scan; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let Ok(lib) = open_library_eager(so_path) else {
            return found;
        };
        let Ok(module_entry) = lib.get::<ModuleEntryFn>(b"ModuleEntry\0") else {
            return found;
        };
        // Must exist in a well-formed module, even though never called.
        if lib.get::<ModuleExitFn>(b"ModuleExit\0").is_err() {
            return found;
        }
        let Ok(get_factory) = lib.get::<GetPluginFactoryFn>(b"GetPluginFactory\0") else {
            return found;
        };
        let raw = lib.into_raw();
        if !(module_entry)(raw) {
            // Init failed: nothing was activated, so closing is safe.
            let _ = libloading::os::unix::Library::from_raw(raw);
            return found;
        }
        let factory_ptr = (get_factory)();
        if !factory_ptr.is_null() {
            let factory_obj = factory_ptr as *mut c_void;
            let vtbl = &*(*(factory_ptr as *const *const IPluginFactoryVtbl));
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
                    });
                }
            }
        }
        std::mem::forget(libloading::os::unix::Library::from_raw(raw));
    }
    found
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
    if (component_vtbl.initialize)(component_obj, std::ptr::null_mut()) != K_RESULT_OK {
        release(component_obj);
        return false;
    }
    let has_event_in =
        (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT) > 0;
    (component_vtbl.terminate)(component_obj);
    release(component_obj);
    has_event_in
}
