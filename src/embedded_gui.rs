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
//! companion into it. Docked, the X server maps, unmaps, moves and stacks
//! the GUI with its wrapper: the wrapper's visibility is the only thing
//! that shows or hides it, whatever has focus, and a window drag can't
//! make it lag or flicker.
//!
//! The wrapper's title can't identify it: winit's X11 `Window::title()`
//! returns an empty string, so `ViewportInfo::title` is always `""` there.
//!
//! If docking fails (no X11 wrapper, e.g. a Wayland session), the
//! companion stays a floating override-redirect window tracking the
//! wrapper's rect, always shown while the wrapper is, and the failure is
//! logged.
//!
//! Windows: not implemented (the `win32` API would need `SetParent`);
//! gated out at compile time so the rest of the app stays buildable.

/// `SLIMPHONIC_GUI_DEBUG=1`: log docking and every show/hide of a plugin
/// GUI's companion window to stderr.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn debug_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SLIMPHONIC_GUI_DEBUG").is_some_and(|v| v == "1"))
}

#[cfg_attr(not(target_os = "linux"), allow(unused_macros))]
macro_rules! gui_debug {
    ($($arg:tt)*) => {
        if $crate::embedded_gui::debug_enabled() {
            eprintln!("[gui] {}", format_args!($($arg)*));
        }
    };
}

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

/// Whether a raw WM_CLASS property value ("instance\0class\0") has the
/// class `class`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn wm_class_is(value: &[u8], class: &str) -> bool {
    value.split(|&b| b == 0).nth(1) == Some(class.as_bytes())
}

