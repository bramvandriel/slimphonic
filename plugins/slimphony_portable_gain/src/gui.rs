//! The `clap.gui` implementation — the actual experiment. See this
//! crate's own top-of-file doc comment for why this exists at all
//! (every other bundled plugin has none).
//!
//! Scope, deliberately kept minimal for a first "how far can we get"
//! pass:
//! - Linux/X11 embedding only (`CLAP_WINDOW_API_X11`), matching this
//!   whole project's existing OS scope (`src/embedded_gui.rs`'s own
//!   Linux-only doc comment).
//! - Fixed size, not resizable — `can_resize` returns `false`, so a
//!   real per-monitor-DPI-aware resize story is out of scope for this
//!   pass.
//! - No floating/standalone window support, only embedded
//!   (`is_api_supported` rejects `is_floating == true`).

use crate::PluginInstance;
use clap_abi::*;
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};
use std::sync::Arc;

/// Fixed window size, logical pixels — see this module's own
/// top-of-file doc comment on why resizing is out of scope for now.
const GUI_WIDTH: u32 = 260;
const GUI_HEIGHT: u32 = 180;

/// Wraps the raw X11 window id a CLAP host hands us via `set_parent`
/// (`ClapWindow.handle`) so `baseview`/`egui-baseview` — which both
/// only know how to embed into something implementing `raw_window_
/// handle::HasWindowHandle` — can parent our own window into it. This
/// is the plugin-side mirror of what `src/embedded_gui.rs` does when
/// *we're* the host embedding a third-party plugin's own window.
struct ClapParentWindow {
    window_id: u64,
}

impl HasWindowHandle for ClapParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Xlib(XlibWindowHandle::new(
            self.window_id as std::os::raw::c_ulong,
        ));
        // Safety: `window_id` came straight from the host's own
        // `ClapWindow.handle` for the whole lifetime `set_parent` is
        // valid, which is exactly the guarantee `WindowHandle::
        // borrow_raw` needs — same trust already placed in the host's
        // own contract everywhere else this project talks to `clap.gui`.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// Held on `PluginInstance` while the GUI is open — dropping the
/// `baseview::Window` destroys the embedded window (per its own doc
/// comment), so `destroy()`/`plugin_destroy` just need to drop this.
pub(crate) struct GuiState {
    window: Option<baseview::Window>,
}

/// The actual egui app — reads/writes the plugin's own live parameter
/// atomics directly (an `Arc` clone of the exact same ones `Plugin
/// Instance::process_block` reads every block), the same "plain
/// atomic, no command queue, no locks" shape every other real-time-
/// safe parameter in this project already uses, just with the GUI
/// living inside this same process now instead of a separate host.
struct PortableGainApp {
    drive_db: Arc<AtomicF32>,
    output_db: Arc<AtomicF32>,
}

impl egui_baseview::App for PortableGainApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut egui_baseview::Frame) {
        ui.heading("Slimphony Portable Gain");
        ui.label("Experimental — same plugin, same GUI, any CLAP host.");
        ui.add_space(8.0);

        let mut drive = self.drive_db.get();
        if ui
            .add(egui::Slider::new(&mut drive, 0.0..=24.0).text("Drive (dB)"))
            .changed()
        {
            self.drive_db.set(drive);
        }

        let mut output = self.output_db.get();
        if ui
            .add(egui::Slider::new(&mut output, -24.0..=24.0).text("Output (dB)"))
            .changed()
        {
            self.output_db.set(output);
        }
    }
}

fn window_settings() -> egui_baseview::EguiWindowSettings {
    egui_baseview::EguiWindowSettings::new()
        .with_title("Slimphony Portable Gain")
        .with_size(baseview::dpi::Size::Logical(baseview::dpi::LogicalSize {
            width: GUI_WIDTH as f64,
            height: GUI_HEIGHT as f64,
        }))
        .with_resizable(false)
}

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn is_api_supported(
    _plugin: *const ClapPlugin,
    api: *const std::ffi::c_char,
    is_floating: bool,
) -> bool {
    if is_floating || api.is_null() {
        return false;
    }
    std::ffi::CStr::from_ptr(api).to_bytes_with_nul() == CLAP_WINDOW_API_X11
}

unsafe extern "C" fn get_preferred_api(
    _plugin: *const ClapPlugin,
    api_out: *mut *const std::ffi::c_char,
    is_floating_out: *mut bool,
) -> bool {
    if api_out.is_null() || is_floating_out.is_null() {
        return false;
    }
    *api_out = CLAP_WINDOW_API_X11.as_ptr() as *const std::ffi::c_char;
    *is_floating_out = false;
    true
}

