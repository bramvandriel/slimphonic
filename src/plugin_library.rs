//! Opening a plugin's shared library: bound eagerly for every format
//! (CLAP, VST3, LADSPA), and for CLAP and VST3 never unloaded once
//! opened. Every format serializes its calls into a module's entry,
//! creation and teardown code through the one module entry lock
//! (`lock_module_entry`), and a format whose module needs entering does
//! it once per library (`PerLibrary`: CLAP's `init` and factory, VST3's
//! `ModuleEntry` and factory).

use crate::lock::LockIgnorePoison;
use crate::platform::dylib::Library;
use crate::platform::fs::{write_atomic, Durability};
use crate::platform::os::Os;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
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

/// When a file was last written and how large it is: a change of either means another file. For
/// a bundle it is taken of the binary inside, since the folder's own time does not move when
/// that is replaced.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
struct FileStamp {
    modified_ns: u64,
    size: u64,
}

impl FileStamp {
    fn of(path: &std::path::Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?;
        let modified = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(FileStamp {
            modified_ns: modified.as_nanos().try_into().ok()?,
            size: meta.len(),
        })
    }
}

/// Paths of plugin libraries this process has kept open (CLAP and VST3: never closed), so
/// an install can tell a mapped file from an idle one, each with its stamp when opened.
static KEPT_OPEN: std::sync::Mutex<Vec<(std::path::PathBuf, Option<FileStamp>)>> =
    std::sync::Mutex::new(Vec::new());

/// Records that `path` is open for the rest of the process.
pub(crate) fn note_kept_open(path: &std::path::Path) {
    use crate::lock::LockIgnorePoison;
    let mut open = KEPT_OPEN.lock_ignore_poison();
    if !open.iter().any(|(p, _)| p == path) {
        open.push((path.to_path_buf(), FileStamp::of(path)));
    }
}

/// Whether `note_kept_open` saw `path`.
pub(crate) fn is_kept_open(path: &std::path::Path) -> bool {
    use crate::lock::LockIgnorePoison;
    KEPT_OPEN
        .lock_ignore_poison()
        .iter()
        .any(|(p, _)| p == path)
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

/// The plugins one library file held. A failure is not kept: its cause can lie outside the file (a
/// missing system library), so every scan tries that file again.
#[derive(Serialize, Deserialize)]
struct KnownLibrary<T> {
    stamp: FileStamp,
    listed: Vec<T>,
}

/// The file a format's scan results are kept in between runs. Derived data: anything wrong
/// with it only means a full scan.
#[derive(Serialize, Deserialize)]
struct SavedScan<T> {
    /// The executable that wrote it. Another build may read plugins or this file differently.
    app: FileStamp,
    libraries: BTreeMap<String, KnownLibrary<T>>,
}

fn app_stamp() -> Option<FileStamp> {
    FileStamp::of(&std::env::current_exe().ok()?)
}

/// The libraries saved in `file`: none when there is no file or another build wrote it, an error
/// when it cannot be read.
fn read_saved<T: DeserializeOwned>(
    file: &std::path::Path,
) -> std::io::Result<BTreeMap<String, KnownLibrary<T>>> {
    let bytes = match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        read => read?,
    };
    let scan: SavedScan<T> = serde_json::from_slice(&bytes)?;
    let ours = Some(scan.app) == app_stamp();
    Ok(if ours {
        scan.libraries
    } else {
        BTreeMap::new()
    })
}

/// The libraries one scan need not open, and what it saves for the next run.
pub(crate) struct KnownLibraries<T> {
    file: Option<std::path::PathBuf>,
    saved: BTreeMap<String, KnownLibrary<T>>,
    /// Those this scan came across: a removed one is not saved again.
    current: BTreeMap<String, KnownLibrary<T>>,
    opened: usize,
    /// Of those opened.
    failed: usize,
}

