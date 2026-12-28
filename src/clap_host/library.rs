//! CLAP's side of plugin library loading (`plugin_library` opens them):
//! one opened, initialized entry per file, with its factory.

use super::*;

/// One `.clap` file, opened once per process (never closed), its
/// `clap_entry.init` called once and its plugin factory asked for once
/// (`entry.h`: `init` "must only be called once" until a `deinit`, which
/// `deinit_entries` calls as the process ends). Shared by the scan and
/// every instance through `Arc`.
pub(super) struct ClapLibrary {
    /// Every instance holds a clone (`ClapPluginCore::_library`).
    pub(super) lib: Arc<LeakedLibrary>,
    pub(super) entry: *const ClapPluginEntry,
    /// `get_factory(CLAP_PLUGIN_FACTORY_ID)`; null when the file has none.
    pub(super) factory: *const ClapPluginFactory,
    /// Its preset-discovery factory, looked up at the first drop (`preset_discovery.rs`).
    pub(super) preset_discovery: Arc<PresetDiscovery>,
}

// The entry and factory are process-wide objects of a library that is
// never unloaded; the factory is called only under the module entry lock.
unsafe impl Send for ClapLibrary {}
unsafe impl Sync for ClapLibrary {}

static LIBRARIES: crate::plugin_library::PerLibrary<Arc<ClapLibrary>> =
    crate::plugin_library::PerLibrary::new();

/// Why a `.clap` file couldn't be entered.
#[derive(Debug, PartialEq)]
pub(super) enum OpenError {
    /// The `dlopen`/`dlsym` text.
    Load(String),
    NullEntry,
    PreOneZero,
    PathHasNul,
    InitFailed,
}

impl OpenError {
    /// The message for `name`'s load, or `None` for a scan's (which says
    /// it without a name).
    pub(super) fn message(&self, name: Option<&str>) -> String {
        match (self, name) {
            (Self::Load(text), _) => text.clone(),
            (Self::NullEntry, _) => "clap_entry is null".into(),
            (Self::PreOneZero, Some(name)) => {
                format!("{name} uses a pre-1.0 CLAP ABI, not supported")
            }
            (Self::PreOneZero, None) => "built for a pre-1.0 CLAP version".into(),
            (Self::PathHasNul, _) => "path contains a NUL byte".into(),
            (Self::InitFailed, Some(name)) => format!("{name} failed to init"),
            (Self::InitFailed, None) => "the plugin's init() failed".into(),
        }
    }
}

