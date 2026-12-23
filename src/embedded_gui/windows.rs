//! The Windows arm of `embedded_gui`: the companion is a plain window of ours that becomes a
//! `WS_CHILD` of the plugin wrapper, and the plugin's own window is a child of the companion.
//!
//! eframe hands out no handle for a secondary viewport, so `remember_wrapper_window` asks which
//! window the current GL context draws to. That is the wrapper only right after
//! `show_viewport_immediate` has returned (`glow_integration.rs`, `render_immediate_viewport`,
//! leaves its surface current: check again at every eframe upgrade); inside the viewport's
//! closure it is some other window of ours. So a wrapper is known, and docked into, from its
//! second frame. Without WGL there is no such handle, and docking gives up.
//!
//! Handles are kept as `isize`: an `HWND` is not `Send`, and an effect slot holding a companion
//! is shared with the audio thread. Every call here is made on the GUI thread, which owns the
//! windows.

use super::{dock_decision, wrapper_app_id, Dock};
use crate::lock::LockIgnorePoison as _;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, WindowFromDC, BLACK_BRUSH};
use windows_sys::Win32::Graphics::OpenGL::wglGetCurrentDC;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, IsChild, IsWindow, LoadCursorW,
    RegisterClassW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, GA_PARENT,
    GWLP_HWNDPARENT, GWL_STYLE, HWND_TOP, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_HIDE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// The main window, recorded once at startup.
static MAIN_WINDOW: OnceLock<isize> = OnceLock::new();

/// Each open wrapper's window by its `wrapper_app_id`.
static WRAPPERS: Mutex<BTreeMap<String, isize>> = Mutex::new(BTreeMap::new());

pub fn remember_main_window(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    if let Ok(RawWindowHandle::Win32(handle)) = cc.window_handle().map(|h| h.as_raw()) {
        let _ = MAIN_WINDOW.set(handle.hwnd.get());
    }
}

fn is_window(window: isize) -> bool {
    unsafe { IsWindow(window as HWND) != 0 }
}

/// The stored window of the wrapper `app_id`, if it still exists.
fn wrapper_window(app_id: &str) -> Option<isize> {
    let window = *WRAPPERS.lock_ignore_poison().get(app_id)?;
    is_window(window).then_some(window)
}

/// Stores the window of the wrapper viewport `viewport_id`. Call right after its
/// `show_viewport_immediate` returned, never inside the closure (see the module's comment).
pub fn remember_wrapper_window(viewport_id: eframe::egui::ViewportId) {
    let app_id = wrapper_app_id(viewport_id);
    if wrapper_window(&app_id).is_some() {
        return;
    }
    let dc = unsafe { wglGetCurrentDC() };
    if dc.is_null() {
        return;
    }
    let window = unsafe { WindowFromDC(dc) } as isize;
    let mut wrappers = WRAPPERS.lock_ignore_poison();
    wrappers.retain(|_, &mut w| is_window(w));
    if window != 0 && MAIN_WINDOW.get().is_some_and(|&main| window != main) {
        gui_debug!("wrapper {app_id}: window {window:#x}");
        wrappers.insert(app_id, window);
    }
}

/// Makes the main window the owner of the wrapper `app_id`: Windows keeps an owned window above
/// its owner and above no other program's.
pub fn set_transient_for_main(app_id: &str) -> bool {
    let (Some(wrapper), Some(&main)) = (wrapper_window(app_id), MAIN_WINDOW.get()) else {
        return false;
    };
    unsafe { SetWindowLongPtrW(wrapper as HWND, GWLP_HWNDPARENT, main) };
    true
}

pub struct EmbeddedPluginGui {
    window: isize,
    /// Last applied rect (physical pixels, wrapper-relative).
    rect: Option<(i32, i32, u32, u32)>,
    shown: bool,
    /// The plugin's `set_parent` has been called on this window; stays set across a `hide`.
    plugin_parented: bool,
    docked: bool,
    /// The first `try_dock` since the last `hide`.
    dock_since: Option<std::time::Instant>,
    /// `try_dock` ran out of time: no more lookups until a `hide`.
    gave_up: bool,
}

