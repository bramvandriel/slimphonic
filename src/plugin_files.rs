//! The files a plugin's saved state names (a Drum Kit pad's sample), mapped between where
//! they are and the project folder, whatever the format. While the user's own Save runs, every
//! file a state names from outside the project is copied into its `samples/` (an autosave
//! leaves it where it is, like every other media file; the mechanism the
//! Sampler's and the sample clips' files use, `project::copy_into_samples`) and the state
//! names the copy relative to the project; while a project opens, a relative name becomes
//! the file inside that project again, wherever the folder now is. A missing file is a
//! warning, never a failed save: the state keeps the path it had.
//!
//! The mapping is asked for from inside the plugin's own state save or load (only the plugin
//! can read its state), so it is a scope rather than an argument: `ProjectFiles::run` makes
//! one active on the main thread for the length of a project save, open or file listing,
//! and a format's host callback calls `abstract_path`/`absolute_path` from inside it. CLAP
//! reaches it through this host's `com.slimphonic.state-paths` extension (the bundled Drum
//! Kit); LV2's `state:mapPath` feature is the same pair. Outside a scope (an undo snapshot, a
//! preset) both answer "as is", so a state keeps absolute paths.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::load_safety::LoadWarnings;
use crate::platform::fs::Durability;

/// What the active scope does with a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// A project save: copy in, name relative to the project.
    Save,
    /// A project open: a relative name back to a path.
    Open,
    /// Only record every file a state names (what a samples cleanup keeps).
    List,
}

/// Which files a save copies into the project. Under "Collect into project" every outside
/// file; otherwise only the ones that are not the user's to keep elsewhere: those under a
/// folder the app owns or cleans up (the previous project home, whose `samples/` and
/// `frozen/` go with it on Save As, and the staging folder of online downloads).
#[derive(Clone, Debug, Default)]
pub(crate) struct Gather {
    pub(crate) all: bool,
    pub(crate) owned: Vec<PathBuf>,
}

impl Gather {
    #[cfg(test)]
    pub(crate) fn everything() -> Self {
        Gather {
            all: true,
            owned: Vec::new(),
        }
    }

    /// Whether a save copies `path` in.
    pub(crate) fn takes(&self, path: &Path) -> bool {
        self.all || self.owned.iter().any(|dir| path.starts_with(dir))
    }
}

/// One project save, open or listing: the project folder, what the mapping did, and what it
/// could not do.
pub(crate) struct ProjectFiles {
    dir: PathBuf,
    mode: Mode,
    /// A file already answered, so one named by several states is copied once.
    mapped: RefCell<HashMap<PathBuf, Option<String>>>,
    /// Every file a state named, as a path (inside the project once a save copied it).
    named: RefCell<BTreeSet<PathBuf>>,
    /// Each outside file a save copied in, and its copy, this session: a plugin keeps playing
    /// what it loaded from the original, so a later save or listing finds the copy through
    /// this even once the original is gone.
    copies: RefCell<FileCopies>,
    /// What this save copies into the project; an autosave copies nothing.
    gather: Gather,
    /// What this scope copied into the project and what it only checked, for the slow-save line.
    copied: Cell<CopyCounts>,
    warnings: RefCell<LoadWarnings>,
}

/// What a save did with the outside files states name: files really written into `samples/`,
/// and files whose copy was already there (`checked`), with the bytes read to prove them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CopyCounts {
    pub(crate) files: u32,
    pub(crate) bytes: u64,
    pub(crate) checked: u32,
    pub(crate) read: u64,
}

/// An outside file a project save copied in, to its copy.
pub(crate) type FileCopies = HashMap<PathBuf, PathBuf>;

thread_local! {
    /// The scope a plugin's state callback reaches, on the thread running it.
    static ACTIVE: RefCell<Option<Rc<ProjectFiles>>> = const { RefCell::new(None) };
}

/// Puts back the scope that was active before, also on a panic.
struct Restore(Option<Rc<ProjectFiles>>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        ACTIVE.with(|active| *active.borrow_mut() = previous);
    }
}

impl ProjectFiles {
    fn new(dir: &Path, mode: Mode, copies: FileCopies, gather: Gather) -> Rc<Self> {
        Rc::new(ProjectFiles {
            dir: dir.to_path_buf(),
            mode,
            mapped: RefCell::default(),
            named: RefCell::default(),
            copies: RefCell::new(copies),
            gather,
            copied: Cell::default(),
            warnings: RefCell::default(),
        })
    }

