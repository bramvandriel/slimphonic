//! Opening a plugin's shared library: bound eagerly for every format
//! (CLAP, VST3, LADSPA), and for CLAP and VST3 never unloaded once
//! opened. Every format serializes its calls into a module's entry,
//! creation and teardown code through the one module entry lock
//! (`lock_module_entry`), and a format whose module needs entering does
//! it once per library (`PerLibrary`: CLAP's `init` and factory, VST3's
//! `ModuleEntry` and factory).

use crate::lock::LockIgnorePoison;
use crate::platform::dylib::Library;
use crate::platform::os::Os;
use std::sync::Arc;

/// `dlopen` with `RTLD_NOW`: with the default lazy binding a plugin's
/// first call into an external symbol resolves through the dynamic
/// linker's lock — on the audio thread, mid-block, racing a `dlopen` of
/// another plugin on the GUI thread (a real segfault inside `dlsym`).
/// Eager binding resolves everything here, on the serialized load path.
/// The OS's own `Library`, since VST3's `ModuleEntry` needs the raw handle.
pub(crate) fn open_library_eager(path: &std::path::Path) -> Result<Library, libloading::Error> {
    unsafe { crate::platform::dylib::open(path) }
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

/// Paths of plugin libraries this process has kept open (CLAP and VST3: never closed), so
/// an install can tell a mapped file from an idle one.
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

/// The module entry lock's state: which thread holds it and how often (it is reentrant).
struct EntryOwner {
    thread: Option<std::thread::ThreadId>,
    depth: usize,
}

static ENTRY_OWNER: std::sync::Mutex<EntryOwner> = std::sync::Mutex::new(EntryOwner {
    thread: None,
    depth: 0,
});
static ENTRY_FREED: std::sync::Condvar = std::sync::Condvar::new();

/// Holds the module entry lock until dropped (`lock_module_entry`). Not `Send`: it is
/// released on the thread that took it.
pub(crate) struct ModuleEntryGuard(std::marker::PhantomData<*const ()>);

/// Takes the module entry lock, which serializes, across the process and every format, the
/// calls that enter a plugin module (CLAP `clap_entry.init`/`get_factory`, VST3
/// `ModuleEntry`/`GetPluginFactory`, LADSPA `ladspa_descriptor`), create an instance (CLAP
/// `create_plugin` through activation, VST3 `createInstance` through the bring-up, LADSPA
/// `instantiate`) and tear one down (CLAP `destroy`, VST3 `terminate` and the last
/// `release`s, LADSPA `cleanup` and the `dlclose`). Reentrant: a load that fails and drops
/// what it made takes it again on the same thread.
///
/// Why: the specs put these calls on one thread (VST3's UI thread, CLAP's main thread,
/// lv2core's "Instantiation class"), and plugin frameworks depend on it. JUCE's message
/// thread is a `SharedResourcePointer`: when a module's last instance goes it stops that
/// thread, and a create on another thread in that window starts a new message thread under
/// the never re-created `MessageManager`, whose posts are then all refused, so every later
/// `MessageManagerLock` spins forever (Surge XT,
/// `vst3_host::live_surge_xt_vst3_load_racing_the_last_drop_never_hangs`). Parallel CLAP
/// loads of different files crashed inside Vital. Process-wide rather than per library:
/// frameworks share process state (X11, fontconfig, GL) across libraries, and the app does
/// all of this on its GUI thread, where the lock is uncontended, so it only orders the
/// parallel test threads and a scan against a load. Never taken around an editor view (an
/// attached JUCE view makes its thread JUCE's message thread; see `Vst3Gui`'s
/// `NativeGui::destroy`), nor on the audio thread, which never creates or drops a plugin.
pub(crate) fn lock_module_entry() -> ModuleEntryGuard {
    use crate::lock::LockIgnorePoison;
    let me = std::thread::current().id();
    let mut owner = ENTRY_OWNER.lock_ignore_poison();
    loop {
        match owner.thread {
            None => {
                owner.thread = Some(me);
                owner.depth = 1;
                break;
            }
            Some(holder) if holder == me => {
                owner.depth += 1;
                break;
            }
            Some(_) => owner = ENTRY_FREED.wait(owner).unwrap_or_else(|e| e.into_inner()),
        }
    }
    ModuleEntryGuard(std::marker::PhantomData)
}

impl Drop for ModuleEntryGuard {
    fn drop(&mut self) {
        use crate::lock::LockIgnorePoison;
        let mut owner = ENTRY_OWNER.lock_ignore_poison();
        owner.depth -= 1;
        if owner.depth == 0 {
            owner.thread = None;
            ENTRY_FREED.notify_one();
        }
    }
}

/// Whether this thread holds the module entry lock.
pub(crate) fn module_entry_held() -> bool {
    use crate::lock::LockIgnorePoison;
    ENTRY_OWNER.lock_ignore_poison().thread == Some(std::thread::current().id())
}

/// What a format makes once per plugin library and reuses for every later scan and load:
/// CLAP's initialized entry and its factory, VST3's entered module and its factory (an LV2
/// library's descriptors and `extension_data` answers next: lv2core forbids those calls
/// while anything else runs in the same library). Keyed by canonical path, so a link to an
/// opened file is the same library, as `dlopen` sees it.
pub(crate) struct PerLibrary<T> {
    opened: std::sync::Mutex<Vec<(std::path::PathBuf, T)>>,
}

impl<T: Clone> PerLibrary<T> {
    pub(crate) const fn new() -> Self {
        Self {
            opened: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The value `open` made the first time `path`'s library was asked for; `open` runs
    /// only then, under the module entry lock (taken here), so no library is ever entered
    /// twice or from two threads at once. A failure is not kept: the next call tries again.
    pub(crate) fn get_or_open<E>(
        &self,
        path: &std::path::Path,
        open: impl FnOnce(&std::path::Path) -> Result<T, E>,
    ) -> Result<T, E> {
        use crate::lock::LockIgnorePoison;
        let _entry = lock_module_entry();
        let key = crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let cached = self
            .opened
            .lock_ignore_poison()
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value.clone());
        if let Some(value) = cached {
            return Ok(value);
        }
        // The list's own lock is not held while the plugin's code runs.
        let value = open(path)?;
        self.opened.lock_ignore_poison().push((key, value.clone()));
        Ok(value)
    }

    /// Takes everything out, under the module entry lock, and calls `end` on what no instance
    /// is alive of: each instance holds a clone of its `lib`, so a count of one means none.
    pub(crate) fn end_idle(&self, lib: fn(&T) -> &Arc<LeakedLibrary>, end: unsafe fn(&T)) {
        let _entry = lock_module_entry();
        let opened = std::mem::take(&mut *self.opened.lock_ignore_poison());
        for (path, value) in opened {
            if Arc::strong_count(lib(&value)) > 1 {
                eprintln!("{} still has an instance, not exited", path.display());
                continue;
            }
            // SAFETY: entered once, no instance left, and out of the table: nothing calls it again.
            unsafe { end(&value) };
        }
    }
}

/// Whether `path` is one of `skip` or lies inside one (a `.vst3` bundle's binary), compared
/// canonicalised where the file exists. The scans use it to leave out a quarantined library.
pub(crate) fn is_skipped(path: &std::path::Path, skip: &[std::path::PathBuf]) -> bool {
    if skip.is_empty() {
        return false;
    }
    let canon = |p: &std::path::Path| {
        crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
    };
    let path = canon(path);
    skip.iter().any(|s| path.starts_with(canon(s)))
}

/// What a plugin scan leaves out, and what it holds around each library it opens. The one
/// rule for the CLAP, VST3 and LADSPA scans alike.
pub(crate) struct ScanSafety<'a> {
    /// Libraries not opened at all: `skip` itself or anything inside it (`is_skipped`).
    pub(crate) skip: &'a [std::path::PathBuf],
    /// Runs right before a library is opened; what it returns is held until that one load
    /// has returned. The app arms a quarantine marker here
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

/// Why a scan did not open a skipped (quarantined) library: the Browser's hover for it.
pub(crate) const QUARANTINED_REASON: &str =
    "it crashed the app while loading last time, so it was not loaded; choose Try again on its \
     entry in Manage plugins to load it again";

/// The same for a library the user brought themselves: Rescan loads it again.
pub(crate) const QUARANTINED_USER_REASON: &str =
    "it crashed the app while loading last time, so it was not loaded; press Rescan in Manage plugins to try it again";

impl ScanSafety<'_> {
    /// `load(path)` with `arm`'s guard held around it; a skipped `path` is not loaded and
    /// fails with `QUARANTINED_REASON`.
    pub(crate) fn load<T>(
        &self,
        path: &std::path::Path,
        load: impl FnOnce(&std::path::Path) -> Result<T, String>,
    ) -> Result<T, String> {
        if is_skipped(path, self.skip) {
            return Err(QUARANTINED_REASON.to_string());
        }
        let _guard = (self.arm)(path);
        load(path)
    }
}

/// A library file a scan could not list plugins from, and why (the loader's or the format's
/// own words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FailedLibrary {
    pub(crate) path: std::path::PathBuf,
    pub(crate) reason: String,
}

