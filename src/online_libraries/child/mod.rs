//! The web child: Slimphonic's own binary started with `SLIMPHONIC_WEB=<json>`, entered
//! first in `main` like the plugin probe. It loads GTK and WebKitGTK (`ffi`), shows one web
//! view per recipe in a stack, takes `Command`s on stdin and reports `Event`s on stdout, one
//! JSON line each. The app process never loads GTK; a crash here costs only this window.

#[cfg(target_os = "linux")]
mod bench;
#[cfg(target_os = "linux")]
mod check;
#[cfg(target_os = "linux")]
mod ffi;
#[cfg(test)]
mod tests;
#[cfg(target_os = "linux")]
mod view;

#[cfg(target_os = "linux")]
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use super::protocol::{to_line, Event};

/// The variable that turns the binary into the web child.
/// What the web view needs installed, named for the user (the only place the app side
/// learns the toolkit).
pub(crate) const REQUIREMENT: &str = "WebKitGTK 4.1";
/// Where to get it.
pub(crate) const REQUIREMENT_HINT: &str = "Ubuntu: libwebkit2gtk-4.1-0";

/// What every child command answers where no web view exists yet; it travels as the
/// `check-libs` report's detail, so the tab greys its rows with it.
// WINDOWS: a WebView2 child, the first feature unit after audio.
#[cfg(any(test, not(target_os = "linux")))]
pub(crate) const NOT_AVAILABLE: &str = "Online libraries are not available on this system yet";

/// The refusal line for a failed library check: on Linux what is missing and what it needs,
/// elsewhere `NOT_AVAILABLE` alone (it already says everything).
pub(crate) fn refusal(why: &str) -> String {
    if cfg!(target_os = "linux") {
        format!("Online libraries need {REQUIREMENT}: {why}")
    } else {
        why.to_string()
    }
}

pub(crate) const CHILD_ENV: &str = "SLIMPHONIC_WEB";

/// What the child is started for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub(crate) enum ChildArgs {
    /// The normal mode: wait for `Embed`, then live inside the wrapper window.
    Embed(Session),
    /// A plain window of its own, for development and the docking comparison.
    Standalone {
        #[serde(default)]
        site: Option<String>,
        #[serde(flatten)]
        session: Session,
    },
    /// Load the libraries, report, exit.
    CheckLibs,
    /// Load every recipe's page and report which of its selectors are there (the weekly
    /// canary; Bram's signed-in check with `signed_in`), then exit (`check.rs`).
    OnlineCheck {
        /// Use the real logins (`session.data_dir`) and check the signed-in page; otherwise a
        /// fresh, empty data folder and the public page.
        #[serde(default)]
        signed_in: bool,
        /// Also write each page's outline (landmarks, roles, test ids) to
        /// `<data_dir>/outlines/<site>.txt`, the input for fixing a recipe.
        #[serde(default)]
        outline: bool,
        #[serde(flatten)]
        session: Session,
    },
    /// Load each library's public page in a fresh view, `runs` times, one site at a time, and
    /// report load timings, scroll smoothness and memory, then exit (`bench.rs`). Always a
    /// scratch data folder, signed out.
    Bench {
        #[serde(default = "default_runs")]
        runs: u32,
        /// Library ids to measure; default every active library.
        #[serde(default)]
        sites: Option<Vec<String>>,
        /// A normal window on the desktop instead of an off-screen one (includes the final
        /// on-screen compositing).
        #[serde(default)]
        visible: bool,
        #[serde(flatten)]
        session: Session,
    },
}

fn default_runs() -> u32 {
    3
}

/// Where a window's data lives; the app passes both, a development run takes the defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Session {
    /// Logins, site data and cache (`default_data_dir`).
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    /// The download root, a folder per service in it (`default_download_root`).
    #[serde(default)]
    pub downloads: Option<PathBuf>,
    /// WebKit's bubblewrap sandbox for its web processes (plan D9).
    #[serde(default = "yes")]
    pub sandbox: bool,
    /// Which libraries are on and which the user added; the child shows
    /// `recipe::active` of it, as the app does.
    #[serde(default)]
    pub libraries: crate::online_libraries::recipe::OnlineLibrarySettings,
}

