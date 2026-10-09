//! CLAP's side of plugin library loading (`plugin_library` opens them):
//! one cached handle per file, and the process-wide entry lock.

use super::*;

/// Serializes every call into a `.clap`'s entry/factory/lifecycle
/// functions process-wide. The CLAP spec forbids concurrent calls into
/// the same DSO's init code; the app trivially complies, but `cargo
/// test`'s parallel tests loading plugins concurrently produced an
/// intermittent segfault inside Vital. Loading is rare and never on the
/// audio thread, so a global lock costs nothing.
pub(super) static CLAP_ENTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One `dlopen` per plugin file per session, shared by every instance
/// via `Arc`.
fn library_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Loads `path` once per session via `library_cache`. Main thread.
pub(super) unsafe fn load_library_cached(
    path: &std::path::Path,
) -> Result<Arc<LeakedLibrary>, String> {
    let mut cache = library_cache().lock_ignore_poison();
    if let Some(lib) = cache.get(path) {
        return Ok(lib.clone());
    }
    let lib = Arc::new(LeakedLibrary::new(
        open_library_eager(path).map_err(|e| e.to_string())?,
    ));
    cache.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

/// Whether this process already has `path` open. Such a file must never
/// be replaced in place: the mapped library would SIGBUS.
#[allow(dead_code)] // the Web tab's install path uses it
pub fn is_loaded(path: &std::path::Path) -> bool {
    library_cache().lock_ignore_poison().contains_key(path)
}
