//! Who holds a piece of a saved song. Each person writes `locks/<id as 16 hex>.json`, the
//! pieces (by file name, `PieceName::file()`) they have taken, each with a generation. Among
//! everybody's entries for a piece the highest generation decides, an equal one goes to the
//! lower id; that entry says held -> its owner, free or no entry -> nobody. Only the owner
//! writes a file, so a free entry at a higher generation beats an older holder's stale "held".
//! The rules here take data, not the app (`app_locks.rs` is the reader and writer).

use crate::load_safety::LoadWarnings;
use crate::platform;
use crate::project::pieces::{clip_notes_file, Hash, PieceName};
use crate::project::presence::{id_files, IdFiles};
use serde::de::{Deserializer, Error};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const LOCKS: IdFiles = IdFiles {
    folder: "locks",
    noun: "lock file",
    max_bytes: 8 << 20,
};

/// A generation at or above this is refused while parsing, so hostile input cannot make a
/// take overflow. It equals the id bound of `random_id` (2^53).
const GENERATION_LIMIT: u64 = 1 << 53;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Held,
    #[default]
    Free,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    #[serde(deserialize_with = "below_the_limit")]
    pub(crate) generation: u64,
    pub(crate) state: State,
    /// A take is being recorded on this piece: no take-over while its holder is present.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) recording: bool,
    /// The piece file's bytes as its owner last wrote them (a tombstone included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) content: Option<Hash>,
    /// The content this entry was taken on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) from: Option<Hash>,
}

