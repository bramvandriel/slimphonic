//! Which files an `.sfz` needs: the one answer for loading, listing, sizing,
//! saving and packing an instrument, and the one way a name in a file is
//! found on disk.

use crate::{expand, parse_expanded, parse_file, quoted, read_text};
use crate::{Budget, Expansion, MAX_INCLUDE_DEPTH, MAX_SFZ_BYTES};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeededFile {
    pub path: PathBuf,
    pub size: u64,
}

/// What [`needs`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needs {
    /// The `.sfz` first, then every file it includes, each once.
    pub texts: Vec<NeededFile>,
    /// Every sound its regions name that is on disk, each once, by path.
    pub sounds: Vec<NeededFile>,
    /// The sounds named but not found, or refused: the region's `sample`
    /// (`default_path` prepended, `/` for `\`).
    pub missing: Vec<String>,
    /// The deepest folder that holds every file above.
    pub top: PathBuf,
    /// SHA-256, in hex, of the text with its includes and of each sound's
    /// place below `top` and size: equal wherever the folder lies.
    pub fingerprint: String,
}

/// Folder listings, read once each: thousands of regions name few folders.
#[derive(Default)]
pub(crate) struct Disk(HashMap<PathBuf, HashMap<String, Vec<String>>>);

impl Disk {
    /// The regular file `name` means from `dir`: `\` for `/`, `..`, and each
    /// part in any case (an exact spelling wins). `None` for an absolute
    /// name, which is never read.
    pub(crate) fn find(&mut self, dir: &Path, name: &str) -> Option<PathBuf> {
        let name = name.replace('\\', "/");
        let mut found = dir.to_path_buf();
        for part in Path::new(&name).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    found.pop();
                }
                Component::Normal(part) => {
                    let part = part.to_str()?;
                    let listing = self.0.entry(found.clone()).or_insert_with(|| list(&found));
                    let spellings = listing.get(&part.to_lowercase())?;
                    let exact = spellings.iter().find(|s| *s == part);
                    found.push(exact.or_else(|| spellings.iter().min())?);
                }
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        // `is_file`: opening a FIFO would block, reading a device never ends.
        found.is_file().then_some(found)
    }
}

/// `dir`'s entries by lower-case name; a relative path's empty parent is `.`.
fn list(dir: &Path) -> HashMap<String, Vec<String>> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if let Ok(name) = entry.file_name().into_string() {
            names.entry(name.to_lowercase()).or_default().push(name);
        }
    }
    names
}

/// `path` made absolute with `.` and `..` taken out of its text, so links
/// keep the caller's spelling.
fn absolute(path: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for part in std::path::absolute(path)
        .map_err(|e| e.to_string())?
        .components()
    {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    Ok(out)
}

/// Why `top` may not be an instrument's folder; all three as real paths.
pub(crate) fn refusal(
    top: &Path,
    home: Option<&Path>,
    limit_root: Option<&Path>,
) -> Option<&'static str> {
    if top.parent().is_none() {
        Some("its files are spread over a whole drive")
    } else if home.is_some_and(|home| home.starts_with(top)) {
        Some("its files are spread over the whole home folder")
    } else if limit_root.is_some_and(|root| !top.starts_with(root)) {
        Some("it uses files outside its library")
    } else {
        None
    }
}

