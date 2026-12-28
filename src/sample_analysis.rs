//! The notes and chords of the song's sample files, found off the GUI thread: one table keyed by
//! the file's path, filled one file at a time by its own worker. The app states the whole set of
//! files it wants once a frame (`want`), so nothing here follows loads, undo or renames. The
//! table is outside the undo state; a save keeps it beside the song's samples (`saved`).

use crate::midi_clip::{spelling_key, NoteKey};
use crate::one_shot::{catch_job, WorkerThread, WORKER_DIED};
use chords::Spelling;
use pitch_detect::{Area, Kind, Reading};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) mod saved;
#[cfg(test)]
mod saved_tests;
#[cfg(test)]
mod tests;

/// What the table can say about a file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Analysis {
    Waiting,
    Areas(Analysed),
    /// Not a wanted file, or one that could not be analysed.
    Unknown,
}

/// A file's areas, with the detector that found them and the size the file had then; also its
/// entry in the saved table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Analysed {
    detector: u32,
    size: u64,
    #[serde(with = "saved")]
    areas: Arc<[Area]>,
}

#[derive(Clone)]
struct Request {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

type Reply = Result<Analysed, String>;

#[derive(Default)]
pub(crate) struct SampleAnalyses {
    /// Every wanted file, a failed one staying as `Unknown` so it is not asked again, and every
    /// file with areas, wanted or not: a save keeps those the song uses.
    files: HashMap<PathBuf, Analysis>,
    /// The one job in flight, a stopped one included until its reply is in.
    running: Option<Request>,
    worker: Option<WorkerThread<Request, Reply>>,
    /// The table could not be written, so no save tries until the next open.
    save_failed: bool,
}

impl SampleAnalyses {
    /// States every file still wanted: the others without areas are dropped, a job running for
    /// one of them stops, and the next waiting file is started, those of `first` before the rest.
    pub(crate) fn want<'a>(
        &mut self,
        files: &HashSet<&'a Path>,
        first: impl IntoIterator<Item = &'a Path>,
    ) {
        self.files.retain(|path, analysis| {
            matches!(analysis, Analysis::Areas(_)) || files.contains(path.as_path())
        });
        for path in files {
            if !self.files.contains_key(*path) {
                self.files.insert(path.to_path_buf(), Analysis::Waiting);
            }
        }
        if let Some(job) = &self.running {
            if !files.contains(job.path.as_path()) {
                self.stop_running();
            }
            return;
        }
        let mut in_order = first.into_iter().chain(files.iter().copied());
        let Some(next) = in_order.find(|path| self.files.get(*path) == Some(&Analysis::Waiting))
        else {
            return;
        };
        let job = Request {
            path: next.to_path_buf(),
            stop: Arc::default(),
        };
        self.running = Some(job.clone());
        // A dead worker takes no request: `poll` finds it and answers for it.
        self.worker.get_or_insert_with(spawn_worker).send(job);
    }

    /// Empties the table for another song.
    pub(crate) fn clear(&mut self) {
        self.stop_running();
        self.files.clear();
        self.save_failed = false;
    }

