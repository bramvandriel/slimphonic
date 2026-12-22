//! The editor marker: a web-installed plugin's first GUI creation (CLAP `create` through
//! `set_parent`, VST3 view creation through `attached`) runs under a marker in the quarantine
//! folder. One left at the next start means the process died inside the plugin's editor, so
//! that plugin still loads and plays but its editor is not opened by itself until the user
//! presses Retry in its window (or "try again" in Manage plugins).
//!
//! The state lives per thread: the GUI thread installs it (`WebCatalog`), the wrapper windows
//! and `NativeGuiAccess` read it there, and a test thread has a state of its own.

use super::probe::{Guard, Quarantine};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

pub(crate) struct EditorMarks {
    /// `None` when markers are not kept (a test without a redirected settings folder, a smoke run).
    quarantine: Option<Quarantine>,
    /// The web-installed files, as recorded.
    web_files: Vec<PathBuf>,
    /// The files whose editor marker was left behind.
    held: Vec<PathBuf>,
}

fn canonical(path: &Path) -> PathBuf {
    crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `plugin` is `file` or lies inside it (a VST3's library sits inside its bundle).
fn covers(file: &Path, plugin: &Path) -> bool {
    plugin.starts_with(file) || canonical(plugin).starts_with(canonical(file))
}

impl EditorMarks {
    /// Marks for `web_files`, with the editor markers a crash left in `quarantine`.
    pub(crate) fn new(quarantine: Option<Quarantine>, web_files: Vec<PathBuf>) -> Self {
        let held = quarantine
            .as_ref()
            .map_or_else(Vec::new, Quarantine::pending_editors);
        EditorMarks {
            quarantine,
            web_files,
            held,
        }
    }

    /// The files whose editor crashed last time.
    pub(crate) fn held_files(&self) -> &[PathBuf] {
        &self.held
    }

    /// Whether `plugin`'s editor waits for a Retry.
    pub(crate) fn is_held(&self, plugin: &Path) -> bool {
        self.held.iter().any(|file| covers(file, plugin))
    }

    /// Arms the marker around `plugin`'s first GUI creation: only for a web-installed file,
    /// never for one the user brought. A marker that cannot be written is logged and the
    /// editor opens without the net.
    pub(crate) fn arm(&self, plugin: &Path) -> Option<Guard> {
        let quarantine = self.quarantine.as_ref()?;
        let file = self.web_files.iter().find(|f| covers(f, plugin))?;
        match quarantine.arm_editor(file) {
            Ok(guard) => Some(guard),
            Err(why) => {
                eprintln!("Web catalogue: no editor marker: {why}");
                None
            }
        }
    }

    /// Forgets the left-behind marker of every held file `files` covers.
    pub(crate) fn forget(&mut self, files: &[PathBuf]) {
        if let Some(q) = &self.quarantine {
            for file in files {
                q.clear_editor(file);
            }
        }
        self.held
            .retain(|held| !files.iter().any(|file| held.starts_with(file)));
    }

    /// Retry: forgets the marker of the file holding `plugin`.
    pub(crate) fn retry(&mut self, plugin: &Path) {
        let files: Vec<PathBuf> = self
            .held
            .iter()
            .filter(|file| covers(file, plugin))
            .cloned()
            .collect();
        self.forget(&files);
    }
}

thread_local! {
    static MARKS: RefCell<Option<EditorMarks>> = const { RefCell::new(None) };
}

/// Makes `marks` this thread's state.
pub(crate) fn install(marks: EditorMarks) {
    MARKS.with(|m| *m.borrow_mut() = Some(marks));
}

/// Replaces the web-installed files, keeping the held ones.
pub(crate) fn set_web_files(files: Vec<PathBuf>) {
    MARKS.with(|m| {
        if let Some(marks) = m.borrow_mut().as_mut() {
            marks.web_files = files;
        }
    });
}

pub(crate) fn held_files() -> Vec<PathBuf> {
    MARKS.with(|m| {
        m.borrow()
            .as_ref()
            .map_or_else(Vec::new, |marks| marks.held_files().to_vec())
    })
}

pub(crate) fn arm(plugin: &Path) -> Option<Guard> {
    MARKS.with(|m| m.borrow().as_ref().and_then(|marks| marks.arm(plugin)))
}

pub(crate) fn is_held(plugin: &Path) -> bool {
    MARKS.with(|m| {
        m.borrow()
            .as_ref()
            .is_some_and(|marks| marks.is_held(plugin))
    })
}

pub(crate) fn retry(plugin: &Path) {
    MARKS.with(|m| {
        if let Some(marks) = m.borrow_mut().as_mut() {
            marks.retry(plugin);
        }
    });
}

pub(crate) fn forget(files: &[PathBuf]) {
    MARKS.with(|m| {
        if let Some(marks) = m.borrow_mut().as_mut() {
            marks.forget(files);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    #[test]
    fn a_crash_in_the_first_editor_open_is_marked() {
        settings::with_temp_config_home(|| {
            let file = Path::new("/home/someone/.clap/Bad.clap");
            let marks = EditorMarks::new(Quarantine::in_settings(), vec![file.to_path_buf()]);
            let guard = marks.arm(file).expect("a web-installed file is marked");
            // The process died inside the editor: the guard's drop never ran.
            std::mem::forget(guard);

            let next_start = EditorMarks::new(Quarantine::in_settings(), vec![file.to_path_buf()]);
            assert!(next_start.is_held(file));
            // Not a load marker: the plugin is not quarantined.
            assert!(Quarantine::in_settings().unwrap().pending().is_empty());
        });
    }

    #[test]
    fn a_returned_editor_open_leaves_no_marker() {
        settings::with_temp_config_home(|| {
            let file = Path::new("/home/someone/.clap/Good.clap");
            let marks = EditorMarks::new(Quarantine::in_settings(), vec![file.to_path_buf()]);
            drop(marks.arm(file).expect("marked"));
            assert!(Quarantine::in_settings()
                .unwrap()
                .pending_editors()
                .is_empty());
        });
    }

    #[test]
    fn a_plugin_the_user_brought_is_never_marked() {
        settings::with_temp_config_home(|| {
            let web = Path::new("/home/someone/.clap/Web.clap");
            let own = Path::new("/usr/lib/clap/Own.clap");
            let marks = EditorMarks::new(Quarantine::in_settings(), vec![web.to_path_buf()]);
            assert!(marks.arm(own).is_none());
            assert!(Quarantine::in_settings()
                .unwrap()
                .pending_editors()
                .is_empty());
        });
    }

    #[test]
    fn retry_forgets_the_marker_on_disk_and_in_memory() {
        settings::with_temp_config_home(|| {
            let file = Path::new("/home/someone/.clap/Bad.clap");
            std::mem::forget(Quarantine::in_settings().unwrap().arm_editor(file).unwrap());
            let mut marks = EditorMarks::new(Quarantine::in_settings(), vec![file.to_path_buf()]);
            assert!(marks.is_held(file));
            marks.retry(file);
            assert!(!marks.is_held(file));
            assert!(Quarantine::in_settings()
                .unwrap()
                .pending_editors()
                .is_empty());
        });
    }
}
