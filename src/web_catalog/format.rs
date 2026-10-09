//! The two plugin formats and the only place the catalogue branches on them: where each is
//! installed, what its files look like, whether this process has one loaded and whether a
//! track uses it. Everything above (`install.rs`, `archive.rs`) stays format-agnostic.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Format {
    Clap,
    Vst3,
}

/// Where a Linux `.vst3` bundle's binary lives.
const VST3_SO_SUBDIR: &str = "Contents/x86_64-linux";

impl Format {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
        }
    }

    /// Which format an entry installs: CLAP whenever the entry has it (decision 5: never both
    /// formats of one plugin), VST3 only for a VST3-only entry.
    pub(crate) fn chosen_for(entry: &Entry) -> Option<Format> {
        let clap = entry
            .formats
            .clap
            .as_ref()
            .is_some_and(|c| !c.paths.is_empty());
        let vst3 = entry
            .formats
            .vst3
            .as_ref()
            .is_some_and(|v| !v.bundles.is_empty());
        match (clap, vst3) {
            (true, _) => Some(Format::Clap),
            (false, true) => Some(Format::Vst3),
            _ => None,
        }
    }

    /// The entry's archive globs for this format.
    pub(crate) fn globs(self, entry: &Entry) -> &[String] {
        match self {
            Format::Clap => entry.formats.clap.as_ref().map_or(&[][..], |c| &c.paths),
            Format::Vst3 => entry.formats.vst3.as_ref().map_or(&[][..], |v| &v.bundles),
        }
    }

    /// The ids the entry's scanned plugins carry in this format (CLAP plugin ids, VST3 class
    /// ids as lowercase hex).
    pub(crate) fn ids(self, entry: &Entry) -> &[String] {
        match self {
            Format::Clap => entry
                .formats
                .clap
                .as_ref()
                .map_or(&[][..], |c| &c.plugin_ids),
            Format::Vst3 => entry
                .formats
                .vst3
                .as_ref()
                .map_or(&[][..], |v| &v.class_ids),
        }
    }

    /// The folder installs go to. CLAP: the first scan root under the home directory, because
    /// a set `$CLAP_PATH` makes the scan ignore `~/.clap`; a folder inside this checkout's
    /// bundled plugins is skipped (the scan lists those before `~/.clap` in a source tree).
    pub(crate) fn target_dir(self) -> Result<PathBuf, String> {
        let home = dirs::home_dir().ok_or("no home directory found")?;
        match self {
            Format::Clap => clap_target_in(
                &crate::clap_host::scan_roots(),
                &home,
                &bundled_plugins_root(),
            ),
            Format::Vst3 => Ok(home.join(".vst3")),
        }
    }

    /// A `.vst3` is always a directory bundle; a `.clap` may be one too (Cardinal).
    pub(crate) fn is_bundle_dir(self, path: &Path) -> bool {
        match self {
            Format::Vst3 => true,
            Format::Clap => path.is_dir(),
        }
    }

    /// Has this process loaded the library at `path` (a file, or a bundle directory)? A loaded
    /// library is never unloaded, so a replaced or removed one takes effect at restart.
    pub(crate) fn is_loaded(self, path: &Path) -> bool {
        match self {
            Format::Clap => {
                crate::clap_host::is_loaded(path)
                    || inner_files(path, "clap").any(|f| crate::clap_host::is_loaded(&f))
            }
            Format::Vst3 => {
                crate::vst3_host::is_loaded(path)
                    || inner_files(&path.join(VST3_SO_SUBDIR), "so")
                        .any(|f| crate::vst3_host::is_loaded(&f))
            }
        }
    }

    /// Does a track or chain use the library at `path`? `in_use` holds every loaded plugin's
    /// library path; one inside a bundle directory counts for the bundle.
    pub(crate) fn in_use(self, path: &Path, in_use: &[PathBuf]) -> bool {
        in_use.iter().any(|used| used.starts_with(path))
    }
}

/// The files with extension `ext` directly inside `dir` (none when `dir` is not one).
fn inner_files<'a>(dir: &Path, ext: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(move |p| p.extension().and_then(|e| e.to_str()) == Some(ext))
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
    fn only_a_clap_directory_is_a_bundle_dir_and_a_vst3_always_is() {
        let dir = std::env::temp_dir().join(format!("slim-format-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("B.clap")).unwrap();
        std::fs::write(dir.join("F.clap"), b"x").unwrap();
        assert!(Format::Clap.is_bundle_dir(&dir.join("B.clap")));
        assert!(!Format::Clap.is_bundle_dir(&dir.join("F.clap")));
        assert!(Format::Vst3.is_bundle_dir(&dir.join("F.clap")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_inside_a_used_bundle_counts_as_in_use() {
        let used = paths(&["/t/B.vst3/Contents/x86_64-linux/b.so", "/t/F.clap"]);
        assert!(Format::Vst3.in_use(Path::new("/t/B.vst3"), &used));
        assert!(Format::Clap.in_use(Path::new("/t/F.clap"), &used));
        assert!(!Format::Clap.in_use(Path::new("/t/F.cla"), &used));
        assert!(!Format::Clap.in_use(Path::new("/t/Other.clap"), &used));
    }

    #[test]
    fn extensions() {
        assert_eq!(Format::Clap.extension(), "clap");
        assert_eq!(Format::Vst3.extension(), "vst3");
    }
}