    /// A save into `dir`, knowing what earlier saves copied (`copies`); `gather` says what
    /// the user's own Save copies in (always synced to disk).
    pub(crate) fn saving(dir: &Path, copies: FileCopies, gather: Gather) -> Rc<Self> {
        Self::new(dir, Mode::Save, copies, gather)
    }

    /// An open of the project in `dir`.
    pub(crate) fn opening(dir: &Path) -> Rc<Self> {
        Self::new(dir, Mode::Open, FileCopies::new(), Gather::default())
    }

    /// A listing of the files states name, changing nothing; a file an earlier save copied
    /// in (`copies`) is listed as its copy.
    pub(crate) fn listing(dir: &Path, copies: FileCopies) -> Rc<Self> {
        Self::new(dir, Mode::List, copies, Gather::default())
    }

    /// What every save so far copied in, this one included.
    pub(crate) fn copies(&self) -> FileCopies {
        self.copies.borrow().clone()
    }

    /// Runs `f` with this scope active on this thread.
    pub(crate) fn run<R>(self: &Rc<Self>, f: impl FnOnce() -> R) -> R {
        let previous = ACTIVE.with(|active| active.borrow_mut().replace(self.clone()));
        let _restore = Restore(previous);
        f()
    }

    /// What this scope copied into the project and what it only checked.
    pub(crate) fn copied(&self) -> CopyCounts {
        self.copied.get()
    }

    /// What the mapping could not do (a missing file, a failed copy).
    pub(crate) fn take_warnings(&self) -> LoadWarnings {
        std::mem::take(&mut self.warnings.borrow_mut())
    }

    /// Every file a state named during the scope.
    pub(crate) fn named_files(&self) -> BTreeSet<PathBuf> {
        self.named.borrow().clone()
    }

    fn abstract_path(&self, file: &str) -> Option<String> {
        let path = Path::new(file);
        if file.is_empty() || !path.is_absolute() {
            return None;
        }
        match self.mode {
            Mode::Open => None,
            Mode::List => {
                let listed = self.copies.borrow().get(path).cloned();
                self.named
                    .borrow_mut()
                    .insert(listed.unwrap_or_else(|| path.to_path_buf()));
                None
            }
            Mode::Save => {
                if let Some(answer) = self.mapped.borrow().get(path) {
                    return answer.clone();
                }
                // An earlier copy answers when the original is gone, or when it sits in this
                // project and the original still has its length: copying again would take
                // a new numbered name for a file that did not change.
                let earlier = self.copies.borrow().get(path).cloned();
                let source = match earlier {
                    Some(copy)
                        if copy.is_file()
                            && (!path.is_file()
                                || (copy.starts_with(&self.dir) && same_length(path, &copy))) =>
                    {
                        copy
                    }
                    _ => path.to_path_buf(),
                };
                let answer = if self.gather.takes(&source) || source.starts_with(&self.dir) {
                    self.copy_in(&source)
                } else {
                    self.leave_outside(path)
                };
                if answer.is_some() && !path.starts_with(&self.dir) {
                    self.copies
                        .borrow_mut()
                        .insert(path.to_path_buf(), self.dir.join(answer.as_deref()?));
                }
                self.mapped
                    .borrow_mut()
                    .insert(path.to_path_buf(), answer.clone());
                answer
            }
        }
    }

    /// An autosave keeps an outside file's own path (`None`) but still counts it as used, so a
    /// samples cleanup keeps what it names.
    fn leave_outside(&self, path: &Path) -> Option<String> {
        if !path.is_file() {
            self.warnings.borrow_mut().push(format!(
                "{}: not found, so its plugin keeps the path without the file",
                path.display()
            ));
        }
        self.named.borrow_mut().insert(path.to_path_buf());
        None
    }