#[cfg(target_os = "linux")]
mod linux {
    use eframe::egui;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode,
        InputFocus, ModMask, StackMode, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// winit sets the wrapper's WM_CLASS before the viewport's first frame
    /// runs, so the first lookup normally succeeds; a few more cover a
    /// slow window creation. After that the GUI floats (logged).
    const MAX_DOCK_ATTEMPTS: u32 = 30;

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
        /// Last applied rect (physical pixels; screen-absolute while
        /// floating, wrapper-relative once docked); `sync_rect` skips the
        /// round trip when unchanged.
        rect: Option<(i32, i32, u32, u32)>,
        /// Mapped: a `sync_rect` since the last hide.
        shown: bool,
        /// The wrapper's X11 window, once `try_dock` found it.
        docked_in: Option<u32>,
        /// `try_dock` lookups so far; it gives up at `MAX_DOCK_ATTEMPTS`.
        dock_attempts: u32,
        /// This connection's keycode for Space, if found (else the grab is
        /// skipped).
        space_keycode: Option<u8>,
        /// Set by `pump()` on a grabbed Space press; see `take_space_pressed`.
        space_pressed: bool,
        /// This connection's (keycode, key) pairs for `ALPHANUMERIC`,
        /// resolved once in `new()`.
        alphanumeric_keycodes: Vec<(u8, egui::Key)>,
        /// Whether the alphanumeric grab is currently active --
        /// `set_keys_to_daw`'s own last-applied value, so it can skip
        /// redundant X11 round trips when called every frame with an
        /// unchanged setting.
        alphanumeric_grabbed: bool,
        /// Alphanumeric press/release events seen since the last drain;
        /// see `take_alphanumeric_events`. Only populated while
        /// `alphanumeric_grabbed`.
        alphanumeric_events: Vec<(egui::Key, bool)>,
        /// The last `has_input_focus` answer and when it was asked.
        focus_checked: Option<(std::time::Instant, bool)>,
        /// Wakes the GUI thread when a grabbed key arrives; see
        /// `set_waker`.
        waker: Option<EventWaker>,
    }

    /// How long a `has_input_focus` answer is reused: it costs a few X11
    /// round trips, and only has to notice the user switching to another
    /// application (to release keys held for the computer-keyboard MIDI).
    const FOCUS_RECHECK: std::time::Duration = std::time::Duration::from_millis(100);

    /// How long the waker thread's `poll` blocks before rechecking its stop
    /// flag, and how long it waits after a wake for the GUI thread to read.
    const WAKER_POLL_TIMEOUT_MS: i32 = 250;
    const WAKER_REARM: std::time::Duration = std::time::Duration::from_millis(5);

    /// A thread that asks for a repaint of the root viewport (which draws
    /// every wrapper) whenever the companion's X11 connection has input:
    /// the grabbed Space and alphanumeric keys arrive there, and an open
    /// plugin GUI no longer repaints the app every frame to look for them.
    struct EventWaker {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl EventWaker {
        fn spawn(fd: std::os::fd::RawFd, ctx: egui::Context) -> Option<Self> {
            // Its own descriptor for the same socket, so the thread never
            // polls a number the connection closed and something reused.
            let fd = unsafe { libc::dup(fd) };
            if fd < 0 {
                return None;
            }
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let thread_stop = stop.clone();
            let spawned = std::thread::Builder::new()
                .name("plugin-gui-waker".into())
                .spawn(move || {
                    use std::sync::atomic::Ordering;
                    while !thread_stop.load(Ordering::Acquire) {
                        let mut pfd = libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let ready = unsafe { libc::poll(&mut pfd, 1, WAKER_POLL_TIMEOUT_MS) };
                        if ready < 0 || pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                            break;
                        }
                        if ready > 0 && !thread_stop.load(Ordering::Acquire) {
                            ctx.request_repaint_of(egui::ViewportId::ROOT);
                            // Still readable until the GUI thread drains it.
                            std::thread::sleep(WAKER_REARM);
                        }
                    }
                    unsafe { libc::close(fd) };
                });
            if spawned.is_err() {
                unsafe { libc::close(fd) };
                return None;
            }
            Some(Self { stop })
        }
    }

    impl Drop for EventWaker {
        fn drop(&mut self) {
            // Not joined: it notices within `WAKER_POLL_TIMEOUT_MS` and
            // closes its own descriptor.
            self.stop.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    impl EmbeddedPluginGui {
        /// Starts waking `ctx` when this window's grabbed keys arrive
        /// (once; later calls do nothing). Without it, they're read on
        /// whatever frame comes next.
        pub fn set_waker(&mut self, ctx: &egui::Context) {
            if self.waker.is_none() {
                use std::os::fd::AsRawFd as _;
                self.waker = EventWaker::spawn(self.conn.stream().as_raw_fd(), ctx.clone());
            }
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

            // Grab a bare Space press on this window's whole subtree so it
            // reaches the transport instead of the plugin's own toolkit
            // (which receives keys over raw X11, never through egui). Four
            // grabs because X11 needs an exact modifier match and NumLock/
            // CapsLock add bits; not `ModMask::ANY`, so Shift/Ctrl/Alt+Space
            // still reach the plugin.
            let space_keycode = space_keycode(&conn).ok().flatten();
            if let Some(keycode) = space_keycode {
                for extra in bare_modifier_combos() {
                    let _ = conn.grab_key(
                        false,
                        win_id,
                        extra,
                        keycode,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    );
                }
            }

            // The computer-keyboard-as-MIDI wrapper passthrough
            // (`SlimphonicApp::keyboard_as_midi_enabled`'s own doc
            // comment): grabbed the same way as Space, but toggle-able
            // at runtime (`set_keys_to_daw`) and defaulting on, per
            // `Track::wrapper_keys_to_daw`'s own default.
            let alphanumeric_keycodes = alphanumeric_keycodes(&conn);
            grab_alphanumeric(&conn, win_id, &alphanumeric_keycodes, true);

            conn.flush().map_err(|e| e.to_string())?;
            Ok(Self {
                conn,
                win_id,
                root,
                rect: None,
                shown: false,
                docked_in: None,
                dock_attempts: 0,
                space_keycode,
                space_pressed: false,
                alphanumeric_keycodes,
                alphanumeric_grabbed: true,
                alphanumeric_events: Vec::new(),
                focus_checked: None,
                waker: None,
            })
        }

        /// Grabs or ungrabs the alphanumeric set on this window's whole
        /// subtree -- a no-op if `enabled` already matches the current
        /// state. Ungrabbing doesn't retroactively release notes already
        /// held from earlier presses; the caller (`Track::wrapper_
        /// keyboard_held_notes`) is responsible for that, the same way
        /// `SlimphonicApp::release_all_held_keyboard_notes` covers the
        /// main window's own equivalent transitions.
        pub fn set_keys_to_daw(&mut self, enabled: bool) {
            if enabled == self.alphanumeric_grabbed {
                return;
            }
            grab_alphanumeric(
                &self.conn,
                self.win_id,
                &self.alphanumeric_keycodes,
                enabled,
            );
            let _ = self.conn.flush();
            self.alphanumeric_grabbed = enabled;
            if !enabled {
                self.alphanumeric_events.clear();
            }
        }

        pub fn window_id(&self) -> u64 {
            self.win_id as u64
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

        /// Moves/resizes the window and makes sure it's mapped. Cheap every
        /// frame: a no-op once the rect stops changing, so a wrapper drag
        /// (which moves only the wrapper while docked) sends nothing.
        /// Screen-absolute coordinates while floating, wrapper-relative
        /// once docked.
        pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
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
                // Keyboard focus to the plugin on show: a floating
                // override-redirect window gets no click-to-focus from the
                // window manager (JUCE plugins went unresponsive without
                // it), and a docked one opens when the user opens its
                // wrapper, to use it.
                let _ =
                    self.conn
                        .set_input_focus(InputFocus::PARENT, self.win_id, x11rb::CURRENT_TIME);
                gui_debug!(
                    "companion {:#x}: map at {target:?} ({})",
                    self.win_id,
                    if self.docked_in.is_some() {
                        "docked"
                    } else {
                        "floating"
                    }
                );
            }
            let _ = self.conn.flush();
            self.rect = Some(target);
            self.shown = true;
        }

        /// Finds the wrapper's X11 window by its WM_CLASS `wm_class`
        /// (`super::wrapper_app_id`) and reparents the companion into it.
        /// Retried each frame for a few frames; after that the GUI stays
        /// floating and the failure is logged. Returns whether docked.
        pub fn try_dock(&mut self, wm_class: &str) -> bool {
            if self.docked_in.is_some() {
                return true;
            }
            if self.dock_attempts >= MAX_DOCK_ATTEMPTS {
                return false;
            }
            self.dock_attempts += 1;
            let Some(wrapper) = self.find_window_by_class(wm_class) else {
                gui_debug!(
                    "companion {:#x}: no window with WM_CLASS {wm_class:?} (attempt {})",
                    self.win_id,
                    self.dock_attempts
                );
                if self.dock_attempts == MAX_DOCK_ATTEMPTS {
                    eprintln!(
                        "Slimphonic: plugin wrapper window {wm_class:?} not found; \
                         showing the plugin GUI as a floating window"
                    );
                }
                return false;
            };
            // A mapped window stays mapped across a reparent (the server
            // unmaps and remaps it); the next `sync_rect` places it in
            // wrapper-relative coordinates.
            let reparented = self
                .conn
                .reparent_window(self.win_id, wrapper, 0, 0)
                .map_err(|e| e.to_string())
                .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
            if let Err(e) = reparented {
                eprintln!(
                    "Slimphonic: docking the plugin GUI into {wrapper:#x} failed ({e}); \
                     retrying"
                );
                return false;
            }
            gui_debug!(
                "companion {:#x}: docked into {wrapper:#x} ({wm_class}) on attempt {}",
                self.win_id,
                self.dock_attempts
            );
            self.docked_in = Some(wrapper);
            self.rect = None;
            true
        }

        /// Not docked yet, with `try_dock` attempts left.
        pub fn docking(&self) -> bool {
            self.docked_in.is_none() && self.dock_attempts < MAX_DOCK_ATTEMPTS
        }

        /// The window with WM_CLASS class `class` among the root's
        /// descendants down to `MAX_CLIENT_DEPTH`, one pipelined round trip
        /// per level. Only windows without a WM_CLASS (window-manager
        /// frames) are descended into.
        fn find_window_by_class(&self, class: &str) -> Option<u32> {
            let mut level = vec![self.root];
            for _ in 0..MAX_CLIENT_DEPTH {
                let tree_cookies: Vec<_> = level.iter().map(|&w| self.conn.query_tree(w)).collect();
                let children: Vec<u32> = tree_cookies
                    .into_iter()
                    .filter_map(|cookie| cookie.ok()?.reply().ok())
                    .flat_map(|tree| tree.children)
                    .collect();
                let class_cookies: Vec<_> = children
                    .iter()
                    .map(|&w| {
                        self.conn.get_property(
                            false,
                            w,
                            AtomEnum::WM_CLASS,
                            AtomEnum::STRING,
                            0,
                            256,
                        )
                    })
                    .collect();
                let mut frames = Vec::new();
                for (&window, cookie) in children.iter().zip(class_cookies) {
                    match cookie.ok().and_then(|c| c.reply().ok()) {
                        Some(reply) if !reply.value.is_empty() => {
                            if super::wm_class_is(&reply.value, class) {
                                return Some(window);
                            }
                        }
                        _ => frames.push(window),
                    }
                }
                level = frames;
            }
            None
        }

        /// Unmaps without destroying, so a re-show is cheap. Only for the
        /// wrapper itself going away (closed, Generic tab, teardown).
        pub fn hide(&mut self) {
            // Already hidden and undocked: the Generic tab calls this
            // every frame.
            if !self.shown && self.docked_in.is_none() && self.dock_attempts == 0 {
                return;
            }
            gui_debug!("companion {:#x}: unmap (wrapper hidden)", self.win_id);
            let _ = self.conn.unmap_window(self.win_id);
            // Undocked while hidden: an effect wrapper's viewport closes on
            // hide, and destroying it would take the companion and the
            // plugin's own window down with it. The next show re-docks.
            if self.docked_in.take().is_some() {
                let _ = self.conn.reparent_window(self.win_id, self.root, 0, 0);
            }
            self.dock_attempts = 0;
            let _ = self.conn.flush();
            self.rect = None;
            self.shown = false;
        }

        /// Drains our window's X11 events: the grabbed Space key, plus
        /// whatever of the alphanumeric set is currently grabbed.
        pub fn pump(&mut self) {
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                match event {
                    Event::KeyPress(ev) => {
                        if Some(ev.detail) == self.space_keycode {
                            self.space_pressed = true;
                        } else if let Some((_, key)) = self
                            .alphanumeric_keycodes
                            .iter()
                            .find(|(kc, _)| *kc == ev.detail)
                        {
                            self.alphanumeric_events.push((*key, true));
                        }
                    }
                    Event::KeyRelease(ev) => {
                        if let Some((_, key)) = self
                            .alphanumeric_keycodes
                            .iter()
                            .find(|(kc, _)| *kc == ev.detail)
                        {
                            self.alphanumeric_events.push((*key, false));
                        }
                    }
                    _ => {}
                }
            }
        }

        /// Whether the grabbed Space key was pressed since last asked
        /// (cleared on read).
        pub fn take_space_pressed(&mut self) -> bool {
            std::mem::take(&mut self.space_pressed)
        }

        /// Alphanumeric (press, key) events seen since the last call
        /// (cleared on read) -- `true` for a press, `false` for a
        /// release. X11 doesn't flag auto-repeat the way egui's own
        /// `Event::Key::repeat` does, so a long-held key can retrigger
        /// a held note's on/off pair at the OS repeat rate rather than
        /// sustaining cleanly; a known, minor rough edge specific to
        /// this wrapper-focused path, not the main window's own
        /// (`computer_keyboard`'s egui-event path, which doesn't have
        /// it) -- not worth a new X11 extension (`XkbSetDetectable
        /// AutoRepeat`) just to close it.
        pub fn take_alphanumeric_events(&mut self) -> Vec<(egui::Key, bool)> {
            std::mem::take(&mut self.alphanumeric_events)
        }
    }

    impl Drop for EmbeddedPluginGui {
        fn drop(&mut self) {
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

    /// The four "exact modifier" grabs `XGrabKey` needs for a bare
    /// press to fire regardless of lock-key state (`NumLock`/
    /// `CapsLock` each add a modifier bit X11 must match exactly) while
    /// Shift/Ctrl/Alt combinations still reach the plugin untouched --
    /// the same reasoning the original Space grab already used, now
    /// shared with the alphanumeric grab below.
    fn bare_modifier_combos() -> [ModMask; 4] {
        [
            ModMask::from(0u16),
            ModMask::LOCK,
            ModMask::M2,
            ModMask::LOCK | ModMask::M2,
        ]
    }

    /// Grabs (`grab: true`) or releases (`grab: false`) every key in
    /// `keycodes` on `win_id`'s whole subtree, all four lock-key
    /// combinations each. Best-effort like every other call in this
    /// module -- a failed grab/ungrab just leaves that one key's
    /// routing as it was.
    fn grab_alphanumeric(
        conn: &RustConnection,
        win_id: u32,
        keycodes: &[(u8, egui::Key)],
        grab: bool,
    ) {
        for &(keycode, _) in keycodes {
            for extra in bare_modifier_combos() {
                if grab {
                    let _ = conn.grab_key(
                        false,
                        win_id,
                        extra,
                        keycode,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    );
                } else {
                    let _ = conn.ungrab_key(keycode, win_id, extra);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::EmbeddedPluginGui;

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::ViewportId;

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

#[cfg(not(target_os = "linux"))]
pub struct EmbeddedPluginGui;

#[cfg(not(target_os = "linux"))]
impl EmbeddedPluginGui {
    pub fn new() -> Result<Self, String> {
        Err("native plugin GUI embedding isn't implemented on this platform yet".to_string())
    }
    pub fn window_id(&self) -> u64 {
        0
    }
    pub fn has_input_focus(&mut self) -> bool {
        false
    }
    pub fn set_waker(&mut self, _ctx: &eframe::egui::Context) {}
    pub fn sync_rect(&mut self, _x: i32, _y: i32, _width: u32, _height: u32) {}
    pub fn hide(&mut self) {}
    pub fn try_dock(&mut self, _wm_class: &str) -> bool {
        false
    }
    pub fn docking(&self) -> bool {
        false
    }
    pub fn pump(&mut self) {}
    pub fn take_space_pressed(&mut self) -> bool {
        false
    }
    pub fn set_keys_to_daw(&mut self, _enabled: bool) {}
    pub fn take_alphanumeric_events(&mut self) -> Vec<(eframe::egui::Key, bool)> {
        Vec::new()
    }
}
