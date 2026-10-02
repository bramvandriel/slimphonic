//! Plugin library loading: never unloaded, opened eagerly, cached per file,
//! with the process-wide entry lock.

use super::*;

/// A loaded plugin library that is never `dlclose`d. Unloading a plugin
/// whose GUI pulled in a proprietary GPU driver crashed inside
/// `libnvidia-gpucomp.so`'s static destructors (Vital); those drivers
/// assume teardown only at process exit. `ManuallyDrop` makes that
/// structural. Cost: one leaked mapping per distinct plugin file.
pub(super) struct LeakedLibrary(std::mem::ManuallyDrop<libloading::Library>);

/// Serializes every call into a `.clap`'s entry/factory/lifecycle
/// functions process-wide. The CLAP spec forbids concurrent calls into
/// the same DSO's init code; the app trivially complies, but `cargo
/// test`'s parallel tests loading plugins concurrently produced an
/// intermittent segfault inside Vital. Loading is rare and never on the
/// audio thread, so a global lock costs nothing.
pub(super) static CLAP_ENTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl LeakedLibrary {
    fn new(lib: libloading::Library) -> Self {
        Self(std::mem::ManuallyDrop::new(lib))
    }
}

impl std::ops::Deref for LeakedLibrary {
    type Target = libloading::Library;
    fn deref(&self) -> &libloading::Library {
        &self.0
    }
}

/// One `dlopen` per plugin file per session, shared by every instance
/// via `Arc`.
fn library_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// `dlopen` with `RTLD_NOW`: with the default lazy binding a plugin's
/// first call into an external symbol resolves through the dynamic
/// linker's lock — on the audio thread, mid-block, racing a `dlopen` of
/// another plugin on the GUI thread (a real segfault inside `dlsym`).
/// Eager binding resolves everything here, on the serialized load path.
fn open_library_eager(path: &std::path::Path) -> Result<libloading::Library, String> {
    unsafe {
        libloading::os::unix::Library::open(
            Some(path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
    }
    .map(libloading::Library::from)
    .map_err(|e| e.to_string())
}

/// Loads `path` once per session via `library_cache`. Main thread.
pub(super) unsafe fn load_library_cached(
    path: &std::path::Path,
) -> Result<Arc<LeakedLibrary>, String> {
    let mut cache = library_cache().lock_ignore_poison();
    if let Some(lib) = cache.get(path) {
        return Ok(lib.clone());
    }
    let lib = Arc::new(LeakedLibrary::new(open_library_eager(path)?));
    cache.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}