impl<T: Clone + Serialize + DeserializeOwned> KnownLibraries<T> {
    /// What `file` holds; nothing without one, or with one that cannot be used (logged when it
    /// cannot be read).
    pub(crate) fn read(file: Option<std::path::PathBuf>) -> Self {
        let saved = file.as_deref().map_or(Ok(BTreeMap::new()), read_saved);
        KnownLibraries {
            saved: saved.unwrap_or_else(|why| {
                eprintln!("plugin scan: every file is opened: the saved scan is damaged or another build's: {why}");
                BTreeMap::new()
            }),
            file,
            current: BTreeMap::new(),
            opened: 0,
            failed: 0,
        }
    }

    /// `safety.load(path, open)`, or what that gave earlier while the file is unchanged.
    pub(crate) fn load(
        &mut self,
        safety: &ScanSafety,
        path: &std::path::Path,
        open: impl FnOnce(&std::path::Path) -> Result<Vec<T>, String>,
    ) -> Result<Vec<T>, String> {
        let key = path.to_str().filter(|_| !is_skipped(path, safety.skip));
        let (Some(key), Some(stamp)) = (key, FileStamp::of(path)) else {
            return safety.load(path, open);
        };
        if let Some(known) = self.saved.remove(key).filter(|known| known.stamp == stamp) {
            self.current.insert(key.to_string(), known);
        }
        // Also when two roots reach the same file.
        if let Some(known) = self.current.get(key) {
            return Ok(known.listed.clone());
        }
        self.opened += 1;
        let listed = safety.load(path, open).inspect_err(|_| self.failed += 1)?;
        // A library this process already had open answers as the file it was opened from,
        // whatever has replaced that since.
        let open_libraries = KEPT_OPEN.lock_ignore_poison();
        let opened_as = open_libraries.iter().find(|(p, _)| p == path);
        let known = KnownLibrary {
            stamp: opened_as.and_then(|(_, stamp)| *stamp).unwrap_or(stamp),
            listed: listed.clone(),
        };
        self.current.insert(key.to_string(), known);
        Ok(listed)
    }

    /// Saves what this scan came across, unless that is nothing new and nothing gone.
    fn write(self) {
        let (Some(file), Some(app)) = (self.file, app_stamp()) else {
            return;
        };
        let (found, opened) = (self.current.len() + self.failed, self.opened);
        eprintln!("plugin scan: {found} files, {opened} opened");
        if opened == self.failed && self.saved.is_empty() {
            return;
        }
        let libraries = self.current;
        let written = serde_json::to_vec(&SavedScan { app, libraries })
            .map_err(std::io::Error::from)
            .and_then(|bytes| {
                std::fs::create_dir_all(file.parent().unwrap_or(&file))?;
                write_atomic(&file, &bytes, Durability::Unsynced)
            });
        if let Err(e) = written {
            eprintln!("plugin scan: not saved: {e}");
        }
    }
}

/// Which libraries a rescan opens.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Rescan {
    /// Those new, changed or failed since the saved scan, as a start does.
    Changed,
    /// Every one: the saved scan is deleted (the Rescan pill in Manage plugins).
    Everything,
}

/// A format's scan, kept for the process: many tests build a `SlimphonicApp`, and a VST3
/// bundle without a moduleinfo is loaded to be listed. With a `saved_as` file name what each
/// library held is kept between runs too (`KnownLibraries`). `invalidate` makes the next scan
/// walk the disk.
pub(crate) struct ScanCache<T> {
    cached: std::sync::Mutex<Option<LibraryScan<T>>>,
    saved_as: Option<&'static str>,
}

impl<T: Clone + Serialize + DeserializeOwned> ScanCache<T> {
    /// `get_or_scan` whose `scan` opens only the libraries that changed since the last run.
    // LINUX-CHECK: start twice; the second start lists the same plugins and opens none, except libraries that failed to open, which are tried again at every scan (the "plugin scan: N files, 0 opened" log lines); replace one plugin file and start: only that one is scanned.
    pub(crate) fn get_or_scan_changed(
        &self,
        safety: &ScanSafety,
        scan: impl FnOnce(&mut KnownLibraries<T>) -> LibraryScan<T>,
    ) -> LibraryScan<T> {
        self.get_or_scan(safety, || {
            let mut known = KnownLibraries::read(self.saved_file());
            let found = scan(&mut known);
            known.write();
            found
        })
    }
}