fn below_the_limit<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    let generation = u64::deserialize(from)?;
    if generation < GENERATION_LIMIT {
        Ok(generation)
    } else {
        Err(D::Error::custom("generation out of range"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LockFile {
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) pieces: BTreeMap<String, Entry>,
}

impl LockFile {
    pub(crate) fn held(&self) -> impl Iterator<Item = &str> {
        (self.pieces.iter())
            .filter(|(_, e)| e.state == State::Held)
            .map(|(piece, _)| piece.as_str())
    }

    /// Whether the entries' recording flags are exactly those of `recording`.
    pub(crate) fn flags_are(&self, recording: &BTreeSet<String>) -> bool {
        (self.pieces.iter()).all(|(piece, e)| e.recording == recording.contains(piece))
    }

    pub(crate) fn holds(&self, piece: &str) -> bool {
        self.pieces
            .get(piece)
            .is_some_and(|e| e.state == State::Held)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    Me,
    Other(u64),
    Free,
}

/// How long a saved piece goes untouched before it is given back.
pub(crate) const REST_SECS: f64 = 120.0;

/// When (`ui_time`) a piece of mine was last edited and last open in an editor.
#[derive(Clone, Copy)]
pub(crate) struct Touched {
    pub(crate) edited: f64,
    pub(crate) used: f64,
}

/// This window's lock state (`save.locks`).
#[derive(Default)]
pub(crate) struct MyLocks {
    /// By piece file name: what decides when a held piece has rested (`rest_pieces`).
    pub(crate) touched: HashMap<String, Touched>,
    /// This installation's id, resolved (`me()`) when my people file is first written.
    pub(crate) me: Option<u64>,
    /// My file as last written or as a crash left it: a listed piece it holds costs no read.
    pub(crate) file: LockFile,
    /// Names of unreadable lock files already warned about.
    pub(crate) warned: BTreeSet<String>,
    /// The pieces another installation holds, with its holder (id and `person_label`): what an
    /// edit asks (`edit_refusal`). Rebuilt whenever `locks/` is read; empty for a read-only window.
    pub(crate) others: HashMap<PieceName, Holding>,
    /// Pieces whose changes a save left unwritten because another held them (said once). They
    /// stay unwritten until the folder is left, even when nobody holds them any more.
    pub(crate) diverged: HashSet<PieceName>,
    /// `ui_time` before which a failed write of my file is not tried again.
    pub(crate) retry_at: f64,
    /// Edited pieces (file names) whose lock a failed write left to take.
    pub(crate) untaken: BTreeSet<String>,
    /// Piece files (names) written whose content my lock file does not name yet; the content
    /// is `WrittenFiles`'.
    pub(crate) pending: BTreeSet<String>,
    /// The copy of my file on disk is not my memory: the next `write_locks` writes it over.
    pub(crate) stale: bool,
}

impl MyLocks {
    /// `piece` (by file name) is edited at `now`, as its listing or a take-over says.
    pub(crate) fn touch(&mut self, piece: &str, now: f64) {
        let new = Touched {
            edited: now,
            used: f64::NEG_INFINITY,
        };
        self.touched.entry(piece.to_string()).or_insert(new).edited = now;
    }

    /// The files of `dir` a save must not write, each with its piece: a held or diverged piece
    /// and, for a clip, its `.mid`.
    pub(crate) fn unwritable(&self, dir: &Path) -> HashMap<PathBuf, PieceName> {
        piece_files(dir, self.others.keys().chain(&self.diverged).copied())
    }

    /// A look listed `piece` as edited since the whole save at `saved_at`.
    pub(crate) fn listed_since(&self, piece: PieceName, saved_at: f64) -> bool {
        (self.touched.get(&piece.file())).is_some_and(|touched| touched.edited > saved_at)
    }

    /// When `piece` has rested, if the save of `saved_at` holds its last edit.
    pub(crate) fn rests_at(&self, piece: &str, saved_at: f64) -> Option<f64> {
        let t = self.touched.get(piece).filter(|t| t.edited <= saved_at)?;
        Some(t.edited.max(t.used) + REST_SECS)
    }

    pub(crate) fn me(&mut self) -> u64 {
        *self.me.get_or_insert_with(crate::settings::collaborator_id)
    }

    /// The Status text of an edit of `piece` that another installation's lock refuses, or that a
    /// save left unwritten (its holder may have gone).
    pub(crate) fn edit_refusal(&self, piece: PieceName) -> Option<String> {
        let what = match piece {
            PieceName::Lane(_) => "this track's Lane",
            PieceName::Sound(_) => "this track's Sound",
            PieceName::Clip(_) => "this clip",
            PieceName::Song => "the Song settings",
            PieceName::Master => "the Master",
        };
        match self.others.get(&piece).map(|holding| &holding.label) {
            Some(name) => Some(format!("{name} holds {what}")),
            None => self
                .diverged
                .contains(&piece)
                .then(|| format!("Your change to {what} is not saved")),
        }
    }

    /// The Status line of an action that left `total` held items alone, `name` the first one
    /// and `piece` its piece.
    pub(crate) fn skipped_line(&self, name: &str, piece: PieceName, total: usize) -> String {
        match (total, self.others.get(&piece).map(|holding| &holding.label)) {
            (1, Some(holder)) => format!("Skipped {name} (held by {holder})"),
            // A freed piece that stayed unwritten has no holder to name.
            (1, None) => format!("Skipped {name} (your change to it is not saved)"),
            _ => format!("Skipped {name} and {} more (held by others)", total - 1),
        }
    }

    /// The first refusal among the pieces that others hold or that stayed unwritten: what a
    /// whole-folder operation (Revert) is refused with.
    pub(crate) fn any_refusal(&self) -> Option<String> {
        (self.others.keys().chain(&self.diverged)).find_map(|piece| self.edit_refusal(*piece))
    }

    /// Whether an edit of `piece` is refused: another holds it, or a save left it unwritten.
    /// The one question every edit gate asks.
    pub(crate) fn refuses(&self, piece: PieceName) -> bool {
        self.others.contains_key(&piece) || self.diverged.contains(&piece)
    }

    /// The pinned notice while a save left changes unwritten, with the piece a take-over of it
    /// offers.
    pub(crate) fn diverged_notice(&self) -> Option<(String, PieceName)> {
        let mut pieces = self.diverged.iter();
        let first = *pieces.next()?;
        let text = self.edit_refusal(first)?;
        let text = match pieces.next() {
            Some(_) => format!(
                "Your changes to {} pieces others hold are not saved",
                self.diverged.len()
            ),
            None if self.others.contains_key(&first) => {
                format!("{text}: your change to it is not saved")
            }
            None => text,
        };
        Some((text, first))
    }
}

/// The files of `dir` that belong to `pieces`, each with its piece: a clip's `.mid` too.
pub(crate) fn piece_files(
    dir: &Path,
    pieces: impl Iterator<Item = PieceName> + Clone,
) -> HashMap<PathBuf, PieceName> {
    let notes = |piece| match piece {
        PieceName::Clip(id) => Some((piece, clip_notes_file(id))),
        _ => None,
    };
    let files = pieces.clone().filter_map(notes);
    (pieces.map(|piece| (piece, piece.file())).chain(files))
        .map(|(piece, file)| (dir.join(file), piece))
        .collect()
}

/// The entry of `piece` that decides, with its owner's id.
fn deciding<'a>(piece: &str, files: &'a BTreeMap<u64, LockFile>) -> Option<(u64, &'a Entry)> {
    files
        .iter()
        .filter_map(|(id, file)| Some((*id, file.pieces.get(piece)?)))
        .max_by_key(|(id, entry)| (entry.generation, Reverse(*id)))
}

pub(crate) fn holder(piece: &str, me: u64, files: &BTreeMap<u64, LockFile>) -> Holder {
    match deciding(piece, files) {
        Some((id, entry)) if entry.state == State::Held => {
            if id == me {
                Holder::Me
            } else {
                Holder::Other(id)
            }
        }
        _ => Holder::Free,
    }
}

/// Another installation that holds a piece: its id and how it reads in a text.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Holding {
    pub(crate) id: u64,
    pub(crate) label: String,
}

/// What a name tag shows of a piece's holder; `hue` is the palette index of a person who is there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tag<'a> {
    pub(crate) name: &'a str,
    pub(crate) hue: Option<u8>,
    pub(crate) mine: bool,
}