/// `path`'s library, entered and with its factory, opening it the first
/// time (under the module entry lock, `PerLibrary`). A failed `init` is
/// tried again next time (`entry.h`: the DSO is then uninitialized); the
/// file stays mapped either way, so `is_loaded` reports it from the
/// `dlopen` on.
pub(super) fn open_library(path: &std::path::Path) -> Result<Arc<ClapLibrary>, OpenError> {
    LIBRARIES.get_or_open(path, |path| unsafe {
        let lib = Arc::new(LeakedLibrary::new(
            open_library_eager(path).map_err(|e| OpenError::Load(e.to_string()))?,
        ));
        crate::plugin_library::note_kept_open(path);
        let entry: *const ClapPluginEntry = *lib
            .get::<*const ClapPluginEntry>(b"clap_entry\0")
            .map_err(|e| OpenError::Load(e.to_string()))?;
        if entry.is_null() {
            return Err(OpenError::NullEntry);
        }
        if (*entry).clap_version.major < 1 {
            return Err(OpenError::PreOneZero);
        }
        let path_c = CString::new(init_path(path).to_string_lossy().as_bytes())
            .map_err(|_| OpenError::PathHasNul)?;
        if !((*entry).init)(path_c.as_ptr()) {
            return Err(OpenError::InitFailed);
        }
        let factory = ((*entry).get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
            as *const ClapPluginFactory;
        Ok(Arc::new(ClapLibrary {
            lib,
            entry,
            factory,
            preset_discovery: PresetDiscovery::lazy(entry),
        }))
    })
}

/// `clap_entry.deinit` for every entered library no instance is alive of, so a plugin frees its
/// shared resources while the process is whole. Main thread, as the process ends.
// LINUX-CHECK: close the app after using a third-party CLAP plugin: it exits by itself, and the next start reports no crash.
pub(crate) fn deinit_entries() {
    deinit_idle(&LIBRARIES);
}

fn deinit_idle(libraries: &crate::plugin_library::PerLibrary<Arc<ClapLibrary>>) {
    libraries.end_idle(
        |library| &library.lib,
        |library| unsafe { ((*library.entry).deinit)() },
    );
}

/// The plugins whose `clap_entry.init` gets their bundle directory rather than their own
/// file, by binary file name. This breaks the CLAP spec on purpose (`entry.h`: on Linux the
/// path is the DSO's), for Ildaeil alone: DPF keeps the path `init` gets as the bundle path,
/// and Ildaeil looks there for the Carla tools it ships beside its binaries
/// (`carla-bridge-native`, `carla-discovery-native`, the bridges). Given its own file it
/// finds none and falls back to `/usr/lib/carla`, so without the distro's `carla` package
/// its plugin list stays empty. Only plugins that need it go here; every other plugin,
/// bundled or not, gets the spec's path.
const INIT_WITH_BUNDLE_DIR: &[&str] =
    &["Ildaeil-FX.clap", "Ildaeil-Synth.clap", "Ildaeil-MIDI.clap"];

/// What `clap_entry.init` is given for the library at `path`: the file itself, except for a
/// binary named in `INIT_WITH_BUNDLE_DIR` lying directly in a `*.clap` bundle directory that
/// holds `carla-bridge-native` (Ildaeil's layout), which gets that directory. The one place
/// that decides it: the scan, every load and the `SLIMPHONIC_PROBE` child all enter a
/// library through `open_library`.
pub(super) fn init_path(path: &std::path::Path) -> std::path::PathBuf {
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| INIT_WITH_BUNDLE_DIR.contains(&n));
    let bundle = path.parent().filter(|dir| {
        dir.extension().and_then(|e| e.to_str()) == Some("clap")
            && dir.join("carla-bridge-native").is_file()
    });
    match bundle {
        Some(dir) if named => dir.to_path_buf(),
        _ => path.to_path_buf(),
    }
}

/// Whether this process already has `path` open. Such a file must never
/// be replaced in place: the mapped library would SIGBUS.
pub fn is_loaded(path: &std::path::Path) -> bool {
    crate::plugin_library::is_kept_open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_library_without_an_instance_is_deinited_once() {
        thread_local!(static DEINITS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        unsafe extern "C" fn deinit() {
            DEINITS.set(DEINITS.get() + 1);
        }
        let file = crate::plugin_library::bundled_clap("slimphonic_test_probe", "test_probe.clap");
        let probe = open_library(&file).unwrap();
        let entry = unsafe {
            ClapPluginEntry {
                deinit,
                ..*probe.entry
            }
        };
        let libraries = crate::plugin_library::PerLibrary::new();
        let [_instance, ..] = ["busy.clap", "a.clap", "b.clap"].map(|name| {
            let library = libraries.get_or_open(name.as_ref(), |_| {
                Ok::<_, String>(Arc::new(ClapLibrary {
                    lib: Arc::new(LeakedLibrary::new(crate::platform::dylib::this())),
                    entry: &entry,
                    factory: probe.factory,
                    preset_discovery: probe.preset_discovery.clone(),
                }))
            });
            library.unwrap().lib.clone()
        });
        deinit_idle(&libraries);
        deinit_idle(&libraries);
        assert_eq!(DEINITS.get(), 2, "a and b once each, busy not");
    }
}
