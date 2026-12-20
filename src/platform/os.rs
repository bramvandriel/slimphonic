//! Which operating system the code is built for, as a value the per-OS tables key on.
//!
//! There are two seam shapes; a unit says which it uses.
//! - **A per-OS table** (search roots, the bundle folder, library names, a tool's executable
//!   test) is a pure function of `platform::Os` (`enum Os { Linux, Windows, MacOs }`, with
//!   `Os::CURRENT` chosen by cfg). All three arms are ordinary code compiled everywhere and
//!   tested on Linux for all three values.
//! - **A per-OS call** (poll, sleep, statvfs, exchange, is-alive, passwd home) has a Linux arm
//!   gated `#[cfg(target_os = "linux")]` holding today's code and tests byte for byte, and a
//!   stub arm gated `#[cfg(not(target_os = "linux"))]`, as `platform/rt/` and `fd_waker.rs` do.
//!   The stub is proven by the cross-check only (`scripts/ritual.sh --windows-check`); it is
//!   never compiled on Linux, so no Linux test claims it.

use std::fmt;

// The variants and `target_folder` have no caller until W2b/W2c (the per-target plugin folder).
#[allow(dead_code, clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Linux,
    Windows,
    MacOs,
}

/// Which boot this is: a session marker from before a reboot names a pid that may be
/// running again for another program.
#[cfg(target_os = "linux")]
pub(crate) fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|id| id.trim().to_string())
        .unwrap_or_default()
}

/// No boot id: one fixed string, so the start time alone decides.
// WINDOWS: the last boot time (`GetTickCount64` subtracted from now), or leave this.
#[cfg(not(target_os = "linux"))]
pub(crate) fn boot_id() -> String {
    "boot".to_string()
}

/// Which computer this is; empty when it cannot be read.
#[cfg(target_os = "linux")]
pub(crate) fn machine_id() -> String {
    std::fs::read_to_string("/etc/machine-id")
        .map(|id| id.trim().to_string())
        .unwrap_or_default()
}

// WINDOWS: the registry's `MachineGuid` (`HKLM\SOFTWARE\Microsoft\Cryptography`).
#[cfg(not(target_os = "linux"))]
pub(crate) fn machine_id() -> String {
    String::new()
}

/// The computer's name, for telling another person's session on a synced folder from our own.
#[cfg(target_os = "linux")]
pub(crate) fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_string())
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this computer".to_string())
}

// WINDOWS: `GetComputerNameExW`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn host_name() -> String {
    "this computer".to_string()
}

/// The name the person logged in with, for the default name others see in a shared song.
// WINDOWS: `GetUserNameW`, or leave this (`%USERNAME%`).
pub(crate) fn login_name() -> Option<String> {
    let name = std::env::var("USER").or_else(|_| std::env::var("USERNAME"));
    name.ok().filter(|name| !name.trim().is_empty())
}

#[allow(dead_code)]
impl Os {
    /// The system this build runs on. Anything else (the BSDs) is untested and counts as Linux.
    #[cfg(target_os = "windows")]
    pub(crate) const CURRENT: Os = Os::Windows;
    #[cfg(target_os = "macos")]
    pub(crate) const CURRENT: Os = Os::MacOs;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    pub(crate) const CURRENT: Os = Os::Linux;

    /// The toolchain triple whose subfolder holds this system's bundled plugin files.
    pub(crate) fn target_folder(self) -> &'static str {
        match self {
            Os::Linux => "x86_64-unknown-linux-gnu",
            Os::Windows => "x86_64-pc-windows-msvc",
            Os::MacOs => "aarch64-apple-darwin",
        }
    }
}

impl fmt::Display for Os {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
            Os::MacOs => "macos",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn current_os_is_linux_here() {
        assert_eq!(Os::CURRENT, Os::Linux);
        assert_eq!(Os::CURRENT.to_string(), "linux");
    }

    #[test]
    #[cfg(windows)]
    fn current_os_is_windows_here() {
        assert_eq!(Os::CURRENT, Os::Windows);
        assert_eq!(Os::CURRENT.to_string(), "windows");
    }

    #[test]
    fn target_folders_are_the_three_triples() {
        assert_eq!(Os::Linux.target_folder(), "x86_64-unknown-linux-gnu");
        assert_eq!(Os::Windows.target_folder(), "x86_64-pc-windows-msvc");
        assert_eq!(Os::MacOs.target_folder(), "aarch64-apple-darwin");
        assert_eq!(Os::Windows.to_string(), "windows");
        assert_eq!(Os::MacOs.to_string(), "macos");
    }
}
