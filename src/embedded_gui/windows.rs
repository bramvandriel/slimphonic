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

use super::{dock_decision, wrapper_app_id, Dock, GrabbedKey, KeyGrab};
use crate::lock::LockIgnorePoison as _;
use crate::plugin_gui::NativeGui;
use eframe::egui::{Key, Modifiers, Pos2};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetStockObject, InvalidateRect, PtInRect, ScreenToClient, WindowFromDC,
    BLACK_BRUSH,
};
use windows_sys::Win32::Graphics::OpenGL::wglGetCurrentDC;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, EnumThreadWindows, GetAncestor,
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, IsChild,
    IsIconic, IsWindow, IsWindowVisible, LoadCursorW, RegisterClassW, SetForegroundWindow,
    SetParent, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, CW_USEDEFAULT,
    GA_PARENT, GA_ROOT, GWLP_HWNDPARENT, GWL_STYLE, HWND_TOP, IDC_ARROW, MSG, PM_REMOVE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNORMAL,
    WH_GETMESSAGE, WM_ACTIVATE, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_NCDESTROY, WM_NULL, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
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

/// `remember_wrapper_window` for a deferred viewport, whose surface is never left current: finds
/// its window by its title. Call inside the viewport's closure while its companion is not docked.
pub fn remember_titled_window(viewport_id: eframe::egui::ViewportId, title: &str) {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> i32 {
        unsafe { (*(found as *mut Vec<isize>)).push(window as isize) };
        1
    }
    thread_local! {
        static SEEN: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    }
    let mut found: Vec<isize> = Vec::new();
    let list = &raw mut found as LPARAM;
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(add), list) };
    found.retain(|&window| {
        let mut text = [0u16; 256];
        let len = unsafe { GetWindowTextW(window as HWND, text.as_mut_ptr(), 256) };
        String::from_utf16_lossy(&text[..len.max(0) as usize]) == title
    });
    if let Some(window) = SEEN.with_borrow_mut(|seen| newest_window(seen, &found)) {
        let app_id = wrapper_app_id(viewport_id);
        WRAPPERS.lock_ignore_poison().insert(app_id, window);
    }
}