fn yes() -> bool {
    true
}

impl Session {
    pub(crate) fn data_dir(&self) -> PathBuf {
        self.data_dir
            .clone()
            .unwrap_or_else(super::default_data_dir)
    }

    pub(crate) fn downloads(&self) -> PathBuf {
        self.downloads
            .clone()
            .unwrap_or_else(super::default_download_root)
    }
}

/// What `check-libs` prints: one line, then the child exits 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LibsReport {
    pub ok: bool,
    /// The WebKitGTK version when `ok`, the missing library when not.
    pub detail: String,
}

/// Runs the child when `SLIMPHONIC_WEB` is set (the process's exit code), else `None`.
pub(crate) fn child_mode_entry() -> Option<i32> {
    let raw = std::env::var(CHILD_ENV).ok()?;
    let args = match serde_json::from_str::<ChildArgs>(&raw) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("[web] bad {CHILD_ENV}: {e}");
            return Some(2);
        }
    };
    Some(run(args))
}

/// Off Linux there is no web view: `check-libs` reports it, every other mode fails.
#[cfg(not(target_os = "linux"))]
fn run(args: ChildArgs) -> i32 {
    if let ChildArgs::CheckLibs = args {
        let report = LibsReport {
            ok: false,
            detail: NOT_AVAILABLE.into(),
        };
        println!("{}", serde_json::to_string(&report).expect("serializes"));
        return 0;
    }
    eprintln!("[web] {NOT_AVAILABLE}");
    3
}

#[cfg(target_os = "linux")]
fn run(args: ChildArgs) -> i32 {
    // The page is docked into an X11 window, so GTK must not pick Wayland. SAFETY (needed
    // from edition 2024 on): no other thread exists yet, and GTK is loaded only below.
    std::env::set_var("GDK_BACKEND", "x11");
    if let ChildArgs::CheckLibs = args {
        let report = match ffi::web() {
            Ok(web) => LibsReport {
                ok: true,
                detail: web.webkit_version(),
            },
            Err(e) => LibsReport {
                ok: false,
                detail: e.clone(),
            },
        };
        println!("{}", serde_json::to_string(&report).expect("serializes"));
        return 0;
    }
    die_with_parent();
    let web = match ffi::web() {
        Ok(web) => web,
        Err(e) => {
            eprintln!("[web] {e}");
            return 3;
        }
    };
    if let ChildArgs::OnlineCheck {
        signed_in,
        outline,
        session,
    } = args
    {
        return check::run(web, signed_in, outline, &session);
    }
    if let ChildArgs::Bench {
        runs,
        sites,
        visible,
        session,
    } = args
    {
        return bench::run(web, runs, sites, visible, &session);
    }
    match view::run(web, args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[web] {e}");
            4
        }
    }
}

#[cfg(target_os = "linux")]
/// The child never outlives the app: the kernel sends it SIGTERM when its parent dies.
fn die_with_parent() {
    // SAFETY: prctl with these two integer arguments only sets a flag on this process.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
}

#[cfg(target_os = "linux")]
/// Writes one event line to stdout. A failed write means the app is gone: quit.
pub(crate) fn emit(event: &Event) {
    let mut out = std::io::stdout().lock();
    if out
        .write_all(to_line(event).as_bytes())
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}

#[cfg(target_os = "linux")]
/// Runs `f` from a C callback: a panic must not unwind into GTK (undefined behaviour), so it
/// ends the child with a line on stderr, which the app shows on the Info tab.
pub(crate) fn guarded<R>(what: &str, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            eprintln!("[web] panic in {what}");
            std::process::exit(70);
        }
    }
}
