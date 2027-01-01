//! Writes a list of files as one ordinary zip package and unpacks a package safely: the container
//! of a `.slimphonic` project. Any zip tool opens what `write` makes; `unpack` takes a package
//! from anywhere and refuses what could escape its folder.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[cfg(test)]
mod tests;

/// Audio is already compressed or incompressible: stored, so unpacking it is a plain copy.
const STORED_EXTENSIONS: [&str; 14] = [
    "wav", "wave", "aif", "aiff", "flac", "ogg", "oga", "mp3", "m4a", "aac", "mp4", "opus", "w64",
    "caf",
];

/// Everything else is small text (JSON, plugin state); the fastest deflate level is enough.
const DEFLATE_LEVEL: i64 = 1;

const COPY_BUFFER: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
}

/// Why `unpack` left one entry out.
#[derive(Debug, Clone, PartialEq)]
pub enum Skip {
    UnsafeName,
    Symlink,
    Encrypted,
    /// The same name as an earlier entry, ignoring case (a case-insensitive disk would merge them).
    DuplicateIgnoringCase,
    UnsupportedMethod,
    MacosxMetadata,
    /// The data would not read back as the central directory says (bad CRC, bad deflate stream,
    /// more bytes than the stated size); the partly written file is removed.
    Corrupt(String),
}

#[derive(Debug, Default)]
pub struct Report {
    pub skipped: Vec<(String, Skip)>,
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn zip_error(context: &str, error: zip::result::ZipError) -> io::Error {
    match error {
        zip::result::ZipError::Io(e) => io::Error::new(e.kind(), format!("{context}: {e}")),
        other => invalid(format!("{context}: {other}")),
    }
}

/// A relative path whose components are all plain names.
fn is_plain_relative(path: &Path) -> bool {
    path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn is_stored(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| STORED_EXTENSIONS.iter().any(|s| e.eq_ignore_ascii_case(s)))
}

/// Writes `files` (paths relative to `root`) as a zip at `dest`, in the order given, each entry
/// named by its relative path with `/`. The timestamp is the format's fixed neutral one, so the
/// same files always make the same bytes. Temp-and-rename is the caller's. A name [`unpack`]
/// would skip is refused: the file would be in the package and never come out.
pub fn write(dest: &Path, root: &Path, files: &[PathBuf]) -> io::Result<()> {
    let mut zip = ZipWriter::new(BufWriter::new(File::create(dest)?));
    let mut seen_lower = HashSet::new();
    for rel in files {
        if !is_plain_relative(rel) {
            return Err(invalid(format!(
                "{}: not a plain relative path",
                rel.display()
            )));
        }
        let name = rel
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid(format!("{}: name is not UTF-8", rel.display())))?
            .join("/");
        if safe_path(&name, Some(rel.clone())).is_none() {
            return Err(invalid(format!("{name}: a package cannot hold this name")));
        }
        if !seen_lower.insert(name.to_lowercase()) {
            return Err(invalid(format!(
                "{name}: another file differs from it only in capitals"
            )));
        }
        let mut source = File::open(root.join(rel))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", rel.display())))?;
        let len = source.metadata()?.len();
        let options = SimpleFileOptions::default()
            .unix_permissions(0o644)
            .large_file(len >= u32::MAX as u64);
        let options = if is_stored(rel) {
            options.compression_method(CompressionMethod::Stored)
        } else {
            options
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(DEFLATE_LEVEL))
        };
        zip.start_file(name.as_str(), options)
            .map_err(|e| zip_error(&name, e))?;
        io::copy(&mut source, &mut zip)
            .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
    }
    let mut out = zip
        .finish()
        .map_err(|e| zip_error("finishing the package", e))?;
    out.flush()?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()
}

fn open(package: &Path) -> io::Result<ZipArchive<File>> {
    let file = File::open(package)?;
    ZipArchive::new(file).map_err(|e| zip_error(&package.display().to_string(), e))
}

/// Every entry of the package with its stated uncompressed size, directories included.
pub fn list(package: &Path) -> io::Result<Vec<Entry>> {
    let mut archive = open(package)?;
    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let file = archive
            .by_index_raw(i)
            .map_err(|e| zip_error(&format!("entry {i}"), e))?;
        let name = file
            .name()
            .map_err(|e| zip_error(&format!("entry {i}"), e))?
            .into_owned();
        entries.push(Entry {
            name,
            size: file.size(),
        });
    }
    Ok(entries)
}

/// The bytes of the one entry named exactly `name`, or `None` when the package has none by that
/// name. An entry larger than `max` is an error: the caller wants a small file, not a bomb.
pub fn read_entry(package: &Path, name: &str, max: u64) -> io::Result<Option<Vec<u8>>> {
    let mut archive = open(package)?;
    let mut file = match archive.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(zip_error(name, e)),
    };
    if file.size() > max {
        return Err(invalid(format!("{name}: larger than {max} bytes")));
    }
    let mut bytes = Vec::new();
    // The limit holds even when the stated size lies.
    (&mut file).take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid(format!("{name}: larger than {max} bytes")));
    }
    Ok(Some(bytes))
}