/// What one format's scan of its folders found: its plugins, and the library files it could
/// not load.
#[derive(Clone, Debug)]
pub(crate) struct LibraryScan<T> {
    pub(crate) plugins: Vec<T>,
    pub(crate) failed: Vec<FailedLibrary>,
}

impl<T> Default for LibraryScan<T> {
    fn default() -> Self {
        LibraryScan {
            plugins: Vec::new(),
            failed: Vec::new(),
        }
    }
}

impl<T> LibraryScan<T> {
    /// Adds what listing `path` gave: its plugins, or the file as failed (once, however many
    /// roots reach it).
    pub(crate) fn record(&mut self, path: &std::path::Path, listed: Result<Vec<T>, String>) {
        match listed {
            Ok(plugins) => self.plugins.extend(plugins),
            Err(reason) => {
                if !self.failed.iter().any(|f| f.path == path) {
                    self.failed.push(FailedLibrary {
                        path: path.to_path_buf(),
                        reason,
                    });
                }
            }
        }
    }
}

/// A format's scan, kept for the process: many tests build a `SlimphonicApp`, and a VST3
/// bundle without a moduleinfo is loaded to be listed. In memory only, so a new
/// classification rule needs no version; `invalidate` makes the next scan walk the disk.
pub(crate) struct ScanCache<T> {
    cached: std::sync::Mutex<Option<LibraryScan<T>>>,
}

