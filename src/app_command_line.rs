//! What the command line asks for: a song to open (`slimphonic <path>`, what a double-click on
//! a `.slimphonic` file runs), `--safe-mode` for it, `--version` and `--self-test`. Other
//! options are ignored.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandLine {
    /// The package or song folder to open.
    pub(crate) open: Option<PathBuf>,
    /// Open it with every plugin kept but not loaded (`app_project_io.rs`).
    pub(crate) safe_mode: bool,
    /// Print the version and exit (`main`).
    pub(crate) version: bool,
    /// Check the install headless and exit 0 or 1 (`app_self_test.rs`).
    pub(crate) self_test: bool,
}

/// The running process's arguments.
pub(crate) fn command_line() -> CommandLine {
    parse(std::env::args_os().skip(1))
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> CommandLine {
    let mut parsed = CommandLine::default();
    let mut paths = Vec::new();
    for arg in args {
        if arg == "--version" {
            parsed.version = true;
        } else if arg == "--self-test" {
            parsed.self_test = true;
        } else if arg == "--safe-mode" {
            parsed.safe_mode = true;
        } else if let Some(folder) = arg.to_str().and_then(|a| a.strip_prefix("--safe-mode=")) {
            parsed.safe_mode = true;
            paths.push(PathBuf::from(folder));
        } else if !arg.as_encoded_bytes().starts_with(b"-") {
            paths.push(PathBuf::from(arg));
        }
    }
    let mut paths = paths.into_iter();
    parsed.open = paths.next();
    for ignored in paths {
        eprintln!(
            "[command line] one song is opened; ignored: {}",
            ignored.display()
        );
    }
    parsed
}