unsafe extern "C" fn create(
    plugin: *const ClapPlugin,
    api: *const std::ffi::c_char,
    is_floating: bool,
) -> bool {
    if !is_api_supported(plugin, api, is_floating) {
        return false;
    }
    let inst = instance_of(plugin);
    if inst.gui.is_none() {
        inst.gui = Some(GuiState { window: None });
    }
    true
}

unsafe extern "C" fn destroy(plugin: *const ClapPlugin) {
    // Dropping the `baseview::Window` (inside `GuiState`, dropped here
    // via `take()`ing the whole `Option`) tears the embedded window
    // down — see `GuiState`'s own doc comment.
    instance_of(plugin).gui = None;
}

unsafe extern "C" fn set_scale(_plugin: *const ClapPlugin, _scale: f64) -> bool {
    // Not implemented for this experimental pass — baseview handles
    // OS-reported scaling on its own; returning `false` tells the host
    // "this plugin doesn't need to be told explicitly," a valid
    // response per the CLAP spec, not an error.
    false
}

unsafe extern "C" fn get_size(
    _plugin: *const ClapPlugin,
    width_out: *mut u32,
    height_out: *mut u32,
) -> bool {
    if width_out.is_null() || height_out.is_null() {
        return false;
    }
    *width_out = GUI_WIDTH;
    *height_out = GUI_HEIGHT;
    true
}

unsafe extern "C" fn can_resize(_plugin: *const ClapPlugin) -> bool {
    false
}

unsafe extern "C" fn get_resize_hints(
    _plugin: *const ClapPlugin,
    _hints: *mut ClapGuiResizeHints,
) -> bool {
    false
}

unsafe extern "C" fn adjust_size(
    _plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    *width = GUI_WIDTH;
    *height = GUI_HEIGHT;
    true
}

unsafe extern "C" fn set_size(_plugin: *const ClapPlugin, _width: u32, _height: u32) -> bool {
    // Fixed size (`can_resize` is false) — a well-behaved host
    // shouldn't call this meaningfully, but stay lenient rather than
    // fail a host that calls it anyway with our own reported size.
    true
}

unsafe extern "C" fn set_parent(plugin: *const ClapPlugin, window: *const ClapWindow) -> bool {
    if window.is_null() {
        return false;
    }
    let window = &*window;
    if std::ffi::CStr::from_ptr(window.api).to_bytes_with_nul() != CLAP_WINDOW_API_X11 {
        return false;
    }
    let inst = instance_of(plugin);
    let Some(gui) = inst.gui.as_mut() else {
        return false;
    };

    let parent = ClapParentWindow {
        window_id: window.handle,
    };
    let app = PortableGainApp {
        drive_db: Arc::clone(&inst.drive_db),
        output_db: Arc::clone(&inst.output_db),
    };
    let settings = window_settings().with_parent(Some(&parent));

    match egui_baseview::EguiWindow::<PortableGainApp>::create_with_host(settings, app, None) {
        Ok(win) => {
            let _ = win.show();
            gui.window = Some(win);
            true
        }
        Err(_) => false,
    }
}

unsafe extern "C" fn set_transient(_plugin: *const ClapPlugin, _window: *const ClapWindow) -> bool {
    // Only meaningful for a floating GUI — this plugin only supports
    // embedded (`is_api_supported` rejects `is_floating`), so there's
    // nothing to do here.
    false
}

unsafe extern "C" fn suggest_title(_plugin: *const ClapPlugin, _title: *const std::ffi::c_char) {
    // An embedded GUI has no title bar of its own to update — the
    // host's own wrapper chrome owns that, same as every third-party
    // embedded plugin this project already hosts.
}

unsafe extern "C" fn show(plugin: *const ClapPlugin) -> bool {
    let inst = instance_of(plugin);
    match inst.gui.as_ref().and_then(|g| g.window.as_ref()) {
        Some(win) => win.show().is_ok(),
        None => false,
    }
}

unsafe extern "C" fn hide(plugin: *const ClapPlugin) -> bool {
    let inst = instance_of(plugin);
    match inst.gui.as_ref().and_then(|g| g.window.as_ref()) {
        Some(win) => win.hide().is_ok(),
        None => false,
    }
}

pub(crate) static GUI_EXT: ClapPluginGui = ClapPluginGui {
    is_api_supported,
    get_preferred_api,
    create,
    destroy,
    set_scale,
    get_size,
    can_resize,
    get_resize_hints,
    adjust_size,
    set_size,
    set_parent,
    set_transient,
    suggest_title,
    show,
    hide,
};