impl<T: Clone> ScanCache<T> {
    pub(crate) const fn new() -> Self {
        ScanCache {
            cached: std::sync::Mutex::new(None),
        }
    }

    /// The cached scan, made by `scan` first when there is none. A scan under a skip list is
    /// never cached or served from the cache: it would hide the skipped libraries from later
    /// callers.
    pub(crate) fn get_or_scan(
        &self,
        safety: &ScanSafety,
        scan: impl FnOnce() -> LibraryScan<T>,
    ) -> LibraryScan<T> {
        if !safety.skip.is_empty() {
            return scan();
        }
        self.cached
            .lock_ignore_poison()
            .get_or_insert_with(scan)
            .clone()
    }

    pub(crate) fn invalidate(&self) {
        *self.cached.lock_ignore_poison() = None;
    }
}

/// One bundled plugin: its folder under `plugins/`, its committed `.clap` and its CLAP id.
pub(crate) struct BundledPlugin {
    pub dir: &'static str,
    pub file: &'static str,
    pub id: &'static str,
}

/// Every bundled plugin, the one table the scan, `main.rs`'s id constants and the
/// committed-binary audit read. A new bundled plugin is added here and in
/// `tools/install_clap_plugins.sh`; a test checks both against `plugins/`. The test probe is
/// deliberately absent (never scanned), and so is the Groovebox: the Drum Kit's binary under a
/// second id.
pub(crate) const BUNDLED: &[BundledPlugin] = &[
    BundledPlugin {
        dir: "slimphonic_arpeggiatore",
        file: "arpeggiatore.clap",
        id: "com.slimphonic.arpeggiatore",
    },
    BundledPlugin {
        dir: "slimphonic_chorus",
        file: "chorus.clap",
        id: "com.slimphonic.chorus",
    },
    BundledPlugin {
        dir: "slimphonic_compressor",
        file: "compressor.clap",
        id: "com.slimphonic.compressor",
    },
    BundledPlugin {
        dir: "slimphonic_deesser",
        file: "deesser.clap",
        id: "com.slimphonic.deesser",
    },
    BundledPlugin {
        dir: "slimphonic_delay",
        file: "delay.clap",
        id: "com.slimphonic.delay",
    },
    BundledPlugin {
        dir: "slimphonic_drumkit",
        file: "drumkit.clap",
        id: "com.slimphonic.drumkit",
    },
    BundledPlugin {
        dir: "slimphonic_flanger",
        file: "flanger.clap",
        id: "com.slimphonic.flanger",
    },
    BundledPlugin {
        dir: "slimphonic_gate",
        file: "gate.clap",
        id: "com.slimphonic.gate",
    },
    BundledPlugin {
        dir: "slimphonic_limiter",
        file: "limiter.clap",
        id: "com.slimphonic.limiter",
    },
    BundledPlugin {
        dir: "slimphonic_luthier",
        file: "luthier.clap",
        id: "com.slimphonic.luthier",
    },
    BundledPlugin {
        dir: "slimphonic_meter_bridge",
        file: "meter_bridge.clap",
        id: "com.slimphonic.meter_bridge",
    },
    BundledPlugin {
        dir: "slimphonic_parametric_eq",
        file: "parametric_eq.clap",
        id: "com.slimphonic.parametric-eq",
    },
    BundledPlugin {
        dir: "slimphonic_phaser",
        file: "phaser.clap",
        id: "com.slimphonic.phaser",
    },
    BundledPlugin {
        dir: "slimphonic_piano",
        file: "piano.clap",
        id: "com.slimphonic.piano",
    },
    BundledPlugin {
        dir: "slimphonic_reverb",
        file: "reverb.clap",
        id: "com.slimphonic.reverb",
    },
    BundledPlugin {
        dir: "slimphonic_sampler",
        file: "sampler.clap",
        id: "com.slimphonic.sampler",
    },
    BundledPlugin {
        dir: "slimphonic_saturation",
        file: "saturation.clap",
        id: "com.slimphonic.saturation",
    },
    BundledPlugin {
        dir: "slimphonic_stereo_imager",
        file: "stereo_imager.clap",
        id: "com.slimphonic.stereo_imager",
    },
    BundledPlugin {
        dir: "slimphonic_transient_shaper",
        file: "transient_shaper.clap",
        id: "com.slimphonic.transient_shaper",
    },
    BundledPlugin {
        dir: "slimphonic_triadic_synth",
        file: "triadic_synth.clap",
        id: "com.slimphonic.triadic_synth",
    },
    BundledPlugin {
        dir: "slimphonic_winds",
        file: "winds.clap",
        id: "com.slimphonic.winds",
    },
    BundledPlugin {
        dir: "slimphonic_wummsgeber",
        file: "wummsgeber.clap",
        id: "com.slimphonic.wummsgeber",
    },
    BundledPlugin {
        dir: "slimphonic_zuiver",
        file: "zuiver.clap",
        id: "com.slimphonic.zuiver",
    },
];