impl<T: Clone> ScanCache<T> {
    pub(crate) const fn new(saved_as: Option<&'static str>) -> Self {
        ScanCache {
            cached: std::sync::Mutex::new(None),
            saved_as,
        }
    }

    fn saved_file(&self) -> Option<std::path::PathBuf> {
        Some(crate::settings::state_dir()?.join(self.saved_as?))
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

    pub(crate) fn invalidate(&self, rescan: Rescan) {
        *self.cached.lock_ignore_poison() = None;
        if rescan == Rescan::Changed {
            return;
        }
        match self.saved_file().map(std::fs::remove_file) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("plugin scan: the saved scan could not be deleted: {e}");
            }
            _ => {}
        }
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
        dir: "slimphonic_soundfont",
        file: "soundfont.clap",
        id: "com.slimphonic.soundfont",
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
    use crate::clap_host::ClapPluginInfo;
    use std::cell::{Cell, RefCell};

    fn counted(runs: &Cell<u32>) -> LibraryScan<u32> {
        runs.set(runs.get() + 1);
        LibraryScan::default()
    }

    #[test]
    fn a_scan_with_a_skip_list_is_never_cached() {
        let cache = ScanCache::new(None);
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

    /// Each row changes something, then starts the app again: which libraries that start opens.
    /// It must list what a scan that knows nothing lists, in the same order.
    #[test]
    fn a_start_opens_only_the_libraries_that_changed() {
        crate::settings::with_temp_config_home(|| {
            let root = test_tmp::TestDir::new("slimphonic_saved_scan");
            let put = |name: &str, text: &str, secs: u64| {
                let path = root.file(name, text);
                let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
                let file = std::fs::File::options().write(true).open(path).unwrap();
                file.set_modified(time).unwrap();
            };
            let cache = || ScanCache::<ClapPluginInfo>::new(Some("scan.json"));
            let file = cache().saved_file().unwrap();
            let damage = |change: &dyn Fn(String) -> String| {
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, change(text)).unwrap();
            };
            let opened = RefCell::new(Vec::new());
            let open = |path: &std::path::Path| {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                opened.borrow_mut().push(name);
                let text = std::fs::read_to_string(path).unwrap();
                if text.starts_with("broken") {
                    return Err(text);
                }
                Ok(vec![ClapPluginInfo {
                    path: path.to_path_buf(),
                    name: text,
                    features: vec!["reverb".into()],
                    ..Default::default()
                }])
            };
            let skip = RefCell::new(Vec::new());
            let a = root.join("a.clap");
            type Row<'a> = (&'a str, &'a dyn Fn(), &'a [&'a str]);
            let rows: &[Row] = &[
                ("the first start", &|| (), &["a", "bad"]),
                (
                    "nothing changed: a failure is tried again",
                    &|| (),
                    &["bad"],
                ),
                ("mended", &|| put("bad.clap", "good", 1), &["bad"]),
                ("nothing changed", &|| (), &[]),
                ("another size", &|| put("a.clap", "A two", 1), &["a"]),
                ("another time", &|| put("a.clap", "A two", 2), &["a"]),
                (
                    "a rescan after an install",
                    &|| {
                        put("b.clap", "B", 1);
                        cache().invalidate(Rescan::Changed);
                    },
                    &["b"],
                ),
                (
                    "a removed file",
                    &|| std::fs::remove_file(root.join("b.clap")).unwrap(),
                    &[],
                ),
                ("the same file back", &|| put("b.clap", "B", 1), &["b"]),
                ("quarantined", &|| skip.borrow_mut().push(a.clone()), &[]),
                ("released", &|| skip.borrow_mut().clear(), &["a"]),
                (
                    "the Rescan pill",
                    &|| cache().invalidate(Rescan::Everything),
                    &["a", "b", "bad"],
                ),
                ("empty", &|| damage(&|_| String::new()), &["a", "b", "bad"]),
                (
                    "cut short",
                    &|| damage(&|t| t[..t.len() / 2].into()),
                    &["a", "b", "bad"],
                ),
                (
                    "another shape",
                    &|| damage(&|t| t.replace("\"listed\":", "\"list\":")),
                    &["a", "b", "bad"],
                ),
                (
                    "another build's",
                    &|| damage(&|t| t.replacen("\"size\":", "\"size\":1", 1)),
                    &["a", "b", "bad"],
                ),
                ("nothing changed since", &|| (), &[]),
                (
                    "replaced while this process has it open",
                    &|| {
                        note_kept_open(&a);
                        put("a.clap", "A three", 3);
                    },
                    &["a"],
                ),
                ("so the next start opens it", &|| (), &["a"]),
            ];
            put("a.clap", "A", 1);
            put("bad.clap", "broken", 1);
            for (what, change, expected) in rows {
                change();
                let damaged = ["empty", "cut short", "another shape"].contains(what);
                let read = read_saved::<ClapPluginInfo>(&file);
                assert_eq!(read.is_err(), damaged, "a warning: {what}");
                let skipped = skip.borrow().clone();
                let safety = ScanSafety {
                    skip: &skipped,
                    arm: ScanSafety::NONE.arm,
                };
                let scan = |known: &mut KnownLibraries<ClapPluginInfo>| {
                    let mut scan = LibraryScan::default();
                    for path in plugins_under(root.path(), "clap") {
                        scan.record(&path, known.load(&safety, &path, open));
                    }
                    scan
                };
                let found = cache().get_or_scan_changed(&safety, scan);
                let mut names = opened.take();
                names.sort();
                assert_eq!(names, *expected, "opened: {what}");
                let full = scan(&mut KnownLibraries::read(None));
                opened.take();
                let listed = |scan: &LibraryScan<_>| serde_json::to_string(&scan.plugins).unwrap();
                assert_eq!(listed(&found), listed(&full), "{what}");
                assert_eq!(found.failed, full.failed, "{what}");
            }
        });
    }

    /// The scan asks the binary inside a bundle whether it changed, not the bundle.
    #[test]
    fn a_bundle_is_opened_again_only_when_its_binary_changed() {
        let root = test_tmp::TestDir::new("slimphonic_saved_bundle");
        let roots = [root.path().to_path_buf()];
        let opened = Cell::new(0);
        let arm = |_: &std::path::Path| {
            opened.set(opened.get() + 1);
            None
        };
        let safety = ScanSafety {
            skip: &[],
            arm: &arm,
        };
        let layout = bundle_binary(Os::CURRENT);
        let bundle = root.join("X.vst3");
        let binary = bundle.join(layout.subdir).join("X");
        let binary = binary.with_extension(layout.extension.unwrap_or(""));
        // Lists the bundle without a real library in it.
        let info = bundle.join("Contents/moduleinfo.json");
        let class = r#"{"Classes": [{"CID": "0102030405060708090A0B0C0D0E0F10",
            "Category": "Audio Module Class", "Name": "X", "Sub Categories": ["Fx"]}]}"#;
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&info, class).unwrap();
        let rows = [
            ("the first start", &binary, "one", 1),
            ("its moduleinfo", &info, &format!("{class} "), 0),
            ("the binary", &binary, "another", 1),
        ];
        for (what, file, text, expected) in rows {
            std::fs::write(file, text).unwrap();
            let mut known = KnownLibraries::read(Some(root.join("scan.json")));
            let scan = crate::vst3_host::scan_libraries(&roots, &safety, &mut known);
            known.write();
            assert_eq!((opened.take(), scan.plugins.len()), (expected, 1), "{what}");
        }
    }

    #[test]
    fn invalidate_makes_the_next_get_scan_again() {
        let cache = ScanCache::new(None);
        let runs = Cell::new(0);
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        cache.invalidate(Rescan::Changed);
        cache.get_or_scan(&ScanSafety::NONE, || counted(&runs));
        assert_eq!(runs.get(), 2);
    }
}
