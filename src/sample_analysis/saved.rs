//! The names kept with the song, `samples/notes.json`. A convenience and not a piece: no lock,
//! no manifest, no changed mark, and nothing here fails a save or an open.

use super::{Analysed, Analysis, SampleAnalyses};
use crate::load_safety::LoadWarnings;
use crate::platform::fs::{write_atomic, Durability};
use crate::plugin_files::FileCopies;
use crate::project::{pieces, relative_to, samples_dir, Checked};
use pitch_detect::{Area, Kind, Reading, DETECTOR_VERSION};
use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const FILE: &str = "notes.json";
const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Below the shortest cut the detector can still read (about 85 ms at 96 kHz).
const SHORTEST_MS: u32 = 40;
const DAMAGED: &str = "Some saved note names could not be read; they are worked out again.";

/// Times in whole milliseconds, so equal tables give equal bytes. The certainty is not kept.
#[derive(Serialize, Deserialize)]
struct SavedArea {
    from: u32,
    to: u32,
    #[serde(with = "ReadingForm")]
    is: Reading,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Reading", rename_all = "snake_case")]
enum ReadingForm {
    Note(u8),
    Chord {
        root: u8,
        #[serde(with = "KindForm")]
        kind: Kind,
        bass: Option<u8>,
    },
    Unclear,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Kind", rename_all = "snake_case")]
enum KindForm {
    Major,
    Minor,
    Power,
    Dominant7,
}

pub(super) fn serialize<S: Serializer>(areas: &Arc<[Area]>, to: S) -> Result<S::Ok, S::Error> {
    let ms = |secs: f64| (secs * 1000.0).round() as u32;
    to.collect_seq(areas.iter().map(|area| SavedArea {
        from: ms(area.from),
        to: ms(area.to),
        is: area.reading.clone(),
    }))
}

/// Refuses a note or pitch class out of range and areas out of order, overlapping or too short.
pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Arc<[Area]>, D::Error> {
    let mut end = 0;
    let areas = Vec::<SavedArea>::deserialize(from)?
        .into_iter()
        .map(|area| {
            let in_range = match area.is {
                Reading::Note(note) => note <= 127,
                Reading::Chord { root, bass, .. } => root < 12 && bass.is_none_or(|bass| bass < 12),
                Reading::Unclear => true,
            };
            let placed = area.from >= end && area.to >= area.from.saturating_add(SHORTEST_MS);
            end = area.to;
            (in_range && placed).then(|| Area {
                from: f64::from(area.from) / 1000.0,
                to: f64::from(area.to) / 1000.0,
                reading: area.is,
                certainty: 0.0,
            })
        });
    let areas: Option<Vec<_>> = areas.collect();
    areas
        .map(Arc::from)
        .ok_or_else(|| D::Error::custom("areas"))
}

impl SampleAnalyses {
    /// Takes the saved names of the files the song at `song` has `used` into the table. A file
    /// of another size or detector is left out, so analysed again; a missing one keeps its names.
    pub(crate) fn load(&mut self, song: &Path, used: &[PathBuf], warnings: &mut LoadWarnings) {
        let file = samples_dir(song).join(FILE);
        let bytes = (pieces::is_real(&file, false, warnings))
            .then(|| pieces::read_limited(&file, MAX_BYTES, warnings));
        let Some(bytes) = bytes.flatten() else { return };
        type Table = BTreeMap<String, Checked<Analysed>>;
        let Ok(mut table) = serde_json::from_slice::<Table>(&bytes) else {
            return warnings.push(DAMAGED);
        };
        let mut damaged = false;
        for path in used {
            let Some(saved) = table.remove(&relative_to(song, path)) else {
                continue;
            };
            let Some(read) = saved.valid() else {
                damaged = true;
                continue;
            };
            let current = std::fs::metadata(path)
                .ok()
                .is_none_or(|m| m.len() == read.size && read.detector == DETECTOR_VERSION);
            if current {
                self.files.insert(path.clone(), Analysis::Areas(read));
            }
        }
        if damaged {
            warnings.push(DAMAGED);
        }
    }

    /// Writes the names of the files the song has `used`, each entry first following its file to
    /// a save's copy (`copies`). A failure is only logged, with no new try until the next open.
    pub(crate) fn save(&mut self, song: &Path, copies: &FileCopies, used: &[PathBuf]) {
        if self.save_failed {
            return;
        }
        for (old, new) in copies {
            if matches!(self.files.get(new), Some(Analysis::Areas(_))) {
                continue;
            }
            if let Some(found @ Analysis::Areas(_)) = self.files.get(old) {
                self.files.insert(new.clone(), found.clone());
            }
        }
        if let Err(e) = self.write(song, used) {
            eprintln!("note names: {e}");
            self.save_failed = true;
        }
    }

    fn write(&self, song: &Path, used: &[PathBuf]) -> std::io::Result<()> {
        let table: BTreeMap<String, &Analysed> = (used.iter())
            .filter_map(|path| match self.files.get(path) {
                Some(Analysis::Areas(found)) => Some((relative_to(song, path), found)),
                _ => None,
            })
            .collect();
        let file = samples_dir(song).join(FILE);
        // A link, or anything else that is no file, is replaced and never read.
        let there = std::fs::symlink_metadata(&file);
        // An existing table is emptied, never removed: a pack may have just listed it.
        if table.is_empty() && there.is_err() {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&table)?;
        let same = there.is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
            && std::fs::read(&file).is_ok_and(|on_disk| on_disk == bytes);
        if same || bytes.len() as u64 > MAX_BYTES {
            return Ok(());
        }
        write_atomic(&file, &bytes, Durability::Unsynced)
    }
}
