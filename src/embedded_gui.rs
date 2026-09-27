//! Embeds a hosted plugin's native GUI (CLAP's `clap.gui`, or VST3's
//! `IPlugView` via `X11EmbedWindowID` — both formats just get handed the
//! same X11 window id; this module has no format-specific knowledge at
//! all) into a borderless companion window on its own X11 connection.
//!
//! eframe doesn't expose a secondary viewport's raw window handle, so the
//! companion starts as an override-redirect top-level that tracks the
//! wrapper's reserved rect every frame, and `try_dock` then looks the
//! wrapper's own X11 window up (`_NET_CLIENT_LIST`, matched by our pid,
//! its title and its position) and reparents the companion into it. Docked,
//! the X server moves, stacks and hides the GUI with its wrapper, so it
//! stays visible while the wrapper is unfocused and doesn't lag or flicker
//! during a window drag. Floating stays the fallback (a window manager
//! without `_NET_CLIENT_LIST`, or `SLIMPHONIC_FLOATING_PLUGIN_GUI=1`).
//!
//! Windows: not implemented (the `win32` API would need `SetParent`);
//! gated out at compile time so the rest of the app stays buildable.

#[cfg(target_os = "linux")]
mod linux {
    use super::WindowCandidate;
    use eframe::egui;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode,
        InputFocus, ModMask, StackMode, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// About two seconds of frames: long enough for any window manager to
    /// list a freshly mapped wrapper, short enough that one that never
    /// does costs nothing afterwards.
    const MAX_DOCK_ATTEMPTS: u32 = 120;

    /// `SLIMPHONIC_FLOATING_PLUGIN_GUI=1` keeps the floating companion,
    /// for comparing the two where docking misbehaves.
    fn floating_forced() -> bool {
        std::env::var_os("SLIMPHONIC_FLOATING_PLUGIN_GUI").is_some_and(|v| v == "1")
    }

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
                dock_attempts: if floating_forced() {
                    MAX_DOCK_ATTEMPTS
                } else {
                    0
                },
                space_keycode,
                space_pressed: false,
                alphanumeric_keycodes,
                alphanumeric_grabbed: true,
                alphanumeric_events: Vec::new(),
                suppress_next_focus_steal: false,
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
        /// frame: a no-op once the rect stops changing. Screen-absolute
        /// coordinates while floating, wrapper-relative once docked.
        pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
            let width = width.max(1);
            let height = height.max(1);
            let target = (x, y, width, height);
            if self.shown && self.rect == Some(target) {
                return;
            }
            let just_shown = !self.shown;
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
            self.shown = true;
        }

        /// Whether the companion lives inside its wrapper's own X11 window
        /// (see the module doc comment).
        pub fn is_docked(&self) -> bool {
            self.docked_in.is_some()
        }

        /// Looks for the wrapper's X11 window (this process's managed
        /// window titled `title` whose content origin is nearest `origin`,
        /// physical screen pixels) and reparents the companion into it.
        /// Retried every frame until found or `MAX_DOCK_ATTEMPTS` is spent,
        /// since the window manager lists a new window a few frames after
        /// it maps. Returns whether docked.
        pub fn try_dock(&mut self, title: &str, origin: (i32, i32)) -> bool {
            if self.docked_in.is_some() {
                return true;
            }
            if self.dock_attempts >= MAX_DOCK_ATTEMPTS {
                return false;
            }
            self.dock_attempts += 1;
            let Some(wrapper) = self.find_wrapper_window(title, origin) else {
                return false;
            };
            // A mapped window stays mapped across a reparent (the server
            // unmaps and remaps it); the next `sync_rect` places it in
            // wrapper-relative coordinates.
            let _ = self.conn.reparent_window(self.win_id, wrapper, 0, 0);
            let _ = self.conn.flush();
            self.docked_in = Some(wrapper);
            self.rect = None;
            true
        }

        fn find_wrapper_window(&self, title: &str, origin: (i32, i32)) -> Option<u32> {
            let atom = |name: &[u8]| -> Option<u32> {
                Some(self.conn.intern_atom(false, name).ok()?.reply().ok()?.atom)
            };
            let client_list = atom(b"_NET_CLIENT_LIST")?;
            let pid_atom = atom(b"_NET_WM_PID")?;
            let name_atom = atom(b"_NET_WM_NAME")?;
            let utf8 = atom(b"UTF8_STRING")?;
            let clients: Vec<u32> = self
                .conn
                .get_property(false, self.root, client_list, AtomEnum::WINDOW, 0, 4096)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .collect();
            // Every pid request goes out before the first reply is awaited:
            // one round trip, not one per client.
            let pid_cookies: Vec<_> = clients
                .iter()
                .map(|&w| {
                    self.conn
                        .get_property(false, w, pid_atom, AtomEnum::CARDINAL, 0, 1)
                })
                .collect();
            let our_pid = std::process::id();
            let ours: Vec<u32> = clients
                .iter()
                .zip(pid_cookies)
                .filter_map(|(&w, cookie)| {
                    let pid = cookie.ok()?.reply().ok()?.value32()?.next()?;
                    (pid == our_pid).then_some(w)
                })
                .collect();
            let candidates: Vec<WindowCandidate> = ours
                .iter()
                .filter_map(|&w| {
                    let name = self
                        .conn
                        .get_property(false, w, name_atom, utf8, 0, 1024)
                        .ok()?
                        .reply()
                        .ok()?
                        .value;
                    let pos = self
                        .conn
                        .translate_coordinates(w, self.root, 0, 0)
                        .ok()?
                        .reply()
                        .ok()?;
                    Some(WindowCandidate {
                        window: w,
                        title: String::from_utf8_lossy(&name).into_owned(),
                        origin: (i32::from(pos.dst_x), i32::from(pos.dst_y)),
                    })
                })
                .collect();
            super::pick_wrapper_window(&candidates, title, origin)
        }

        /// Unmaps without destroying, so a re-show is cheap. The next show
        /// steals focus back.
        pub fn hide(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            // Undocked while hidden: an effect wrapper's viewport closes on
            // hide, and destroying it would take the companion and the
            // plugin's own window down with it. The next show re-docks.
            if self.docked_in.take().is_some() {
                let _ = self.conn.reparent_window(self.win_id, self.root, 0, 0);
                self.dock_attempts = 0;
            }
            let _ = self.conn.flush();
            self.rect = None;
            self.shown = false;
            self.suppress_next_focus_steal = false;
        }

        /// Same as `hide`, but the next show won't steal focus — for the
        /// transient "app lost focus" unmap.
        pub fn hide_for_focus_loss(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            let _ = self.conn.flush();
            self.rect = None;
            self.shown = false;
            self.suppress_next_focus_steal = true;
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

/// One of this process's top-level windows, as `try_dock` sees it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct WindowCandidate {
    window: u32,
    title: String,
    /// Content origin, physical screen pixels.
    origin: (i32, i32),
}

