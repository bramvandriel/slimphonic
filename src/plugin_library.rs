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
