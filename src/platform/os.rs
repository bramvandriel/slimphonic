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

/// The system's own name (`PRETTY_NAME` of `/etc/os-release`), else the kind of OS.
pub(crate) fn system_name() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let pretty = release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="));
    let name = pretty.map_or(std::env::consts::OS, |name| name.trim_matches('"'));
    name.to_string()
}

/// What the window is shown on. The app runs on X11 only, so on a Wayland desktop it is
/// XWayland.
pub(crate) fn display_name() -> &'static str {
    if !cfg!(target_os = "linux") {
        std::env::consts::OS
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "XWayland"
    } else {
        "X11"
    }
}

// A variant is constructed only by `CURRENT` on its own OS; the tables match on all three.
#[allow(dead_code, clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Linux,
    Windows,
    MacOs,
}

#[cfg(test)]
thread_local!(pub(crate) static NATURAL_FOR_TEST: std::cell::Cell<bool> = Default::default());

/// Whether macOS "natural scrolling" flipped the wheel: winit 0.30 does not report it.
#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn natural_scrolling() -> bool {
    #[cfg(test)]
    {
        NATURAL_FOR_TEST.get()
    }
    #[cfg(not(test))]
    {
        false
    }
}

// MAC-CHECK: it compiles; with "Natural scrolling" on and off, wheel up turns a knob up.
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn natural_scrolling() -> bool {
    use core_foundation_sys::{base, preferences, string};
    static NATURAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: a static C string; the CFString made from it is released here.
    *NATURAL.get_or_init(|| unsafe {
        let mut exists = 0;
        let key = string::CFStringCreateWithCString(
            base::kCFAllocatorDefault,
            c"com.apple.swipescrolldirection".as_ptr(),
            string::kCFStringEncodingUTF8,
        );
        let on = preferences::CFPreferencesGetAppBooleanValue(
            key,
            preferences::kCFPreferencesCurrentApplication,
            &mut exists,
        );
        base::CFRelease(key.cast());
        exists == 0 || on != 0
    })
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

/// The DNS host name: in full, where the NetBIOS name stops at 15 characters.
#[cfg(windows)]
pub(crate) fn host_name() -> String {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    // SAFETY: `len` is the buffer's size; on success it is the name's length.
    let read = unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut len) };
    if read == 0 || len == 0 {
        return "this computer".to_string();
    }
    String::from_utf16_lossy(&name[..len as usize])
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn host_name() -> String {
    "this computer".to_string()
}

/// The name the person logged in with, for the default name others see in a shared song.
// WINDOWS: `GetUserNameW`, or leave this (`%USERNAME%`).
pub(crate) fn login_name() -> Option<String> {
    let name = std::env::var("USER").or_else(|_| std::env::var("USERNAME"));
    name.ok().filter(|name| !name.trim().is_empty())
}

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

    /// What this system calls egui's `command` key.
    pub(crate) const fn command_key(self) -> &'static str {
        match self {
            Os::MacOs => "Cmd",
            Os::Linux | Os::Windows => "Ctrl",
        }
    }

    pub(crate) const fn alt_key(self) -> &'static str {
        match self {
            Os::MacOs => "Option",
            Os::Linux | Os::Windows => "Alt",
        }
    }

    /// `text`, written with Linux's key names, in this system's. Ctrl+Space stays: the code
    /// reads the real Ctrl there (Cmd+Space is the Mac's search).
    pub(crate) fn key_names(self, text: &str) -> String {
        if self != Os::MacOs {
            return text.to_string();
        }
        let mut pieces = text.split("Alt");
        let mut named = pieces.next().unwrap_or_default().to_string();
        for piece in pieces {
            // "Alternate" is a word, not the key.
            let word = piece.starts_with(char::is_alphabetic);
            named.push_str(if word { "Alt" } else { self.alt_key() });
            named.push_str(piece);
        }
        named
            .replace("Ctrl", self.command_key())
            .replace(&format!("{}+Space", self.command_key()), "Ctrl+Space")
            .replace(&format!("{} + Space", self.command_key()), "Ctrl + Space")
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
    fn the_os_is_windows_and_the_host_name_the_computers_own_here() {
        assert_eq!(Os::CURRENT, Os::Windows);
        assert_eq!(Os::CURRENT.to_string(), "windows");
        assert!(!["", "this computer"].contains(&host_name().as_str()));
    }

    #[test]
    fn key_names_follow_the_system_and_ctrl_space_stays() {
        use crate::controls::{Controls, Intention};
        let chord = crate::actions::Chord::parse("Ctrl+Alt+S").unwrap();
        let text = crate::texts::text("top_menu.export");
        let phrase = Controls::default().describe(Intention::CopyDrag);
        let chord = chord.render(true);
        let space = "Ctrl+Space, Ctrl + Space, Alternate";
        for (written, mac) in [
            (text, "Render the song to audio files (Cmd+Shift+E)"),
            (&chord, "Cmd + Option + S"),
            (&phrase, "Cmd-drag"),
            (space, space),
        ] {
            assert_eq!(Os::MacOs.key_names(written), mac);
            assert_eq!(Os::Linux.key_names(written), written);
            assert_eq!(Os::Windows.key_names(written), written);
        }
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
