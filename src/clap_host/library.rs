//! CLAP's side of plugin library loading (`plugin_library` opens them):
//! one opened, initialized entry per file, with its factory.

use super::*;

/// One `.clap` file, opened once per process (never closed), its
/// `clap_entry.init` called once and its plugin factory asked for once
/// (`entry.h`: `init` "must only be called once" until a `deinit`, which
/// this host never calls since the library stays loaded). Shared by the
/// scan and every instance through `Arc`.
pub(super) struct ClapLibrary {
    pub(super) lib: Arc<LeakedLibrary>,
    /// For tests that drive a plugin through its entry themselves.
    #[cfg(test)]
    pub(super) entry: *const ClapPluginEntry,
    /// `get_factory(CLAP_PLUGIN_FACTORY_ID)`; null when the file has none.
    pub(super) factory: *const ClapPluginFactory,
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
        let path_c =
            CString::new(path.to_string_lossy().as_bytes()).map_err(|_| OpenError::PathHasNul)?;
        if !((*entry).init)(path_c.as_ptr()) {
            return Err(OpenError::InitFailed);
        }
        let factory = ((*entry).get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
            as *const ClapPluginFactory;
        Ok(Arc::new(ClapLibrary {
            lib,
            #[cfg(test)]
            entry,
            factory,
        }))
    })
}

/// Whether this process already has `path` open. Such a file must never
/// be replaced in place: the mapped library would SIGBUS.
pub fn is_loaded(path: &std::path::Path) -> bool {
    crate::plugin_library::is_kept_open(path)
}