/// The files the instrument at `path` needs. `limit_root` is the library the
/// file lies in, if any; only a name ending in one of `audio_extensions` is
/// looked at as a sound. `Err` when the file can't be read, passes a cap, or
/// its files have no folder of their own (see [`refusal`]).
pub fn needs(
    path: &Path,
    limit_root: Option<&Path>,
    audio_extensions: &[&str],
) -> Result<Needs, String> {
    let path = absolute(path)?;
    if !std::fs::metadata(&path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("not a regular file".to_string());
    }
    let dir = path.parent().ok_or("not a regular file")?;
    let mut expansion = Expansion {
        root: dir.to_path_buf(),
        ..Default::default()
    };
    expand(&path, 0, &mut expansion)?;
    let instrument = parse_expanded(&expansion.out)?;
    let names: BTreeSet<&str> = instrument
        .regions
        .iter()
        .map(|r| r.sample.as_str())
        // `*sine` and the other generators are no files.
        .filter(|name| !name.is_empty() && !name.starts_with('*'))
        .collect();
    let mut missing = Vec::new();
    let mut found = Vec::new();
    for name in names {
        let audio = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| audio_extensions.iter().any(|a| e.eq_ignore_ascii_case(a)));
        match audio.then(|| expansion.disk.find(dir, name)).flatten() {
            Some(file) => found.push((name, file)),
            None => missing.push(name.to_string()),
        }
    }

    let mut top = dir.to_path_buf();
    for file in expansion.files.iter().chain(found.iter().map(|(_, f)| f)) {
        while !file.starts_with(&top) && top.pop() {}
    }
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let real_top = real(&top).ok_or("its folder can't be read")?;
    let home = std::env::home_dir().and_then(|h| real(&h));
    let limit = match limit_root {
        Some(root) => Some(real(root).ok_or("its library's folder can't be read")?),
        None => None,
    };
    if let Some(why) = refusal(&real_top, home.as_deref(), limit.as_deref()) {
        return Err(why.to_string());
    }

    // A link that leads out of the folder is not followed.
    let inside = |p: &Path| real(p).is_some_and(|p| p.starts_with(&real_top));
    let sized = |path: PathBuf| {
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        Ok::<_, String>(NeededFile { path, size })
    };
    let mut texts = vec![sized(path.clone())?];
    for file in expansion.files {
        if !inside(&file) {
            return Err("it includes a file through a link out of its folder".to_string());
        }
        texts.push(sized(file)?);
    }
    let mut sounds = BTreeMap::new();
    for (name, file) in found {
        if inside(&file) {
            sounds.insert(file.clone(), sized(file)?);
        } else {
            missing.push(name.to_string());
        }
    }
    let sounds: Vec<NeededFile> = sounds.into_values().collect();

    let mut relative: Vec<(String, u64)> = sounds
        .iter()
        .map(|s| {
            let below = s.path.strip_prefix(&top).unwrap_or(&s.path);
            let parts: Vec<_> = below.iter().map(|p| p.to_string_lossy()).collect();
            (parts.join("/"), s.size)
        })
        .collect();
    relative.sort();
    let mut hash = Sha256::new();
    hash.update(expansion.out.as_bytes());
    for (name, size) in relative {
        hash.update(format!("\0{name}\0{size}").as_bytes());
    }
    let fingerprint = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();

    Ok(Needs {
        texts,
        sounds,
        missing,
        top,
        fingerprint,
    })
}

/// The files `path`'s `#include` lines name, without reading any of them: a
/// list of instruments hides these. A fragment's own includes are relative
/// to an instrument's folder, not known here, so the folders above are tried.
pub fn includes(path: &Path) -> Vec<PathBuf> {
    let Ok(text) = read_text(path, &mut Budget(MAX_SFZ_BYTES)) else {
        return Vec::new();
    };
    let Ok(path) = absolute(path) else {
        return Vec::new();
    };
    let mut disk = Disk::default();
    text.lines()
        .filter_map(|line| quoted(line.trim_start().strip_prefix("#include")?))
        .filter_map(|name| {
            path.ancestors()
                .skip(1)
                .take(MAX_INCLUDE_DEPTH)
                .find_map(|dir| disk.find(dir, name))
        })
        .collect()
}

/// Whether the file has a region with a sample once its includes and macros
/// are expanded.
pub fn is_instrument(path: &Path) -> bool {
    parse_file(path).is_ok_and(|i| i.regions.iter().any(|r| !r.sample.is_empty()))
}