/// The bundled plugin in folder `dir`; a compile error in a `const` when `BUNDLED` has none.
pub(crate) const fn bundled_plugin(dir: &str) -> &'static BundledPlugin {
    let mut i = 0;
    while i < BUNDLED.len() {
        if bytes_equal(BUNDLED[i].dir.as_bytes(), dir.as_bytes()) {
            return &BUNDLED[i];
        }
        i += 1;
    }
    panic!("no such bundled plugin")
}

/// The CLAP id of the bundled plugin in folder `dir`.
pub(crate) const fn bundled_id(dir: &str) -> &'static str {
    bundled_plugin(dir).id
}

impl BundledPlugin {
    /// Its committed binary for this system.
    pub(crate) fn path(&self) -> std::path::PathBuf {
        bundled_clap(self.dir, self.file)
    }
}

const fn bytes_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The source checkout this binary was built in; `None` in a packaged build
/// (`scripts/release.sh` sets `SLIMPHONIC_INSTALLED`), which carries no build path.
pub(crate) const CHECKOUT: Option<&str> = match option_env!("SLIMPHONIC_INSTALLED") {
    Some(_) => None,
    None => Some(env!("CARGO_MANIFEST_DIR")),
};

/// Where the bundled resources live. The root
/// mirrors the checkout (`plugins/`, `assets/presets/`, `assets/drumkits/`). In order:
/// `$SLIMPHONIC_DATA_DIR` when not empty, `<exe folder>/../lib/slimphonic` when it exists
/// (an installed layout), else the checkout.
fn resolve_resources_root(
    env_value: Option<&str>,
    exe: Option<&std::path::Path>,
    checkout: &std::path::Path,
) -> std::path::PathBuf {
    if let Some(dir) = env_value.filter(|dir| !dir.is_empty()) {
        return dir.into();
    }
    exe.and_then(|exe| exe.parent())
        .map(|bin| bin.join("../lib/slimphonic"))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| checkout.to_path_buf())
}