impl EmbeddedPluginGui {
    /// Creates the hidden companion window; the first `sync_rect` places and shows it.
    pub fn new() -> Result<Self, String> {
        if cfg!(test) {
            return Err("a test opens no window".to_string());
        }
        let class: Vec<u16> = "SlimphonicPluginGui\0".encode_utf16().collect();
        let owner = MAIN_WINDOW.get().copied().unwrap_or_default() as HWND;
        let window = unsafe {
            let class_info = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: GetModuleHandleW(std::ptr::null()),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(BLACK_BRUSH),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            // Fails harmlessly from the second companion on: the class exists.
            RegisterClassW(&class_info);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                owner,
                std::ptr::null_mut(),
                class_info.hInstance,
                std::ptr::null(),
            )
        } as isize;
        if window == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        gui_debug!("companion {window:#x}: created");
        Ok(Self {
            window,
            rect: None,
            shown: false,
            plugin_parented: false,
            docked: false,
            dock_since: None,
            gave_up: false,
        })
    }

    pub fn window_id(&self) -> u64 {
        self.window as u64
    }

    pub fn plugin_parented(&self) -> bool {
        self.plugin_parented
    }

    pub fn set_plugin_parented(&mut self) {
        self.plugin_parented = true;
    }

    /// Nothing to wait for: window calls on the owning thread take effect before they return.
    pub fn flush_sync(&self) {}

    pub fn is_docked(&self) -> bool {
        self.docked
    }

    /// Whether the keyboard focus is on the companion or a window inside it, which winit reports
    /// as the wrapper having lost it.
    pub fn has_input_focus(&mut self) -> bool {
        let window = self.window as HWND;
        let focus = unsafe { GetFocus() };
        !focus.is_null() && (focus == window || unsafe { IsChild(window, focus) } != 0)
    }

    /// Moves, resizes and shows the companion, once docked; nothing while the rect is
    /// unchanged. It takes no keyboard focus: the wrapper keeps it (Space still plays) until the
    /// user clicks into the plugin, whose window then takes it itself.
    pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
        let target = (x, y, width.max(1), height.max(1));
        if !self.docked || (self.shown && self.rect == Some(target)) {
            return;
        }
        // Raise and show only on a genuine show.
        let flags = if self.shown {
            SWP_NOZORDER
        } else {
            SWP_SHOWWINDOW
        };
        unsafe {
            SetWindowPos(
                self.window as HWND,
                HWND_TOP,
                x,
                y,
                target.2 as i32,
                target.3 as i32,
                flags | SWP_NOACTIVATE,
            )
        };
        self.rect = Some(target);
        self.shown = true;
    }

    /// Makes the companion a child of the wrapper `app_id`'s window. Asked each frame while it
    /// answers `Wait`.
    pub fn try_dock(&mut self, app_id: &str) -> Dock {
        if self.docked {
            return Dock::Show;
        }
        if self.gave_up {
            return Dock::GiveUp;
        }
        let since = self.dock_since.get_or_insert_with(std::time::Instant::now);
        let waited = since.elapsed();
        if let Some(wrapper) = wrapper_window(app_id) {
            self.docked = self.set_parent(wrapper);
        }
        let decision = dock_decision(self.docked, waited);
        if self.docked {
            gui_debug!("companion {:#x}: docked into {app_id}", self.window);
            self.rect = None;
        } else if decision == Dock::GiveUp {
            self.gave_up = true;
            eprintln!("Slimphonic: the plugin GUI could not be docked into {app_id:?}");
        }
        decision
    }

    /// Makes the (hidden) companion a child of `parent`, or for 0 a window of its own again,
    /// owned by the main window. Windows wants the child style set before a parent is given and
    /// removed after it is taken away.
    fn set_parent(&self, parent: isize) -> bool {
        let window = self.window as HWND;
        let style = |kind| unsafe {
            SetWindowLongPtrW(
                window,
                GWL_STYLE,
                (kind | WS_CLIPCHILDREN | WS_CLIPSIBLINGS) as isize,
            )
        };
        if parent != 0 {
            style(WS_CHILD);
            unsafe { SetParent(window, parent as HWND) };
            if unsafe { GetAncestor(window, GA_PARENT) } as isize == parent {
                return true;
            }
        }
        unsafe { SetParent(window, std::ptr::null_mut()) };
        style(WS_POPUP);
        if let Some(&main) = MAIN_WINDOW.get() {
            unsafe { SetWindowLongPtrW(window, GWLP_HWNDPARENT, main) };
        }
        false
    }

    /// Hides without destroying, and leaves the wrapper: its viewport closes after a hide, and
    /// destroying that window would destroy the companion and the plugin's own window with it.
    pub fn hide(&mut self) {
        if self.shown {
            gui_debug!("companion {:#x}: hidden", self.window);
            unsafe { ShowWindow(self.window as HWND, SW_HIDE) };
        }
        if std::mem::take(&mut self.docked) {
            self.set_parent(0);
        }
        self.dock_since = None;
        self.gave_up = false;
        self.rect = None;
        self.shown = false;
    }
}

impl Drop for EmbeddedPluginGui {
    fn drop(&mut self) {
        gui_debug!("companion {:#x}: destroyed", self.window);
        unsafe { DestroyWindow(self.window as HWND) };
    }
}
