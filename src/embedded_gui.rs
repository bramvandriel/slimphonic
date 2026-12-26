//! Embeds a hosted plugin's native GUI (CLAP's `clap.gui`, or VST3's
//! `IPlugView` via `X11EmbedWindowID` — both formats just get handed the
//! same X11 window id; this module has no format-specific knowledge at
//! all) into a borderless companion window on its own X11 connection.
//!
//! eframe doesn't expose a secondary viewport's raw window handle, so each
//! wrapper viewport is given a WM_CLASS no other window has
//! (`wrapper_app_id`, set through `ViewportBuilder::with_app_id`, which
//! winit writes to WM_CLASS before the window is first mapped), and
//! `try_dock` finds the wrapper's X11 window by it and reparents the
//! companion into it, and the host maps it before the plugin's `set_parent`
//! (baseview reads its ancestors' mapped state once, at creation). Docked, the X server maps, unmaps, moves and stacks
//! the GUI with its wrapper: the wrapper's visibility is the only thing
//! that shows or hides it, whatever has focus, and a window drag can't
//! make it lag or flicker.
//!
//! The wrapper's title can't identify it: winit's X11 `Window::title()`
//! returns an empty string, so `ViewportInfo::title` is always `""` there.
//!
//! The companion is mapped only while docked. If the wrapper's window is not found within
//! `DOCK_TIMEOUT`, the plugin's window is not shown: the failure is logged and the caller
//! turns to the wrapper's own controls.
//!
//! Windows (`windows.rs`): the same shape on window handles, the companion
//! a child window of the wrapper. macOS: not implemented; gated out at
//! compile time so the rest of the app stays buildable.

/// `SLIMPHONIC_GUI_DEBUG=1`: log docking and every show/hide of a plugin
/// GUI's companion window, and why its editor closed, to stderr.
pub(crate) fn debug_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::env_switch::read_off_by_default("SLIMPHONIC_GUI_DEBUG"))
}

macro_rules! gui_debug {
    ($($arg:tt)*) => {
        if $crate::embedded_gui::debug_enabled() {
            eprintln!("[gui] {}", format_args!($($arg)*));
        }
    };
}
pub(crate) use gui_debug;

/// Keeps X errors from other Xlib connections in this process out of
/// winit's. winit's error handler is process-wide (Xlib has only one) and
/// records every error as its own "latest error", which its next checked
/// call (`XUnmapWindow`, destroying an input context, ...) then reports as
/// a failure and panics on. A hosted plugin's GUI (JUCE: Odin 2) opens its
/// own Xlib connection and gets an error there now and then, a
/// `GetProperty` on a window that has gone; that error belongs to the
/// plugin, which carries on, not to winit. Errors on winit's own
/// connection still reach it unchanged. Call once, at app creation.
#[cfg(target_os = "linux")]
pub fn keep_foreign_x_errors_from_winit(cc: &eframe::CreationContext<'_>) {
    use winit::raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
    let Ok(handle) = cc.display_handle() else {
        return;
    };
    let RawDisplayHandle::Xlib(xlib) = handle.as_raw() else {
        return;
    };
    let Some(ours) = xlib.display else {
        return;
    };
    let ours = ours.as_ptr() as usize;
    winit::platform::x11::register_xlib_error_hook(Box::new(move |display, event| {
        if display as usize == ours {
            return false;
        }
        if debug_enabled() {
            // `XErrorEvent`'s leading fields, as Xlib lays them out.
            #[repr(C)]
            struct XErrorEvent {
                kind: std::ffi::c_int,
                display: *mut std::ffi::c_void,
                resource_id: std::ffi::c_ulong,
                serial: std::ffi::c_ulong,
                error_code: u8,
                request_code: u8,
                minor_code: u8,
            }
            // SAFETY: Xlib hands its error handler a valid `XErrorEvent`.
            let e = unsafe { &*(event as *const XErrorEvent) };
            eprintln!(
                "[gui] X error {} (request {}) on resource {:#x} from another Xlib \
                 connection (a plugin's): left to it",
                e.error_code, e.request_code, e.resource_id
            );
        }
        true
    }));
}

#[cfg(not(target_os = "linux"))]
pub fn keep_foreign_x_errors_from_winit(_cc: &eframe::CreationContext<'_>) {}

/// Records the main window's X11 id, the window every plugin wrapper is
/// made transient for (`set_transient_for_main`). Call once, at app creation.
#[cfg(target_os = "linux")]
pub fn remember_main_window(cc: &eframe::CreationContext<'_>) {
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let id = match handle.as_raw() {
        RawWindowHandle::Xlib(h) => h.window as u32,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return,
    };
    let _ = linux::MAIN_WINDOW.set(id);
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn remember_main_window(_cc: &eframe::CreationContext<'_>) {}

/// Records the window of the wrapper viewport `viewport_id`, for `try_dock` and
/// `set_transient_for_main` to find by its `wrapper_app_id`. Call right after its
/// `show_viewport_immediate` returned. Only Windows needs it: X11 finds the window by class.
#[cfg(not(windows))]
pub fn remember_wrapper_window(_viewport_id: eframe::egui::ViewportId) {}

/// Marks the window with WM_CLASS `wm_class` (a wrapper's
/// `wrapper_app_id`) as transient for the main window: the window manager
/// keeps it above the main window and no other program's. True once set.
#[cfg(not(any(target_os = "linux", windows)))]
pub fn set_transient_for_main(_wm_class: &str) -> bool {
    false
}

/// Asks the window manager not to give the main window the keyboard focus when it first shows
/// (EWMH `_NET_WM_USER_TIME` 0: "mapped without user action"), for a run that must not take
/// the user's keyboard (the smoke run). winit ignores `with_active(false)` on X11; eframe shows
/// the window only after its first frame, so this lands before the map. True once set.
#[cfg(not(target_os = "linux"))]
pub fn map_main_window_without_focus() -> bool {
    false
}

/// The app id (X11 WM_CLASS) of the plugin wrapper viewport `viewport_id`:
/// unique across every window on the display (our pid plus the viewport's
/// id), so `EmbeddedPluginGui::try_dock` can find the wrapper's X11 window
/// without guessing. Both wrapper builders pass it to `with_app_id`.
pub fn wrapper_app_id(viewport_id: eframe::egui::ViewportId) -> String {
    format!(
        "slimphonic-plugin-gui-{}-{:016x}",
        std::process::id(),
        viewport_id.0.value()
    )
}

/// How long a companion looks for its wrapper's window before giving up.
const DOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// What a `try_dock` came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dock {
    /// Not docked yet: ask again next frame.
    Wait,
    /// Docked: the plugin's window may be shown.
    Show,
    /// Out of time: the plugin's window is not shown.
    GiveUp,
}

/// `waited`: since the first lookup after the last `hide`.
fn dock_decision(docked: bool, waited: std::time::Duration) -> Dock {
    if docked {
        Dock::Show
    } else if waited < DOCK_TIMEOUT {
        Dock::Wait
    } else {
        Dock::GiveUp
    }
}

/// Whether a raw WM_CLASS property value ("instance\0class\0") has the
/// class `class`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn wm_class_is(value: &[u8], class: &str) -> bool {
    value.split(|&b| b == 0).nth(1) == Some(class.as_bytes())
}

/// Which keys a companion window grabs from the plugin GUI inside it. A
/// grabbed key reaches the DAW, not the plugin's own toolkit (which reads
/// keys over raw X11, never through egui); an ungrabbed one reaches the
/// plugin while it has the focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeyGrab {
    /// Bare Space (any lock-key state): the transport.
    pub space: bool,
    /// Ctrl+Space: the transport too, and always grabbed, so play/stop
    /// works whatever the plugin GUI is doing.
    pub ctrl_space: bool,
    /// The 36 letters and digits: the computer-keyboard MIDI.
    pub alphanumerics: bool,
}