/// Each of `pieces` that another installation holds, with that holder (`person_label`, `mine`
/// my name).
pub(crate) fn held_by_others(
    files: &BTreeMap<u64, LockFile>,
    me: u64,
    mine: &str,
    pieces: impl IntoIterator<Item = PieceName>,
) -> HashMap<PieceName, Holding> {
    pieces
        .into_iter()
        .filter_map(|piece| match holder(&piece.file(), me, files) {
            Holder::Other(id) => {
                let label = label_of(&files[&id], mine);
                Some((piece, Holding { id, label }))
            }
            _ => None,
        })
        .collect()
}

/// Gives me `piece` held, one generation above the highest seen, if it is free: on the content
/// the deciding entry names.
pub(crate) fn take(files: &mut BTreeMap<u64, LockFile>, me: u64, piece: &str) {
    if holder(piece, me, files) == Holder::Free {
        let content = deciding(piece, files).and_then(|(_, e)| e.content);
        take_over(files, me, piece, content);
    }
}

/// `take` whoever holds `piece`: my entry goes one generation above every other, on `shown`,
/// the content this window shows.
pub(crate) fn take_over(
    files: &mut BTreeMap<u64, LockFile>,
    me: u64,
    piece: &str,
    shown: Option<Hash>,
) {
    let entry = Entry {
        state: State::Held,
        content: shown,
        from: shown,
        ..new_entry(files, piece)
    };
    files
        .entry(me)
        .or_default()
        .pieces
        .insert(piece.to_string(), entry);
}

/// A free entry one generation above the highest seen of `piece`.
fn new_entry(files: &BTreeMap<u64, LockFile>, piece: &str) -> Entry {
    let highest = files
        .values()
        .filter_map(|f| f.pieces.get(piece))
        .map(|e| e.generation);
    Entry {
        generation: (highest.max().unwrap_or(0) + 1).min(GENERATION_LIMIT - 1),
        ..Entry::default()
    }
}

