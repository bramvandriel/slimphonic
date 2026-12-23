//! Opening a shared library: the one place the dynamic loader's flags and the running
//! executable's handle are named. `Library` is the OS's own type so VST3's module entry can
//! keep its raw-handle dance (`into_raw`/`from_raw`) without naming the OS.

use super::os::Os;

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

/// # Safety
/// Running the library's initialisers must be sound.
#[cfg(not(target_os = "linux"))]
pub(crate) unsafe fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    // WINDOWS: LoadLibraryExW flags; lazy binding does not exist on Windows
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

/// The file names `base`'s shared library goes by on `os`, best first.
pub(crate) fn file_names(os: Os, base: &str, major: u32) -> Vec<String> {
    match os {
        Os::Linux => vec![format!("lib{base}.so.{major}")],
        Os::Windows => vec![format!("{base}.dll"), format!("lib{base}-{major}.dll")],
        Os::MacOs => vec![format!("lib{base}.{major}.dylib")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_for_the_three_systems() {
        assert_eq!(file_names(Os::Linux, "sndfile", 1), ["libsndfile.so.1"]);
        assert_eq!(
            file_names(Os::Windows, "sndfile", 1),
            ["sndfile.dll", "libsndfile-1.dll"]
        );
        assert_eq!(file_names(Os::MacOs, "sndfile", 1), ["libsndfile.1.dylib"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn eager_open_of_a_missing_path_is_an_error() {
        let missing = std::path::Path::new("/nonexistent/slimphonic/libnothing.so");
        assert!(unsafe { open(missing) }.is_err());
    }
}