    /// `path` inside the project, copied there when outside it, as the project-relative name
    /// a state stores; `None` (keep the path) when an outside file is missing or the copy
    /// failed. A file inside the project keeps its relative name even while missing.
    fn copy_in(&self, path: &Path) -> Option<String> {
        if !path.is_file() {
            self.warnings.borrow_mut().push(format!(
                "{}: not found, so its plugin keeps the path without the file",
                path.display()
            ));
        }
        let inside = if path.starts_with(&self.dir) {
            path.to_path_buf()
        } else if !path.is_file() {
            return None;
        } else {
            let unclaimed = |copy: &Path| !self.named.borrow().contains(copy);
            match crate::project::copy_into_samples_counting(
                &self.dir,
                path,
                Durability::Synced,
                Some(&unclaimed),
            ) {
                Ok(done) => {
                    let mut counts = self.copied.get();
                    if done.written > 0 {
                        counts.files += 1;
                        counts.bytes += done.written;
                    }
                    if done.checked {
                        counts.checked += 1;
                        counts.read += done.read;
                    }
                    self.copied.set(counts);
                    done.path
                }
                Err(e) => {
                    self.warnings.borrow_mut().push(format!(
                        "{}: could not be copied into the project ({e}); its plugin keeps the path",
                        path.display()
                    ));
                    return None;
                }
            }
        };
        let relative = crate::project::relative_to(&self.dir, &inside);
        self.named.borrow_mut().insert(inside);
        Some(relative)
    }

    fn absolute_path(&self, stored: &str) -> Option<String> {
        // Only a name a save wrote: plain components inside the project folder.
        if self.mode != Mode::Open {
            return None;
        }
        let path = crate::load_safety::plain_project_path(&self.dir, stored)?;
        Some(path.to_string_lossy().into_owned())
    }
}

fn same_length(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.len() == b.len(),
        _ => false,
    }
}

/// A problem a save met outside the plugin states (a frozen file gone), reported with the
/// save's other warnings; dropped when no save is running.
pub(crate) fn warn(message: String) {
    if let Some(files) = active() {
        files.warnings.borrow_mut().push(message);
    }
}

fn active() -> Option<Rc<ProjectFiles>> {
    ACTIVE.with(|active| active.borrow().clone())
}

/// The path a state being saved stores for `file`; `None` to store `file` as it is (no
/// project save active, a relative path, a missing file).
pub(crate) fn abstract_path(file: &str) -> Option<String> {
    active()?.abstract_path(file)
}

