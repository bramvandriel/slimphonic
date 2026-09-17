//! Embeds a CLAP plugin's own native GUI (via `clap.gui`'s `x11` embedding
//! API — see `clap_host.rs`'s `ClapInstrument::gui_*`, and
//! `tools/clap_gui_probe` for where the technique was first proven) into a
//! borderless companion window that tracks the instrument editor wrapper
//! viewport's reserved content rect every frame.
//!
//! Why a companion window rather than a true child of the wrapper's own
//! OS window: eframe/egui-winit's raw window handle for a *secondary*
//! viewport (as opposed to the root window) isn't part of either crate's
//! public API — only `eframe::Frame::window_handle()` is, and `Frame`
//! isn't reachable inside a `show_viewport_immediate` closure. Rather than
//! depend on eframe internals that could change under us, this creates
//! its own independent, undecorated (override-redirect) X11 window on its
//! own connection, and repositions/resizes it every frame to sit exactly
//! under the wrapper's reserved rect — visually indistinguishable from a
//! true child window without needing eframe to expose one.
//!
//! Windows: not implemented — `clap.gui`'s `win32` API would need the
//! equivalent technique via `SetParent`/`SetWindowPos` on an `HWND`
//! instead of X11 calls. Gated out entirely at compile time (see
//! Cargo.toml's `x11rb` dependency) rather than half-implemented, so the
//! rest of the app stays buildable on a future Windows port — nothing
//! outside `ui/effects_ui.rs` needs to know embedding exists at all, let
//! alone how.

#[cfg(target_os = "linux")]
mod linux {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, InputFocus,
        ModMask, StackMode, WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// The X11 keysym for the space bar (same numeric value as ASCII
    /// `' '`, per the X11 keysym table) — used to find which keycode on
    /// this connection's own keyboard mapping actually produces it, so
    /// `new` can grab the right physical key regardless of layout.
    const XK_SPACE: u32 = 0x0020;

    pub struct EmbeddedPluginGui {
        conn: RustConnection,
        win_id: u32,
        /// Last position/size actually applied (screen-absolute, physical
        /// pixels) — lets `sync_rect` skip the X round-trip on a frame
        /// where nothing moved, which is most of them.
        rect: Option<(i32, i32, u32, u32)>,
        /// This connection's own keycode for the space bar, if it could
        /// be looked up — see `new`'s own doc comment for why a real
        /// plugin GUI's Space key can never be trusted to reach the main
        /// transport on its own. `None` on some exotic layout or if the
        /// query itself failed, in which case the grab below is simply
        /// skipped rather than erroring out — that one machine just
        /// keeps the old behavior (Space goes to the plugin) instead of
        /// this fix applying.
        space_keycode: Option<u8>,
        /// Set by `pump()` when a `KeyPress` for the grabbed Space key
        /// arrives — see `take_space_pressed`.
        space_pressed: bool,
        /// Set by `hide_for_focus_loss` (never by the plain `hide`) —
        /// tells the *next* `sync_rect` call not to steal X11 input
        /// focus back onto this window even though `rect` being `None`
        /// would otherwise look exactly like a fresh embed. Without
        /// this, `hide_for_focus_loss`'s own reshow re-triggers
        /// `sync_rect`'s focus-steal (added for a real, different bug —
        /// see `sync_rect`'s own doc comment), which itself causes the
        /// wrapper window to read as unfocused again next frame,
        /// re-triggering `hide_for_focus_loss` — a self-sustaining
        /// hide/refocus-steal/lose-focus loop, observed live as a
        /// near-constant flicker between the plugin's own GUI and a
        /// plain black wrapper. Consumed (reset to `false`) the moment
        /// `sync_rect` reads it, so it only suppresses the one reshow
        /// immediately following a focus-loss hide, not any later one.
        suppress_next_focus_steal: bool,
    }

    impl EmbeddedPluginGui {
        /// Creates the (initially unmapped, 1x1) companion window on its
        /// own X11 connection. Actual placement happens on the first
        /// `sync_rect` call.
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
                // override_redirect: the window manager should leave this
                // window alone entirely (no decorations, no repositioning,
                // no taskbar/alt-tab entry) — we drive its position/size
                // ourselves every frame to track the wrapper viewport.
                &CreateWindowAux::new()
                    .background_pixel(black_pixel)
                    .override_redirect(1)
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            )
            .map_err(|e| e.to_string())?;