/// The window of `found` seen last. The one a viewport had before may live a little longer than
/// its viewport; docked into that, the page would die with it.
pub(super) fn newest_window(seen: &mut Vec<isize>, found: &[isize]) -> Option<isize> {
    seen.retain(|window| found.contains(window));
    let new: Vec<_> = found.iter().filter(|w| !seen.contains(w)).collect();
    seen.extend(new);
    seen.last().copied()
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

/// The keys one companion takes from the plugin inside it.
#[derive(Default)]
pub(super) struct CompanionKeys {
    window: isize,
    pub(super) grab: KeyGrab,
    /// Taken keys that are still down.
    held: Vec<Key>,
    /// Taken presses and releases since the last `route_keys`.
    events: Vec<GrabbedKey>,
    /// The window that had the focus when the wrapper was pressed or deactivated.
    focus_left: isize,
}

thread_local! {
    /// The GUI thread's message hook (an `HHOOK`), 0 until the first companion; Windows drops
    /// it when the thread ends.
    static HOOK: Cell<isize> = const { Cell::new(0) };
    /// Never borrowed across a call that can run a message loop: `key_hook` borrows it too.
    static COMPANIONS: RefCell<Vec<CompanionKeys>> = const { RefCell::new(Vec::new()) };
}

impl CompanionKeys {
    /// The key of `msg` if it is the DAW's. `removed`: the message leaves the queue now (a peek
    /// shows it again later). `inside`: it is for the companion or a window in it. As under an
    /// X11 grab, only a first press is judged: its repeats and its release follow it, also after
    /// a change of focus, or a note would hang.
    pub(super) fn take(
        &mut self,
        msg: &MSG,
        removed: bool,
        inside: bool,
        modifiers: Modifiers,
    ) -> Option<GrabbedKey> {
        let pressed = match msg.message {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return None,
        };
        // A letter's virtual key is its ASCII code, and Space's too.
        let key = match char::from(msg.wParam as u8) {
            c @ (' ' | 'A'..='Z') if removed => Key::from_name(&c.to_string())?,
            _ => return None,
        };
        let event = GrabbedKey {
            key,
            pressed,
            modifiers,
        };
        let repeat = msg.lParam & (1 << 30) != 0;
        if pressed && !repeat {
            self.held.retain(|&k| k != key);
            let bare = !modifiers.alt && !modifiers.shift;
            if inside && bare && (!modifiers.ctrl || key == Key::Space) && self.grab.takes(&event) {
                self.held.push(key);
            }
        }
        let ours = self.held.contains(&key);
        if !pressed {
            self.held.retain(|&k| k != key);
        }
        ours.then_some(event)
    }

    /// Lets go of the held keys, whose releases another program gets now.
    fn release_held(&mut self) {
        let released = self.held.drain(..).map(|key| GrabbedKey {
            key,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        self.events.extend(released);
    }

    /// Keeps `event` for `route_keys` and wakes the wrapper by marking its window for a repaint.
    fn queue(&mut self, event: GrabbedKey) {
        self.events.push(event);
        let wrapper = unsafe { GetAncestor(self.window as HWND, GA_ROOT) };
        unsafe { InvalidateRect(wrapper, std::ptr::null(), 0) };
    }
}

/// Queues a key that never passed this thread's messages, so `key_hook` could not take it: one
/// pressed in a page of the web view docked in `companion`.
pub fn queue_key(companion: isize, event: GrabbedKey) {
    COMPANIONS.with_borrow_mut(|companions| {
        let mut companions = companions.iter_mut();
        if let Some(keys) = companions.find(|c| c.window == companion && c.grab.takes(&event)) {
            keys.queue(event);
        }
    });
}

/// Gives the keyboard to the wrapper `companion` is docked in.
pub fn focus_wrapper_of(companion: isize) {
    let wrapper = unsafe { GetAncestor(companion as HWND, GA_ROOT) };
    if !wrapper.is_null() && wrapper as isize != companion {
        unsafe { SetFocus(wrapper) };
    }
}

/// Runs `f` on every companion; not at all when a window message arrives while they are borrowed.
fn each_companion(f: impl FnMut(&mut CompanionKeys)) {
    let _ = COMPANIONS.try_with(|companions| {
        if let Ok(mut companions) = companions.try_borrow_mut() {
            companions.iter_mut().for_each(f);
        }
    });
}

/// The keyboard follows a mouse press on `clicked`: into the plugin, unless it is in there
/// already (an open text field would close), or back to the wrapper. Windows moves the focus to
/// no child window by itself, and many plugins never ask for it.
fn focus_pressed(clicked: HWND) {
    let focus = unsafe { GetFocus() };
    let mut moves = false;
    each_companion(|c| {
        let window = c.window as HWND;
        let (in_plugin, focus_in_plugin) =
            unsafe { (IsChild(window, clicked) != 0, IsChild(window, focus) != 0) };
        // A wrapper has no child windows but the companion.
        let on_wrapper = clicked != window && clicked == unsafe { GetAncestor(window, GA_ROOT) };
        moves |= in_plugin && !focus_in_plugin || on_wrapper && focus_in_plugin;
        if on_wrapper && focus_in_plugin {
            c.focus_left = focus as isize;
        }
    });
    if moves {
        gui_debug!("press: focus {focus:?} -> {clicked:?}");
        unsafe { SetFocus(clicked) };
    }
}

/// Gives the plugin's window its focus back when the window around the companion is active again:
/// Windows focuses that one itself. A subclass, as `WM_ACTIVATE` is sent, not posted: `key_hook`
/// never sees it.
unsafe extern "system" fn focus_keeper(
    root: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        unsafe { RemoveWindowSubclass(root, Some(focus_keeper), 0) };
    }
    let result = unsafe { DefSubclassProc(root, message, wparam, lparam) };
    if message == WM_ACTIVATE {
        let (active, focus) = (wparam & 0xffff != 0, unsafe { GetFocus() });
        let mut back = None;
        each_companion(|c| {
            let window = c.window as HWND;
            if unsafe { GetAncestor(window, GA_ROOT) } != root {
            } else if !active {
                c.focus_left = focus as isize;
            } else if unsafe { IsChild(window, c.focus_left as HWND) } != 0 {
                back = Some(c.focus_left as HWND);
            }
        });
        if let Some(back) = back {
            gui_debug!("window {root:?} is active again: focus {focus:?} -> {back:?}");
            unsafe { SetFocus(back) };
        }
    }
    result
}

pub fn mouse_is_over(companion: isize) -> bool {
    let (mut rect, mut mouse) = (RECT::default(), POINT::default());
    unsafe {
        GetWindowRect(companion as HWND, &mut rect) != 0
            && GetCursorPos(&mut mouse) != 0
            && PtInRect(&rect, mouse) != 0
    }
}

/// The pointer in the main window's egui points, `None` outside its client area: winit gets no
/// pointer moves during a file drag.
pub fn main_window_pointer(pixels_per_point: f32) -> Option<Pos2> {
    let window = *MAIN_WINDOW.get()? as HWND;
    let (mut client, mut mouse) = (RECT::default(), POINT::default());
    let read = unsafe {
        GetClientRect(window, &mut client) != 0
            && GetCursorPos(&mut mouse) != 0
            && ScreenToClient(window, &mut mouse) != 0
    };
    client_point(&client, mouse, pixels_per_point).filter(|_| read)
}

/// `mouse`, in client pixels, as egui points; `None` outside `client`.
pub(super) fn client_point(client: &RECT, mouse: POINT, pixels_per_point: f32) -> Option<Pos2> {
    let inside = unsafe { PtInRect(client, mouse) } != 0;
    inside.then(|| Pos2::new(mouse.x as f32, mouse.y as f32) / pixels_per_point)
}

/// The modifiers held down, as of the message this thread handles now.
pub fn modifiers_down() -> Modifiers {
    let down = |key| unsafe { GetKeyState(i32::from(key)) } < 0;
    let ctrl = down(VK_CONTROL);
    Modifiers {
        alt: down(VK_MENU),
        ctrl,
        shift: down(VK_SHIFT),
        mac_cmd: false,
        command: ctrl,
    }
}

/// Takes the DAW's keys out of the GUI thread's messages. It runs inside `PeekMessage`, so before
/// winit's `TranslateMessage` (a taken press makes no `WM_CHAR`) and possibly inside a plugin
/// call: a key it only queues. A mouse press moves the focus before the window pressed hears of
/// it, so a plugin that then focuses a text field of its own has the last word.
unsafe extern "system" fn key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = lparam as *mut MSG;
    let removed = wparam as u32 & PM_REMOVE != 0;
    if code >= 0 && matches!(unsafe { (*msg).message }, WM_KEYDOWN..=WM_SYSKEYUP) {
        let msg = unsafe { &mut *msg };
        let modifiers = modifiers_down();
        each_companion(|c| {
            let window = c.window as HWND;
            let inside = msg.hwnd == window || unsafe { IsChild(window, msg.hwnd) } != 0;
            if let Some(event) = c.take(msg, removed, inside, modifiers) {
                c.queue(event);
                msg.message = WM_NULL;
            }
        });
    } else if code >= 0
        && removed
        && matches!(
            unsafe { (*msg).message },
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        )
    {
        focus_pressed(unsafe { (*msg).hwnd });
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

thread_local! {
    /// The user closed an `EditorWindow` of this thread and `service` has not said so yet.
    static CLOSE_ASKED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Never closed by itself: the plugin's window inside would go with it.
    if message == WM_CLOSE {
        CLOSE_ASKED.set(true);
        return 0;
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// The desktop window a plugin host child puts its plugin's editor in. It has no owner in the
/// app: that would tie the two programs' input together, and a stuck plugin would stop the app.
pub struct EditorWindow {
    window: EmbeddedPluginGui,
    /// The size the plugin was last given, in physical pixels.
    size: (u32, u32),
}

impl EditorWindow {
    /// Hidden, for a plugin window of `size`.
    pub fn new(title: &str, size: (u32, u32), can_resize: bool) -> Option<Self> {
        let sizing = if can_resize {
            WS_THICKFRAME | WS_MAXIMIZEBOX
        } else {
            0
        };
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | sizing;
        let window = EmbeddedPluginGui::create(title, 0, style, CW_USEDEFAULT)
            .inspect_err(|e| eprintln!("sandbox child: no editor window: {e}"))
            .ok()?;
        unsafe { SetWindowSubclass(window.window as HWND, Some(focus_keeper), 0, 0) };
        let mut editor = Self { window, size };
        editor.fit(size);
        Some(editor)
    }

    pub fn window_id(&self) -> u64 {
        self.window.window_id()
    }

    /// Shows the window in front of the others, or hides it. A test's stays hidden.
    pub fn show(&self, show: bool) {
        let window = self.window.window as HWND;
        unsafe {
            if !show {
                ShowWindow(window, SW_HIDE);
            } else if !cfg!(test) {
                // Not while it shows: this would undo a maximise or a snap.
                if IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
                    ShowWindow(window, SW_SHOWNORMAL);
                }
                SetForegroundWindow(window);
            }
        }
    }

    /// Gives the client area `size`.
    fn fit(&mut self, size: (u32, u32)) {
        let window = self.window.window as HWND;
        let mut rect = RECT {
            right: size.0 as i32,
            bottom: size.1 as i32,
            ..Default::default()
        };
        unsafe {
            let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
            AdjustWindowRectExForDpi(&mut rect, style, 0, 0, GetDpiForWindow(window));
            let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(window, HWND_TOP, 0, 0, width, height, flags);
        }
        self.size = size;
    }

    pub fn set_key_grab(&mut self, grab: KeyGrab) {
        self.window.set_key_grab(grab);
    }

    /// Every tick: the size follows the plugin's wish and the user's drag, the plugin hears of
    /// the focus and is offered the taken keys. The keys left for the DAW, and whether the user
    /// closed the window, which the app then hides.
    pub fn service(&mut self, gui: &mut dyn NativeGui) -> (super::RoutedKeys, bool) {
        if let Some(size) = gui.take_pending_resize() {
            self.fit(size);
        }
        let mut client = RECT::default();
        unsafe { GetClientRect(self.window.window as HWND, &mut client) };
        let client = (client.right as u32, client.bottom as u32);
        // Empty while minimised.
        if client != self.size && client.0 > 0 && client.1 > 0 {
            self.size = client;
            if let Some(size) = gui.set_size(client.0, client.1).filter(|&s| s != client) {
                self.fit(size);
            }
        }
        let focused = self.window.has_input_focus();
        gui.set_focus(focused);
        if !focused {
            self.window.with_keys(CompanionKeys::release_held);
        }
        let keys = self.window.route_keys(|key| gui.key_event(key));
        (keys, CLOSE_ASKED.take())
    }
}

/// `SLIMPHONIC_GUI_FLOAT=1`, an experiment: a companion floats over its wrapper instead of being
/// its child, to see whether a plugin's window inside our OpenGL window breaks our drawing.
fn floats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::env_switch::read_off_by_default("SLIMPHONIC_GUI_FLOAT"))
}

pub struct EmbeddedPluginGui {
    window: isize,
    router: super::KeyRouter,
    /// Last applied rect (physical pixels, wrapper-relative; on the screen while floating).
    rect: Option<(i32, i32, u32, u32)>,
    /// The wrapper it floats over (`floats`), 0 otherwise.
    floats_over: isize,
    shown: bool,
    /// The plugin's `set_parent` has been called on this window; stays set across a `hide`.
    plugin_parented: bool,
    docked: bool,
    /// The first `try_dock` since the last `hide`.
    dock_since: Option<std::time::Instant>,
    /// `try_dock` ran out of time: no more lookups until a `hide`.
    gave_up: bool,
    offer_done: Option<(PathBuf, bool)>,
}

impl EmbeddedPluginGui {
    /// Creates the hidden companion window; the first `sync_rect` places and shows it.
    pub fn new() -> Result<Self, String> {
        if cfg!(test) {
            return Err("a test opens no window".to_string());
        }
        Self::create("", WS_EX_TOOLWINDOW, WS_POPUP, 0)
    }

    /// A hidden window of 1 by 1 whose keys the hook takes; at the system's choice of place for
    /// `CW_USEDEFAULT` as `at`.
    pub(super) fn create(title: &str, ex_style: u32, style: u32, at: i32) -> Result<Self, String> {
        let class: Vec<u16> = "SlimphonicPluginGui\0".encode_utf16().collect();
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        // None in a plugin host child, which has no main window.
        let owner = MAIN_WINDOW.get().copied().unwrap_or_default() as HWND;
        let window = unsafe {
            let class_info = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetModuleHandleW(std::ptr::null()),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(BLACK_BRUSH),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            // Fails harmlessly from the second companion on: the class exists.
            RegisterClassW(&class_info);
            CreateWindowExW(
                ex_style,
                class.as_ptr(),
                title.as_ptr(),
                style | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                at,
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
        if HOOK.get() == 0 {
            let (none, thread) = (std::ptr::null_mut(), unsafe { GetCurrentThreadId() });
            let hook = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(key_hook), none, thread) };
            if hook.is_null() {
                let e = std::io::Error::last_os_error();
                eprintln!("Slimphonic: no keys from docked plugin GUIs: {e}");
            }
            HOOK.set(hook as isize);
        }
        COMPANIONS.with_borrow_mut(|companions| {
            companions.push(CompanionKeys {
                window,
                ..Default::default()
            })
        });
        Ok(Self {
            window,
            router: super::KeyRouter::default(),
            rect: None,
            floats_over: 0,
            shown: false,
            plugin_parented: false,
            docked: false,
            dock_since: None,
            gave_up: false,
            offer_done: None,
        })
    }

    /// Hands `path` to the drop target of the plugin GUI under the pointer, as an OS file drag
    /// would reach it (a Browser drag is no OLE drag). Always true, the offer was made: the
    /// outcome comes through `take_offer_result`.
    pub fn offer_path(&mut self, path: PathBuf) -> bool {
        let taken = super::ole_offer::offer(self.window as HWND, &path);
        self.offer_done = taken.map(|taken| (path, taken));
        true
    }

    /// The file of the last `offer_path` and whether the plugin took it, once; none for a plugin
    /// that takes files by a message, which has no reply.
    pub fn take_offer_result(&mut self) -> Option<(PathBuf, bool)> {
        self.offer_done.take()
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

    /// Runs `f` on this companion's keys.
    fn with_keys<R>(&self, f: impl FnOnce(&mut CompanionKeys) -> R) -> Option<R> {
        COMPANIONS.with_borrow_mut(|companions| {
            let mut companions = companions.iter_mut();
            companions.find(|c| c.window == self.window).map(f)
        })
    }

    /// Which keys the hook takes from the plugin from now on.
    pub fn set_key_grab(&mut self, grab: KeyGrab) {
        let window = self.window as HWND;
        let back = self.with_keys(|keys| {
            let pill_lit = keys.grab.space && !grab.space;
            if grab != keys.grab {
                // What was taken under a grab now gone is no longer the DAW's.
                keys.events.retain(|event| grab.takes(event));
                keys.grab = grab;
            }
            let left = keys.focus_left as HWND;
            let on_wrapper = unsafe { GetFocus() == GetAncestor(window, GA_ROOT) };
            (pill_lit && on_wrapper && unsafe { IsChild(window, left) } != 0).then_some(left)
        });
        // The press that lit the keyboard pill took the keyboard out of the plugin.
        if let Some(back) = back.flatten() {
            gui_debug!("keyboard pill lit: focus -> {back:?}");
            unsafe { SetFocus(back) };
        }
    }

    /// The taken keys since the last call, each offered to the plugin first, with what the DAW
    /// does with the rest (`KeyRouter`). Windows repeats a held key as presses alone.
    pub fn route_keys(&mut self, offer: impl FnMut(GrabbedKey) -> bool) -> super::RoutedKeys {
        let events = self.with_keys(|keys| std::mem::take(&mut keys.events));
        self.router.route(events.unwrap_or_default(), offer)
    }

    /// Moves, resizes and shows the companion, once docked; nothing while the rect is
    /// unchanged. It takes no keyboard focus: the wrapper keeps it (Space still plays) until the
    /// user clicks into the plugin (`focus_pressed`).
    pub fn sync_rect(&mut self, mut x: i32, mut y: i32, width: u32, height: u32) {
        if self.floats_over != 0 {
            let mut at = POINT { x, y };
            unsafe { ClientToScreen(self.floats_over as HWND, &mut at) };
            (x, y) = (at.x, at.y);
        }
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
            if floats() {
                self.set_owner(wrapper);
                self.floats_over = wrapper;
                self.docked = true;
            } else {
                self.docked = self.set_parent(wrapper);
            }
        }
        let decision = dock_decision(self.docked, waited);
        if self.floats_over != 0 {
            gui_debug!("companion {:#x}: floats over {app_id}", self.window);
            self.rect = None;
        } else if self.docked {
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
    pub(super) fn set_parent(&self, parent: isize) -> bool {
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
                // Once per window, however often it is docked into.
                unsafe { SetWindowSubclass(parent as HWND, Some(focus_keeper), 0, 0) };
                return true;
            }
        }
        unsafe { SetParent(window, std::ptr::null_mut()) };
        style(WS_POPUP);
        if let Some(&main) = MAIN_WINDOW.get() {
            self.set_owner(main);
        }
        false
    }

    /// Windows keeps a window above its owner, hides it with a minimised one and destroys it
    /// with a destroyed one.
    fn set_owner(&self, owner: isize) {
        unsafe { SetWindowLongPtrW(self.window as HWND, GWLP_HWNDPARENT, owner) };
    }

    /// Hides without destroying, and leaves the wrapper: its viewport closes after a hide, and
    /// destroying that window would destroy the companion and the plugin's own window with it.
    pub fn hide(&mut self) {
        if self.shown {
            gui_debug!("companion {:#x}: hidden", self.window);
            unsafe { ShowWindow(self.window as HWND, SW_HIDE) };
        }
        let floated = std::mem::take(&mut self.floats_over) != 0;
        if std::mem::take(&mut self.docked) {
            if floated {
                self.set_owner(MAIN_WINDOW.get().copied().unwrap_or_default());
            } else {
                self.set_parent(0);
            }
        }
        self.dock_since = None;
        self.gave_up = false;
        self.rect = None;
        self.shown = false;
        self.with_keys(|keys| keys.focus_left = 0);
    }
}

impl Drop for EmbeddedPluginGui {
    fn drop(&mut self) {
        gui_debug!("companion {:#x}: destroyed", self.window);
        COMPANIONS.with_borrow_mut(|companions| companions.retain(|c| c.window != self.window));
        unsafe { DestroyWindow(self.window as HWND) };
    }
}