/// The resources root, resolved once per process. A plugin-host child is the same
/// executable with the same environment, so it agrees.
pub(crate) fn resources_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        resolve_resources_root(
            std::env::var("SLIMPHONIC_DATA_DIR").ok().as_deref(),
            std::env::current_exe().ok().as_deref(),
            std::path::Path::new(CHECKOUT.unwrap_or("/usr/lib/slimphonic")),
        )
    })
}

/// The `plugins/` folder of the resources root.
pub(crate) fn bundled_plugins_root() -> std::path::PathBuf {
    resources_root().join("plugins")
}

/// The folder holding one bundled plugin's committed binary for this system:
/// `plugins/<crate_dir>/<target triple>/`. The only place that path is spelled out.
pub(crate) fn bundled_plugin_dir(crate_dir: &str) -> std::path::PathBuf {
    bundled_plugins_root()
        .join(crate_dir)
        .join(Os::CURRENT.target_folder())
}

/// One bundled plugin's committed binary, e.g. `bundled_clap("slimphonic_gate", "gate.clap")`.
pub(crate) fn bundled_clap(crate_dir: &str, file: &str) -> std::path::PathBuf {
    bundled_plugin_dir(crate_dir).join(file)
}

/// Where a plugin bundle directory keeps its binary on one system, and that binary's
/// extension (`None`: a Mach-O with no extension).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BundleBinary {
    pub subdir: &'static str,
    pub extension: Option<&'static str>,
}

/// The one table of the bundle binary: every `.vst3` bundle, and a `.clap` bundle built the
/// same way (Firefly Synth 2's `FireflySynth2.clap/Contents/x86_64-linux/FireflySynth2.clap`).
/// The extension is VST3's; a CLAP bundle's binaries are asked for as "clap".
pub(crate) fn bundle_binary(os: Os) -> BundleBinary {
    match os {
        Os::Linux => BundleBinary {
            subdir: "Contents/x86_64-linux",
            extension: Some("so"),
        },
        Os::Windows => BundleBinary {
            subdir: "Contents/x86_64-win",
            extension: Some("vst3"),
        },
        Os::MacOs => BundleBinary {
            subdir: "Contents/MacOS",
            extension: None,
        },
    }
}

/// How many folders below a scan root plugins are looked for (vendor/product/version).
const SCAN_DEPTH: usize = 3;