            // Grab the space bar on this window, unconditionally, right
            // away — not something toggled per-instrument or per-tab.
            // Once a plugin's own reparented GUI has real X11 keyboard
            // focus (see `sync_rect`'s `set_input_focus`), a Space press
            // goes straight to it over raw X11, never through egui/
            // winit's own event loop at all — no amount of checking
            // `ctx.wants_keyboard_input()` on the *wrapper* viewport (see
            // `ui/effects_ui.rs`'s own Space handling) can ever see it.
            // Reported directly: "In all instances where an instrument
            // is open (TriadicSynth, Vital, etc.), make sure that pressing
            // spacebar is always passed through to the main window ...
            // starting and stopping the song" — a plugin's own GUI
            // toolkit is free to bind Space to whatever it wants
            // internally (a preset browser's own preview, say), and
            // there's no way to ask it not to.
            //
            // `XGrabKey` on *this* window intercepts a matching KeyPress
            // for the whole X11 subtree rooted here — including the
            // plugin's own child window nested inside it — and reports
            // it to us instead (`owner_events: false`), before the
            // plugin's own toolkit ever sees it. Four separate grabs,
            // not one with `modifiers: 0`: X11 requires an *exact*
            // modifier-mask match, and NumLock/CapsLock (conventionally
            // `Mod2`/`Lock`) show up as extra bits in that mask whenever
            // either happens to be on — a single `modifiers: 0` grab
            // would silently stop matching the instant either is
            // engaged. Deliberately *not* `ModMask::ANY`: that would
            // also steal Shift/Ctrl/Alt+Space, which a plugin's own GUI
            // may have a legitimate use for (typing a literal space into
            // a preset-name field, say) — only a bare, unmodified Space
            // press is meant to always reach the transport.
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

        /// Whether this companion window (or, more usually, one of the
        /// plugin's own reparented descendants inside it — X11 input
        /// focus normally lands on whichever window actually asked for
        /// it, not the top of the subtree) currently has real X11
        /// keyboard input focus.
        ///
        /// Reported directly: clicking *inside* a plugin's own embedded
        /// GUI for the first time made the whole wrapper flicker/go
        /// black. Root cause: `sync_rect`'s own `set_input_focus` (or
        /// the plugin's own toolkit, once its content has focus) moves
        /// real X11 focus onto this window's own subtree — a
        /// *different* top-level X11 window from both the main app
        /// window and this wrapper's own viewport — so `ui/effects_
        /// ui.rs`'s own `own_app_focused` check had no way to tell
        /// "the user is actively using the plugin's own GUI right now"
        /// apart from "the user switched to a completely different
        /// app," and unmapped this window in both cases. This is the
        /// missing signal that distinguishes them.
        ///
        /// Walks up the ancestor chain from whichever window the X
        /// server reports as focused, bounded to a shallow depth (a
        /// corrupted/cyclic tree should never hang this, just report
        /// "not ours" instead) — cheap enough to call every frame this
        /// panel is shown (a couple of round trips on the same
        /// dedicated connection this whole type already owns), same
        /// spirit as `sync_rect`'s own "a few X11 calls per frame is
        /// fine, thousands would not be" reasoning.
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

