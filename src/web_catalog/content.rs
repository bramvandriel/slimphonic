//! A content pack beside a plugin (Surge XT's factory patches and wavetables), downloaded by
//! the same Install into one folder. The record keeps how many files and bytes were placed, and
//! the folder is replaced or removed only while it still has both: anything else in it was
//! somebody's doing, and it stays. A folder we did not place is never touched.

use std::path::{Path, PathBuf};

use super::archive::{self, ArchiveRef, Wanted};
use super::install::{copy_tree, remove_path, swap_in, temp_sibling};
use super::manifest::{Archive, Content};
use super::tools::ToolCtx;
use crate::platform::fs::rename_when_free;
use crate::settings::{ContentFolder, Record};

/// The folder Surge XT reads its factory content from, in the user's local data folder.
pub(crate) const SURGE_FOLDER: &str = "Surge XT";

/// The content an install has to fetch, and where it goes.
#[derive(Debug, Clone)]
pub(crate) struct ContentPlan {
    pub pack: Content,
    pub dir: PathBuf,
    /// The earlier content of ours that `dir` holds.
    pub replaces: Option<ContentFolder>,
}

/// What `pack` needs fetched: nothing when `previous` placed this very content and it is still
/// there, or when there is a content folder that is not ours as we placed it.
pub(crate) fn plan_content(
    pack: &Content,
    root: &Path,
    previous: Option<&Record>,
) -> Option<ContentPlan> {
    let dir = root.join(SURGE_FOLDER);
    let ours = previous
        .and_then(|r| r.content.as_ref())
        .filter(|c| c.dir == dir && dir.is_dir());
    let wanted = match ours {
        Some(ours) => ours.sha256 != pack.sha256 && unchanged(ours, root),
        None => {
            // An empty folder is nobody's. `surge-xt` is Surge's other name for it.
            let taken = std::fs::symlink_metadata(&dir).is_ok()
                && !std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_none());
            let other = root.join("surge-xt");
            let other_has_patches = ["patches_factory", "patches_3rdparty"]
                .iter()
                .any(|p| other.join(p).is_dir());
            !taken && !other_has_patches
        }
    };
    wanted.then(|| ContentPlan {
        pack: pack.clone(),
        dir,
        replaces: ours.cloned(),
    })
}

/// Whether `content` is the folder of `root` with the files and bytes it was placed with.
pub(super) fn unchanged(content: &ContentFolder, root: &Path) -> bool {
    content.dir == root.join(SURGE_FOLDER)
        && tally(&content.dir) == Some((content.files, content.bytes))
}

/// The files in the real folder `dir` and their bytes; `None` for a link or anything odd.
fn tally(dir: &Path) -> Option<(u64, u64)> {
    if !std::fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    let (mut files, mut bytes) = (0, 0);
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        if meta.is_dir() {
            let (more_files, more_bytes) = tally(&entry.path())?;
            (files, bytes) = (files + more_files, bytes + more_bytes);
        } else if meta.is_file() {
            (files, bytes) = (files + 1, bytes + meta.len());
        } else {
            return None;
        }
    }
    Some((files, bytes))
}

impl ContentPlan {
    /// Extracts the verified pack at `path` into `into`; the folder to move into place.
    pub(super) fn stage(&self, ctx: &ToolCtx, path: &Path, into: &Path) -> Result<PathBuf, String> {
        let archive = ArchiveRef {
            path,
            kind: Archive::TarGz,
            scratch: into,
        };
        let safe = archive::safe_members(
            &archive::list_members(ctx, &archive)?,
            &Wanted {
                plugins: &[],
                companions: &[],
                data: Some("*/SurgeXTData"),
                archive_size: self.pack.size_bytes,
            },
        )?;
        std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
        archive::extract_members(ctx, &archive, &safe, into)?;
        Ok(into.join(archive::data_root(&safe).unwrap_or_default()))
    }

    /// Brings `staged` beside the content folder (a copy when the two are on different disks),
    /// then into its place; an earlier one of ours goes last, and stays if anything fails.
    /// `None` when that one has changed since the plan was made: it stays.
    pub(super) fn place(&self, staged: &Path) -> Result<Option<ContentFolder>, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        if let Some(parent) = self.dir.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        let beside = temp_sibling(&self.dir);
        let _ = remove_path(&beside);
        let placed = rename_when_free(staged, &beside)
            .or_else(|_| copy_tree(staged, &beside))
            .and_then(|()| {
                // Counted before the swap: no failure may leave a pack that no record names.
                let (files, bytes) = tally(&beside)
                    .ok_or_else(|| std::io::Error::other("the content folder could not be read"))?;
                match (&self.replaces, self.dir.parent()) {
                    (Some(old), Some(root)) if unchanged(old, root) => {
                        swap_in(&beside, &self.dir)?;
                    }
                    (Some(_), _) => return Ok(None),
                    (None, _) => {
                        // Only ever an empty one, which Windows will not rename onto.
                        let _ = std::fs::remove_dir(&self.dir);
                        rename_when_free(&beside, &self.dir)?;
                    }
                }
                Ok(Some(ContentFolder {
                    dir: self.dir.clone(),
                    sha256: self.pack.sha256.clone(),
                    files,
                    bytes,
                }))
            });
        let _ = remove_path(&beside);
        placed.map_err(fail)
    }
}
