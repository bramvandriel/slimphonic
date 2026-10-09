//! Opening a plugin's shared library: bound eagerly for every format
//! (CLAP, VST3, LADSPA), and for CLAP and VST3 never unloaded once a
//! plugin is instantiated from it. Each of those two hosts keeps its own
//! entry lock around the module's init calls (`clap_host::
//! CLAP_ENTRY_LOCK`, `vst3_host::VST3_ENTRY_LOCK`), and CLAP also caches
//! one handle per file.

use libloading::os::unix::Library;

/// `dlopen` with `RTLD_NOW`: with the default lazy binding a plugin's
/// first call into an external symbol resolves through the dynamic
/// linker's lock — on the audio thread, mid-block, racing a `dlopen` of
/// another plugin on the GUI thread (a real segfault inside `dlsym`).
/// Eager binding resolves everything here, on the serialized load path.
/// The Unix `Library`, since VST3's `ModuleEntry` needs the raw handle.
pub(crate) fn open_library_eager(path: &std::path::Path) -> Result<Library, libloading::Error> {
    unsafe {
        Library::open(
            Some(path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
    }
}

/// A loaded plugin library that is never `dlclose`d. Unloading a plugin
/// whose GUI pulled in a proprietary GPU driver crashed inside
/// `libnvidia-gpucomp.so`'s static destructors (Vital); those drivers
/// assume teardown only at process exit. `ManuallyDrop` makes that
/// structural. Cost: one leaked mapping per distinct plugin file.
pub(crate) struct LeakedLibrary(std::mem::ManuallyDrop<Library>);

impl LeakedLibrary {
    pub(crate) fn new(lib: Library) -> Self {
        Self(std::mem::ManuallyDrop::new(lib))
    }
}

impl std::ops::Deref for LeakedLibrary {
    type Target = Library;
    fn deref(&self) -> &Library {
        &self.0
    }
}

/// Paths of VST3 libraries this process has kept open (they are never
/// closed), so an install can tell a mapped file from an idle one.
static KEPT_OPEN: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Records that `path` is open for the rest of the process.
pub(crate) fn note_kept_open(path: &std::path::Path) {
    use crate::lock::LockIgnorePoison;
    let mut open = KEPT_OPEN.lock_ignore_poison();
    if !open.iter().any(|p| p == path) {
        open.push(path.to_path_buf());
    }
}

/// Whether `note_kept_open` saw `path`.
pub(crate) fn is_kept_open(path: &std::path::Path) -> bool {
    use crate::lock::LockIgnorePoison;
    KEPT_OPEN.lock_ignore_poison().iter().any(|p| p == path)
}

/// Whether `path` is one of `skip` or lies inside one (a `.vst3` bundle's binary), compared
/// canonicalised where the file exists. The scans use it to leave out a quarantined library.
pub(crate) fn is_skipped(path: &std::path::Path, skip: &[std::path::PathBuf]) -> bool {
    if skip.is_empty() {
        return false;
    }
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let path = canon(path);
    skip.iter().any(|s| path.starts_with(canon(s)))
}
