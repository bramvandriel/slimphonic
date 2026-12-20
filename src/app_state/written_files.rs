//! What the last save wrote or the open read, by hash, so the next save skips a file whose bytes
//! are the same, and so a lock file can name what a piece's file holds. Memory only: nothing
//! here is saved, and a new project starts empty.

use crate::project::pieces::Hash;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct WrittenFiles {
    hashes: HashMap<PathBuf, Hash>,
}

impl WrittenFiles {
    /// The file was written with these bytes and is still on disk.
    pub(crate) fn unchanged(&self, path: &Path, bytes: &[u8]) -> bool {
        self.hashes.get(path) == Some(&Hash::of(bytes)) && path.is_file()
    }

    /// The file is there and its bytes are neither what I know nor what `bytes` would make: it
    /// changed under me: the hash of what is there (`Hash::UNREADABLE` when unreadable). A
    /// missing file is not moved, nor is any while no hash is known (a failed Revert): all are
    /// written.
    pub(crate) fn moved(&self, path: &Path, bytes: &[u8]) -> Option<Hash> {
        let on_disk = match std::fs::read(path) {
            Ok(found) => Hash::of(&found),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => Hash::UNREADABLE,
        };
        let known = self.hashes.get(path) == Some(&on_disk);
        (!known && !self.is_empty() && on_disk != Hash::of(bytes)).then_some(on_disk)
    }

    /// The session knows the file by exactly these bytes.
    pub(crate) fn knows(&self, path: &Path, hash: Hash) -> bool {
        self.hashes.get(path) == Some(&hash)
    }

    /// What the session knows of the file: its hash as last read or written.
    pub(crate) fn hash_of(&self, path: &Path) -> Option<Hash> {
        self.hashes.get(path).copied()
    }

    pub(crate) fn record(&mut self, path: &Path, bytes: &[u8]) {
        self.hashes.insert(path.to_path_buf(), Hash::of(bytes));
    }

    /// The open found the file with bytes of this hash.
    pub(crate) fn learn(&mut self, path: PathBuf, hash: Hash) {
        self.hashes.insert(path, hash);
    }

    /// The file's hash is no longer known: the next save compares it with the disk.
    pub(crate) fn forget(&mut self, path: &Path) {
        self.hashes.remove(path);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.hashes.clear();
    }
}
