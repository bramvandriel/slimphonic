//! The "Web" Browser tab's plugin catalogue: a curated, embedded manifest of
//! open-source plugins and everything that checks it. `plans/20261009.WebPluginCatalog.md`
//! has the design; `src/web_catalog/CLAUDE.md` names each file's concern.

pub(crate) mod archive;
pub(crate) mod content;
pub(crate) mod data_folder;
pub(crate) mod download;
pub(crate) mod editor_marks;
pub(crate) mod format;
pub(crate) mod github;
pub(crate) mod images;
pub(crate) mod install;
pub(crate) mod manifest;
pub(crate) mod probe;
pub(crate) mod refresh;
pub(crate) mod tools;
pub(crate) mod worker;

#[cfg(test)]
mod archive_tests;
#[cfg(test)]
mod availability_tests;
// Linux only, as every catalogue test gated below: the fake `curl` is a shell script.
#[cfg(all(test, target_os = "linux"))]
mod github_tests;
#[cfg(all(test, target_os = "linux"))]
mod image_tests;
#[cfg(test)]
pub(crate) mod install_tests;
#[cfg(test)]
mod probe_tests;
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod refresh_tests;
#[cfg(test)]
pub(crate) mod tools_tests;

use crate::platform::os::Os;

/// One system's catalogue.
pub(crate) struct SystemCatalogue {
    /// The key of its builds in an entry's `install` map.
    pub platform: &'static str,
    /// Its manifest's name in the catalogue repo and in the cache.
    pub file: &'static str,
    /// The copy shipped in the binary.
    pub embedded: &'static str,
}

/// `os`'s catalogue, `None` where none ships.
pub(crate) fn catalogue_on(os: Os) -> Option<SystemCatalogue> {
    match os {
        Os::Linux => Some(SystemCatalogue {
            platform: "linux-x86_64",
            file: "linux.json",
            embedded: include_str!("../../catalog/linux.json"),
        }),
        Os::Windows => Some(SystemCatalogue {
            platform: "windows-x86_64",
            file: "windows.json",
            embedded: include_str!("../../catalog/windows.json"),
        }),
        Os::MacOs => None,
    }
}

/// Whether the catalogue exists on `os`.
pub(crate) fn available_on(os: Os) -> bool {
    catalogue_on(os).is_some()
}

/// `available_on` for the system this build runs on; the Browser's "From web" rows and the
/// Manage plugins button draw only when it is true.
pub(crate) fn available_here() -> bool {
    available_on(current_os())
}

#[cfg(not(test))]
fn current_os() -> Os {
    Os::CURRENT
}

#[cfg(test)]
thread_local! {
    static PRETEND_OS: std::cell::Cell<Option<Os>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn current_os() -> Os {
    PRETEND_OS.with(|o| o.get()).unwrap_or(Os::CURRENT)
}

/// Test-only: draws as if this thread ran on `os` until the guard drops.
#[cfg(test)]
pub(crate) struct PretendOs;

#[cfg(test)]
impl PretendOs {
    pub(crate) fn new(os: Os) -> PretendOs {
        PRETEND_OS.with(|o| o.set(Some(os)));
        PretendOs
    }
}

#[cfg(test)]
impl Drop for PretendOs {
    fn drop(&mut self) {
        PRETEND_OS.with(|o| o.set(None));
    }
}
