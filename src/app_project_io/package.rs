//! Save as package: the song's working folder packed into one `song.slimphonic` zip. A package
//! save is the ordinary save of the working folder (`save_project_from`, with Save As's rollback)
//! followed by one pack step, so there is no second save path. Opening a package and deleting its
//! working folder at close are `package_open.rs`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::load_safety::LoadWarnings;
use crate::platform::fs::{write_atomic, write_atomic_with, Durability};
use crate::project::pieces;
use crate::SlimphonicApp;

/// The one file the package holds that is not the song's: how many times it has been saved.
pub(crate) const PACKAGE_INFO_FILE: &str = "package.json";

#[derive(Serialize, Deserialize)]
pub(super) struct PackageInfo {
    pub(super) save_serial: u64,
}

/// The serial the working folder last packed; `None` when `package.json` is missing or
/// unreadable.
pub(super) fn working_serial(working: &Path) -> Option<u64> {
    std::fs::read(working.join(PACKAGE_INFO_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PackageInfo>(&bytes).ok())
        .map(|info| info.save_serial)
}

impl SlimphonicApp {
    /// Save As into the package `package`: the song's working folder is the one this song
    /// already has for it, else a new one beside it, dated today. `name` as for
    /// `save_project_as_into`.
    pub(crate) fn save_project_as_package(
        &mut self,
        package: PathBuf,
        name: Option<&str>,
    ) -> Result<Option<String>, String> {
        let working = match &self.save.home {
            crate::app_state::ProjectHome::Package {
                package: open,
                working,
            } if *open == package => working.clone(),
            _ => pieces::working_folder_of(&package, pieces::today()),
        };
        self.save_project_as_into(working, Some(package), name)
    }

    /// The pack step of a user's save of a package home (nothing for the other homes): the
    /// serial goes up by one, the song's files and `package.json` are zipped beside the
    /// package and renamed over it, and only then is the package the baseline. A failure
    /// leaves the old package, if any, and the song "changed".
    pub(super) fn pack_working_folder(
        &mut self,
        warnings: &mut LoadWarnings,
    ) -> Result<(), String> {
        let crate::app_state::ProjectHome::Package { package, working } = self.save.home.clone()
        else {
            return Ok(());
        };
        let failed = |what: &str, e: std::io::Error| {
            format!(
                "The package \"{}\" could not be written ({what}: {e}); the changes are saved in {}",
                package.display(),
                working.display()
            )
        };
        let info = serde_json::to_vec(&PackageInfo {
            save_serial: working_serial(&working).unwrap_or(0) + 1,
        })
        .map_err(|e| e.to_string())?;
        // The working folder carries the new serial only while the zip is made: a pack that
        // fails puts the old `package.json` back, or the next open would take the folder for
        // another package's and refuse the only copy of the unsaved work.
        let info_file = working.join(PACKAGE_INFO_FILE);
        let previous = std::fs::read(&info_file).ok();
        write_atomic(&info_file, &info, Durability::Synced)
            .map_err(|e| failed("package.json", e))?;
        let packed = {
            let mut files = pieces::song_files(&working, warnings);
            // A state file the song and a kept version both name is listed once.
            files.extend(crate::app_versions::kept_version_files(&working, warnings));
            files.sort();
            files.dedup();
            files.insert(0, PathBuf::from(PACKAGE_INFO_FILE));
            write_atomic_with(&package, Durability::Synced, |tmp| {
                project_package::write(tmp, &working, &files)
            })
            .map_err(|e| failed("zip", e))
        };
        if let Err(e) = packed {
            let _ = match previous {
                Some(bytes) => write_atomic(&info_file, &bytes, Durability::Synced),
                None => std::fs::remove_file(&info_file),
            };
            return Err(e);
        }
        let pair = self.change_pair();
        self.save.mark_packed(pair);
        let _ = crate::settings::remember_recent_project(self.save.home.known_path());
        Ok(())
    }
}
