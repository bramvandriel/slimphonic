//! What a plugin's own window needs of the thread it lives on, where no winit event loop sees to
//! it: the main thread of a plugin host child. Linux needs neither; its plugins are pumped
//! through their timers and fds.

/// Before the plugin loads: its windows are drawn at each monitor's own scale, and it may take
/// file drops and use the clipboard. The app has both from winit.
pub(crate) fn prepare() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::HiDpi as dpi;
        // SAFETY: a constant; the child has made no window yet.
        let aware = unsafe {
            dpi::SetProcessDpiAwarenessContext(dpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };
        if aware == 0 {
            let error = std::io::Error::last_os_error();
            eprintln!("sandbox child: no per-monitor scale: {error}");
        }
        // SAFETY: the thread keeps OLE until the process ends.
        if let Err(error) = unsafe { windows::Win32::System::Ole::OleInitialize(None) } {
            eprintln!("sandbox child: no OLE: {error}");
        }
    }
}

/// Handles the messages waiting for this thread's windows. A plugin may keep a hidden window for
/// its own asynchronous work from the moment it loads, editor or not.
pub(crate) fn drain_messages() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let mut message = MSG::default();
        // SAFETY: a plain message loop on this thread's own queue.
        unsafe {
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}
