//! Presence: each open window of a saved song writes a small "I have this open" file,
//! `people/<session as 16 hex>.json`, into the song folder and rewrites it every
//! `HEARTBEAT_SECS`; a song that others have open opens read-only (`app_presence.rs`).
//! A synced folder carries no clock, so another computer's file counts as live while its
//! counter moves and as gone `GONE_SECS` after the last move was seen. A session on this
//! computer (same host name and boot id) is answered by its session marker instead, at once;
//! a file a crash left before this computer's reboot has another boot id, so it is judged by
//! its counter like a stranger's; any file judged gone is deleted.

use crate::load_safety::LoadWarnings;
use crate::platform;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// How often a read-only window looks at the folder.
pub(crate) const POLL_SECS: f64 = 5.0;
pub(crate) const HEARTBEAT_SECS: f64 = 120.0;
/// One heartbeat and the time a sync service may need to carry it.
pub(crate) const GONE_SECS: f64 = HEARTBEAT_SECS + 30.0;
/// A people file is a few dozen bytes; anything bigger is not ours.
const MAX_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
struct PersonFile {
    host: String,
    boot_id: String,
    counter: u64,
}

/// Another session's people file, as read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Other {
    pub(crate) nonce: u64,
    pub(crate) host: String,
    pub(crate) boot_id: String,
    pub(crate) counter: u64,
}

/// What the folder says about the song right now; the text is where it is open: "in another
/// window" or "on <host>".
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seen {
    Alone,
    /// Another computer's file whose counter has not moved yet.
    Checking(String),
    Open(String),
}

impl Seen {
    pub(crate) fn place(&self) -> &str {
        match self {
            Self::Alone => "",
            Self::Checking(place) | Self::Open(place) => place,
        }
    }
}

fn file_of(dir: &Path, nonce: u64) -> PathBuf {
    dir.join("people").join(format!("{nonce:016x}.json"))
}

pub(crate) fn write(dir: &Path, nonce: u64, watch: &Watch) -> std::io::Result<()> {
    let file = PersonFile {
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

/// The readable people files but `me`'s. A file named like a people file that is oversized or
/// unparsable is one warning (once per name, `warned`) and counts as gone; a link or any other
/// name (a sync tool's temp file) is skipped silently.
pub(crate) fn others(
    dir: &Path,
    me: u64,
    warned: &mut BTreeSet<String>,
    warnings: &mut LoadWarnings,
) -> Vec<Other> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir.join("people"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let shown = entry.file_name().to_string_lossy().into_owned();
        let Some(nonce) = shown
            .strip_suffix(".json")
            .filter(|s| s.len() == 16)
            .and_then(|s| u64::from_str_radix(s, 16).ok())
        else {
            continue;
        };
        // `file_type` does not follow links: a link or FIFO never gets opened.
        let mut bytes = Vec::new();
        let read = entry.file_type().is_ok_and(|t| t.is_file())
            && std::fs::File::open(entry.path())
                .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
                .is_ok_and(|_| bytes.len() as u64 <= MAX_BYTES);
        match serde_json::from_slice::<PersonFile>(&bytes)
            .ok()
            .filter(|_| read)
        {
            Some(p) if nonce != me => found.push(Other {
                nonce,
                host: p.host,
                boot_id: p.boot_id,
                counter: p.counter,
            }),
            Some(_) => {}
            None if warned.insert(shown.clone()) => {
                warnings.push(format!("people/{shown} is not a readable people file"));
            }
            None => {}
        }
    }
    found
}

/// A counter first seen, the time it was seen at, and whether it has moved since.
struct Sighting {
    counter: u64,
    since: f64,
    moved: bool,
}

/// This window's presence: what it has seen of the others and when it last looked or wrote.
pub(crate) struct Watch {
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
    seen: BTreeMap<u64, Sighting>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            host: platform::os::host_name(),
            boot_id: platform::os::boot_id(),
            dir: None,
            wrote_in: None,
            counter: 0,
            last_poll: 0.0,
            last_beat: 0.0,
            warned: BTreeSet::new(),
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
                    open = Some("in another window".to_string());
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
            let place = format!("on {}", other.host);
            if at.moved {
                open.get_or_insert(place);
            } else {
                checking = Some(place);
            }
        }
        match (open, checking) {
            (Some(place), _) => Seen::Open(place),
            (None, Some(place)) => Seen::Checking(place),
            (None, None) => Seen::Alone,
        }
    }
}
