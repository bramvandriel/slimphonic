//! A SoundFont as one item of a song's `samples/`: a folder `<name>-<hash8>` holding the
//! `.sf2`, or the `.sfz`, what it includes and every sound it needs, at their places below the
//! instrument's own folder, plus `source.json` when there is one. And `source.json` itself, which says
//! where a downloaded pack came from.

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sfz::Needs;

use crate::file_kind::{has_extension, is_sound_font};
use crate::platform::fs::{copy_atomic, rename_when_free, sync_parent, write_atomic, Durability};
use crate::plugin_files::CopyCounts;

/// The start of the name of a folder being filled.
const FILLING: &str = ".incoming-";

/// The largest instrument "Collect into project" copies without being asked, on disk.
pub(crate) const COLLECT_LIMIT: u64 = 20_000_000;

/// What the SoundFont at `path` needs: for an `.sf2` itself alone, known by its tables.
pub(crate) fn needs(path: &Path) -> Result<Needs, String> {
    if !has_extension(path, &["sf2"]) {
        return sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS);
    }
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let mut sf2 = sf2::Sf2::open(&path)?;
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    let top = path.parent().ok_or("it is in no folder")?.to_path_buf();
    Ok(Needs {
        instrument: Default::default(),
        files: Default::default(),
        texts: vec![sfz::NeededFile { path, size }],
        sounds: Vec::new(),
        missing: Vec::new(),
        top,
        fingerprint: sf2.fingerprint()?,
        preview: None,
    })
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
            let filling = samples.join(format!("{FILLING}{name}"));
            let _ = std::fs::remove_dir_all(&filling);
            let filled = fill(&filling, needs).and_then(|filled| {
                rename_when_free(&filling, &item)?;
                sync_parent(&item);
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
    if let Some(note) = sfz::source_note(&needs.texts[0].path) {
        let to = item.join(sfz::SOURCE_FILE);
        write_atomic(&to, note.as_bytes(), Durability::Synced)?;
    }
    Ok((bytes, gone))
}

/// Whether `folder` of `samples/` is one `store` made and nothing was added to: an `.sfz` in
/// it has the fingerprint its name starts with, and it holds no file that instrument does not
/// need, `source.json` apart. In doubt, no.
pub(crate) fn is_own_folder(folder: &Path) -> bool {
    let name = folder.file_name().and_then(|n| n.to_str());
    let Some((_, hash)) = name.and_then(sample_asset::split_trailing_hash) else {
        return false;
    };
    let Some(files) = plain_files(folder) else {
        return false;
    };
    let note = folder.join(sfz::SOURCE_FILE);
    files.iter().filter(|f| is_sound_font(f)).any(|sfz| {
        needs(sfz).is_ok_and(|needs| {
            let needed: HashSet<&Path> = (needs.texts.iter().chain(&needs.sounds))
                .map(|f| f.path.as_path())
                .collect();
            needs.fingerprint.starts_with(hash)
                && files
                    .iter()
                    .all(|f| *f == note || needed.contains(f.as_path()))
        })
    })
}

/// Every file below `folder`; `None` when something there is neither a file nor a folder (a
/// link) or cannot be listed.
fn plain_files(folder: &Path) -> Option<Vec<PathBuf>> {
    let (mut folders, mut files) = (vec![folder.to_path_buf()], Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            } else {
                return None;
            }
        }
    }
    Some(files)
}

/// Removes the folders of `samples` a crash left half filled, once over a day old: a younger
/// one may be another window's, still filling.
pub(crate) fn remove_stale_fillings(samples: &Path) {
    let old = |meta: std::fs::Metadata| {
        let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
        meta.is_dir() && age.is_some_and(|age| age > Duration::from_secs(86_400))
    };
    for entry in std::fs::read_dir(samples).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(FILLING)
            && entry.metadata().is_ok_and(old)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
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
/// unless it is a web address), the site, the archive's hash and size, and the date. A note
/// the pack ships keeps its licence, and its address when the download's is not known.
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
    let file = folder.join(sfz::SOURCE_FILE);
    let shipped = sfz::read_note(&file).unwrap_or_default();
    let ships = |key: &str| shipped.get(key).and_then(|value| value.as_str());
    let address = sfz::clean_address(url).or_else(|| sfz::clean_address(ships("source")?));
    if let Some(address) = address {
        note["source"] = address.into();
    }
    if let Some(licence) = ships("licence") {
        note["licence"] = licence.into();
    }
    let text = serde_json::to_vec_pretty(&note).map_err(io::Error::other)?;
    write_atomic(&file, &text, Durability::Synced)
}
