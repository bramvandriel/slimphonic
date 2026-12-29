//! Which files an `.sfz` needs: the one answer for loading, listing, sizing,
//! saving and packing an instrument, and the one way a name in a file is
//! found on disk.

use crate::{open, parse_expanded, parse_file, SfzInstrument, SfzRegion, Trigger};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeededFile {
    pub path: PathBuf,
    pub size: u64,
}

/// What [`needs`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct Needs {
    /// The parsed file, for whoever goes on to load it.
    pub instrument: SfzInstrument,
    /// Each region `sample` that was found, as written there.
    pub files: BTreeMap<String, PathBuf>,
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
    /// The sound a list plays for the instrument (see [`preview_sound`]).
    pub preview: Option<PathBuf>,
}

/// The sound a note on middle C at velocity 100 starts, with the default key switch and
/// attack regions only; else that of the nearest key. `files` is each region's `sample`
/// found on disk.
fn preview_sound(regions: &[SfzRegion], files: &BTreeMap<String, PathBuf>) -> Option<PathBuf> {
    regions
        .iter()
        .filter(|r| r.trigger == Trigger::Attack && r.plays_at_start())
        .filter(|r| (r.lovel..=r.hivel).contains(&100))
        .filter_map(|r| {
            let (lo, hi) = (r.lokey.unwrap_or(0), r.hikey.unwrap_or(127));
            let away = (lo.saturating_sub(60))
                .max(60_i32.saturating_sub(hi))
                .max(0);
            // A region that names no key is often a pedal or release noise.
            let unkeyed = r.lokey.is_none() && r.hikey.is_none();
            Some(((away, unkeyed), files.get(&r.sample)?))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, file)| file.clone())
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

/// `dir`'s entries by lower-case name.
fn list(dir: &Path) -> HashMap<String, Vec<String>> {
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
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, String> {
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

/// Why `top` may not be an instrument's folder. `real_top` and `home` have
/// their links resolved; `limit_root` is compared with `top` as spelled, so a
/// folder the user linked into a library counts as inside it.
pub(crate) fn refusal(
    top: &Path,
    real_top: &Path,
    home: Option<&Path>,
    limit_root: Option<&Path>,
) -> Option<&'static str> {
    if real_top.parent().is_none() {
        Some("its files are spread over a whole drive")
    } else if home.is_some_and(|home| home != real_top && home.starts_with(real_top)) {
        Some("its files are spread over more than the home folder")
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
    let (path, mut expansion) = open(path)?;
    let dir = expansion.root.clone();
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
        match audio.then(|| expansion.disk.find(&dir, name)).flatten() {
            Some(file) => found.push((name.to_string(), file)),
            None => missing.push(name.to_string()),
        }
    }

    let mut top = dir;
    for file in expansion.files.iter().chain(found.iter().map(|(_, f)| f)) {
        while !file.starts_with(&top) && top.pop() {}
    }
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let real_top = real(&top).ok_or("its folder can't be read")?;
    let home = std::env::home_dir().and_then(|h| real(&h));
    let limit = limit_root.map(absolute).transpose()?;
    if let Some(why) = refusal(&top, &real_top, home.as_deref(), limit.as_deref()) {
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
    let mut files = BTreeMap::new();
    for (name, file) in found {
        if inside(&file) {
            sounds.insert(file.clone(), sized(file.clone())?);
            files.insert(name, file);
        } else {
            missing.push(name);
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
        preview: preview_sound(&instrument.regions, &files),
        instrument,
        files,
        texts,
        sounds,
        missing,
        top,
        fingerprint,
    })
}

/// Every file `path` includes, at any depth, found as loading it would: a
/// list of instruments hides these.
pub fn includes(path: &Path) -> Vec<PathBuf> {
    open(path).map(|(_, x)| x.files).unwrap_or_default()
}

/// The note beside a downloaded instrument saying where it came from.
pub const SOURCE_FILE: &str = "source.json";

/// The largest note read or carried; a real one is a few hundred bytes.
const MAX_SOURCE_BYTES: u64 = 16 * 1024;

/// What a note may say; nothing else of a found one is carried.
const SOURCE_FIELDS: [&str; 7] = [
    "name",
    "site",
    "source",
    "licence",
    "archive_sha256",
    "archive_bytes",
    "downloaded",
];

/// `url` as it is kept: without its user part, query and fragment, which may
/// hold a token. `None` unless it is a web address.
pub fn clean_address(url: &str) -> Option<String> {
    let (scheme, rest) = ["https://", "http://"]
        .iter()
        .find_map(|scheme| Some((*scheme, url.strip_prefix(scheme)?)))?;
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("{scheme}{host}{path}"))
}

/// The JSON object in `file`, when that is a small regular file.
pub fn read_note(file: &Path) -> Option<Map<String, Value>> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The note of the instrument at `path` as it is carried: the first
/// [`SOURCE_FILE`] with a web `source` in its folder or up to three above (an
/// unpacked pack's), its own fields only and the address cleaned. A file of
/// that name saying something else is left alone.
pub fn source_note(path: &Path) -> Option<String> {
    path.ancestors().skip(1).take(4).find_map(|dir| {
        let mut note = read_note(&dir.join(SOURCE_FILE))?;
        let address = clean_address(note.get("source")?.as_str()?)?;
        note.retain(|key, value| {
            SOURCE_FIELDS.contains(&key.as_str()) && (value.is_string() || value.is_u64())
        });
        note.insert("source".into(), address.into());
        serde_json::to_string_pretty(&note).ok()
    })
}

/// Whether the file has a region with a sample once its includes and macros
/// are expanded.
pub fn is_instrument(path: &Path) -> bool {
    parse_file(path).is_ok_and(|i| i.regions.iter().any(|r| !r.sample.is_empty()))
}
