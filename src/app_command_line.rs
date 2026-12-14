//! What the command line asks for. `--safe-mode <folder>`, `--version` and `--self-test` are
//! ours; every other argument stays for eframe/winit.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandLine {
    /// Open this project with every plugin kept but not loaded (`app_project_io.rs`).
    pub(crate) safe_mode: Option<PathBuf>,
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
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--version" {
            parsed.version = true;
        } else if arg == "--self-test" {
            parsed.self_test = true;
        } else if arg == "--safe-mode" {
            parsed.safe_mode = args.next().map(PathBuf::from);
        } else if let Some(folder) = arg.to_str().and_then(|a| a.strip_prefix("--safe-mode=")) {
            parsed.safe_mode = Some(PathBuf::from(folder));
        }
    }
    parsed
}
