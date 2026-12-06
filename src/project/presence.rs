//! Presence: each open window of a saved song writes a small "I have this open" file,
//! `people/<session as 16 hex>.json`, into the song folder and rewrites it every
//! `HEARTBEAT_SECS`; a song that others have open opens read-only (`app_presence.rs`).
//! A synced folder carries no clock, so another computer's file counts as live while its
//! counter moves and as gone `GONE_SECS` after the last move was seen. A session on this
//! computer is answered by its session marker instead, at once.

use crate::load_safety::LoadWarnings;
use crate::platform;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    pid: u32,
    counter: u64,
}

/// Another session's people file, as read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Other {
    pub(crate) nonce: u64,
    pub(crate) host: String,
    pub(crate) counter: u64,
}

/// What the folder says about the song right now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seen {
    Alone,
    /// Another computer's file whose counter has not moved yet.
    Checking {
        host: String,
    },
    /// A live session; `here`: a window on this computer.
    Present {
        host: String,
        here: bool,
    },
}

impl Seen {
    /// The title's "open in another window" / "open on <host>".
    pub(crate) fn open_where(&self) -> String {
        match self {
            Self::Present { here: true, .. } => "in another window".to_string(),
            Self::Present { host, .. } | Self::Checking { host } => format!("on {host}"),
            Self::Alone => String::new(),
        }
    }
}

fn file_of(dir: &Path, nonce: u64) -> PathBuf {
    dir.join("people").join(format!("{nonce:016x}.json"))
}

pub(crate) fn write(dir: &Path, nonce: u64, host: &str, counter: u64) -> std::io::Result<()> {
    let file = PersonFile {
        host: host.to_string(),
        pid: std::process::id(),
        counter,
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

/// The readable people files but `me`'s. A file that is oversized, unparsable or not named
/// for a session is one warning and counts as gone.
pub(crate) fn others(dir: &Path, me: u64, warnings: &mut LoadWarnings) -> Vec<Other> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir.join("people"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let shown = entry.file_name().to_string_lossy().into_owned();
        let nonce = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| s.len() == 16 && path.extension().is_some_and(|e| e == "json"))
            .and_then(|s| u64::from_str_radix(s, 16).ok());
        let person = nonce.and_then(|_| {
            let small = entry.metadata().is_ok_and(|m| m.len() <= MAX_BYTES);
            let bytes = small.then(|| std::fs::read(&path).ok()).flatten()?;
            serde_json::from_slice::<PersonFile>(&bytes).ok()
        });
        match (nonce, person) {
            (Some(nonce), Some(p)) => {
                if nonce != me {
                    found.push(Other {
                        nonce,
                        host: p.host,
                        counter: p.counter,
                    });
                }
            }
            _ => warnings.push(format!("people/{shown} is not a readable people file")),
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
    /// The song folder presence is set up for.
    pub(crate) dir: Option<PathBuf>,
    /// Where this window's own people file is.
    pub(crate) wrote_in: Option<PathBuf>,
    pub(crate) counter: u64,
    /// `ui_time` of the last look and the last write.
    pub(crate) last_poll: f64,
    pub(crate) last_beat: f64,
    seen: BTreeMap<u64, Sighting>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            host: platform::os::host_name(),
            dir: None,
            wrote_in: None,
            counter: 0,
            last_poll: 0.0,
            last_beat: 0.0,
            seen: BTreeMap::new(),
        }
    }
}

impl Watch {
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
        let mut seen = Seen::Alone;
        for other in others {
            if other.host == self.host {
                if live(other.nonce) {
                    return Seen::Present {
                        host: other.host.clone(),
                        here: true,
                    };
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
            let host = other.host.clone();
            if at.moved {
                return Seen::Present { host, here: false };
            }
            seen = Seen::Checking { host };
        }
        seen
    }
}