/// Every file and bundle directory named `*.ext` in the scan root `root` and its plain
/// subfolders, the nearest to the root first. A bundle is not walked, and neither is a link to
/// a folder (it can lead back up the tree, or into a plugin's data): with `SCAN_DEPTH` that
/// keeps the start-up walk finite and cheap. Nor is a folder the catalogue's installer left
/// aside: it holds a replaced or uninstalled plugin.
pub(crate) fn plugins_under(root: &std::path::Path, ext: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    for _ in 0..=SCAN_DEPTH {
        let mut deeper = Vec::new();
        for entry in folders
            .iter()
            .flat_map(std::fs::read_dir)
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let name = entry.file_name();
            if path.extension().and_then(|e| e.to_str()) == Some(ext) {
                found.push(path);
            } else if entry.file_type().is_ok_and(|t| t.is_dir())
                && crate::web_catalog::install::leftover_pid(&name.to_string_lossy()).is_none()
            {
                deeper.push(path);
            }
        }
        folders = deeper;
    }
    found
}

/// The binaries with extension `ext` ("clap", "so") inside the bundle
/// directory `bundle`: the files directly in it (Cardinal's `Cardinal.clap/`
/// holds one `.clap` per plugin there), else those in this system's
/// `bundle_binary` folder. Sorted; empty when `bundle` is no directory.
/// Every place that looks inside a bundle (the CLAP and VST3 scans, the
/// install probe, "is it loaded") asks this.
pub(crate) fn bundle_binaries(bundle: &std::path::Path, ext: &str) -> Vec<std::path::PathBuf> {
    bundle_binaries_with(Os::CURRENT, bundle, Some(ext))
}

/// `bundle_binaries` for a format's own extension (`FormatSpec::bundle_binary_extension`),
/// which is `None` for a Mach-O binary.
pub(crate) fn bundle_binaries_with(
    os: Os,
    bundle: &std::path::Path,
    ext: Option<&str>,
) -> Vec<std::path::PathBuf> {
    let files_in = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == ext && p.is_file())
            .collect();
        files.sort();
        files
    };
    let at_root = files_in(bundle);
    if !at_root.is_empty() {
        return at_root;
    }
    files_in(&bundle.join(bundle_binary(os).subdir))
}

/// The binaries of a `.vst3` bundle on this system.
pub(crate) fn vst3_bundle_binaries(bundle: &std::path::Path) -> Vec<std::path::PathBuf> {
    vst3_binaries_with(Os::CURRENT, bundle)
}

/// Whether a `.vst3` that is a file, not a bundle directory, is itself the module on `os`:
/// Windows' older single-file layout (a renamed DLL), still shipped by many plugins.
pub(crate) fn single_file_vst3(os: Os) -> bool {
    match os {
        Os::Windows => true,
        Os::Linux | Os::MacOs => false,
    }
}

