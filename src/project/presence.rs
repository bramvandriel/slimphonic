//! Presence: each open window of a saved song writes a small "I have this open" file,
//! `people/<session as 16 hex>.json`, into the song folder and rewrites it every
//! `HEARTBEAT_SECS`; a song that others have open opens read-only (`app_presence.rs`).
//! A synced folder carries no clock, so another computer's file counts as live while its
//! counter moves and as gone `GONE_SECS` after the last move was seen. A session on this
//! computer (same host name and boot id) is answered by its session marker instead, at once;
//! a file a crash left before this computer's reboot has another boot id, so it is judged by
//! its counter like a stranger's; any file judged gone is deleted.

use crate::load_safety::LoadWarnings;
use crate::name_color::PERSON_HUES;
use crate::platform;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// How often a read-only window looks at the folder.
pub(crate) const POLL_SECS: f64 = 5.0;
pub(crate) const HEARTBEAT_SECS: f64 = 120.0;
/// One heartbeat and the time a sync service may need to carry it.
pub(crate) const GONE_SECS: f64 = HEARTBEAT_SECS + 30.0;

#[derive(Serialize, Deserialize)]
struct PersonFile {
    id: u64,
    /// Palette index, read modulo `PERSON_HUES`.
    hue: u64,
    name: String,
    host: String,
    boot_id: String,
    counter: u64,
}

/// Another session's people file, as read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Other {
    pub(crate) nonce: u64,
    pub(crate) id: u64,
    pub(crate) hue: u8,
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) boot_id: String,
    pub(crate) counter: u64,
}

/// A person of the last read of `people/`, as the name tags and the People pill show them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Person {
    pub(crate) label: String,
    pub(crate) host: String,
    pub(crate) id: u64,
    pub(crate) hue: u8,
    /// By the one rule of `Watch::is_gone` (a session of this computer: by its marker).
    pub(crate) present: bool,
    /// `ui_time` of the last read that found them present, else when their file last moved.
    pub(crate) last_seen: f64,
}

/// How a person reads in a text: the name from their file, with their computer when it is also
/// my name (my other computer, or two people of one name). The one place a name from a file is
/// cleaned; an empty one is the computer's.
pub(crate) fn person_label(name: &str, host: &str, mine: &str) -> String {
    let (name, host) = (
        crate::settings::clean_name(name),
        crate::settings::clean_name(host),
    );
    match name {
        name if name.is_empty() => host,
        name if name == mine => format!("{name} on {host}"),
        name => name,
    }
}

/// What the folder says about the song right now; the text is the finished sentence the Status
/// bar pins.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seen {
    Alone,
    /// Another computer's file whose counter has not moved yet.
    Checking(String),
    Open(String),
}

impl Seen {
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Alone => "",
            Self::Checking(text) | Self::Open(text) => text,
        }
    }
}

fn file_of(dir: &Path, nonce: u64) -> PathBuf {
    dir.join("people").join(format!("{nonce:016x}.json"))
}

/// Writes this window's file as collaborator `id`; the first write takes the lowest hue no
/// present person has.
pub(crate) fn write(dir: &Path, nonce: u64, id: u64, watch: &mut Watch) -> std::io::Result<()> {
    let taken = |hue: u8| watch.people.iter().any(|p| p.present && p.hue == hue);
    let free = (0..PERSON_HUES as u8).find(|hue| !taken(*hue));
    let hue = *watch.hue.get_or_insert(free.unwrap_or_default());
    let file = PersonFile {
        id,
        hue: hue.into(),
        name: watch.name.clone(),
        host: watch.host.clone(),
        boot_id: watch.boot_id.clone(),
        counter: watch.counter,
    };
    let json = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir.join("people"))?;
    platform::fs::write_atomic(
        &file_of(dir, nonce),
        &json,
        platform::fs::Durability::Unsynced,
    )
}

pub(crate) fn remove(dir: &Path, nonce: u64) {
    let _ = std::fs::remove_file(file_of(dir, nonce));
}

/// A folder of `<id as 16 hex>.json` files, one per person or session.
pub(crate) struct IdFiles {
    pub(crate) folder: &'static str,
    /// What one file is called in the warning about it.
    pub(crate) noun: &'static str,
    pub(crate) max_bytes: u64,
}

/// A people file is a few dozen bytes; anything bigger is not ours.
const PEOPLE: IdFiles = IdFiles {
    folder: "people",
    noun: "people file",
    max_bytes: 4096,
};

/// The readable files of `kind` in `dir`, by the id in the name. A file named exactly like one
/// (`{id:016x}.json`) that is oversized or unparsable is one warning (once per name, `warned`)
/// and counts as gone; a link or any other name (a sync tool's temp or conflicted copy, upper
/// case, a sign) is skipped silently.
pub(crate) fn id_files<T: DeserializeOwned>(
    dir: &Path,
    kind: &IdFiles,
    warned: &mut BTreeSet<String>,
    warnings: &mut LoadWarnings,
) -> Vec<(u64, T)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir.join(kind.folder))
        .into_iter()
        .flatten()
        .flatten()
    {
        let shown = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = shown
            .strip_suffix(".json")
            .and_then(|s| u64::from_str_radix(s, 16).ok())
            .filter(|id| shown == format!("{id:016x}.json"))
        else {
            continue;
        };
        // `file_type` does not follow links: a link or FIFO never gets opened.
        let mut bytes = Vec::new();
        let read = entry.file_type().is_ok_and(|t| t.is_file())
            && std::fs::File::open(entry.path())
                .and_then(|f| f.take(kind.max_bytes + 1).read_to_end(&mut bytes))
                .is_ok_and(|_| bytes.len() as u64 <= kind.max_bytes);
        match serde_json::from_slice::<T>(&bytes).ok().filter(|_| read) {
            Some(file) => found.push((id, file)),
            None if warned.insert(shown.clone()) => warnings.push(format!(
                "{}/{shown} is not a readable {}",
                kind.folder, kind.noun
            )),
            None => {}
        }
    }
    found
}