    /// Stops the running job; its file, while wanted, waits for the next one.
    pub(crate) fn stop_running(&self) {
        if let Some(job) = &self.running {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Takes in the running job's reply; the worker has woken the GUI for it.
    pub(crate) fn poll(&mut self) {
        let Some(worker) = &self.worker else { return };
        let dead = worker.is_dead();
        let result = match worker.replies().pop() {
            Some(result) => result,
            None if dead => Err(WORKER_DIED.to_string()),
            None => return,
        };
        if dead {
            self.worker = None;
        }
        let Some(Request { path, stop }) = self.running.take() else {
            return;
        };
        // Stopped: a file that is still wanted, or again, waits and gets a new job.
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let analysis = result.map_or_else(
            |e| {
                eprintln!("sample analysis: {}: {e}", path.display());
                Analysis::Unknown
            },
            Analysis::Areas,
        );
        self.files.insert(path, analysis);
    }

    pub(crate) fn of(&self, path: &Path) -> Analysis {
        self.files.get(path).cloned().unwrap_or(Analysis::Unknown)
    }

    /// The names a strip shows for the file at `path`, in the file's own seconds
    /// (`area_names`); one "…" along all of it while it waits.
    pub(crate) fn names(
        &self,
        path: &Path,
        tune_cents: i32,
        key: Option<NoteKey>,
    ) -> Vec<NamedArea> {
        match self.of(path) {
            Analysis::Areas(found) => area_names(&found.areas, tune_cents, key),
            Analysis::Waiting => vec![NamedArea {
                from: f64::NEG_INFINITY,
                to: f64::INFINITY,
                name: "…".to_string(),
            }],
            Analysis::Unknown => Vec::new(),
        }
    }
}

/// A stretch of a sample and the name of what sounds there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NamedArea {
    pub(crate) from: f64,
    pub(crate) to: f64,
    pub(crate) name: String,
}

impl NamedArea {
    /// The area in a picture that runs through `file_secs_per_sec` seconds of the file per
    /// second, mirrored when it is `mirrored_in` its own length.
    pub(crate) fn placed(self, file_secs_per_sec: f32, mirrored_in: Option<f32>) -> Self {
        let [from, to] = [self.from, self.to].map(|secs| secs / f64::from(file_secs_per_sec));
        let (from, to) = match mirrored_in.map(f64::from) {
            Some(length) => (length - to, length - from),
            None => (from, to),
        };
        Self { from, to, ..self }
    }
}

/// The names of `areas` tuned by `tune_cents`, to the nearest semitone: spelt by `key` or, for
/// `None` (`KeyboardLayout::note_key`) and when too little of the sample lies in its scale
/// (`chords::names_follow_key`), all in sharps.
fn area_names(areas: &[Area], tune_cents: i32, key: Option<NoteKey>) -> Vec<NamedArea> {
    let semitones = (tune_cents as f32 / 100.0).round() as i32;
    let mut areas = areas.to_vec();
    for area in &mut areas {
        match &mut area.reading {
            Reading::Note(note) => {
                *note = (i32::from(*note) + semitones).clamp(0, 127) as u8;
            }
            Reading::Chord { root, bass, .. } => {
                for pc in std::iter::once(root).chain(bass) {
                    *pc = (i32::from(*pc) + semitones).rem_euclid(12) as u8;
                }
            }
            Reading::Unclear => {}
        }
    }
    let (secs, named) = pitch_detect::sounding_time(&areas);
    let key =
        (key.and_then(spelling_key)).filter(|key| chords::names_follow_key(&secs, named, *key));
    let spelling = key.map_or(Spelling::Sharps, Spelling::Key);
    let named = areas.into_iter().map(|area| NamedArea {
        from: area.from,
        to: area.to,
        name: reading_name(area.reading, spelling),
    });
    named.collect()
}

fn reading_name(reading: Reading, spelling: Spelling) -> String {
    match reading {
        // Not `note_name_in_key`: that writes a note outside the scale in sharps, beside chords
        // in the key's flats.
        Reading::Note(note) => spelling.spell(note).with_octave(note),
        Reading::Chord { root, kind, bass } => {
            let chord = chords::Chord {
                root,
                kind: match kind {
                    Kind::Major => chords::Kind::Major,
                    Kind::Minor => chords::Kind::Minor,
                    Kind::Power => chords::Kind::Power,
                    Kind::Dominant7 => chords::Kind::Dominant7,
                },
                alterations: chords::Alterations::NONE,
                omissions: 0,
                bass: bass.unwrap_or(root),
            };
            chord.name(spelling)
        }
        Reading::Unclear => "?".to_string(),
    }
}

fn spawn_worker() -> WorkerThread<Request, Reply> {
    WorkerThread::spawn("sample-analysis", |requests, replies| {
        while let Ok(Request { path, stop }) = requests.recv() {
            if replies
                .send(catch_job(|| analyse_file(&path, &stop)))
                .is_err()
            {
                return;
            }
            crate::gui_wake::wake();
        }
    })
}

/// The whole file's areas; `DECODE_CANCELLED` soon after `stop` is set.
fn analyse_file(path: &Path, stop: &AtomicBool) -> Reply {
    // Before the decode: a file replaced meanwhile is then seen at the next open.
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let audio = audio_decode::decode_audio_file_cancellable(path, Some(stop))?;
    let mono = onsets::mono_of(&audio.samples, audio.channels.into());
    let rate = audio.sample_rate;
    // A long file's stereo copy is not held through the analysis.
    drop(audio);
    pitch_detect::analyse(&mono, rate, &|| !stop.load(Ordering::Relaxed))
        .map(|areas| Analysed {
            areas: areas.into(),
            detector: pitch_detect::DETECTOR_VERSION,
            size,
        })
        .ok_or_else(|| audio_decode::DECODE_CANCELLED.to_string())
}
