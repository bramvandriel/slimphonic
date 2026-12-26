//! What the catalogue asks of a plugin format: whether an entry lists it, where it is
//! installed, whether this process has one loaded and whether a track uses it. Each answer
//! comes from the format's `plugin_format::CatalogueSpec`; everything above (`install.rs`,
//! `archive.rs`) stays format-agnostic.

use std::path::{Path, PathBuf};

use super::manifest::Entry;
use crate::platform::os::Os;
use crate::plugin_format::{CatalogueSpec, EntryFormat, PluginFormat};

impl PluginFormat {
    fn catalogue(self) -> Option<&'static CatalogueSpec> {
        self.spec().catalogue.as_ref()
    }

    /// The entry's side of this format, `None` when it lists it not at all.
    pub(crate) fn in_entry(self, entry: &Entry) -> Option<EntryFormat<'_>> {
        self.catalogue().and_then(|c| (c.in_entry)(entry))
    }

    /// Which format an entry installs: the preferred one it has archive globs for (decision 5:
    /// never both formats of one plugin), so CLAP whenever the entry has it.
    pub(crate) fn chosen_for(entry: &Entry) -> Option<PluginFormat> {
        PluginFormat::catalogue_formats().find(|f| !f.globs(entry).is_empty())
    }

    /// The entry's archive globs for this format.
    pub(crate) fn globs(self, entry: &Entry) -> &[String] {
        self.in_entry(entry).map_or(&[][..], |f| f.globs)
    }

    /// The ids the entry's scanned plugins carry in this format (`PluginKey` ids: CLAP plugin
    /// ids, VST3 class ids as lowercase hex).
    pub(crate) fn ids(self, entry: &Entry) -> &[String] {
        self.in_entry(entry).map_or(&[][..], |f| f.ids)
    }

    /// The folder installs go to.
    pub(crate) fn target_dir(self) -> Result<PathBuf, String> {
        match self.catalogue() {
            Some(c) => (c.target_dir)(),
            None => Err(format!(
                "{} plugins are not installed here",
                self.spec().label
            )),
        }
    }

    /// Has this process loaded the library at `path` (a file, or a bundle directory)? A loaded
    /// library is never unloaded, so a replaced or removed one takes effect at restart.
    pub(crate) fn is_loaded(self, path: &Path) -> bool {
        let Some(catalogue) = self.catalogue() else {
            return false;
        };
        (catalogue.is_loaded)(path)
            || self.spec().bundle_binary_extension.is_some_and(|ext_of| {
                let os = Os::CURRENT;
                crate::plugin_library::bundle_binaries_with(os, path, ext_of(os))
                    .iter()
                    .any(|f| (catalogue.is_loaded)(f))
            })
    }

    /// Does a track or chain use the library at `path`? `in_use` holds every loaded plugin's
    /// library path; one inside a bundle directory counts for the bundle.
    pub(crate) fn in_use(self, path: &Path, in_use: &[PathBuf]) -> bool {
        in_use.iter().any(|used| used.starts_with(path))
    }
}

/// CLAP's install folder: the first scan root under the home directory (a `$CLAP_PATH` one
/// wins over `~/.clap`, which the scan always reads); a folder inside this checkout's bundled
/// plugins is skipped (the scan lists those before `~/.clap` in a source tree).
pub(crate) fn clap_target_dir() -> Result<PathBuf, String> {
    target_dir_in(&(PluginFormat::Clap.spec().scan_roots)(), ".clap")
}

/// VST3's install folder: the user folder every scan reads (`~/.vst3` on Linux), whatever
/// `$VST3_PATH` adds.
pub(crate) fn vst3_target_dir() -> Result<PathBuf, String> {
    target_dir_in(&crate::vst3_host::scan_roots_with(None), ".vst3")
}

fn target_dir_in(roots: &[PathBuf], fallback: &str) -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or("no home directory found")?;
    let bundled = crate::plugin_library::bundled_plugins_root();
    // Linux's scans always read the fallback; Windows' never do, so a plugin there is lost.
    first_user_root(roots, &home, &bundled)
        .or_else(|| (!cfg!(windows)).then(|| home.join(fallback)))
        .ok_or_else(|| "no plugin folder of yours is scanned on this system".into())
}

fn first_user_root(roots: &[PathBuf], home: &Path, bundled: &Path) -> Option<PathBuf> {
    roots
        .iter()
        .find(|r| r.starts_with(home) && !r.starts_with(bundled))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn clap_installs_into_the_first_root_under_home() {
        let roots = paths(&["/usr/lib/clap", "/home/u/plug", "/home/u/.clap"]);
        let target = first_user_root(&roots, Path::new("/home/u"), Path::new("/src/plugins"));
        assert_eq!(target.unwrap(), Path::new("/home/u/plug"));
    }

    #[test]
    fn clap_skips_this_checkouts_bundled_plugin_folders() {
        let roots = paths(&["/usr/lib/clap", "/home/u/src/plugins/a", "/home/u/.clap"]);
        let bundled = Path::new("/home/u/src/plugins");
        let target = first_user_root(&roots, Path::new("/home/u"), bundled);
        assert_eq!(target.unwrap(), Path::new("/home/u/.clap"));
    }

    #[test]
    fn every_format_installs_into_a_folder_its_scan_reads() {
        for format in PluginFormat::catalogue_formats() {
            let target = format.target_dir().unwrap();
            let roots = (format.spec().scan_roots)();
            assert!(roots.contains(&target), "{target:?} is not in {roots:?}");
        }
        assert_eq!(target_dir_in(&[], ".vst3").is_err(), cfg!(windows));
    }

    #[test]
    fn a_library_inside_a_used_bundle_counts_as_in_use() {
        let used = paths(&["/t/B.vst3/Contents/x86_64-linux/b.so", "/t/F.clap"]);
        assert!(PluginFormat::Vst3.in_use(Path::new("/t/B.vst3"), &used));
        assert!(PluginFormat::Clap.in_use(Path::new("/t/F.clap"), &used));
        assert!(!PluginFormat::Clap.in_use(Path::new("/t/F.cla"), &used));
        assert!(!PluginFormat::Clap.in_use(Path::new("/t/Other.clap"), &used));
    }
}
