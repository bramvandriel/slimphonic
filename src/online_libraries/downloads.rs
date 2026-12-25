//! Where a download goes, from the moment the site starts it to the file in its service's
//! folder (plan section 7.8). It is written to `<root>/.incoming/<n>` and renamed into
//! `<root>/<Service>/<yyyy-mm-dd>/`, the day it started (Bram, 2026-10-30: a download spree
//! fills a service's folder fast, so each day gets a folder of its own), under its cleaned
//! name, so a half file never lists as a sample. A file of the same name is replaced, in
//! that day's folder and every earlier one, never kept beside as "name (2)" (Bram,
//! 2026-10-30: the same sample downloaded twice must not show twice); a download to the project
//! never replaces a file there, it takes a free "name (2)". No GTK here: the web
//! child calls it from WebKit's download signals, and the tests call it directly.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::names::clean_file_name;
use super::INCOMING_DIR;

/// One running download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub site: String,
    /// The name it will have.
    pub name: String,
    pub incoming: PathBuf,
    pub folder: PathBuf,
}

/// Every running download of one web child.
#[derive(Debug)]
pub(crate) struct Downloads {
    root: PathBuf,
    /// Downloads go here instead of the service's folder ("for the project").
    target: Option<PathBuf>,
    next: u64,
    running: HashMap<u64, Planned>,
    /// Today's date as `yyyy-mm-dd`, the day folder a service download goes into; tests
    /// pin it.
    today: fn() -> String,
}

/// Today's date on the local clock, `yyyy-mm-dd`.
pub(crate) fn today() -> String {
    crate::platform::stdout::local_time(std::time::SystemTime::now()).date_string()
}

/// Whether `name` is a day folder's name, `yyyy-mm-dd`.
pub(crate) fn is_day_folder(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

impl Downloads {
    /// Starts with an empty `.incoming`: whatever is there was left by a child that died.
    pub(crate) fn new(root: PathBuf) -> Self {
        let incoming = root.join(INCOMING_DIR);
        if let Ok(entries) = std::fs::read_dir(&incoming) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Downloads {
            root,
            target: None,
            next: 0,
            running: HashMap::new(),
            today,
        }
    }

    /// `new` with the day pinned, for tests.
    #[cfg(test)]
    pub(crate) fn with_today(root: PathBuf, today: fn() -> String) -> Self {
        Self {
            today,
            ..Self::new(root)
        }
    }

    pub(crate) fn active(&self) -> usize {
        self.running.len()
    }

    /// Where downloads that start from now on go: `folder`, or each service's own.
    pub(crate) fn set_target(&mut self, folder: Option<PathBuf>) {
        self.target = folder;
    }

    /// Plans a download into the target folder, else today's folder in `folder_name` (the
    /// service's name) under the root: creates the folders, returns the id and where WebKit
    /// should write.
    pub(crate) fn start(
        &mut self,
        site: &str,
        folder_name: &str,
        suggested: &str,
    ) -> std::io::Result<(u64, Planned)> {
        let folder = self.target.clone().unwrap_or_else(|| {
            self.root
                .join(super::names::folder_name(folder_name))
                .join((self.today)())
        });
        let incoming_dir = self.root.join(INCOMING_DIR);
        std::fs::create_dir_all(&folder)?;
        std::fs::create_dir_all(&incoming_dir)?;
        let name = clean_file_name(suggested);
        let id = self.next;
        self.next += 1;
        let planned = Planned {
            site: site.to_string(),
            name,
            incoming: incoming_dir.join(id.to_string()),
            folder,
        };
        self.running.insert(id, planned.clone());
        Ok((id, planned))
    }

    /// The download finished: moves it into place and returns its site, its planned name and
    /// its final path. A day folder
    /// replaces a file of the same name; any other folder (the project's) keeps it and
    /// numbers the new one, the name reserved by creating it so no second download can take
    /// it between the check and the move.
    pub(crate) fn finish(&mut self, id: u64) -> Result<(String, String, PathBuf), String> {
        let planned = self
            .running
            .remove(&id)
            .ok_or_else(|| format!("no download {id}"))?;
        let in_day_folder = planned
            .folder
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_day_folder);
        let name = if in_day_folder {
            planned.name.clone()
        } else {
            crate::names::unique_name(&planned.name, |n| {
                let reserved = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(planned.folder.join(n));
                matches!(reserved, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists)
            })
        };
        let target = planned.folder.join(&name);
        crate::platform::fs::rename_when_free(&planned.incoming, &target).map_err(|e| {
            let _ = std::fs::remove_file(&planned.incoming);
            if !in_day_folder {
                // The empty file this call reserved; a day folder's target may be a real one.
                let _ = std::fs::remove_file(&target);
            }
            format!("could not move {} into place: {e}", planned.name)
        })?;
        remove_earlier_copies(&planned.folder, &planned.name);
        Ok((planned.site, planned.name, target))
    }

    /// The download failed or was cancelled: its partial file goes.
    pub(crate) fn fail(&mut self, id: u64) -> Option<Planned> {
        let planned = self.running.remove(&id)?;
        let _ = std::fs::remove_file(&planned.incoming);
        Some(planned)
    }
}

/// Deletes `name` from the other day folders beside `day_folder` and from the service
/// folder itself (a file from before the day folders), so a sample downloaded again lives
/// only in today's folder. A folder that is not a day folder is left alone.
pub(crate) fn remove_earlier_copies(day_folder: &Path, name: &str) {
    let Some(service) = day_folder.parent() else {
        return;
    };
    let is_day = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_day_folder)
    };
    if !is_day(day_folder) {
        return;
    }
    let remove = |path: PathBuf| {
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else if path.is_file() {
            let _ = std::fs::remove_file(&path);
        }
    };
    // A pack named like a day ("2026-11-10.zip") would delete that day's whole folder.
    if !is_day_folder(name) {
        remove(service.join(name));
    }
    for entry in std::fs::read_dir(service).into_iter().flatten().flatten() {
        let path = entry.path();
        if path != day_folder && path.is_dir() && is_day(&path) {
            remove(path.join(name));
        }
    }
}
