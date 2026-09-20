//! Embeds a hosted plugin's native GUI (CLAP's `clap.gui`, or VST3's
//! `IPlugView` via `X11EmbedWindowID` — both formats just get handed the
//! same X11 window id; this module has no format-specific knowledge at
//! all) into a borderless companion window that tracks the wrapper
//! viewport's reserved rect every frame. A true child window isn't
//! possible: eframe doesn't expose a secondary viewport's raw window
//! handle, so this owns an independent override-redirect X11 window on
//! its own connection and repositions it each frame instead.
//!
//! Windows: not implemented (the `win32` API would need `SetParent`);
//! gated out at compile time so the rest of the app stays buildable.

#[cfg(target_os = "linux")]
mod linux {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, InputFocus,
        ModMask, StackMode, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// X11 keysym for the space bar, used to find its keycode in this
    /// connection's mapping.
    const XK_SPACE: u32 = 0x0020;

    pub struct EmbeddedPluginGui {
        conn: RustConnection,
        win_id: u32,
        /// Last applied rect (screen-absolute, physical pixels); `sync_rect`
        /// skips the round trip when unchanged.
        rect: Option<(i32, i32, u32, u32)>,
        /// This connection's keycode for Space, if found (else the grab is
        /// skipped).
        space_keycode: Option<u8>,
        /// Set by `pump()` on a grabbed Space press; see `take_space_pressed`.
        space_pressed: bool,
        /// Set by `hide_for_focus_loss`: the next `sync_rect` must not steal
        /// focus back. Without this the reshow's focus-steal made the
        /// wrapper read as unfocused again, which hid it again — a
        /// self-sustaining flicker loop.
        suppress_next_focus_steal: bool,
    }

    impl EmbeddedPluginGui {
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

            // Grab a bare Space press on this window's whole subtree so it
            // reaches the transport instead of the plugin's own toolkit
            // (which receives keys over raw X11, never through egui). Four
            // grabs because X11 needs an exact modifier match and NumLock/
            // CapsLock add bits; not `ModMask::ANY`, so Shift/Ctrl/Alt+Space
            // still reach the plugin.
            let space_keycode = space_keycode(&conn).ok().flatten();
            if let Some(keycode) = space_keycode {
                for extra in [
                    ModMask::from(0u16),
                    ModMask::LOCK,
                    ModMask::M2,
                    ModMask::LOCK | ModMask::M2,
                ] {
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

            conn.flush().map_err(|e| e.to_string())?;
            Ok(Self {
                conn,
                win_id,
                rect: None,
                space_keycode,
                space_pressed: false,
                suppress_next_focus_steal: false,
            })
        }

        pub fn window_id(&self) -> u64 {
            self.win_id as u64
        }

        /// Whether real X11 keyboard focus is inside this window's subtree
        /// (usually on the plugin's reparented child). Distinguishes "the
        /// user is using the plugin GUI" from "the user switched to another
        /// app", which otherwise both read as the wrapper losing focus and
        /// unmapped this window. Walks up a bounded ancestor chain.
        pub fn has_input_focus(&self) -> bool {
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
        /// frame: a no-op once the rect stops changing.
        pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
            let width = width.max(1);
            let height = height.max(1);
            let target = (x, y, width, height);
            if self.rect == Some(target) {
                return;
            }
            // `rect` is `None` only right after a show transition.
            let just_shown = self.rect.is_none();
            // Raise and map only on a genuine show: doing it every frame
            // fought the window manager during a titlebar drag (the GUI
            // flickered black), and an override-redirect window already
            // floats above the normal stack.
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
            }
            if just_shown && !self.suppress_next_focus_steal {
                // No window-manager click-to-focus for an override-redirect
                // window, so wake keyboard focus explicitly on show (JUCE
                // plugins went unresponsive without it) — unless a focus-loss
                // hide just happened (see `suppress_next_focus_steal`).
                let _ =
                    self.conn
                        .set_input_focus(InputFocus::PARENT, self.win_id, x11rb::CURRENT_TIME);
            }
            self.suppress_next_focus_steal = false;
            let _ = self.conn.flush();
            self.rect = Some(target);
        }

        /// Unmaps without destroying, so a re-show is cheap. The next show
        /// steals focus back.
        pub fn hide(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            let _ = self.conn.flush();
            self.rect = None;
            self.suppress_next_focus_steal = false;
        }

        /// Same as `hide`, but the next show won't steal focus — for the
        /// transient "app lost focus" unmap.
        pub fn hide_for_focus_loss(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            let _ = self.conn.flush();
            self.rect = None;
            self.suppress_next_focus_steal = true;
        }

        /// Drains our window's X11 events; only the grabbed Space key matters.
        pub fn pump(&mut self) {
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                if let Event::KeyPress(ev) = event {
                    if Some(ev.detail) == self.space_keycode {
                        self.space_pressed = true;
                    }
                }
            }
        }

        /// Whether the grabbed Space key was pressed since last asked
        /// (cleared on read).
        pub fn take_space_pressed(&mut self) -> bool {
            std::mem::take(&mut self.space_pressed)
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
}

#[cfg(target_os = "linux")]
pub use linux::EmbeddedPluginGui;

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
    pub fn has_input_focus(&self) -> bool {
        false
    }
    pub fn sync_rect(&mut self, _x: i32, _y: i32, _width: u32, _height: u32) {}
    pub fn hide(&mut self) {}
    pub fn hide_for_focus_loss(&mut self) {}
    pub fn pump(&mut self) {}
    pub fn take_space_pressed(&mut self) -> bool {
        false
    }
}