impl KeyGrab {
    /// `typing_here`: the wrapper's keyboard pill is selected (per plugin,
    /// `PluginPrefs::keys_to_plugin`), so letters, digits and Space go to the
    /// plugin and a name can be typed into it. `playing_keys`: the computer
    /// keyboard plays notes right now (the feature is on and this app has
    /// the focus); letters are only taken from the plugin for that.
    pub fn for_wrapper(typing_here: bool, playing_keys: bool) -> Self {
        Self {
            space: !typing_here,
            ctrl_space: true,
            alphanumerics: !typing_here && playing_keys,
        }
    }

    /// Whether `event` (Space, a letter or a digit) is in this set.
    fn takes(&self, event: &GrabbedKey) -> bool {
        match event.key {
            eframe::egui::Key::Space if event.modifiers.ctrl => self.ctrl_space,
            eframe::egui::Key::Space => self.space,
            _ => self.alphanumerics,
        }
    }
}

/// One grabbed key press or release, as the companion window read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrabbedKey {
    pub key: eframe::egui::Key,
    pub pressed: bool,
    pub modifiers: eframe::egui::Modifiers,
}

/// What the DAW does with a frame's grabbed keys.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RoutedKeys {
    /// Space or Ctrl+Space was pressed: toggle the transport.
    pub transport: bool,
    /// Letter and digit (key, pressed) events for the computer-keyboard MIDI.
    pub notes: Vec<(eframe::egui::Key, bool)>,
}

/// Hands grabbed keys to the plugin first (VST3 `onKeyDown`/`onKeyUp`;
/// CLAP has no key API and never takes one) and to the DAW only when the
/// plugin did not consume the press. Ctrl+Space is never offered: it is
/// always the transport. A consumed press's release stays the plugin's.
#[derive(Debug, Default)]
pub struct KeyRouter {
    /// Keys whose press the plugin consumed, until their release.
    consumed: Vec<eframe::egui::Key>,
}

impl KeyRouter {
    /// Routes `events` in order; `offer` hands one to the plugin and says
    /// whether it consumed it (only a press's answer counts).
    pub fn route(
        &mut self,
        events: impl IntoIterator<Item = GrabbedKey>,
        mut offer: impl FnMut(GrabbedKey) -> bool,
    ) -> RoutedKeys {
        use eframe::egui::Key;
        let mut routed = RoutedKeys::default();
        for event in events {
            if event.key == Key::Space && event.modifiers.ctrl {
                routed.transport |= event.pressed;
                continue;
            }
            let consumed = offer(event);
            if event.pressed {
                if consumed {
                    if !self.consumed.contains(&event.key) {
                        self.consumed.push(event.key);
                    }
                    continue;
                }
            } else if let Some(i) = self.consumed.iter().position(|k| *k == event.key) {
                self.consumed.swap_remove(i);
                continue;
            }
            match event.key {
                Key::Space => routed.transport |= event.pressed,
                key => routed.notes.push((key, event.pressed)),
            }
        }
        routed
    }
}

// The XDND relay for files dropped on a docked plugin window: the pure logic, and the X calls
// `EmbeddedPluginGui` makes through it.
#[cfg(target_os = "linux")]
mod xdnd_io;
#[cfg(all(test, target_os = "linux"))]
mod xdnd_io_tests;
#[cfg(target_os = "linux")]
mod xdnd_relay;
#[cfg(all(test, target_os = "linux"))]
mod xdnd_relay_tests;

#[cfg(windows)]
mod ole_offer;
#[cfg(windows)]
mod windows;
#[cfg(all(test, windows))]
pub(crate) mod windows_tests;
#[cfg(windows)]
pub use windows::{
    focus_wrapper_of, main_window_pointer, modifiers_down, mouse_is_over, queue_key,
    remember_main_window, remember_titled_window, remember_wrapper_window, set_transient_for_main,
    EditorWindow, EmbeddedPluginGui,
};

/// Elsewhere a host child docks its plugin in the app's own window (`GuiCall::Embed`), so there
/// is never one of these.
#[cfg(not(windows))]
pub enum EditorWindow {}

#[cfg(not(windows))]
impl EditorWindow {
    pub fn new(_title: &str, _size: (u32, u32), _can_resize: bool) -> Option<Self> {
        None
    }
    pub fn window_id(&self) -> u64 {
        match *self {}
    }
    pub fn show(&self, _show: bool) {}
    pub fn set_key_grab(&mut self, _grab: KeyGrab) {}
    pub fn service(&mut self, _gui: &mut dyn crate::plugin_gui::NativeGui) -> (RoutedKeys, bool) {
        match *self {}
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use eframe::egui;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
        EventMask, GrabMode, InputFocus, ModMask, StackMode, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// The window with WM_CLASS class `class` among the root's
    /// descendants down to `MAX_CLIENT_DEPTH`, one pipelined round trip
    /// per level. Only windows without a WM_CLASS (window-manager
    /// frames) are descended into. `Err`: the classes it did find.
    pub(super) fn find_window_by_class(
        conn: &impl x11rb::connection::Connection,
        root: u32,
        class: &str,
    ) -> Result<u32, Vec<String>> {
        let mut seen = Vec::new();
        let mut level = vec![root];
        for _ in 0..MAX_CLIENT_DEPTH {
            let tree_cookies: Vec<_> = level.iter().map(|&w| conn.query_tree(w)).collect();
            let children: Vec<u32> = tree_cookies
                .into_iter()
                .filter_map(|cookie| cookie.ok()?.reply().ok())
                .flat_map(|tree| tree.children)
                .collect();
            let class_cookies: Vec<_> = children
                .iter()
                .map(|&w| conn.get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256))
                .collect();
            let mut frames = Vec::new();
            for (&window, cookie) in children.iter().zip(class_cookies) {
                match cookie.ok().and_then(|c| c.reply().ok()) {
                    Some(reply) if !reply.value.is_empty() => {
                        if super::wm_class_is(&reply.value, class) {
                            return Ok(window);
                        }
                        seen.push(String::from_utf8_lossy(&reply.value).into_owned());
                    }
                    _ => frames.push(window),
                }
            }
            level = frames;
        }
        Err(seen)
    }