fn vst3_binaries_with(os: Os, bundle: &std::path::Path) -> Vec<std::path::PathBuf> {
    if single_file_vst3(os) && bundle.is_file() {
        return vec![bundle.to_path_buf()];
    }
    bundle_binaries_with(os, bundle, bundle_binary(os).extension)
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    #[test]
    fn the_bundled_table_matches_the_plugins_folder_and_the_install_script() {
        let mut on_disk: Vec<String> = std::fs::read_dir(bundled_plugins_root())
            .expect("the plugins folder")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.starts_with("slimphonic_") && name != "slimphonic_test_probe")
            .collect();
        on_disk.sort();
        let mut in_table: Vec<&str> = BUNDLED.iter().map(|plugin| plugin.dir).collect();
        in_table.sort();
        assert_eq!(
            on_disk, in_table,
            "plugins/ and plugin_library::BUNDLED disagree"
        );

        let script = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/install_clap_plugins.sh"),
        )
        .expect("the install script");
        for plugin in BUNDLED {
            let line = format!("\"{0}:lib{0}.so:{1}\"", plugin.dir, plugin.file);
            assert!(
                script.contains(&line),
                "install_clap_plugins.sh lacks {line}"
            );
            let source =
                std::fs::read_to_string(bundled_plugins_root().join(plugin.dir).join("src/lib.rs"))
                    .expect("the plugin's lib.rs");
            assert!(
                source.contains(&format!("\"{}\"", plugin.id)),
                "{} does not carry the id {}",
                plugin.dir,
                plugin.id
            );
        }
    }

    #[test]
    fn the_resources_root_is_env_then_installed_folder_then_checkout() {
        let dir = test_tmp::TestDir::new("resources_root");
        std::fs::create_dir_all(dir.join("lib/slimphonic")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let exe = dir.join("bin/slimphonic");
        let lone_exe = dir.join("lone/bin/slimphonic");
        let checkout = dir.join("checkout");
        let installed = dir.join("bin/../lib/slimphonic");
        let rows = [
            (Some("/opt/data"), &exe, "/opt/data".into()),
            (Some(""), &exe, installed.clone()),
            (None, &exe, installed),
            (None, &lone_exe, checkout.clone()),
        ];
        for (env, exe, root) in rows {
            let got = resolve_resources_root(env, Some(exe), &checkout);
            assert_eq!(got, root, "env {env:?}, exe {exe:?}");
        }
    }

    #[test]
    fn bundled_clap_joins_crate_target_and_file() {
        let path = bundled_clap("slimphonic_gate", "gate.clap");
        let tail: std::path::PathBuf = [
            "plugins",
            "slimphonic_gate",
            Os::CURRENT.target_folder(),
            "gate.clap",
        ]
        .iter()
        .collect();
        assert!(path.starts_with(env!("CARGO_MANIFEST_DIR")), "{path:?}");
        assert!(path.ends_with(tail), "{path:?}");
        assert_eq!(
            bundled_plugin_dir("slimphonic_gate").join("gate.clap"),
            path
        );
    }

    /// One open per library however often it is asked for, under the entry lock; a failure
    /// is retried; a link to an opened file is the same library.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_library_is_opened_once() {
        let tmp = test_tmp::TestDir::new("slim-tools");
        let file = tmp.path().join("m.so");
        std::fs::write(&file, b"").unwrap();
        let link = tmp.path().join("link.so");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let libraries = PerLibrary::<u32>::new();
        let mut calls = 0;
        assert!(libraries
            .get_or_open(&file, |_| {
                calls += 1;
                Err(())
            })
            .is_err());
        for path in [&file, &file, &link] {
            let value = libraries.get_or_open(path, |_| {
                calls += 1;
                assert!(module_entry_held(), "opened under the entry lock");
                Ok::<_, ()>(calls)
            });
            assert_eq!(value, Ok(2));
        }
        assert_eq!(calls, 2, "one failed open, then one that held");
    }

    /// The lock is reentrant on its own thread and excludes every other thread until the
    /// outermost guard drops.
    #[test]
    fn the_entry_lock_is_reentrant_and_exclusive() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let inside = AtomicUsize::new(0);
        let overlaps = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        let outer = lock_module_entry();
                        let inner = lock_module_entry();
                        if inside.fetch_add(1, Ordering::SeqCst) != 0 {
                            overlaps.fetch_add(1, Ordering::SeqCst);
                        }
                        std::thread::sleep(std::time::Duration::from_micros(50));
                        drop(inner);
                        assert!(module_entry_held(), "still held by the outer guard");
                        inside.fetch_sub(1, Ordering::SeqCst);
                        drop(outer);
                    }
                    assert!(!module_entry_held());
                });
            }
        });
        assert_eq!(overlaps.load(Ordering::SeqCst), 0);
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
        let tmp = test_tmp::TestDir::new("slim-tools");
        let flat = tmp.path().join("Cardinal.clap");
        touch(&flat.join("CardinalFX.clap"));
        touch(&flat.join("Cardinal.clap"));
        touch(&flat.join("README.txt"));
        std::fs::create_dir_all(flat.join("Sub.clap")).unwrap();
        assert_eq!(
            bundle_binaries(&flat, "clap"),
            [flat.join("Cardinal.clap"), flat.join("CardinalFX.clap")]
        );

        // This system's layout: Contents/x86_64-linux/*.so, Contents/x86_64-win/*.vst3.
        let layout = bundle_binary(Os::CURRENT);
        let ext = layout.extension.expect("a binary extension on this system");
        let nested = tmp.path().join("FireflySynth2.clap");
        let inner = nested.join(layout.subdir).join("FireflySynth2.clap");
        touch(&inner);
        touch(&nested.join("Contents/Resources/x.clap"));
        assert_eq!(bundle_binaries(&nested, "clap"), [inner]);

        let vst3 = tmp.path().join("Surge XT.vst3");
        let binary = vst3.join(layout.subdir).join(format!("Surge XT.{ext}"));
        touch(&binary);
        assert_eq!(bundle_binaries(&vst3, ext), [binary]);

        assert!(bundle_binaries(&tmp.path().join("missing.clap"), "clap").is_empty());
        assert!(bundle_binaries(&flat.join("Cardinal.clap"), "clap").is_empty());
    }

    /// A `.vst3` file (no bundle directory) is the module itself on Windows, nothing on the
    /// other systems.
    #[test]
    fn a_single_file_vst3_is_its_own_binary_on_windows_only() {
        let tmp = test_tmp::TestDir::new("slim-tools");
        let file = tmp.path().join("Vital.vst3");
        touch(&file);
        assert_eq!(
            vst3_binaries_with(Os::Windows, &file),
            std::slice::from_ref(&file)
        );
        assert!(vst3_binaries_with(Os::Linux, &file).is_empty());
        assert!(vst3_binaries_with(Os::MacOs, &file).is_empty());
    }

    #[test]
    fn bundle_binary_per_os() {
        let linux = bundle_binary(Os::Linux);
        assert_eq!(
            (linux.subdir, linux.extension),
            ("Contents/x86_64-linux", Some("so"))
        );
        let windows = bundle_binary(Os::Windows);
        assert_eq!(
            (windows.subdir, windows.extension),
            ("Contents/x86_64-win", Some("vst3"))
        );
        let mac = bundle_binary(Os::MacOs);
        assert_eq!((mac.subdir, mac.extension), ("Contents/MacOS", None));

        let tmp = test_tmp::TestDir::new("slim-tools");
        let bundle = tmp.path().join("X.vst3");
        let mach_o = bundle.join("Contents/MacOS/X");
        touch(&mach_o);
        touch(&bundle.join("Contents/MacOS/X.txt"));
        assert_eq!(
            bundle_binaries_with(Os::MacOs, &bundle, mac.extension),
            [mach_o]
        );
        assert!(bundle_binaries_with(Os::Linux, &bundle, Some("so")).is_empty());
    }
}

#[cfg(test)]
mod scan_cache_tests {
    use super::*;
    use std::cell::Cell;

    fn counted(runs: &Cell<u32>) -> LibraryScan<u32> {
        runs.set(runs.get() + 1);
        LibraryScan::default()
    }

    #[test]
    fn a_scan_with_a_skip_list_is_never_cached() {
        let cache = ScanCache::new();
        let runs = Cell::new(0);
        let skip = [std::path::PathBuf::from("/quarantined")];
        let skipping = ScanSafety {
            skip: &skip,
            arm: ScanSafety::NONE.arm,
        };
        cache.get_or_scan(&skipping, || counted(&runs));
        cache.get_or_scan(&skipping, || counted(&runs));
        assert_eq!(runs.get(), 2);
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        assert_eq!(
            runs.get(),
            3,
            "a plain scan is cached once, after the skipping ones"
        );
    }

    #[test]
    fn invalidate_makes_the_next_get_scan_again() {
        let cache = ScanCache::new();
        let runs = Cell::new(0);
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        cache.invalidate();
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        assert_eq!(runs.get(), 2);
    }
}
