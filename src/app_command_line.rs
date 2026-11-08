//! What the command line asks for. Only `--safe-mode <folder>` is ours; every other argument
//! stays for eframe/winit, and the supervisor passes all of them on to its child.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandLine {
    /// Open this project with every plugin kept but not loaded (`app_project_io.rs`).
    pub(crate) safe_mode: Option<PathBuf>,
}

/// The running process's arguments.
pub(crate) fn command_line() -> CommandLine {
    parse(std::env::args_os().skip(1))
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> CommandLine {
    let mut parsed = CommandLine::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--safe-mode" {
            parsed.safe_mode = args.next().map(PathBuf::from);
        } else if let Some(folder) = arg.to_str().and_then(|a| a.strip_prefix("--safe-mode=")) {
            parsed.safe_mode = Some(PathBuf::from(folder));
        }
    }
    parsed
}