/// The wrapper among this process's windows: the exact title and, of
/// several (two tracks with one name and plugin), the one nearest the
/// wrapper's own origin. A title match elsewhere on screen is rejected:
/// docking into the wrong window is worse than staying afloat.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn pick_wrapper_window(
    candidates: &[WindowCandidate],
    title: &str,
    origin: (i32, i32),
) -> Option<u32> {
    const MAX_ORIGIN_DISTANCE: i32 = 8;
    candidates
        .iter()
        .filter(|c| c.title == title)
        .map(|c| {
            let distance = (c.origin.0 - origin.0).abs() + (c.origin.1 - origin.1).abs();
            (distance, c.window)
        })
        .filter(|&(distance, _)| distance <= MAX_ORIGIN_DISTANCE)
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, window)| window)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(window: u32, title: &str, origin: (i32, i32)) -> WindowCandidate {
        WindowCandidate {
            window,
            title: title.to_string(),
            origin,
        }
    }

    #[test]
    fn docks_into_the_window_with_the_wrappers_title() {
        let windows = [
            candidate(1, "Slimphonic", (100, 100)),
            candidate(2, "Synth — Vital", (100, 100)),
        ];
        assert_eq!(
            pick_wrapper_window(&windows, "Synth — Vital", (100, 100)),
            Some(2)
        );
    }

    #[test]
    fn two_wrappers_with_one_title_resolve_by_position() {
        let windows = [
            candidate(1, "Synth — Vital", (300, 200)),
            candidate(2, "Synth — Vital", (324, 224)),
        ];
        assert_eq!(
            pick_wrapper_window(&windows, "Synth — Vital", (325, 223)),
            Some(2)
        );
        assert_eq!(
            pick_wrapper_window(&windows, "Synth — Vital", (300, 200)),
            Some(1)
        );
    }

    #[test]
    fn no_match_stays_floating() {
        let windows = [candidate(1, "Synth — Vital", (300, 200))];
        assert_eq!(
            pick_wrapper_window(&windows, "Lead — Vital", (300, 200)),
            None
        );
        assert_eq!(
            pick_wrapper_window(&windows, "Synth — Vital", (900, 600)),
            None
        );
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
    pub fn has_input_focus(&self) -> bool {
        false
    }
    pub fn sync_rect(&mut self, _x: i32, _y: i32, _width: u32, _height: u32) {}
    pub fn hide(&mut self) {}
    pub fn hide_for_focus_loss(&mut self) {}
    pub fn is_docked(&self) -> bool {
        false
    }
    pub fn try_dock(&mut self, _title: &str, _origin: (i32, i32)) -> bool {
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
