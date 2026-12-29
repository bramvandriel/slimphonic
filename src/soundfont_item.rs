//! A SoundFont as one item of a song's `samples/`: a folder `<name>-<hash8>` holding the
//! `.sfz`, what it includes and every sound it needs, at their places below the instrument's
//! own folder, plus `source.json` when there is one. And `source.json` itself, which says
//! where a downloaded pack came from.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sfz::Needs;

use crate::platform::fs::{copy_atomic, write_atomic, Durability};
use crate::plugin_files::CopyCounts;

/// The largest instrument "Collect into project" copies without being asked, on disk.
pub(crate) const COLLECT_LIMIT: u64 = 20_000_000;

pub(crate) fn is_sfz(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sfz"))
}

pub(crate) fn needs(path: &Path) -> Result<Needs, String> {
    sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS)
}

/// What the instrument takes on disk.
pub(crate) fn size(needs: &Needs) -> u64 {
    needs
        .texts
        .iter()
        .chain(&needs.sounds)
        .map(|f| f.size)
        .sum()
}

/// Every file the instrument at `path` needs; itself alone when that cannot be told.
pub(crate) fn files_of(path: &Path) -> Vec<PathBuf> {
    match needs(path) {
        Ok(needs) => (needs.texts.into_iter().chain(needs.sounds))
            .map(|f| f.path)
            .collect(),
        Err(_) => vec![path.to_path_buf()],
    }
}

pub(crate) struct Stored {
    /// The `.sfz` inside `samples/`.
    pub sfz: PathBuf,
    pub counts: CopyCounts,
    /// Sounds that vanished while they were copied; the rest is there.
    pub gone: usize,
}

/// Puts the instrument into `samples` under its name and fingerprint. A folder of that name
/// whose files hold the same bytes is reused; other bytes are never overwritten, the hash in
/// the name lengthens. A new folder is filled beside its place and renamed, so a failed copy
/// leaves nothing half.
pub(crate) fn store(samples: &Path, needs: &Needs) -> io::Result<Stored> {
    // `texts` begins with the `.sfz` itself.
    let sfz = &needs.texts[0].path;
    let below = |file: &Path| {
        let below = file.strip_prefix(&needs.top);
        below.map(Path::to_path_buf).map_err(io::Error::other)
    };
    let stem = sfz.file_stem().unwrap_or_default().to_string_lossy();
    for digits in [8, 16, 32, 64] {
        let name = crate::project::hashed_stem(&stem, &needs.fingerprint, digits);
        let item = samples.join(&name);
        let stored = |counts, gone| {
            Ok(Stored {
                sfz: item.join(below(sfz)?),
                counts,
                gone,
            })
        };
        let Ok(meta) = item.symlink_metadata() else {
            let filling = samples.join(format!(".incoming-{name}"));
            let _ = std::fs::remove_dir_all(&filling);
            let filled = fill(&filling, needs).and_then(|filled| {
                std::fs::rename(&filling, &item)?;
                Ok(filled)
            });
            if filled.is_err() {
                let _ = std::fs::remove_dir_all(&filling);
            }
            let (bytes, gone) = filled?;
            let counts = CopyCounts {
                files: 1,
                bytes,
                ..Default::default()
            };
            return stored(counts, gone);
        };
        let same = |file: &sfz::NeededFile| {
            Ok::<_, io::Error>(same_bytes(&file.path, &item.join(below(&file.path)?)))
        };
        let mut files = needs.texts.iter().chain(&needs.sounds);
        if meta.is_dir() && files.try_fold(true, |all, f| Ok::<_, io::Error>(all && same(f)?))? {
            let counts = CopyCounts {
                checked: 1,
                read: 2 * size(needs),
                ..Default::default()
            };
            return stored(counts, 0);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free content name for the instrument",
    ))
}

/// Copies the listed files, never the folder as a whole; the bytes written and the sounds
/// that were gone by now.
fn fill(item: &Path, needs: &Needs) -> io::Result<(u64, usize)> {
    let (mut bytes, mut gone) = (0, 0);
    for (i, file) in needs.texts.iter().chain(&needs.sounds).enumerate() {
        let to = item.join(
            file.path
                .strip_prefix(&needs.top)
                .map_err(io::Error::other)?,
        );
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match copy_atomic(&file.path, &to, Durability::Synced) {
            Ok(written) => bytes += written,
            Err(e) if e.kind() == io::ErrorKind::NotFound && i >= needs.texts.len() => gone += 1,
            Err(e) => return Err(e),
        }
    }
    if let Some(note) = sfz::source_file(&needs.texts[0].path) {
        copy_atomic(&note, &item.join(sfz::SOURCE_FILE), Durability::Synced)?;
    }
    Ok((bytes, gone))
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    let compare = || -> io::Result<bool> {
        let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
        if a.metadata()?.len() != b.metadata()?.len() {
            return Ok(false);
        }
        let (mut left, mut right) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
        loop {
            let n = a.read(&mut left)?;
            if n == 0 {
                return Ok(true);
            }
            b.read_exact(&mut right[..n])?;
            if left[..n] != right[..n] {
                return Ok(false);
            }
        }
    };
    compare().unwrap_or(false)
}

/// Writes `source.json` into the unpacked pack `folder`: where it came from (`url`, left out
/// unless it is a web address), the site, the archive's hash and size, and the date.
pub(crate) fn write_source(
    folder: &Path,
    url: &str,
    site: &str,
    archive_sha256: &str,
    archive_bytes: u64,
    date: &str,
) -> io::Result<()> {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let mut note = serde_json::json!({
        "name": name,
        "site": site,
        "archive_sha256": archive_sha256,
        "archive_bytes": archive_bytes,
        "downloaded": date,
    });
    if url.starts_with("https://") || url.starts_with("http://") {
        note["source"] = url.into();
    }
    let text = serde_json::to_vec_pretty(&note).map_err(io::Error::other)?;
    write_atomic(&folder.join(sfz::SOURCE_FILE), &text, Durability::Synced)
}