/// The readable people files but `me`'s.
pub(crate) fn others(
    dir: &Path,
    me: u64,
    warned: &mut BTreeSet<String>,
    warnings: &mut LoadWarnings,
) -> Vec<Other> {
    id_files::<PersonFile>(dir, &PEOPLE, warned, warnings)
        .into_iter()
        .filter(|(nonce, _)| *nonce != me)
        .map(|(nonce, p)| Other {
            nonce,
            id: p.id,
            hue: (p.hue % PERSON_HUES as u64) as u8,
            name: p.name,
            host: p.host,
            boot_id: p.boot_id,
            counter: p.counter,
        })
        .collect()
}

/// A counter first seen, the time it was seen at, and whether it has moved since.
struct Sighting {
    counter: u64,
    since: f64,
    moved: bool,
}

/// This window's presence: what it has seen of the others and when it last looked or wrote.
pub(crate) struct Watch {
    /// My name in the song (`settings::person_name`).
    pub(crate) name: String,
    /// This computer's name.
    pub(crate) host: String,
    /// This computer's boot: a session of this computer has the same host and boot id.
    pub(crate) boot_id: String,
    /// The song folder presence is set up for.
    pub(crate) dir: Option<PathBuf>,
    /// Where this window's own people file is.
    pub(crate) wrote_in: Option<PathBuf>,
    pub(crate) counter: u64,
    /// `ui_time` of the last look and the last write.
    pub(crate) last_poll: f64,
    pub(crate) last_beat: f64,
    /// Names of unreadable people files already warned about.
    pub(crate) warned: BTreeSet<String>,
    /// My colour in this song, taken at my first write.
    pub(crate) hue: Option<u8>,
    pub(crate) people: Vec<Person>,
    seen: BTreeMap<u64, Sighting>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            name: crate::settings::person_name(),
            host: platform::os::host_name(),
            boot_id: platform::os::boot_id(),
            dir: None,
            wrote_in: None,
            counter: 0,
            last_poll: 0.0,
            last_beat: 0.0,
            warned: BTreeSet::new(),
            hue: None,
            people: Vec::new(),
            seen: BTreeMap::new(),
        }
    }
}

impl Watch {
    /// Whether a people file is a session of this computer, answered by its marker.
    pub(crate) fn is_here(&self, other: &Other) -> bool {
        other.host == self.host && other.boot_id == self.boot_id
    }

    /// Another song is watched: what was seen of the last one's files no longer counts.
    pub(crate) fn forget(&mut self) {
        self.seen.clear();
        self.people.clear();
        self.hue = None;
    }

    /// Whether `status` judged this file gone: another computer's file silent for `GONE_SECS`.
    pub(crate) fn is_gone(&self, now: f64, other: &Other) -> bool {
        !self.is_here(other)
            && self
                .seen
                .get(&other.nonce)
                .is_some_and(|at| now - at.since >= GONE_SECS)
    }

    /// What `others` add up to at `now`. `live` answers for a session on this computer from
    /// the session markers; another computer's is judged by its counter.
    pub(crate) fn status(
        &mut self,
        now: f64,
        others: &[Other],
        live: impl Fn(u64) -> bool,
    ) -> Seen {
        self.seen
            .retain(|nonce, _| others.iter().any(|o| o.nonce == *nonce));
        // Every file is looked at before the answer, so each one's sighting stays current.
        let (mut open, mut checking) = (None, None);
        for other in others {
            if self.is_here(other) {
                if live(other.nonce) {
                    open = Some("The song is open in another window: read-only here".to_string());
                }
                continue;
            }
            let at = self.seen.entry(other.nonce).or_insert(Sighting {
                counter: other.counter,
                since: now,
                moved: false,
            });
            if at.counter != other.counter {
                *at = Sighting {
                    counter: other.counter,
                    since: now,
                    moved: true,
                };
            }
            if now - at.since >= GONE_SECS {
                continue;
            }
            let who = person_label(&other.name, &other.host, &self.name);
            if at.moved {
                open.get_or_insert(format!("{who} has the song open: read-only here"));
            } else {
                checking = Some(format!("Checking whether {who} still has the song open…"));
            }
        }
        // A dead session of this computer is nobody (its file is deleted); the rest are judged
        // by `is_gone`, so there is one rule.
        self.people = (others.iter())
            .filter(|o| !self.is_here(o) || live(o.nonce))
            .map(|o| {
                let present = !self.is_gone(now, o);
                Person {
                    label: person_label(&o.name, &o.host, &self.name),
                    host: o.host.clone(),
                    id: o.id,
                    hue: o.hue,
                    present,
                    last_seen: self
                        .seen
                        .get(&o.nonce)
                        .filter(|_| !present)
                        .map_or(now, |a| a.since),
                }
            })
            .collect();
        match (open, checking) {
            (Some(text), _) => Seen::Open(text),
            (None, Some(text)) => Seen::Checking(text),
            (None, None) => Seen::Alone,
        }
    }
}