/// Puts the new content of the pieces I wrote into my entries: a held piece in its entry, one I
/// do not hold as a free entry unless somebody holds it. The generation rises only when the
/// deciding entry is not mine; a new free entry goes on from the content it replaces.
pub(crate) fn record(files: &mut BTreeMap<u64, LockFile>, me: u64, wrote: &BTreeMap<String, Hash>) {
    for (piece, hash) in wrote {
        let base = match deciding(piece, files) {
            Some((id, e)) if id == me => e.clone(),
            Some((_, e)) if e.state == State::Held => continue,
            other => Entry {
                from: other.and_then(|(_, e)| e.content),
                ..new_entry(files, piece)
            },
        };
        let entry = Entry {
            content: Some(*hash),
            ..base
        };
        files
            .entry(me)
            .or_default()
            .pieces
            .insert(piece.clone(), entry);
    }
}

/// Puts back what `memory` (my file as this window last wrote it) has over an older copy of mine
/// in `files`: an entry the copy lacks or holds at a generation up to its own (a save and a free
/// change an entry without raising it).
pub(crate) fn keep_memory(files: &mut BTreeMap<u64, LockFile>, me: u64, memory: &LockFile) {
    if memory.pieces.is_empty() {
        return;
    }
    let disk = files.entry(me).or_default();
    for (piece, entry) in &memory.pieces {
        let kept = disk
            .pieces
            .entry(piece.clone())
            .or_insert_with(|| entry.clone());
        if kept.generation <= entry.generation {
            *kept = entry.clone();
        }
    }
}

/// The id and file of the installation that holds `piece` while recording a take on it, when
/// it is not me.
pub(crate) fn recorder<'a>(
    piece: &str,
    me: u64,
    files: &'a BTreeMap<u64, LockFile>,
) -> Option<(u64, &'a LockFile)> {
    let (id, entry) = deciding(piece, files)?;
    let recording = entry.recording && entry.state == State::Held && id != me;
    recording.then(|| (id, &files[&id]))
}

/// How the holder of `file` reads in a text; `mine` is my name.
pub(crate) fn label_of(file: &LockFile, mine: &str) -> String {
    crate::project::presence::person_label(&file.name, &file.host, mine)
}

/// Flags my held entries as recording exactly where `recording` names them.
pub(crate) fn set_recording(
    files: &mut BTreeMap<u64, LockFile>,
    me: u64,
    recording: &BTreeSet<String>,
) {
    for (piece, entry) in files.entry(me).or_default().pieces.iter_mut() {
        entry.recording = entry.state == State::Held && recording.contains(piece);
    }
}

/// Drops my entries that `deciding` gives to somebody else: a higher generation elsewhere, or
/// an equal one of a lower id.
pub(crate) fn prune(files: &mut BTreeMap<u64, LockFile>, me: u64) {
    let Some(mine) = files.get(&me) else {
        return;
    };
    let beaten: BTreeSet<String> = (mine.pieces.keys())
        .filter(|piece| deciding(piece, files).is_some_and(|(id, _)| id != me))
        .cloned()
        .collect();
    if let Some(mine) = files.get_mut(&me) {
        mine.pieces.retain(|piece, _| !beaten.contains(piece));
    }
}

/// Each held entry `only` names becomes free at its generation; whether any was held.
pub(crate) fn free(file: &mut LockFile, only: impl Fn(&str) -> bool) -> bool {
    let mut changed = false;
    for (_, entry) in (file.pieces.iter_mut()).filter(|(p, e)| e.state == State::Held && only(p)) {
        entry.state = State::Free;
        entry.recording = false;
        changed = true;
    }
    changed
}

/// Every held entry becomes free at its generation; whether any was held.
pub(crate) fn free_all(file: &mut LockFile) -> bool {
    free(file, |_| true)
}

/// Every readable lock file of the song in `dir`, mine included, by id.
pub(crate) fn read(
    dir: &Path,
    warned: &mut BTreeSet<String>,
    warnings: &mut LoadWarnings,
) -> BTreeMap<u64, LockFile> {
    id_files(dir, &LOCKS, warned, warnings)
        .into_iter()
        .collect()
}

pub(crate) fn write(dir: &Path, id: u64, file: &LockFile) -> std::io::Result<()> {
    let json = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir.join(LOCKS.folder))?;
    platform::fs::write_atomic(
        &dir.join(LOCKS.folder).join(format!("{id:016x}.json")),
        &json,
        platform::fs::Durability::Unsynced,
    )
}