    /// The main window's X11 id, recorded once at startup.
    pub(super) static MAIN_WINDOW: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

    /// One connection for every wrapper's transient hint, opened on first use.
    fn hint_connection() -> Option<&'static std::sync::Mutex<(RustConnection, u32)>> {
        static CONN: std::sync::OnceLock<Option<std::sync::Mutex<(RustConnection, u32)>>> =
            std::sync::OnceLock::new();
        CONN.get_or_init(|| {
            let (conn, screen_num) = x11rb::connect(None).ok()?;
            let root = conn.setup().roots[screen_num].root;
            Some(std::sync::Mutex::new((conn, root)))
        })
        .as_ref()
    }

    pub fn set_transient_for_main(wm_class: &str) -> bool {
        let Some(&main) = MAIN_WINDOW.get() else {
            return false;
        };
        let Some(conn) = hint_connection() else {
            return false;
        };
        let guard = crate::lock::LockIgnorePoison::lock_ignore_poison(conn);
        let (conn, root) = &*guard;
        let Ok(wrapper) = find_window_by_class(conn, *root, wm_class) else {
            return false;
        };
        let set = conn.change_property32(
            x11rb::protocol::xproto::PropMode::REPLACE,
            wrapper,
            AtomEnum::WM_TRANSIENT_FOR,
            AtomEnum::WINDOW,
            &[main],
        );
        set.is_ok() && conn.flush().is_ok()
    }

    /// The pointer in the main window's egui points: winit gets no pointer moves during an
    /// XDND file drag, so the caller asks only on the frames it needs (hover, release).
    pub fn main_window_pointer(pixels_per_point: f32) -> Option<egui::Pos2> {
        let window = *MAIN_WINDOW.get()?;
        let conn = hint_connection()?;
        let guard = crate::lock::LockIgnorePoison::lock_ignore_poison(conn);
        let reply = guard.0.query_pointer(window).ok()?.reply().ok()?;
        reply.same_screen.then(|| {
            egui::pos2(
                f32::from(reply.win_x) / pixels_per_point,
                f32::from(reply.win_y) / pixels_per_point,
            )
        })
    }

    pub fn map_main_window_without_focus() -> bool {
        let Some(&main) = MAIN_WINDOW.get() else {
            return false;
        };
        let Some(conn) = hint_connection() else {
            return false;
        };
        let guard = crate::lock::LockIgnorePoison::lock_ignore_poison(conn);
        let (conn, _) = &*guard;
        let Some(user_time) = conn
            .intern_atom(false, b"_NET_WM_USER_TIME")
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            return false;
        };
        let set = conn.change_property32(
            x11rb::protocol::xproto::PropMode::REPLACE,
            main,
            user_time.atom,
            AtomEnum::CARDINAL,
            &[0],
        );
        set.is_ok() && conn.flush().is_ok()
    }

    /// How deep below the root `find_window_by_class` looks: a client
    /// window sits at depth 1 (no window manager), 2 (a reparenting one,
    /// such as Muffin) or 3 (one that nests a frame in a frame).
    const MAX_CLIENT_DEPTH: usize = 3;

    /// X11 keysym for the space bar, used to find its keycode in this
    /// connection's mapping.
    const XK_SPACE: u32 = 0x0020;

    /// Alphanumeric keysyms paired with the `egui::Key` this module
    /// reports them as, for the computer-keyboard-as-MIDI wrapper
    /// passthrough (`plans/` computer-keyboard work). X11's Latin-1
    /// keysyms mirror ASCII exactly in this range (same fact `XK_SPACE`
    /// above relies on), so the keysym is just the byte itself -- no
    /// separate `XK_a`..`XK_z`/`XK_0`..`XK_9` constants needed.
    const ALPHANUMERIC: [(u32, egui::Key); 36] = [
        (b'a' as u32, egui::Key::A),
        (b'b' as u32, egui::Key::B),
        (b'c' as u32, egui::Key::C),
        (b'd' as u32, egui::Key::D),
        (b'e' as u32, egui::Key::E),
        (b'f' as u32, egui::Key::F),
        (b'g' as u32, egui::Key::G),
        (b'h' as u32, egui::Key::H),
        (b'i' as u32, egui::Key::I),
        (b'j' as u32, egui::Key::J),
        (b'k' as u32, egui::Key::K),
        (b'l' as u32, egui::Key::L),
        (b'm' as u32, egui::Key::M),
        (b'n' as u32, egui::Key::N),
        (b'o' as u32, egui::Key::O),
        (b'p' as u32, egui::Key::P),
        (b'q' as u32, egui::Key::Q),
        (b'r' as u32, egui::Key::R),
        (b's' as u32, egui::Key::S),
        (b't' as u32, egui::Key::T),
        (b'u' as u32, egui::Key::U),
        (b'v' as u32, egui::Key::V),
        (b'w' as u32, egui::Key::W),
        (b'x' as u32, egui::Key::X),
        (b'y' as u32, egui::Key::Y),
        (b'z' as u32, egui::Key::Z),
        (b'0' as u32, egui::Key::Num0),
        (b'1' as u32, egui::Key::Num1),
        (b'2' as u32, egui::Key::Num2),
        (b'3' as u32, egui::Key::Num3),
        (b'4' as u32, egui::Key::Num4),
        (b'5' as u32, egui::Key::Num5),
        (b'6' as u32, egui::Key::Num6),
        (b'7' as u32, egui::Key::Num7),
        (b'8' as u32, egui::Key::Num8),
        (b'9' as u32, egui::Key::Num9),
    ];

    pub struct EmbeddedPluginGui {
        conn: RustConnection,
        win_id: u32,
        root: u32,
        /// Last applied rect (physical pixels, wrapper-relative);
        /// `sync_rect` skips the round trip when unchanged.
        rect: Option<(i32, i32, u32, u32)>,
        /// Mapped: a `sync_rect` since the last hide.
        shown: bool,
        /// The plugin's `set_parent` has been called on this window. Stays
        /// set across a `hide` (the plugin stays parented; only the companion
        /// is undocked).
        plugin_parented: bool,
        /// The wrapper's X11 window, once `try_dock` found it.
        docked_in: Option<u32>,
        /// The first `try_dock` since the last `hide`.
        dock_since: Option<std::time::Instant>,
        /// `try_dock` ran out of time: no more lookups until a `hide`.
        gave_up: bool,
        /// This connection's keycode for Space, if found (else the grab is
        /// skipped).
        space_keycode: Option<u8>,
        /// This connection's (keycode, key) pairs for `ALPHANUMERIC`,
        /// resolved once in `new()`.
        alphanumeric_keycodes: Vec<(u8, egui::Key)>,
        /// The grabs in force, so `set_key_grab` called every frame with
        /// an unchanged choice costs no X11 round trip.
        grab: super::KeyGrab,
        /// Grabbed presses and releases since the last `route_keys`.
        key_events: Vec<super::GrabbedKey>,
        router: super::KeyRouter,
        /// The last `has_input_focus` answer and when it was asked.
        focus_checked: Option<(std::time::Instant, bool)>,
        /// Wakes the GUI thread when a grabbed key arrives; see
        /// `set_waker`. Rearmed by `pump`, which drains the connection.
        waker: Option<crate::fd_waker::FdWatch>,
        /// The viewport a wake also repaints (a deferred window: the global waker repaints
        /// only the root); see `set_wake_viewport`.
        wake_viewport: std::sync::Arc<std::sync::Mutex<Option<egui::ViewportId>>>,
        /// The XEmbed conversation with a GTK plug inside this window, once
        /// `xembed_set_active` found the plug.
        xembed: Option<XEmbed>,
        /// When `xembed_set_active` last looked for the plug without finding it.
        xembed_looked_at: Option<std::time::Instant>,
        /// The XDND relay for files dropped on the docked plugin window, created the first time
        /// a route is asked for (`route_os_drops_to_plugin`); never for a window that is not
        /// docked, nor when `create` failed (`xdnd_unavailable`).
        xdnd: Option<super::xdnd_io::XdndIo>,
        xdnd_unavailable: bool,
    }

    /// A GTK plug docked in the companion (the Online libraries' web child) and what it
    /// was last told.
    struct XEmbed {
        atom: u32,
        plug: u32,
        /// Activated and focused (`Some(true)`), deactivated (`Some(false)`), or not
        /// told yet.
        active: Option<bool>,
    }

    // XEmbed 0.5's messages and focus detail, the subset a plug needs to know it is
    // embedded, in an active window and focused.
    const XEMBED_EMBEDDED_NOTIFY: u32 = 0;
    const XEMBED_WINDOW_ACTIVATE: u32 = 1;
    const XEMBED_WINDOW_DEACTIVATE: u32 = 2;
    const XEMBED_REQUEST_FOCUS: u32 = 3;
    const XEMBED_FOCUS_IN: u32 = 4;
    const XEMBED_FOCUS_OUT: u32 = 5;
    const XEMBED_FOCUS_CURRENT: u32 = 0;
    /// How often a plug not there yet is looked for (one round trip each).
    const XEMBED_LOOK_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

    /// How long a `has_input_focus` answer is reused: it costs a few X11
    /// round trips, and only has to notice the user switching to another
    /// application (to release keys held for the computer-keyboard MIDI).
    const FOCUS_RECHECK: std::time::Duration = std::time::Duration::from_millis(100);

    impl EmbeddedPluginGui {
        /// Starts waking `ctx` when this window's grabbed keys arrive
        /// (once; later calls do nothing), through the process-wide
        /// `fd_waker`. Without it, they're read on whatever frame comes
        /// next.
        pub fn set_waker(&mut self, ctx: &egui::Context) {
            if self.waker.is_none() {
                use std::os::fd::AsRawFd as _;
                crate::fd_waker::set_repaint_context(ctx);
                self.waker = crate::fd_waker::watch(
                    self.conn.stream().as_raw_fd(),
                    crate::fd_waker::Interest {
                        read: true,
                        write: false,
                    },
                    {
                        let ctx = ctx.clone();
                        let target = self.wake_viewport.clone();
                        std::sync::Arc::new(move || {
                            use crate::lock::LockIgnorePoison;
                            if let Some(id) = *target.lock_ignore_poison() {
                                ctx.request_repaint_after_for(
                                    std::time::Duration::from_nanos(1),
                                    id,
                                );
                            }
                        })
                    },
                );
            }
        }

        /// Makes a wake (a grabbed key) repaint viewport `id` too, for a window that is a
        /// deferred viewport and so is not drawn with every root frame.
        pub fn set_wake_viewport(&mut self, id: egui::ViewportId) {
            *crate::lock::LockIgnorePoison::lock_ignore_poison(&*self.wake_viewport) = Some(id);
        }

        /// Creates the (unmapped, 1x1) companion window; placement happens
        /// on the first `sync_rect`.
        pub fn new() -> Result<Self, String> {
            let (conn, screen_num) = x11rb::connect(None).map_err(|e| e.to_string())?;
            let win_id = conn.generate_id().map_err(|e| e.to_string())?;
            let (root, root_visual, black_pixel) = {
                let screen = &conn.setup().roots[screen_num];
                (screen.root, screen.root_visual, screen.black_pixel)
            };
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                win_id,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                root_visual,
                // override_redirect: the window manager leaves it alone; we
                // drive its position every frame.
                &CreateWindowAux::new()
                    .background_pixel(black_pixel)
                    .override_redirect(1)
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            )
            .map_err(|e| e.to_string())?;
            gui_debug!("companion {win_id:#x}: created");

            let space_keycode = space_keycode(&conn).ok().flatten();
            let alphanumeric_keycodes = alphanumeric_keycodes(&conn);
            let mut gui = Self {
                conn,
                win_id,
                root,
                rect: None,
                shown: false,
                plugin_parented: false,
                docked_in: None,
                dock_since: None,
                gave_up: false,
                space_keycode,
                alphanumeric_keycodes,
                grab: super::KeyGrab {
                    space: false,
                    ctrl_space: false,
                    alphanumerics: false,
                },
                key_events: Vec::new(),
                router: super::KeyRouter::default(),
                focus_checked: None,
                waker: None,
                wake_viewport: Default::default(),
                xembed: None,
                xembed_looked_at: None,
                xdnd: None,
                xdnd_unavailable: false,
            };
            // A plugin's default until its wrapper says otherwise: keys to
            // the DAW, no notes playing.
            gui.set_key_grab(super::KeyGrab::for_wrapper(false, false));
            gui.conn.flush().map_err(|e| e.to_string())?;
            Ok(gui)
        }

        /// Grabs or releases each key set on this window's whole subtree,
        /// only where `grab` differs from the grabs in force. Releasing
        /// the letters doesn't release notes already held from them; the
        /// caller (`Track::wrapper_keyboard_held_notes`) does that.
        pub fn set_key_grab(&mut self, grab: super::KeyGrab) {
            if grab == self.grab {
                return;
            }
            if let Some(keycode) = self.space_keycode {
                if grab.space != self.grab.space {
                    grab_keys(
                        &self.conn,
                        self.win_id,
                        &[keycode],
                        ModMask::from(0u16),
                        grab.space,
                    );
                }
                if grab.ctrl_space != self.grab.ctrl_space {
                    grab_keys(
                        &self.conn,
                        self.win_id,
                        &[keycode],
                        ModMask::CONTROL,
                        grab.ctrl_space,
                    );
                }
            }
            if grab.alphanumerics != self.grab.alphanumerics {
                let keycodes: Vec<u8> = self
                    .alphanumeric_keycodes
                    .iter()
                    .map(|&(kc, _)| kc)
                    .collect();
                grab_keys(
                    &self.conn,
                    self.win_id,
                    &keycodes,
                    ModMask::from(0u16),
                    grab.alphanumerics,
                );
            }
            let _ = self.conn.flush();
            // What arrived under a grab now gone is no longer the DAW's.
            self.key_events.retain(|event| grab.takes(event));
            self.grab = grab;
        }

        pub fn window_id(&self) -> u64 {
            self.win_id as u64
        }

        pub fn plugin_parented(&self) -> bool {
            self.plugin_parented
        }

        pub fn set_plugin_parented(&mut self) {
            self.plugin_parented = true;
        }

        /// One round trip, so the server has processed the requests sent so
        /// far (a map, a reparent) before the plugin looks at the window tree.
        pub fn flush_sync(&self) {
            let _ = self
                .conn
                .get_geometry(self.win_id)
                .map_err(|_| ())
                .and_then(|cookie| cookie.reply().map_err(|_| ()));
        }

        /// Whether `try_dock` has reparented the companion into the wrapper.
        pub fn is_docked(&self) -> bool {
            self.docked_in.is_some()
        }

        /// Whether real X11 keyboard focus is inside this window's subtree
        /// (usually on the plugin's reparented child): the user is typing
        /// into the plugin GUI rather than into another application. Asked
        /// of the server at most every `FOCUS_RECHECK`; events that arrive
        /// during the round trips are collected (`pump`) so this frame
        /// still sees them.
        pub fn has_input_focus(&mut self) -> bool {
            let now = std::time::Instant::now();
            if let Some((at, focused)) = self.focus_checked {
                if now.duration_since(at) < FOCUS_RECHECK {
                    return focused;
                }
            }
            let focused = self.query_input_focus();
            self.focus_checked = Some((now, focused));
            self.pump();
            focused
        }

        /// `has_input_focus`'s server query: walks up a bounded ancestor
        /// chain from the focus window.
        fn query_input_focus(&self) -> bool {
            let Ok(focus_cookie) = self.conn.get_input_focus() else {
                return false;
            };
            let Ok(reply) = focus_cookie.reply() else {
                return false;
            };
            let mut window = reply.focus;
            for _ in 0..16 {
                if window == 0 {
                    return false;
                }
                if window == self.win_id {
                    return true;
                }
                let Ok(tree_cookie) = self.conn.query_tree(window) else {
                    return false;
                };
                let Ok(tree) = tree_cookie.reply() else {
                    return false;
                };
                if tree.parent == 0 || tree.parent == tree.root {
                    return false;
                }
                window = tree.parent;
            }
            false
        }

        /// Moves/resizes the window (wrapper-relative) and makes sure it's
        /// mapped. Does nothing until docked, so the X server hides it with
        /// its wrapper in every state. Cheap every frame: a no-op once the
        /// rect stops changing, so a wrapper drag sends nothing.
        pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
            if self.docked_in.is_none() {
                return;
            }
            let width = width.max(1);
            let height = height.max(1);
            let target = (x, y, width, height);
            if self.shown && self.rect == Some(target) {
                return;
            }
            let just_shown = !self.shown;
            // Raise and map only on a genuine show, never per frame.
            let aux = ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(width)
                .height(height);
            let aux = if just_shown {
                aux.stack_mode(StackMode::ABOVE)
            } else {
                aux
            };
            let _ = self.conn.configure_window(self.win_id, &aux);
            if just_shown {
                let _ = self.conn.map_window(self.win_id);
                // Keyboard focus to the plugin on show: the user opened its
                // wrapper to use it (JUCE plugins were unresponsive without).
                let _ =
                    self.conn
                        .set_input_focus(InputFocus::PARENT, self.win_id, x11rb::CURRENT_TIME);
                gui_debug!("companion {:#x}: map at {target:?}", self.win_id);
            }
            let _ = self.conn.flush();
            self.rect = Some(target);
            self.shown = true;
        }

        /// Finds the wrapper's X11 window by its WM_CLASS `wm_class`
        /// (`super::wrapper_app_id`) and reparents the companion into it.
        /// Asked each frame while it answers `Wait`.
        pub fn try_dock(&mut self, wm_class: &str) -> super::Dock {
            if self.docked_in.is_some() {
                return super::Dock::Show;
            }
            if self.gave_up {
                return super::Dock::GiveUp;
            }
            let since = self.dock_since.get_or_insert_with(std::time::Instant::now);
            let waited = since.elapsed();
            let found = find_window_by_class(&self.conn, self.root, wm_class);
            if let Ok(wrapper) = found {
                // The window is not mapped yet: the first `sync_rect` does that.
                let reparented = self
                    .conn
                    .reparent_window(self.win_id, wrapper, 0, 0)
                    .map_err(|e| e.to_string())
                    .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
                match reparented {
                    Ok(()) => {
                        gui_debug!(
                            "companion {:#x}: docked into {wrapper:#x} ({wm_class})",
                            self.win_id
                        );
                        self.docked_in = Some(wrapper);
                        self.rect = None;
                    }
                    Err(e) => gui_debug!("docking into {wrapper:#x} failed ({e})"),
                }
            }
            let decision = super::dock_decision(self.docked_in.is_some(), waited);
            if decision == super::Dock::GiveUp {
                self.gave_up = true;
                eprintln!("Slimphonic: the plugin GUI could not be docked into {wm_class:?}");
                gui_debug!(
                    "companion {:#x}: the last lookup found {:?}",
                    self.win_id,
                    found.err().unwrap_or_default()
                );
            }
            decision
        }

        /// Sends the files dragged from the file manager onto this window's docked plugin GUI to
        /// the plugin through an XDND relay (`xdnd_io`), or, off, leaves them to winit and the
        /// egui drop path. On needs the window docked and `SLIMPHONIC_XDND_RELAY` not off; any X
        /// error turns it off for good. Idempotent, so it may be called every frame; never
        /// writes a property on a window that is not ours.
        pub fn route_os_drops_to_plugin(&mut self, on: bool) {
            let wanted = self
                .docked_in
                .filter(|_| on && super::xdnd_io::relay_enabled());
            if wanted.is_some() && self.xdnd.is_none() && !self.xdnd_unavailable {
                match super::xdnd_io::XdndIo::create(&self.conn, self.root, self.win_id) {
                    Ok(io) => self.xdnd = Some(io),
                    Err(e) => {
                        gui_debug!("xdnd: no relay for companion {:#x}: {e}", self.win_id);
                        self.xdnd_unavailable = true;
                    }
                }
            }
            if let Some(io) = self.xdnd.as_mut() {
                io.route(&self.conn, wanted);
            }
        }

        /// The files the relay took from a drop on the bar or on a plugin without XDND, since
        /// the last call; the wrapper handles them like an egui file drop.
        pub fn take_dropped_files(&mut self) -> Vec<std::path::PathBuf> {
            self.xdnd
                .as_mut()
                .map(|io| io.take_paths())
                .unwrap_or_default()
        }

        /// Hands `path` to the XDND-aware window of the plugin GUI under the pointer, as an
        /// OS file drag would reach it (a Browser drag is no X drag); false when the relay is
        /// off, else the outcome comes through `take_offer_result`.
        pub fn offer_path(&mut self, path: std::path::PathBuf) -> bool {
            let Some(io) = self.xdnd.as_mut() else {
                return false;
            };
            io.offer(&self.conn, path)
        }

        /// The file of the last `offer_path` and whether the plugin took it, once it ended.
        pub fn take_offer_result(&mut self) -> Option<(std::path::PathBuf, bool)> {
            self.xdnd.as_mut().and_then(|io| io.take_offer_result())
        }

        /// A drag is being relayed: frames must keep coming so its timeout can fire.
        pub fn drop_relay_active(&self) -> bool {
            self.xdnd.as_ref().is_some_and(|io| io.is_active())
        }

        /// Unmaps without destroying, so a re-show is cheap. Only for the
        /// wrapper itself going away (closed, Generic tab, teardown).
        pub fn hide(&mut self) {
            // Already hidden and undocked: the Generic tab calls this
            // every frame.
            if !self.shown && self.docked_in.is_none() && self.dock_since.is_none() {
                return;
            }
            gui_debug!("companion {:#x}: unmap (wrapper hidden)", self.win_id);
            // The proxy names the wrapper this window is docked in: off before it is left.
            self.route_os_drops_to_plugin(false);
            let _ = self.conn.unmap_window(self.win_id);
            // Undocked while hidden: an effect wrapper's viewport closes on
            // hide, and destroying it would take the companion and the
            // plugin's own window down with it. The next show re-docks.
            if self.docked_in.take().is_some() {
                let _ = self.conn.reparent_window(self.win_id, self.root, 0, 0);
            }
            self.dock_since = None;
            self.gave_up = false;
            let _ = self.conn.flush();
            self.rect = None;
            self.shown = false;
        }

        /// Speaks XEmbed to the GTK plug inside this window (the Online
        /// libraries' web child): tells it it is embedded, then activates and
        /// focuses it while `active` (the wrapper or the page has the keyboard
        /// focus) and deactivates it otherwise. GTK decides from these whether
        /// its window is active and focused, and WebKit whether the page is;
        /// without them a docked page takes itself for a background window.
        /// Messages go only on a change; a plug not there yet is looked for at
        /// most every `XEMBED_LOOK_EVERY`.
        pub fn xembed_set_active(&mut self, active: bool) {
            if self.xembed.is_none() {
                let now = std::time::Instant::now();
                if self
                    .xembed_looked_at
                    .is_some_and(|at| now.duration_since(at) < XEMBED_LOOK_EVERY)
                {
                    return;
                }
                self.xembed_looked_at = Some(now);
                self.xembed = self.find_plug();
                let Some(x) = &self.xembed else {
                    return;
                };
                gui_debug!("companion {:#x}: XEmbed plug {:#x}", self.win_id, x.plug);
                self.send_xembed(XEMBED_EMBEDDED_NOTIFY, 0, self.win_id, 0);
            }
            let Some(x) = self.xembed.as_mut() else {
                return;
            };
            if x.active == Some(active) {
                return;
            }
            x.active = Some(active);
            if active {
                self.send_xembed(XEMBED_WINDOW_ACTIVATE, 0, 0, 0);
                self.send_xembed(XEMBED_FOCUS_IN, XEMBED_FOCUS_CURRENT, 0, 0);
            } else {
                self.send_xembed(XEMBED_FOCUS_OUT, 0, 0, 0);
                self.send_xembed(XEMBED_WINDOW_DEACTIVATE, 0, 0, 0);
            }
            let _ = self.conn.flush();
        }

        /// The first child of the companion (the plug the web child made on
        /// it), with the `_XEMBED` atom.
        fn find_plug(&self) -> Option<XEmbed> {
            let tree = self.conn.query_tree(self.win_id).ok()?.reply().ok()?;
            let plug = *tree.children.first()?;
            let atom = self
                .conn
                .intern_atom(false, b"_XEMBED")
                .ok()?
                .reply()
                .ok()?
                .atom;
            Some(XEmbed {
                atom,
                plug,
                active: None,
            })
        }

        fn send_xembed(&self, message: u32, detail: u32, data1: u32, data2: u32) {
            let Some(x) = &self.xembed else {
                return;
            };
            let event = ClientMessageEvent::new(
                32,
                x.plug,
                x.atom,
                [x11rb::CURRENT_TIME, message, detail, data1, data2],
            );
            let _ = self
                .conn
                .send_event(false, x.plug, EventMask::NO_EVENT, event);
        }

        /// The plug asks for the keyboard (a click into the page): focus goes to
        /// the plug itself, so typing reaches it wherever the pointer is.
        fn grant_xembed_focus(&mut self) {
            let Some(x) = self.xembed.as_mut() else {
                return;
            };
            let plug = x.plug;
            let was_active = x.active == Some(true);
            x.active = Some(true);
            let _ = self
                .conn
                .set_input_focus(InputFocus::PARENT, plug, x11rb::CURRENT_TIME);
            if !was_active {
                self.send_xembed(XEMBED_WINDOW_ACTIVATE, 0, 0, 0);
            }
            self.send_xembed(XEMBED_FOCUS_IN, XEMBED_FOCUS_CURRENT, 0, 0);
            let _ = self.conn.flush();
        }

        /// Drains our window's X11 events: the grabbed keys' presses and
        /// releases, kept for `route_keys`, and an XEmbed plug's focus request.
        pub fn pump(&mut self) {
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                if let Some(io) = self.xdnd.as_mut() {
                    if io.event(&self.conn, &event) {
                        continue;
                    }
                }
                let (ev, pressed) = match event {
                    Event::KeyPress(ev) => (ev, true),
                    Event::KeyRelease(ev) => (ev, false),
                    Event::ClientMessage(ev) => {
                        let request = self.xembed.as_ref().is_some_and(|x| {
                            ev.type_ == x.atom && ev.data.as_data32()[1] == XEMBED_REQUEST_FOCUS
                        });
                        if request {
                            self.grant_xembed_focus();
                        }
                        continue;
                    }
                    _ => continue,
                };
                let key = if Some(ev.detail) == self.space_keycode {
                    Some(egui::Key::Space)
                } else {
                    self.alphanumeric_keycodes
                        .iter()
                        .find(|(kc, _)| *kc == ev.detail)
                        .map(|&(_, key)| key)
                };
                if let Some(key) = key {
                    self.key_events.push(super::GrabbedKey {
                        key,
                        pressed,
                        modifiers: modifiers_of(ev.state),
                    });
                }
            }
            if let Some(io) = self.xdnd.as_mut() {
                io.tick(&self.conn);
            }
            if let Some(waker) = self.waker.as_mut() {
                if waker.rearm() == crate::fd_waker::Rearm::BackedOff {
                    eprintln!(
                        "Slimphonic: plugin GUI companion {:#x}: its X11 connection stays \
                         readable; woken for it at most every {} ms until it drains",
                        self.win_id,
                        crate::fd_waker::BACKOFF_INTERVAL.as_millis()
                    );
                }
            }
        }

        /// The grabbed keys since the last call, each offered to the
        /// plugin first (`offer`: VST3 `onKeyDown`/`onKeyUp`), with what
        /// the DAW does with the rest (`KeyRouter`). X11 sends auto-repeat
        /// as release+press pairs (`HeldKeys` absorbs them for notes).
        pub fn route_keys(
            &mut self,
            offer: impl FnMut(super::GrabbedKey) -> bool,
        ) -> super::RoutedKeys {
            let events = std::mem::take(&mut self.key_events);
            self.router.route(events, offer)
        }
    }

    /// An X11 key event's modifier state as egui's (Ctrl is also
    /// `command` off macOS, as egui-winit reports it).
    fn modifiers_of(state: x11rb::protocol::xproto::KeyButMask) -> egui::Modifiers {
        use x11rb::protocol::xproto::KeyButMask;
        let ctrl = state.contains(KeyButMask::CONTROL);
        egui::Modifiers {
            alt: state.contains(KeyButMask::MOD1),
            ctrl,
            shift: state.contains(KeyButMask::SHIFT),
            mac_cmd: false,
            command: ctrl,
        }
    }

    impl Drop for EmbeddedPluginGui {
        fn drop(&mut self) {
            if let Some(io) = self.xdnd.as_mut() {
                io.destroy(&self.conn);
            }
            let _ = self.conn.destroy_window(self.win_id);
            let _ = self.conn.flush();
        }
    }

    /// The keycode this connection maps to the space bar (`XGrabKey` takes
    /// a keycode, which is layout-dependent).
    fn space_keycode(conn: &RustConnection) -> Result<Option<u8>, x11rb::errors::ReplyError> {
        let (min_keycode, count) = {
            let setup = conn.setup();
            (
                setup.min_keycode,
                setup
                    .max_keycode
                    .saturating_sub(setup.min_keycode)
                    .saturating_add(1),
            )
        };
        let reply = conn.get_keyboard_mapping(min_keycode, count)?.reply()?;
        let per_keycode = reply.keysyms_per_keycode as usize;
        if per_keycode == 0 {
            return Ok(None);
        }
        for (i, keysyms_for_this_keycode) in reply.keysyms.chunks(per_keycode).enumerate() {
            if keysyms_for_this_keycode.contains(&XK_SPACE) {
                return Ok(Some(min_keycode + i as u8));
            }
        }
        Ok(None)
    }

    /// This connection's (keycode, key) pairs for every entry in
    /// `ALPHANUMERIC` -- one keyboard-mapping round trip, the same
    /// technique `space_keycode` uses for just one keysym.
    fn alphanumeric_keycodes(conn: &RustConnection) -> Vec<(u8, egui::Key)> {
        let (min_keycode, count) = {
            let setup = conn.setup();
            (
                setup.min_keycode,
                setup
                    .max_keycode
                    .saturating_sub(setup.min_keycode)
                    .saturating_add(1),
            )
        };
        let Ok(cookie) = conn.get_keyboard_mapping(min_keycode, count) else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        let per_keycode = reply.keysyms_per_keycode as usize;
        if per_keycode == 0 {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (i, keysyms_for_this_keycode) in reply.keysyms.chunks(per_keycode).enumerate() {
            for &(keysym, key) in &ALPHANUMERIC {
                if keysyms_for_this_keycode.contains(&keysym) {
                    found.push((min_keycode + i as u8, key));
                    break;
                }
            }
        }
        found
    }

    /// The four lock-key states (`NumLock`/`CapsLock` each add a modifier
    /// bit X11 must match exactly) a grab is made in, so it fires whatever
    /// they are, while any modifier not asked for (Shift, Alt, ...) still
    /// reaches the plugin untouched.
    fn lock_combos() -> [ModMask; 4] {
        [
            ModMask::from(0u16),
            ModMask::LOCK,
            ModMask::M2,
            ModMask::LOCK | ModMask::M2,
        ]
    }

    /// Grabs (`grab: true`) or releases (`grab: false`) every key in
    /// `keycodes` with exactly `modifiers` held, on `win_id`'s whole
    /// subtree, in each lock-key state. Best-effort like every other call
    /// in this module: a failed grab leaves that key's routing as it was.
    fn grab_keys(
        conn: &RustConnection,
        win_id: u32,
        keycodes: &[u8],
        modifiers: ModMask,
        grab: bool,
    ) {
        for &keycode in keycodes {
            for lock in lock_combos() {
                let mask = modifiers | lock;
                if grab {
                    let _ = conn.grab_key(
                        false,
                        win_id,
                        mask,
                        keycode,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    );
                } else {
                    let _ = conn.ungrab_key(keycode, win_id, mask);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{
    main_window_pointer, map_main_window_without_focus, set_transient_for_main, EmbeddedPluginGui,
};

#[cfg(not(any(target_os = "linux", windows)))]
pub fn main_window_pointer(_pixels_per_point: f32) -> Option<eframe::egui::Pos2> {
    // macOS: NSWindow mouseLocationOutsideOfEventStream, flipped to the top-left origin.
    None
}

#[cfg(not(any(target_os = "linux", windows)))]
pub struct EmbeddedPluginGui;

#[cfg(not(any(target_os = "linux", windows)))]
impl EmbeddedPluginGui {
    pub fn new() -> Result<Self, String> {
        Err("native plugin GUI embedding isn't implemented on this platform yet".to_string())
    }
    pub fn window_id(&self) -> u64 {
        0
    }
    pub fn plugin_parented(&self) -> bool {
        false
    }
    pub fn set_plugin_parented(&mut self) {}
    pub fn flush_sync(&self) {}
    pub fn is_docked(&self) -> bool {
        false
    }
    pub fn has_input_focus(&mut self) -> bool {
        false
    }
    pub fn sync_rect(&mut self, _x: i32, _y: i32, _width: u32, _height: u32) {}
    pub fn hide(&mut self) {}
    pub fn try_dock(&mut self, _wm_class: &str) -> Dock {
        Dock::GiveUp
    }
    pub fn set_key_grab(&mut self, _grab: KeyGrab) {}
    pub fn route_keys(&mut self, _offer: impl FnMut(GrabbedKey) -> bool) -> RoutedKeys {
        RoutedKeys::default()
    }
    pub fn offer_path(&mut self, _path: std::path::PathBuf) -> bool {
        false
    }
    pub fn take_offer_result(&mut self) -> Option<(std::path::PathBuf, bool)> {
        None
    }
}

/// What only X11 needs or has so far: the event connection and its waker, the file drop relay,
/// the web page's focus messages.
#[cfg(not(target_os = "linux"))]
impl EmbeddedPluginGui {
    pub fn set_waker(&mut self, _ctx: &eframe::egui::Context) {}
    pub fn set_wake_viewport(&mut self, _id: eframe::egui::ViewportId) {}
    pub fn pump(&mut self) {}
    pub fn xembed_set_active(&mut self, _active: bool) {}
    pub fn route_os_drops_to_plugin(&mut self, _on: bool) {}
    pub fn take_dropped_files(&mut self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
    pub fn drop_relay_active(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::ViewportId;

    #[test]
    fn docking_waits_two_seconds_for_the_wrapper_and_then_gives_up() {
        let ms = std::time::Duration::from_millis;
        for (docked, waited, expected) in [
            (false, ms(0), Dock::Wait),
            (false, ms(1999), Dock::Wait),
            (false, ms(2000), Dock::GiveUp),
            (true, ms(0), Dock::Show),
            (true, ms(5000), Dock::Show),
        ] {
            assert_eq!(
                dock_decision(docked, waited),
                expected,
                "{docked} {waited:?}"
            );
        }
    }

    #[test]
    fn each_wrapper_gets_its_own_app_id_tagged_with_our_pid() {
        let a = wrapper_app_id(ViewportId::from_hash_of(("instrument_editor", 1u64)));
        let b = wrapper_app_id(ViewportId::from_hash_of(("instrument_editor", 2u64)));
        let a_again = wrapper_app_id(ViewportId::from_hash_of(("instrument_editor", 1u64)));
        assert_ne!(a, b);
        assert_eq!(
            a, a_again,
            "stable across frames: a change recreates the window"
        );
        assert!(a.contains(&format!("-{}-", std::process::id())));
    }

    #[test]
    fn typing_here_frees_space_and_letters_but_keeps_ctrl_space() {
        for playing_keys in [false, true] {
            let grab = KeyGrab::for_wrapper(true, playing_keys);
            assert!(!grab.space, "Space types into the plugin");
            assert!(!grab.alphanumerics, "so do letters and digits");
            assert!(grab.ctrl_space, "Ctrl+Space stays the transport");
        }
    }

    #[test]
    fn by_default_the_daw_grabs_space_ctrl_space_and_the_playing_letters() {
        assert_eq!(
            KeyGrab::for_wrapper(false, true),
            KeyGrab {
                space: true,
                ctrl_space: true,
                alphanumerics: true,
            }
        );
        let idle = KeyGrab::for_wrapper(false, false);
        assert!(idle.space && idle.ctrl_space);
        assert!(
            !idle.alphanumerics,
            "letters stay the plugin's while they play nothing"
        );
    }

    fn grabbed(key: eframe::egui::Key, pressed: bool, ctrl: bool) -> GrabbedKey {
        GrabbedKey {
            key,
            pressed,
            modifiers: if ctrl {
                eframe::egui::Modifiers::CTRL
            } else {
                eframe::egui::Modifiers::NONE
            },
        }
    }

    #[test]
    fn ctrl_space_is_the_transport_and_never_offered_to_the_plugin() {
        use eframe::egui::Key;
        let mut offered = Vec::new();
        let routed = KeyRouter::default().route(
            [
                grabbed(Key::Space, true, true),
                grabbed(Key::Space, false, true),
            ],
            |key| {
                offered.push(key);
                true
            },
        );
        assert!(routed.transport);
        assert!(offered.is_empty());
    }

    #[test]
    fn a_consumed_press_keeps_its_release_from_the_daw_across_frames() {
        use eframe::egui::Key;
        let mut router = KeyRouter::default();
        let routed = router.route([grabbed(Key::A, true, false)], |_| true);
        assert_eq!(routed, RoutedKeys::default());
        // The release comes a frame later; the plugin's answer to it is
        // ignored, and the DAW never sees it.
        let routed = router.route([grabbed(Key::A, false, false)], |_| false);
        assert_eq!(routed, RoutedKeys::default());
        // The next press is offered afresh.
        let routed = router.route(
            [
                grabbed(Key::A, true, false),
                grabbed(Key::Space, true, false),
            ],
            |_| false,
        );
        assert_eq!(routed.notes, [(Key::A, true)]);
        assert!(routed.transport);
    }

    #[test]
    fn wm_class_matches_the_class_field_only() {
        // What winit writes for `with_app_id(id)` on X11: an empty
        // instance, then the class.
        assert!(wm_class_is(
            b"\0slimphonic-plugin-gui-1-ab\0",
            "slimphonic-plugin-gui-1-ab"
        ));
        assert!(wm_class_is(b"inst\0cls\0", "cls"));
        assert!(!wm_class_is(b"cls\0other\0", "cls"));
        assert!(!wm_class_is(
            b"\0slimphonic-plugin-gui-1-abc\0",
            "slimphonic-plugin-gui-1-ab"
        ));
        assert!(!wm_class_is(b"", "cls"));
    }
}