/// The name gate: the zip crate's own, then ours, stricter: `/`-separated plain segments only
/// (no empty, `.` or `..`, no backslash, NUL or drive letter). Returns the folder-relative path.
fn safe_path(name: &str, enclosed: Option<PathBuf>) -> Option<PathBuf> {
    enclosed?;
    let bytes = name.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive || name.contains(['\\', '\0']) {
        return None;
    }
    let mut segments: Vec<&str> = name.split('/').collect();
    if segments.last() == Some(&"") {
        segments.pop(); // a directory entry's trailing slash
    }
    if segments.is_empty() || segments.iter().any(|s| matches!(*s, "" | "." | "..")) {
        return None;
    }
    Some(segments.iter().collect())
}

/// The zip crate keeps only one of two entries with the same name, silently; the central
/// directory's own count (end-of-directory record, last 64 KiB) shows when that happened.
fn lists_a_name_twice(package: &Path, kept: usize) -> io::Result<bool> {
    let mut file = File::open(package)?;
    let len = file.metadata()?.len();
    let tail = len.min(22 + 65535);
    file.seek(SeekFrom::End(-(tail as i64)))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    let record = buffer.windows(4).rposition(|w| w == b"PK\x05\x06");
    let count = record
        .and_then(|i| buffer.get(i + 10..i + 12))
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    Ok(count.is_some_and(|c| c != 0xFFFF && c as usize > kept))
}

/// Unpacks every safe entry into `dest`, which must not exist or be empty, and reports what it
/// left out. Free space, `.partial` naming and messages are the caller's.
pub fn unpack(package: &Path, dest: &Path) -> io::Result<Report> {
    let mut archive = open(package)?;
    if lists_a_name_twice(package, archive.len())? {
        return Err(invalid(format!(
            "{}: lists a name twice",
            package.display()
        )));
    }
    if dest.exists() && std::fs::read_dir(dest)?.next().is_some() {
        return Err(invalid(format!("{}: not empty", dest.display())));
    }
    std::fs::create_dir_all(dest)?;
    let mut report = Report::default();
    let mut seen_lower = HashSet::new();
    for i in 0..archive.len() {
        let file = match archive.by_index_raw(i) {
            Ok(f) => f,
            Err(e) => return Err(zip_error(&format!("entry {i}"), e)),
        };
        let name = file.name().map(|n| n.into_owned()).unwrap_or_default();
        let mut skip = |why: Skip| report.skipped.push((name.clone(), why));
        let Some(path) = safe_path(&name, file.enclosed_name()) else {
            skip(Skip::UnsafeName);
            continue;
        };
        if name.starts_with("__MACOSX/") {
            skip(Skip::MacosxMetadata);
        } else if file.is_symlink() {
            skip(Skip::Symlink);
        } else if file.encrypted() {
            skip(Skip::Encrypted);
        } else if !matches!(
            file.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            skip(Skip::UnsupportedMethod);
        } else if !seen_lower.insert(path.to_string_lossy().to_lowercase()) {
            skip(Skip::DuplicateIgnoringCase);
        } else {
            let size = file.size();
            let is_dir = file.is_dir();
            drop(file);
            let target = dest.join(&path);
            if is_dir {
                std::fs::create_dir_all(&target)?;
            } else if let Some(problem) = extract(&mut archive, i, &target, size)? {
                let _ = std::fs::remove_file(&target);
                report.skipped.push((name, Skip::Corrupt(problem)));
            }
        }
    }
    Ok(report)
}

/// Reads entry `index` through the decoder into `target`, never writing past `size`. `Ok(Some)`
/// is a problem in the package's data; `Err` is a problem writing to the disk.
fn extract(
    archive: &mut ZipArchive<File>,
    index: usize,
    target: &Path,
    size: u64,
) -> io::Result<Option<String>> {
    let mut file = match archive.by_index(index) {
        Ok(f) => f,
        Err(e) => return Ok(Some(e.to_string())),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = File::create_new(target)?;
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut written = 0u64;
    loop {
        // The reader checks the CRC when it reaches the end, so a read error here includes it.
        let n = match file.read(&mut buffer) {
            Ok(n) => n,
            Err(e) => return Ok(Some(e.to_string())),
        };
        if n == 0 {
            return Ok(None);
        }
        if written + n as u64 > size {
            return Ok(Some(format!("more data than the stated {size} bytes")));
        }
        out.write_all(&buffer[..n])?;
        written += n as u64;
    }
}
