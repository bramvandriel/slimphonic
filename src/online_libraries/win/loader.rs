//! Finds the installed WebView2 runtime and asks its client DLL for an environment. The only
//! file that names the runtime's registry key and DLL (`source_audit.rs`); Microsoft's own
//! loader is not used.
//!
//! The steps are those of two open-source loaders: OpenWebView2Loader (ISC, github.com/jchv,
//! fb3a168) and winio-webview2 0.3.2 (MIT, github.com/compio-rs/webview2-rs). Left out: the
//! preview channels, the override variables and policies, a fixed-version runtime folder.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use windows::core::HRESULT;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY,
};

/// Where the installer registers the stable runtime.
const STABLE_KEY: &str =
    r"Software\Microsoft\EdgeUpdate\ClientState\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
/// Older runtimes have no entry point of this shape.
const MINIMUM_VERSION: [u32; 4] = [86, 0, 616, 0];
/// The client DLL below the runtime's version folder.
#[cfg(target_arch = "x86_64")]
const CLIENT_DLL: &str = r"EBWebView\x64\EmbeddedBrowserWebView.dll";
#[cfg(target_arch = "aarch64")]
const CLIENT_DLL: &str = r"EBWebView\arm64\EmbeddedBrowserWebView.dll";
/// The runtime type "installed" of the entry point.
const RUNTIME_INSTALLED: i32 = 0;

#[derive(Debug)]
pub(super) struct Runtime {
    dll: PathBuf,
    pub(super) version: String,
}

/// The client DLL's entry point: check for a running instance, the runtime type, the user data
/// folder, the options (null: the defaults), the completed handler.
type CreateEnvironment =
    unsafe extern "system" fn(bool, i32, *const u16, *mut c_void, *mut c_void) -> HRESULT;

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The folder the runtime is registered under in `root`. Its installer writes to the 32-bit view
/// on every machine.
fn registered_folder(root: HKEY) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // SAFETY: NUL-ended names, and a buffer of the size given.
    let status = unsafe {
        RegGetValueW(
            root,
            wide(STABLE_KEY).as_ptr(),
            wide("EBWebView").as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6432KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let len = buf.iter().position(|&c| c == 0)?;
    (status == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..len]).into())
}

fn parse_version(text: &str) -> Option<[u32; 4]> {
    let parts: Result<Vec<u32>, _> = text.split('.').map(str::parse).collect();
    parts.ok()?.try_into().ok()
}

/// The runtime in `folder`, which is named after its version.
fn runtime_in(folder: &Path) -> Option<Runtime> {
    let version = folder.file_name()?.to_str()?.to_string();
    let dll = folder.join(CLIENT_DLL);
    (parse_version(&version)? >= MINIMUM_VERSION && dll.is_file())
        .then_some(Runtime { dll, version })
}

/// The installed runtime: the user's own first, then the machine's.
pub(super) fn find_runtime() -> Option<Runtime> {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|root| runtime_in(&registered_folder(root)?))
}

/// Starts creating an environment over the profile folder `profile`; it arrives at `handler`,
/// possibly before this returns. The DLL stays loaded.
///
/// # Safety
/// `handler` is a live `ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler`, and this
/// thread runs a message loop.
pub(super) unsafe fn create_environment(
    runtime: &Runtime,
    profile: &Path,
    handler: *mut c_void,
) -> windows::core::Result<()> {
    // SAFETY: the full path, so the DLL search order plays no part; the entry point has the
    // type both reference loaders call it by; the caller vouches for the handler.
    unsafe {
        let dll = LoadLibraryW(wide(&runtime.dll).as_ptr());
        if dll.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let name = c"CreateWebViewEnvironmentWithOptionsInternal";
        let entry = GetProcAddress(dll, name.as_ptr().cast())
            .ok_or_else(windows::core::Error::from_thread)?;
        let create: CreateEnvironment = std::mem::transmute(entry);
        let options = std::ptr::null_mut();
        let profile = wide(profile);
        create(true, RUNTIME_INSTALLED, profile.as_ptr(), options, handler).ok()
    }
}
