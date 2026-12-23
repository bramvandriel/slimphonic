//! `ClapGui`, the `clap.gui` embedding state.

use super::*;
use crate::platform::os::Os;

/// The window API `clap.gui` is asked for on `os`.
pub(super) fn window_api(os: Os) -> *const c_char {
    let name = match os {
        Os::Linux => CLAP_WINDOW_API_X11,
        Os::Windows => CLAP_WINDOW_API_WIN32,
        Os::MacOs => CLAP_WINDOW_API_COCOA,
    };
    name.as_ptr() as *const c_char
}

/// `clap.gui`/`clap.timer-support` embedding state, shared by effects
/// and instruments (the extension has no notion of either). Holds only
/// GUI-specific state; the owner passes its own `plugin_ptr`/host state
/// in.
pub(super) struct ClapGui {
    gui_ext: Option<*const ClapPluginGui>,
    pub(super) timer_ext: Option<*const ClapPluginTimerSupport>,
    /// `create()` was called without a matching `destroy()` yet.
    pub(super) created: bool,
    /// Size reported right after `create()`, so `create` is cheap to call
    /// every frame.
    native_size: Option<(u32, u32)>,
    /// Don't call `set_size`: `can_resize` said no at create, or `set_size`
    /// returned `false` once (Vital logs a warning on every call while
    /// non-resizable). Set on create, reset on destroy.
    resize_confirmed_unsupported: bool,
    /// The plugin declined `set_scale` but can resize, so `create` asked for
    /// its natural size times the scale instead.
    scale_fallback_applied: bool,
    /// The last size *requested*: an identical request skips the call
    /// (calling `set_size` 60x/s into a JUCE plugin contributed to audio
    /// stutter). Reset on create/destroy.
    last_size: Option<(u32, u32)>,
    /// The size actually applied last time (post-`adjust_size`), returned
    /// on a repeated identical request.
    last_applied_size: Option<(u32, u32)>,
    /// The plugin was last told `show` (by `embed` or `show`), not `hide`:
    /// the wrapper calls `show` every frame, the plugin hears it once.
    visible: bool,
    /// Created as the plugin's own floating window (`open_floating`), not
    /// for embedding.
    floating: bool,
}

impl ClapGui {
    /// Looks up the GUI extensions once, right after activation.
    pub(super) unsafe fn lookup(plugin_ptr: *const ClapPlugin) -> Self {
        let plugin = &*plugin_ptr;
        let gui_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_GUI.as_ptr() as *const c_char)
                as *const ClapPluginGui;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let timer_ext = {
            let ptr = (plugin.get_extension)(
                plugin_ptr,
                CLAP_EXT_TIMER_SUPPORT.as_ptr() as *const c_char,
            ) as *const ClapPluginTimerSupport;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        Self {
            gui_ext,
            timer_ext,
            created: false,
            native_size: None,
            resize_confirmed_unsupported: false,
            scale_fallback_applied: false,
            last_size: None,
            last_applied_size: None,
            visible: false,
            floating: false,
        }
    }

    /// Whether the plugin can embed via this system's window API. `[main-thread]`.
    pub(super) fn supported(&self, plugin_ptr: *const ClapPlugin) -> bool {
        self.api_supported(plugin_ptr, false)
    }

