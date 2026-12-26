//! Opening a web page in the user's browser on Windows; elsewhere egui's own `open_url` does it.

use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Hands `url` to the default browser. The shell would open or run anything else it is given, so
/// the caller has checked that this is an http(s) address.
pub(crate) fn open_web_page(url: &str) -> Result<(), String> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (verb, file) = (wide("open"), wide(url));
    let (verb, file) = (verb.as_ptr(), file.as_ptr());
    let (window, null) = (std::ptr::null_mut(), std::ptr::null());
    // SAFETY: both strings end in a zero and outlive the call; the other pointers may be null.
    let code = unsafe { ShellExecuteW(window, verb, file, null, null, SW_SHOWNORMAL) } as usize;
    // Not a real handle: above 32 is success, the rest are error codes.
    if code <= 32 {
        return Err(format!("Could not open {url}: Windows error {code}."));
    }
    Ok(())
}