        /// Moves/resizes/raises the companion window to `(x, y, width,
        /// height)` — screen-absolute, physical pixels — and makes sure
        /// it's mapped. Cheap to call every frame: a no-op once the rect
        /// stops changing.
        pub fn sync_rect(&mut self, x: i32, y: i32, width: u32, height: u32) {
            let width = width.max(1);
            let height = height.max(1);
            let target = (x, y, width, height);
            if self.rect == Some(target) {
                return;
            }
            // `rect` is only ever `None` right after `new()` (a fresh
            // embed), `hide()` (unmapped), or `hide_for_focus_loss()`
            // (also unmapped) — i.e. exactly the "this window just went
            // from not-shown to shown" transition, not every ordinary
            // per-frame resync.
            let just_shown = self.rect.is_none();
            // `stack_mode(ABOVE)` and `map_window` only on a genuine
            // show, not every ordinary per-frame resync — reported
            // directly: dragging the wrapper window by its titlebar
            // made the embedded synth GUI flicker/go black for the
            // whole drag. Root cause: a drag changes `(x, y)` every
            // single frame (that's what dragging *is*), so unconditionally
            // reissuing "raise to top of the stack" on every one of
            // those frames fights the window manager's own move
            // handling for the entire drag — two separate things both
            // trying to assert this window's stacking position at up
            // to 60Hz. Neither call is actually needed on an ordinary
            // resync: `override_redirect` windows already float above
            // the WM's normal stack by X11's own definition (raising
            // was only ever needed once, right after becoming visible,
            // not to *stay* on top), and `map_window` on an
            // already-mapped window is specified as a no-op, so
            // skipping it here doesn't change anything except how much
            // X11 protocol traffic gets sent during a drag.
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
                // Being `override_redirect` (so the window manager
                // leaves it alone entirely — see `new()`'s own doc
                // comment) also means it never gets the WM's normal
                // click-to-focus: nothing hands it input focus just
                // because it became visible or got clicked. Without an
                // explicit wake here, keyboard input (and anything a
                // JUCE-toolkit plugin like Vital gates behind having
                // focus) can silently go nowhere right after a
                // hide/show cycle — this is what "Vital's GUI sometimes
                // becomes non-responsive" actually was. Skipped when
                // `suppress_next_focus_steal` is set — see that field's
                // own doc comment for the flicker loop this would
                // otherwise sustain right after a focus-loss hide.
                let _ =
                    self.conn
                        .set_input_focus(InputFocus::PARENT, self.win_id, x11rb::CURRENT_TIME);
            }
            self.suppress_next_focus_steal = false;
            let _ = self.conn.flush();
            self.rect = Some(target);
        }

        /// Unmaps the companion window without destroying it — used when
        /// switching away from the Native tab so the plugin's GUI resources
        /// stay alive (cheap to show again) but nothing is drawn on screen.
        /// The *next* reshow still steals focus back (`sync_rect`'s own
        /// doc comment) — the right behavior for this heavier, user-
        /// initiated hide, unlike `hide_for_focus_loss` below.
        pub fn hide(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            let _ = self.conn.flush();
            self.rect = None;
            self.suppress_next_focus_steal = false;
        }

        /// Same as `hide`, except the *next* `sync_rect` call won't steal
        /// X11 input focus back onto this window when it reshows — for
        /// the transient, expected-to-reverse-instantly "this app lost
        /// OS focus entirely" unmap (`ui/effects_ui.rs`'s own `own_app_
        /// focused` check), not the heavier tab-switch/editor-close
        /// `hide` above. See `suppress_next_focus_steal`'s own doc
        /// comment for the self-sustaining flicker loop this avoids.
        pub fn hide_for_focus_loss(&mut self) {
            let _ = self.conn.unmap_window(self.win_id);
            let _ = self.conn.flush();
            self.rect = None;
            self.suppress_next_focus_steal = true;
        }

        /// Drains any pending X11 events for our own window. The embedded
        /// plugin manages its own reparented child window fully
        /// independently once shown, so there's nothing else to act on
        /// here besides the grabbed Space key (see `new`'s own doc
        /// comment) — this also keeps the connection's incoming event
        /// buffer from growing unbounded either way.
        pub fn pump(&mut self) {
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                if let Event::KeyPress(ev) = event {
                    if Some(ev.detail) == self.space_keycode {
                        self.space_pressed = true;
                    }
                }
            }
        }

        /// Whether the grabbed Space key (see `new`'s own doc comment)
        /// was pressed since this was last checked — cleared as a side
        /// effect of reading it, same "swap and report once" shape as
        /// `audio::AudioEngine::take_loop_wrapped`. Polled once per frame
        /// by `SlimphonyApp::draw_instrument_windows`/`draw_effect_
        /// windows` and folded into the same `space_toggled` path a
        /// wrapper viewport's own (non-embedded) Space check already
        /// feeds.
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

    /// Looks up which keycode this connection's own keyboard mapping
    /// assigns to the space bar (`XK_SPACE`) — needed because `XGrabKey`
    /// (see `new`'s own doc comment) takes a keycode, not a keysym, and
    /// that mapping is per-connection/layout, never assumed to be a
    /// fixed number.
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
