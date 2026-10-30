//! Where a download goes, from the moment the site starts it to the file in its service's
//! folder (plan section 7.8). It is written to `<root>/.incoming/<n>` and renamed into
//! `<root>/<Service>/` under a name reserved when it started, so a half file never lists as
//! a sample and two downloads of one name get two names. No GTK here: the web child calls it
//! from WebKit's download signals, and the tests call it directly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::names::{clean_file_name, unique_name};
use super::INCOMING_DIR;

/// One running download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub site: String,
    /// The name it will have, already reserved.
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
        }
    }

    pub(crate) fn active(&self) -> usize {
        self.running.len()
    }

    /// Where downloads that start from now on go: `folder`, or each service's own.
    pub(crate) fn set_target(&mut self, folder: Option<PathBuf>) {
        self.target = folder;
    }

    /// Plans a download into the target folder, else `folder_name` (the service's name)
    /// under the root: creates the folders, reserves the final name, returns the id and
    /// where WebKit should write.
    pub(crate) fn start(
        &mut self,
        site: &str,
        folder_name: &str,
        suggested: &str,
    ) -> std::io::Result<(u64, Planned)> {
        let folder = self
            .target
            .clone()
            .unwrap_or_else(|| self.root.join(folder_name));
        let incoming_dir = self.root.join(INCOMING_DIR);
        std::fs::create_dir_all(&folder)?;
        std::fs::create_dir_all(&incoming_dir)?;
        let reserved: HashSet<&str> = self
            .running
            .values()
            .filter(|p| p.folder == folder)
            .map(|p| p.name.as_str())
            .collect();
        let name = unique_name(&clean_file_name(suggested), |n| {
            reserved.contains(n) || folder.join(n).exists()
        });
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

    /// The download finished: moves it into place and returns its final path. A file that
    /// appeared under the reserved name meanwhile (another program) keeps its place: this one
    /// takes the next free name.
    pub(crate) fn finish(&mut self, id: u64) -> Result<(String, PathBuf), String> {
        let planned = self
            .running
            .remove(&id)
            .ok_or_else(|| format!("no download {id}"))?;
        let name = unique_name(&planned.name, |n| planned.folder.join(n).exists());
        let target = planned.folder.join(&name);
        std::fs::rename(&planned.incoming, &target).map_err(|e| {
            let _ = std::fs::remove_file(&planned.incoming);
            format!("could not move {name} into place: {e}")
        })?;
        Ok((planned.site, target))
    }

    /// The download failed or was cancelled: its partial file goes.
    pub(crate) fn fail(&mut self, id: u64) -> Option<Planned> {
        let planned = self.running.remove(&id)?;
        let _ = std::fs::remove_file(&planned.incoming);
        Some(planned)
    }
}
