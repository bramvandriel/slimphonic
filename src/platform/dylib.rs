//! Opening a shared library: the one place the dynamic loader's flags and the running
//! executable's handle are named. `Library` is the OS's own type so VST3's module entry can
//! keep its raw-handle dance (`into_raw`/`from_raw`) without naming the OS.

#[cfg(target_os = "linux")]
pub(crate) type Library = libloading::os::unix::Library;
#[cfg(not(target_os = "linux"))]
pub(crate) type Library = libloading::Library;

/// Opens `path` with every symbol bound now: with lazy binding a plugin's first call into an
/// external symbol resolves through the dynamic linker's lock, on the audio thread, racing a
/// load on the GUI thread. Symbols stay private to the library.
///
/// # Safety
/// Running the library's initialisers must be sound.
#[cfg(target_os = "linux")]
pub(crate) unsafe fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    Library::open(
        Some(path),
        libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
    )
}

/// Finds the DLLs a plugin ships beside its own file, which Windows' default search does not.
/// Not the `LOAD_LIBRARY_SEARCH_*` flags: they skip PATH, where a vendor may keep a shared runtime.
/// The flag takes only an absolute path. Lazy binding does not exist on Windows.
///
/// # Safety
/// Running the library's initialisers must be sound.
#[cfg(windows)]
pub(crate) unsafe fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows as win;
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    win::Library::load_with_flags(path, win::LOAD_WITH_ALTERED_SEARCH_PATH).map(Library::from)
}

/// # Safety
/// Running the library's initialisers must be sound.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) unsafe fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    Library::new(path)
}

/// The running executable, for the in-process fake plugins of the tests.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn this() -> Library {
    Library::this()
}

#[cfg(all(test, windows))]
pub(crate) fn this() -> Library {
    // WINDOWS: unverified here, only cross-checked; the handle of the running executable
    libloading::os::windows::Library::this()
        .expect("the running executable")
        .into()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn eager_open_of_a_missing_path_is_an_error() {
        let missing = std::path::Path::new("/nonexistent/slimphonic/libnothing.so");
        assert!(unsafe { open(missing) }.is_err());
    }
}
