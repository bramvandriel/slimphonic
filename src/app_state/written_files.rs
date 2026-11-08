//! What the last save wrote, by hash, so the next save skips a file whose bytes are the same.
//! Memory only: nothing here is saved, and a new or opened project starts empty.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct WrittenFiles {
    hashes: HashMap<PathBuf, u64>,
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

impl WrittenFiles {
    /// The file was written with these bytes and is still on disk.
    pub(crate) fn unchanged(&self, path: &Path, bytes: &[u8]) -> bool {
        self.hashes.get(path) == Some(&hash_of(bytes)) && path.is_file()
    }

    pub(crate) fn record(&mut self, path: &Path, bytes: &[u8]) {
        self.hashes.insert(path.to_path_buf(), hash_of(bytes));
    }

    pub(crate) fn clear(&mut self) {
        self.hashes.clear();
    }
}