/// The file a stored path names while a project opens; `None` to use it as stored (no
/// project open active, an absolute path).
pub(crate) fn absolute_path(stored: &str) -> Option<String> {
    active()?.absolute_path(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_plugin_files_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn outside_a_scope_every_path_stays_as_it_is() {
        assert_eq!(abstract_path("/tmp/x.wav"), None);
        assert_eq!(absolute_path("samples/x.wav"), None);
    }

    /// A save copies an outside file in once and names it relative to the project; a file
    /// already inside is only named; a missing one is a warning. An open turns the name back
    /// into the file in its own folder.
    #[test]
    fn a_save_copies_in_and_an_open_maps_back() {
        let (outside, project, moved) = (temp_dir("out"), temp_dir("proj"), temp_dir("moved"));
        let kick = outside.join("kick.wav");
        std::fs::write(&kick, b"kick").unwrap();
        let kick_str = kick.to_string_lossy().into_owned();
        let missing = outside.join("gone.wav").to_string_lossy().into_owned();

        let lost = project
            .join("samples/lost.wav")
            .to_string_lossy()
            .into_owned();
        let save = ProjectFiles::saving(&project, FileCopies::new(), Gather::everything());
        let (first, again, gone, relative, lost_inside) = save.run(|| {
            (
                abstract_path(&kick_str),
                abstract_path(&kick_str),
                abstract_path(&missing),
                abstract_path("samples/kick.wav"),
                abstract_path(&lost),
            )
        });
        assert_eq!(first.as_deref(), Some("samples/kick.wav"));
        assert_eq!(again, first);
        assert_eq!(gone, None);
        assert_eq!(relative, None);
        assert_eq!(lost_inside.as_deref(), Some("samples/lost.wav"));
        assert_eq!(
            std::fs::read(project.join("samples/kick.wav")).unwrap(),
            b"kick"
        );
        assert_eq!(
            save.named_files().into_iter().collect::<Vec<_>>(),
            [
                project.join("samples/kick.wav"),
                project.join("samples/lost.wav")
            ]
        );
        let message = save.take_warnings().into_status_message("Saved").unwrap();
        assert!(
            message.contains("gone.wav: not found") && message.contains("lost.wav: not found"),
            "{message}"
        );
        assert_eq!(abstract_path(&kick_str), None, "the scope ended");

        let open = ProjectFiles::opening(&moved);
        let (mapped, absolute, escaping) = open.run(|| {
            (
                absolute_path("samples/kick.wav"),
                absolute_path(&kick_str),
                absolute_path("../elsewhere.wav"),
            )
        });
        assert_eq!(
            mapped,
            Some(
                moved
                    .join("samples/kick.wav")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert_eq!((absolute, escaping), (None, None));

        // Unknown to a listing, the original is listed; known, its copy.
        let list = ProjectFiles::listing(&project, FileCopies::new());
        list.run(|| abstract_path(&kick_str));
        assert_eq!(list.named_files().iter().collect::<Vec<_>>(), [&kick]);
        let copies = save.copies();
        assert_eq!(copies.get(&kick), Some(&project.join("samples/kick.wav")));
        let list = ProjectFiles::listing(&project, copies.clone());
        list.run(|| abstract_path(&kick_str));
        assert_eq!(
            list.named_files().into_iter().collect::<Vec<_>>(),
            [project.join("samples/kick.wav")]
        );

        // The original gone, a later save names the earlier copy without a warning, and a
        // save elsewhere copies that copy in.
        std::fs::remove_file(&kick).unwrap();
        let resave = ProjectFiles::saving(&project, copies.clone(), Gather::everything());
        assert_eq!(
            resave.run(|| abstract_path(&kick_str)).as_deref(),
            Some("samples/kick.wav")
        );
        assert!(resave.take_warnings().into_status_message("x").is_none());
        let save_as = ProjectFiles::saving(&moved, copies, Gather::everything());
        assert_eq!(
            save_as.run(|| abstract_path(&kick_str)).as_deref(),
            Some("samples/kick.wav")
        );
        assert_eq!(
            std::fs::read(moved.join("samples/kick.wav")).unwrap(),
            b"kick"
        );
        assert_eq!(
            save_as.copies().get(&kick),
            Some(&moved.join("samples/kick.wav"))
        );
        for dir in [outside, project, moved] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Two kits' `kick.wav` land as `kick.wav` and `kick (2).wav`; every later save, with the
    /// copies carried over, names the same two and writes nothing, until an original changes.
    #[test]
    fn a_later_save_reuses_the_copies_it_made_and_copies_only_a_changed_original() {
        let (outside, project) = (temp_dir("again_out"), temp_dir("again_proj"));
        let (a, b) = (outside.join("a"), outside.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (kick_a, kick_b) = (a.join("kick.wav"), b.join("kick.wav"));
        std::fs::write(&kick_a, b"AAAA").unwrap();
        std::fs::write(&kick_b, b"BBBBB").unwrap();
        let names = |files: &Rc<ProjectFiles>| {
            files.run(|| [&kick_a, &kick_b].map(|k| abstract_path(&k.to_string_lossy()).unwrap()))
        };
        let count = || std::fs::read_dir(project.join("samples")).unwrap().count();

        let first = ProjectFiles::saving(&project, FileCopies::new(), Gather::everything());
        let expected = ["samples/kick.wav", "samples/kick (2).wav"].map(String::from);
        assert_eq!(names(&first), expected);
        let mut copies = first.copies();
        for _ in 0..2 {
            let later = ProjectFiles::saving(&project, copies, Gather::everything());
            assert_eq!(names(&later), expected);
            assert_eq!(count(), 2, "a later save copied again");
            copies = later.copies();
        }

        std::fs::write(&kick_b, b"BBBBBBB").unwrap();
        let changed = ProjectFiles::saving(&project, copies, Gather::everything());
        assert_eq!(names(&changed)[1], "samples/kick (3).wav");
        assert_eq!(count(), 3);
        for dir in [outside, project] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn set_age(path: &Path, to: std::time::SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(to)
            .unwrap();
    }

    fn save_names(project: &Path, sources: &[PathBuf]) -> (Vec<String>, CopyCounts) {
        let save = ProjectFiles::saving(project, FileCopies::new(), Gather::everything());
        let names = save.run(|| {
            sources
                .iter()
                .map(|s| abstract_path(&s.to_string_lossy()).unwrap())
                .collect()
        });
        (names, save.copied())
    }

    /// After a restart the copies map is empty: a copy of the same length that is not older
    /// than its source is taken as the source's copy without reading either file.
    #[test]
    fn a_fresh_save_takes_an_existing_copy_of_the_same_length_and_age_without_reading_it() {
        let (outside, project) = (temp_dir("fresh_out"), temp_dir("fresh_proj"));
        let sources: Vec<PathBuf> = (0..5)
            .map(|n| {
                let path = outside.join(format!("kick{n}.wav"));
                std::fs::write(&path, format!("sample {n}")).unwrap();
                set_age(
                    &path,
                    std::time::SystemTime::now() - std::time::Duration::from_secs(600),
                );
                path
            })
            .collect();
        let (first_names, first) = save_names(&project, &sources);
        assert_eq!((first.files, first.checked), (5, 0));

        let (names, again) = save_names(&project, &sources);
        assert_eq!(names, first_names);
        assert_eq!(
            again,
            CopyCounts {
                checked: 5,
                ..Default::default()
            },
            "nothing written, nothing read"
        );
        for dir in [outside, project] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A source newer than its copy is compared: unchanged bytes are reused (and counted as
    /// read), changed bytes of the same length are copied under a new name.
    #[test]
    fn a_source_newer_than_its_copy_is_compared_and_copied_when_it_differs() {
        let (outside, project) = (temp_dir("newer_out"), temp_dir("newer_proj"));
        let (same, changed) = (outside.join("same.wav"), outside.join("changed.wav"));
        std::fs::write(&same, b"AAAA").unwrap();
        std::fs::write(&changed, b"BBBB").unwrap();
        let sources = [same.clone(), changed.clone()];
        let (names, _) = save_names(&project, &sources);

        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::write(&changed, b"CCCC").unwrap();
        for source in &sources {
            set_age(source, later);
        }
        let (again, counts) = save_names(&project, &sources);
        assert_eq!(again[0], names[0]);
        assert_eq!(again[1], "samples/changed (2).wav");
        assert_eq!(
            counts,
            CopyCounts {
                files: 1,
                bytes: 4,
                checked: 1,
                read: 8,
            }
        );
        assert_eq!(
            std::fs::read(project.join("samples/changed.wav")).unwrap(),
            b"BBBB"
        );
        for dir in [outside, project] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Two different files of one name and length: the second is never taken for the first's
    /// copy on age alone while the first is already answered in the same save.
    #[test]
    fn two_sources_of_one_name_and_length_in_one_save_keep_their_own_content() {
        let (outside, project) = (temp_dir("pair_out"), temp_dir("pair_proj"));
        let (a, b) = (outside.join("a"), outside.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (kick_a, kick_b) = (a.join("kick.wav"), b.join("kick.wav"));
        std::fs::write(&kick_a, b"AAAA").unwrap();
        std::fs::write(&kick_b, b"BBBB").unwrap();
        let (_, _) = save_names(&project, &[kick_a.clone(), kick_b.clone()]);
        let (names, counts) = save_names(&project, &[kick_a, kick_b]);
        assert_eq!(names, ["samples/kick.wav", "samples/kick (2).wav"]);
        assert_eq!(counts.files, 0);
        for dir in [outside, project] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// An autosave leaves an outside file where it is, still counted as used; a Manual save
    /// after it gathers the file, and an autosave after that names the copy.
    #[test]
    fn only_a_gathering_save_copies_an_outside_file_in() {
        let (outside, project) = (temp_dir("gather_out"), temp_dir("gather_proj"));
        let kick = outside.join("kick.wav");
        std::fs::write(&kick, b"kick").unwrap();
        let kick_str = kick.to_string_lossy().into_owned();
        let in_samples = || project.join("samples").exists();

        let auto = ProjectFiles::saving(&project, FileCopies::new(), Gather::default());
        assert_eq!(auto.run(|| abstract_path(&kick_str)), None);
        assert!(!in_samples(), "an autosave wrote into samples/");
        assert_eq!(auto.named_files().iter().collect::<Vec<_>>(), [&kick]);
        assert!(auto.take_warnings().into_status_message("x").is_none());

        let manual = ProjectFiles::saving(&project, auto.copies(), Gather::everything());
        let copied = manual.run(|| abstract_path(&kick_str));
        assert_eq!(copied.as_deref(), Some("samples/kick.wav"));
        assert!(project.join("samples/kick.wav").is_file());

        let later = ProjectFiles::saving(&project, manual.copies(), Gather::default());
        assert_eq!(
            later.run(|| abstract_path(&kick_str)).as_deref(),
            Some("samples/kick.wav")
        );
        assert_eq!(
            std::fs::read_dir(project.join("samples")).unwrap().count(),
            1,
            "the later autosave wrote nothing"
        );
        assert_eq!(
            later.named_files().into_iter().collect::<Vec<_>>(),
            [project.join("samples/kick.wav")]
        );
        for dir in [outside, project] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
