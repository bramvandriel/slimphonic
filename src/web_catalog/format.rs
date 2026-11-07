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

/// CLAP's install folder: the first scan root under the home directory, because a set
/// `$CLAP_PATH` makes the scan ignore `~/.clap`; a folder inside this checkout's bundled
/// plugins is skipped (the scan lists those before `~/.clap` in a source tree).
pub(crate) fn clap_target_dir() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or("no home directory found")?;
    clap_target_in(
        &(PluginFormat::Clap.spec().scan_roots)(),
        &home,
        &bundled_plugins_root(),
    )
}

/// VST3's install folder: `~/.vst3`, which the scan always reads.
pub(crate) fn vst3_target_dir() -> Result<PathBuf, String> {
    Ok(dirs::home_dir()
        .ok_or("no home directory found")?
        .join(".vst3"))
}

fn bundled_plugins_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins")
}

fn clap_target_in(roots: &[PathBuf], home: &Path, bundled: &Path) -> Result<PathBuf, String> {
    roots
        .iter()
        .find(|r| r.starts_with(home) && !r.starts_with(bundled))
        .cloned()
        .ok_or_else(|| {
            "$CLAP_PATH is set and lists no folder under your home directory, where plugins can \
             be installed without a password; add ~/.clap to it or unset it"
                .to_string()
        })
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
        let target = clap_target_in(&roots, Path::new("/home/u"), Path::new("/src/plugins"));
        assert_eq!(target.unwrap(), Path::new("/home/u/plug"));
    }

    #[test]
    fn clap_skips_this_checkouts_bundled_plugin_folders() {
        let roots = paths(&["/usr/lib/clap", "/home/u/src/plugins/a", "/home/u/.clap"]);
        let bundled = Path::new("/home/u/src/plugins");
        let target = clap_target_in(&roots, Path::new("/home/u"), bundled);
        assert_eq!(target.unwrap(), Path::new("/home/u/.clap"));
    }

    #[test]
    fn clap_refuses_when_clap_path_leaves_no_home_folder() {
        let roots = paths(&["/opt/clap"]);
        let why = clap_target_in(&roots, Path::new("/home/u"), Path::new("/x")).unwrap_err();
        assert!(why.contains("$CLAP_PATH"), "{why}");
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
