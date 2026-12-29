//! The names of the samples in the song's own `samples/`, kept there as `notes.json`: a
//! nice-to-have, not a piece. Such a file is written once under a name that holds its bytes'
//! hash, so the name is all an entry needs.

use super::{Analysis, SampleAnalyses};
use crate::platform::fs::{write_atomic, Durability};
use crate::project::samples_dir;
use pitch_detect::{Area, DETECTOR_VERSION};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) const FILE: &str = "notes.json";
const MAX_BYTES: u64 = 4 << 20;

/// `path`'s key in the table of the samples folder `folder`, for a file inside it.
fn name_in<'a>(folder: &Path, path: &'a Path) -> Option<&'a str> {
    path.strip_prefix(folder).ok()?.to_str()
}

impl SampleAnalyses {
    /// Takes the saved names of the files the song at `song` has `used` into the table. A
    /// file of another detector, or one that cannot be read, is ignored as a whole.
    pub(crate) fn load(&mut self, song: &Path, used: &[PathBuf]) {
        let folder = samples_dir(song);
        let file = folder.join(FILE);
        // Never a pipe or a huge file: reading one could hang the open.
        if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES) {
            return;
        }
        let table = std::fs::read(&file).ok().and_then(|bytes| {
            serde_json::from_slice::<(u32, BTreeMap<String, Vec<Area>>)>(&bytes).ok()
        });
        let Some((DETECTOR_VERSION, mut samples)) = table else {
            return;
        };
        for path in used {
            let name = name_in(&folder, path);
            if let Some(areas) = name.and_then(|name| samples.remove(name)) {
                let found = Analysis::Areas(areas.into());
                self.files.insert(path.clone(), found);
            }
        }
    }

    /// Writes the names of the files the song has `used`. A failure is only logged.
    pub(crate) fn save(&self, song: &Path, used: &[PathBuf]) {
        let folder = samples_dir(song);
        let samples: BTreeMap<&str, &[Area]> = (used.iter())
            .filter_map(|path| match self.files.get(path) {
                Some(Analysis::Areas(areas)) => Some((name_in(&folder, path)?, &areas[..])),
                _ => None,
            })
            .collect();
        // A song without samples has no folder to write into.
        if samples.is_empty() {
            return;
        }
        let written = serde_json::to_vec(&(DETECTOR_VERSION, samples))
            .map_err(std::io::Error::from)
            .and_then(|bytes| write_atomic(&folder.join(FILE), &bytes, Durability::Unsynced));
        if let Err(e) = written {
            eprintln!("note names: {e}");
        }
    }
}
