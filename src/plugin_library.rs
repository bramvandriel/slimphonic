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

/// Modules whose init entry point has run in this process (canonical paths). A VST3 module
/// is entered once and never exited: it is never unloaded, and `ModuleEntry`/`ModuleExit`
/// are a refcounted pair in the SDK's own Linux module, so a second entry would only raise a
/// count no exit ever lowers. The same file under another path (a link) is one module, as
/// `dlopen` sees it.
static ENTERED_MODULES: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// Runs `entry` the first time `path`'s module is asked for and records it when it returns
/// `true`; later calls return `true` without running it. A failed entry is not recorded, so
/// the next open tries again. `entry` runs under the set's lock: one module is never entered
/// twice at once.
pub(crate) fn enter_module_once(path: &std::path::Path, entry: impl FnOnce() -> bool) -> bool {
    use crate::lock::LockIgnorePoison;
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut entered = ENTERED_MODULES.lock_ignore_poison();
    if entered.contains(&key) {
        return true;
    }
    let ok = entry();
    if ok {
        entered.push(key);
    }
    ok
}

/// Whether `path` is one of `skip` or lies inside one (a `.vst3` bundle's binary), compared
/// canonicalised where the file exists. The scans use it to leave out a quarantined library.
fn is_skipped(path: &std::path::Path, skip: &[std::path::PathBuf]) -> bool {
    if skip.is_empty() {
        return false;
    }
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let path = canon(path);
    skip.iter().any(|s| path.starts_with(canon(s)))
}

/// What a plugin scan leaves out, and what it holds around each library it opens. The one
/// rule for the CLAP and VST3 scans alike (LADSPA has no web-installed files).
pub(crate) struct ScanSafety<'a> {
    /// Libraries not opened at all: `skip` itself or anything inside it (`is_skipped`).
    pub(crate) skip: &'a [std::path::PathBuf],
    /// Runs right before a library is opened; what it returns is held until that one load
    /// has returned. The web catalogue arms a quarantine marker here
    /// (`web_catalog::probe::QuarantineWatch`), so a crash marks only the library it was in.
    pub(crate) arm: &'a dyn Fn(&std::path::Path) -> Option<crate::web_catalog::probe::Guard>,
}

#[cfg(test)]
fn arm_nothing(_: &std::path::Path) -> Option<crate::web_catalog::probe::Guard> {
    None
}

#[cfg(test)]
impl ScanSafety<'static> {
    /// Skips nothing, arms nothing.
    pub(crate) const NONE: ScanSafety<'static> = ScanSafety {
        skip: &[],
        arm: &arm_nothing,
    };
}

impl ScanSafety<'_> {
    /// `load(path)` with `arm`'s guard held around it, or `None` when `path` is skipped.
    pub(crate) fn load<T>(
        &self,
        path: &std::path::Path,
        load: impl FnOnce(&std::path::Path) -> T,
    ) -> Option<T> {
        if is_skipped(path, self.skip) {
            return None;
        }
        let _guard = (self.arm)(path);
        Some(load(path))
    }
}

/// Where a Linux plugin bundle directory keeps its binary: every `.vst3`
/// bundle, and a `.clap` bundle built the same way (Firefly Synth 2's
/// `FireflySynth2.clap/Contents/x86_64-linux/FireflySynth2.clap`).
pub(crate) const BUNDLE_BINARY_SUBDIR: &str = "Contents/x86_64-linux";

/// The binaries with extension `ext` ("clap", "so") inside the bundle
/// directory `bundle`: the files directly in it (Cardinal's `Cardinal.clap/`
/// holds one `.clap` per plugin there), else those in
/// `BUNDLE_BINARY_SUBDIR`. Sorted; empty when `bundle` is no directory.
/// Every place that looks inside a bundle (the CLAP and VST3 scans, the
/// install probe, "is it loaded") asks this.
pub(crate) fn bundle_binaries(bundle: &std::path::Path, ext: &str) -> Vec<std::path::PathBuf> {
    let files_in = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some(ext) && p.is_file())
            .collect();
        files.sort();
        files
    };
    let at_root = files_in(bundle);
    if !at_root.is_empty() {
        return at_root;
    }
    files_in(&bundle.join(BUNDLE_BINARY_SUBDIR))
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    /// One entry per module however often it is opened; a failure is retried; a link to an
    /// entered file is the same module.
    #[test]
    fn a_module_is_entered_once() {
        let tmp = crate::web_catalog::tools_tests::TempDir::new();
        let file = tmp.path().join("m.so");
        std::fs::write(&file, b"").unwrap();
        let link = tmp.path().join("link.so");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let mut calls = 0;
        assert!(!enter_module_once(&file, || {
            calls += 1;
            false
        }));
        for path in [&file, &file, &link] {
            assert!(enter_module_once(path, || {
                calls += 1;
                true
            }));
        }
        assert_eq!(calls, 2, "one failed entry, then one that held");
    }

    fn touch(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    /// Both layouts: binaries at the bundle root (Cardinal), or only in
    /// `Contents/x86_64-linux/` (Firefly Synth 2, every VST3); the root
    /// wins when both have some, and other extensions and directories are
    /// ignored.
    #[test]
    fn a_bundles_binary_is_found_in_either_layout() {
        let tmp = crate::web_catalog::tools_tests::TempDir::new();
        let flat = tmp.path().join("Cardinal.clap");
        touch(&flat.join("CardinalFX.clap"));
        touch(&flat.join("Cardinal.clap"));
        touch(&flat.join("README.txt"));
        std::fs::create_dir_all(flat.join("Sub.clap")).unwrap();
        assert_eq!(
            bundle_binaries(&flat, "clap"),
            [flat.join("Cardinal.clap"), flat.join("CardinalFX.clap")]
        );

        let nested = tmp.path().join("FireflySynth2.clap");
        let inner = nested.join("Contents/x86_64-linux/FireflySynth2.clap");
        touch(&inner);
        touch(&nested.join("Contents/Resources/x.clap"));
        assert_eq!(bundle_binaries(&nested, "clap"), [inner]);

        let vst3 = tmp.path().join("Surge XT.vst3");
        let so = vst3.join("Contents/x86_64-linux/Surge XT.so");
        touch(&so);
        assert_eq!(bundle_binaries(&vst3, "so"), [so]);

        assert!(bundle_binaries(&tmp.path().join("missing.clap"), "clap").is_empty());
        assert!(bundle_binaries(&flat.join("Cardinal.clap"), "clap").is_empty());
    }
}