    /// `is_api_supported(window_api, is_floating)`. `[main-thread]`.
    pub(super) fn api_supported(&self, plugin_ptr: *const ClapPlugin, is_floating: bool) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        unsafe {
            let gui = &*gui_ext;
            (gui.is_api_supported)(plugin_ptr, window_api(Os::CURRENT), is_floating)
        }
    }

    /// Whether the GUI was created as the plugin's own floating window.
    pub(super) fn is_floating(&self) -> bool {
        self.created && self.floating
    }

    /// Creates the GUI as the plugin's own floating window (`create(window_api,
    /// true)`), titled `title`, and shows it; `true` once it is created.
    /// The plugin's window is its own: no size is negotiated, and no
    /// `set_transient` (winit's X11 handle of the wrapper isn't ours to
    /// lend). `[main-thread]`.
    pub(super) fn open_floating(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        pixels_per_point: f32,
        title: &str,
    ) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        if self.created && !self.floating {
            return false;
        }
        unsafe {
            let gui = &*gui_ext;
            if !self.created {
                if !(gui.create)(plugin_ptr, window_api(Os::CURRENT), true) {
                    return false;
                }
                self.created = true;
                self.floating = true;
                let _ = (gui.set_scale)(plugin_ptr, f64::from(pixels_per_point));
                let title = CString::new(title.replace('\0', "")).unwrap_or_default();
                (gui.suggest_title)(plugin_ptr, title.as_ptr());
            }
        }
        self.show(plugin_ptr);
        true
    }

    /// The plugin closed its own window (`clap_host_gui.closed`), so it is
    /// no longer shown; a later `show` reopens it.
    pub(super) fn closed_by_plugin(&mut self) {
        self.visible = false;
    }

    /// Creates the GUI and returns its size in physical pixels; must
    /// precede `embed`. `[main-thread]`.
    pub(super) fn create(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        pixels_per_point: f32,
    ) -> Option<(u32, u32)> {
        if self.created {
            return self.native_size;
        }
        let gui_ext = self.gui_ext?;
        unsafe {
            let gui = &*gui_ext;
            if !(gui.create)(plugin_ptr, window_api(Os::CURRENT), false) {
                return None;
            }
            self.created = true;
            self.floating = false;
            // Advisory on X11 (sizes stay physical pixels): a plugin that
            // declines still draws, at 1x, unless it can resize (below).
            let scale_accepted = (gui.set_scale)(plugin_ptr, f64::from(pixels_per_point));
            self.scale_fallback_applied = false;
            // The spec allows `set_size` on a resizable GUI only; Odin 2
            // (clap-helpers' strict checking) terminates the process
            // otherwise.
            self.resize_confirmed_unsupported = !(gui.can_resize)(plugin_ptr);
            self.last_size = None;
            self.last_applied_size = None;
            let mut width = 0u32;
            let mut height = 0u32;
            if !(gui.get_size)(plugin_ptr, &mut width, &mut height) {
                // Undone, so the next open tries again instead of reading the cached `None`.
                (gui.destroy)(plugin_ptr);
                self.created = false;
                return None;
            }
            let mut size = (width.max(1), height.max(1));
            self.native_size = Some(size);
            // A plugin that ignores the scale but lets the host resize it is
            // asked for its natural size times the scale, through the same
            // `set_size` rule as any resize (never sent to a fixed GUI).
            if !scale_accepted
                && !self.resize_confirmed_unsupported
                && (pixels_per_point - 1.0).abs() > 1e-3
            {
                let want = (
                    (size.0 as f32 * pixels_per_point).round() as u32,
                    (size.1 as f32 * pixels_per_point).round() as u32,
                );
                if let Some(applied) = self.set_size(plugin_ptr, want.0, want.1) {
                    if applied != size {
                        self.scale_fallback_applied = true;
                        let (mut w, mut h) = (0u32, 0u32);
                        let read = (gui.get_size)(plugin_ptr, &mut w, &mut h) && w > 0 && h > 0;
                        size = if read { (w, h) } else { applied };
                        self.native_size = Some(size);
                        self.last_size = None;
                        self.last_applied_size = None;
                    }
                }
            }
            Some(size)
        }
    }

    /// Reparents into our container window and shows. `[main-thread]`.
    pub(super) fn embed(&mut self, plugin_ptr: *const ClapPlugin, window_id: u64) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        if !self.created {
            return false;
        }
        let window = ClapWindow {
            api: window_api(Os::CURRENT),
            handle: window_id,
        };
        // Embedded once `set_parent` succeeds; `show`'s answer is ignored.
        // Odin 2 answers false and shows anyway; treating that as a failure
        // dropped our window, which destroyed the plugin's inside it, and
        // every retry then failed on the plugin's dead window.
        let embedded = unsafe {
            let gui = &*gui_ext;
            let parented = (gui.set_parent)(plugin_ptr, &window);
            if parented {
                let _ = (gui.show)(plugin_ptr);
            }
            parented
        };
        self.visible = embedded;
        embedded
    }

    /// For a GUI the host can't resize: the size it reports now, when it
    /// differs from the one recorded (which is then updated). DPF plugins
    /// (AIDA-X) apply `set_scale` only some time after `set_parent`:
    /// `get_size` reports the unscaled 940x378 at create, 0x0 just after
    /// parenting, then the 1410x567 their window really is, with no
    /// `request_resize` at any point. A resizable GUI is sized by the host
    /// (`set_size`) and isn't second-guessed. `[main-thread]`.
    pub(super) fn refresh_size(&mut self, plugin_ptr: *const ClapPlugin) -> Option<(u32, u32)> {
        let gui_ext = self.gui_ext?;
        if !self.created || !self.visible || !self.resize_confirmed_unsupported {
            return None;
        }
        let (mut width, mut height) = (0u32, 0u32);
        if !unsafe { ((*gui_ext).get_size)(plugin_ptr, &mut width, &mut height) } {
            return None;
        }
        if width == 0 || height == 0 || self.native_size == Some((width, height)) {
            return None;
        }
        self.native_size = Some((width, height));
        Some((width, height))
    }

    /// Re-shows a hidden GUI; idempotent, no-op if never created.
    pub(super) fn show(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created || self.visible {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.show)(plugin_ptr);
            }
        }
        self.visible = true;
    }

    /// Hides without releasing resources: reopening is a cheap `show`. A
    /// fast destroy+create cycle crashed Vital's EGL surface setup.
    pub(super) fn hide(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created || !self.visible {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.hide)(plugin_ptr);
            }
        }
        self.visible = false;
    }

    /// Tells the plugin its container size changed; returns the size
    /// actually applied (see `adjust_size` below).
    pub(super) fn set_size(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        if self.resize_confirmed_unsupported {
            return None;
        }
        // Same request as last time: skip the call (see `last_size`).
        if self.last_size == Some((width, height)) {
            return self.last_applied_size;
        }
        // Already that size (the first open sizes the wrapper from
        // `get_size`): nothing to ask. OB-Xf answers `adjust_size` with its
        // next zoom step even for its own current size, and grew past the
        // window it had been given.
        let current = self.last_applied_size.or(self.native_size);
        if current == Some((width, height)) {
            return current;
        }
        let gui_ext = self.gui_ext?;
        // The spec requires `adjust_size()` first and `set_size()` with
        // exactly that result; skipping it made size-constrained plugins
        // (Surge XT) silently apply a different size while our window kept
        // the requested one — a resize fight every frame.
        let (adjusted_w, adjusted_h) = self
            .adjust_size(plugin_ptr, width, height)
            .unwrap_or((width, height));
        // `adjust_size` must fit inside the request; OB-Xf answers with a
        // larger zoom step (1326x1026 -> 2432x1218), which would overflow the
        // window and get cropped. Keep the current size instead.
        if adjusted_w > width || adjusted_h > height {
            self.last_size = Some((width, height));
            self.last_applied_size = current;
            return current;
        }
        let ok = unsafe {
            let gui = &*gui_ext;
            (gui.set_size)(plugin_ptr, adjusted_w, adjusted_h)
        };
        if ok {
            self.last_size = Some((width, height));
            self.last_applied_size = Some((adjusted_w, adjusted_h));
            Some((adjusted_w, adjusted_h))
        } else {
            self.resize_confirmed_unsupported = true;
            None
        }
    }

    /// Whether `create` sized the GUI by the scale because the plugin
    /// declined `set_scale`.
    pub(super) fn scale_fallback_applied(&self) -> bool {
        self.scale_fallback_applied
    }

    /// Whether the plugin lets the host resize its GUI (`can_resize`).
    pub(super) fn can_resize(&self, plugin_ptr: *const ClapPlugin) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        self.created && unsafe { ((*gui_ext).can_resize)(plugin_ptr) }
    }

    /// What the plugin would make of a `width` x `height` container
    /// (`adjust_size`); `None` if it has no GUI or refuses to answer.
    pub(super) fn adjust_size(
        &self,
        plugin_ptr: *const ClapPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        let gui_ext = self.gui_ext?;
        let (mut w, mut h) = (width, height);
        unsafe { ((*gui_ext).adjust_size)(plugin_ptr, &mut w, &mut h) }.then_some((w, h))
    }

    /// Frees the GUI resources; safe if never created. The caller clears
    /// the pending resize afterwards.
    pub(super) fn destroy(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                (gui.destroy)(plugin_ptr);
            }
        }
        self.created = false;
        self.native_size = None;
        self.resize_confirmed_unsupported = false;
        self.scale_fallback_applied = false;
        self.last_size = None;
        self.last_applied_size = None;
        self.visible = false;
        self.floating = false;
    }
}
