//! The file search of the Samples tab and the preset picker: a per-folder name index built off
//! the GUI thread, and the ranked results memoized per (query, index version), so a frame with
//! nothing new does no work.

use super::{rank_matches, FileKind, Path, PathBuf};
use crate::one_shot::{JobPoll, OneShot};
use crate::polled_cache::read_dir_entries;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

/// Which files an index holds; asked on the worker.
pub(crate) type FileTest = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// One file as the index holds it: its lowercased name for matching.
pub(super) struct IndexedFile {
    lower: String,
    path: PathBuf,
}

/// One search result row, its strings ready.
pub(crate) struct SearchHit {
    pub(crate) path: PathBuf,
    /// The path under the library root: tells same-named files apart; also the hover text.
    pub(crate) display: String,
}

/// What a library has to show for a query.
pub(crate) enum SearchResult {
    /// The index is still being built (the first search, or after a rescan of a new library).
    Indexing,
    Hits(Arc<[SearchHit]>),
}

struct Memo {
    query: String,
    /// The index version it was ranked from.
    version: u64,
    hits: Arc<[SearchHit]>,
}

#[derive(Default)]
struct LibraryIndex {
    /// The last finished index; kept while a rebuild runs so rows never vanish.
    files: Option<Arc<[IndexedFile]>>,
    building: Option<OneShot<Vec<IndexedFile>>>,
    /// Something changed under the library since the build began.
    stale: bool,
    /// Bumped whenever `files` is replaced; part of the memo's key.
    version: u64,
    memo: Option<Memo>,
}

impl LibraryIndex {
    /// Takes a finished build and starts the next one when asked for or needed.
    fn advance(&mut self, root: &Path, test: &FileTest) {
        if let Some(job) = &self.building {
            match job.poll() {
                JobPoll::Pending => return,
                JobPoll::Done(files) => self.files = Some(files.into()),
                // A panicked scan reads as an empty library, not as forever indexing.
                JobPoll::Lost => {
                    self.files.get_or_insert_with(|| Arc::from(Vec::new()));
                }
            }
            self.building = None;
            self.version += 1;
        }
        if self.stale || self.files.is_none() {
            self.stale = false;
            let (root, test) = (root.to_path_buf(), test.clone());
            match OneShot::spawn("sample-index", move || scan(&root, &test)) {
                Ok(job) => self.building = Some(job),
                Err(why) => {
                    eprintln!("{why}");
                    self.files.get_or_insert_with(|| Arc::from(Vec::new()));
                }
            }
        }
    }
}

/// Every file `test` takes under `root`, in natural path order.
pub(super) fn scan(root: &Path, test: &FileTest) -> Vec<IndexedFile> {
    let mut paths = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    // Symlinked folders are followed, so a link back up the tree must not loop forever.
    let mut seen = std::collections::HashSet::new();
    while let Some(dir) = pending.pop() {
        if !seen.insert(crate::platform::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        for (path, is_dir) in read_dir_entries(&dir) {
            if is_dir {
                pending.push(path);
            } else if test(&path) {
                paths.push(path);
            }
        }
    }
    crate::natural_order::sort_paths(&mut paths);
    paths
        .into_iter()
        .map(|path| IndexedFile {
            lower: file_name(&path).to_lowercase(),
            path,
        })
        .collect()
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|s| s.to_str()).unwrap_or("")
}

/// The name indexes of every library searched, keyed by root.
pub(crate) struct SampleSearch {
    test: FileTest,
    libraries: HashMap<PathBuf, LibraryIndex>,
    /// How many times a query was ranked against an index, for the tests.
    #[cfg(test)]
    pub(crate) ranks: usize,
}

/// The Samples tab's: audio files.
impl Default for SampleSearch {
    fn default() -> Self {
        Self::new(Arc::new(|path| FileKind::Audio.is(path)))
    }
}

impl SampleSearch {
    pub(crate) fn new(test: FileTest) -> Self {
        Self {
            test,
            libraries: HashMap::new(),
            #[cfg(test)]
            ranks: 0,
        }
    }

    /// Whether this index holds files of `path`'s kind.
    pub(crate) fn takes(&self, path: &Path) -> bool {
        (self.test)(path)
    }

    /// Whether `root` holds a file this index takes; false until its index is built.
    pub(crate) fn holds(&mut self, root: &Path) -> bool {
        self.index(root);
        let files = self.libraries[root].files.as_ref();
        files.is_some_and(|files| !files.is_empty())
    }

    /// Starts `root`'s index if it has none (a library just added).
    pub(crate) fn index(&mut self, root: &Path) {
        self.libraries
            .entry(root.to_path_buf())
            .or_default()
            .advance(root, &self.test);
    }

    /// The ranked files under `root` matching `query`; the memo answers when neither the query
    /// nor the index moved.
    pub(crate) fn search(&mut self, root: &Path, query: &str) -> SearchResult {
        let library = self.libraries.entry(root.to_path_buf()).or_default();
        library.advance(root, &self.test);
        let Some(files) = library.files.clone() else {
            return SearchResult::Indexing;
        };
        if let Some(memo) = &library.memo {
            if memo.version == library.version && memo.query == query {
                return SearchResult::Hits(memo.hits.clone());
            }
        }
        #[cfg(test)]
        {
            self.ranks += 1;
        }
        let hits: Arc<[SearchHit]> = rank_matches(
            &files,
            &query.to_lowercase(),
            |f| Cow::Borrowed(f.lower.as_str()),
            |f| file_name(&f.path),
        )
        .into_iter()
        .map(|f| SearchHit {
            path: f.path.clone(),
            display: f
                .path
                .strip_prefix(root)
                .unwrap_or(&f.path)
                .display()
                .to_string(),
        })
        .collect();
        library.memo = Some(Memo {
            query: query.to_string(),
            version: library.version,
            hits: hits.clone(),
        });
        SearchResult::Hits(hits)
    }

    /// Something changed in `dir`: every library holding it re-indexes on its next search.
    pub(crate) fn mark_stale_under(&mut self, dir: &Path) {
        for (root, library) in &mut self.libraries {
            if dir.starts_with(root) {
                library.stale = true;
            }
        }
    }

    /// The app itself changed files somewhere: every index re-builds.
    pub(crate) fn mark_all_stale(&mut self) {
        for library in self.libraries.values_mut() {
            library.stale = true;
        }
    }

    /// Whether any index is still being built, so the GUI keeps polling.
    pub(crate) fn is_indexing(&self) -> bool {
        self.libraries.values().any(|l| l.building.is_some())
    }
}
