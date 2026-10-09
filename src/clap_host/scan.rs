//! Plugin search paths, the scan and its descriptors.

use super::*;

/// The bundled plugins' directories (their `.clap` binaries are committed
/// there, not installed in a system CLAP dir). `slimphonic_portable_gain`
/// and the test probe are deliberately not scanned.
fn bundled_plugin_dirs() -> Vec<PathBuf> {
    [
        "slimphonic_sampler",
        "slimphonic_triadic_synth",
        "slimphonic_luthier",
        "slimphonic_parametric_eq",
        "slimphonic_recorder",
        "slimphonic_delay",
        "slimphonic_reverb",
        "slimphonic_drumkit",
        "slimphonic_gate",
        "slimphonic_compressor",
        "slimphonic_limiter",
        "slimphonic_wummsgeber",
        "slimphonic_saturation",
    ]
    .iter()
    .map(|name| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(name)
    })
    .collect()
}

/// Where installed CLAP plugins usually live — `$CLAP_PATH` if set
/// (colon-separated, same convention as LADSPA_PATH), else `~/.clap` and
/// `/usr/lib/clap`, the standard Linux locations from the CLAP spec.
fn default_search_paths() -> Vec<PathBuf> {
    if let Ok(p) = std::env::var("CLAP_PATH") {
        if !p.is_empty() {
            return std::env::split_paths(&p).collect();
        }
    }
    let mut paths = vec![
        PathBuf::from("/usr/lib/clap"),
        PathBuf::from("/usr/local/lib/clap"),
    ];
    paths.extend(bundled_plugin_dirs());
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".clap"));
    }
    paths
}

/// Enough about one plugin (one `.clap` file can bundle several) to list
/// it in the Plugins tab and, on drop, load it for real.
#[derive(Clone)]
pub struct ClapPluginInfo {
    pub path: PathBuf,
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    /// `features` contains "instrument": droppable on a track, never on
    /// an effect chain.
    pub is_instrument: bool,
}

/// Walks the null-terminated `features` array for `"instrument"`.
unsafe fn descriptor_is_instrument(features: *const *const c_char) -> bool {
    if features.is_null() {
        return false;
    }
    let mut i = 0isize;
    loop {
        let entry = *features.offset(i);
        if entry.is_null() {
            return false;
        }
        if CStr::from_ptr(entry).to_str() == Ok("instrument") {
            return true;
        }
        i += 1;
    }
}

/// Cached process-wide: many tests construct a `SlimphonicApp`, each of
/// which would otherwise rescan.
static SCAN_CACHE: std::sync::OnceLock<Vec<ClapPluginInfo>> = std::sync::OnceLock::new();

pub fn scan_plugins() -> Vec<ClapPluginInfo> {
    SCAN_CACHE
        .get_or_init(|| {
            let mut found = Vec::new();
            for dir in default_search_paths() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    found.extend(plugins_in_file(&entry.path()));
                }
            }
            // A bundled plugin's directory and `~/.clap` (symlinked by
            // `tools/install_clap_plugins.sh`) can both list the same plugin;
            // dedupe on the spec-unique plugin id, keeping the first (the
            // bundled path).
            let mut seen_ids = std::collections::HashSet::new();
            found.retain(|p| seen_ids.insert(p.plugin_id.clone()));
            found.sort_by_key(|a| a.name.to_lowercase());
            found
        })
        .clone()
}

/// Every plugin exported by one `.clap` file. Goes through
/// `load_library_cached` and never calls `entry.deinit()`: a scan-scoped
/// load that `dlclose`d on return crashed intermittently inside Vital
/// (see `LeakedLibrary`), and a later re-`init()` is a spec'd no-op.
pub fn plugins_in_file(path: &std::path::Path) -> Vec<ClapPluginInfo> {
    if path.extension().and_then(|e| e.to_str()) != Some("clap") {
        return Vec::new();
    }
    let mut found = Vec::new();
    // See `CLAP_ENTRY_LOCK`.
    let _clap_entry_guard = CLAP_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let Ok(lib) = load_library_cached(path) else {
            return found;
        };
        let Ok(entry_sym) = lib.get::<*const ClapPluginEntry>(b"clap_entry\0") else {
            return found;
        };
        let entry_ptr: *const ClapPluginEntry = *entry_sym;
        if entry_ptr.is_null() {
            return found;
        }
        let entry = &*entry_ptr;
        if entry.clap_version.major < 1 {
            return found; // pre-1.0 ABI, not compatible with this host
        }
        let Ok(path_c) = CString::new(path.to_string_lossy().as_bytes()) else {
            return found;
        };
        if !(entry.init)(path_c.as_ptr()) {
            return found;
        }

        let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
            as *const ClapPluginFactory;
        if !factory_ptr.is_null() {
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
                    is_instrument: descriptor_is_instrument(desc.features),
                });
            }
        }
        // No `entry.deinit()` — see above.
    }
    found
}

/// The test probe (`plugins/slimphonic_test_probe`) is a fixture, not a
/// product: it must never reach the Browser. The scan walks fixed
/// directories, so it stays out as long as none of them is the probe's.
#[cfg(test)]
mod test_probe_hidden_tests {
    use super::*;

    #[test]
    fn no_search_path_leads_to_the_test_probe_and_the_scan_never_lists_it() {
        for dir in default_search_paths() {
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
            !include_str!("../../tools/install_clap_plugins.sh").contains("test_probe"),
            "the install script would link the test probe into ~/.clap"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
