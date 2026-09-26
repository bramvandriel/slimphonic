//! The `clap.gui` implementation, the actual experiment. Scope: Linux/
//! X11 embedding only, fixed size (`can_resize` is false), embedded
//! only (no floating window).

use clap_abi::*;
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};
use std::sync::Arc;

/// Fixed window size, logical pixels — see this module's own
/// top-of-file doc comment on why resizing is out of scope for now.
const GUI_WIDTH: u32 = 260;
const GUI_HEIGHT: u32 = 180;

/// Wraps the raw X11 window id a host hands `set_parent`, so `baseview`
/// (which needs `HasWindowHandle`) can parent our window into it.
struct ClapParentWindow {
    window_id: u64,
}

impl HasWindowHandle for ClapParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Xlib(XlibWindowHandle::new(
            self.window_id as std::os::raw::c_ulong,
        ));
        // Safety: `window_id` came from the host's `ClapWindow.handle`,
        // valid for as long as `set_parent` is, which is what `borrow_raw`
        // needs.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// Held while the GUI is open; dropping the `baseview::Window` destroys
/// the embedded window.
pub(crate) struct GuiState {
    window: Option<baseview::Window>,
}

/// The egui app, reading/writing the plugin's live parameter atomics
/// directly.
struct PortableGainApp {
    drive_db: Arc<AtomicF32>,
    output_db: Arc<AtomicF32>,
}

impl egui_baseview::App for PortableGainApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut egui_baseview::Frame) {
        ui.heading("Slim Portable Gain");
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
        .with_title("Slim Portable Gain")
        .with_size(baseview::dpi::Size::Logical(baseview::dpi::LogicalSize {
            width: GUI_WIDTH as f64,
            height: GUI_HEIGHT as f64,
        }))
        .with_resizable(false)
}

/// The plugin's `clap.gui` state. Only from the `clap.gui` callbacks below,
/// which CLAP runs on the main thread, one at a time (see
/// `PluginInstance`'s `Sync` argument), and only once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn gui_of<'a>(plugin: *const ClapPlugin) -> &'a mut Option<GuiState> {
    &mut *crate::shared_of(plugin).gui.get()
}

unsafe extern "C" fn is_api_supported(
    _plugin: *const ClapPlugin,
    api: *const std::ffi::c_char,
    is_floating: bool,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if is_floating || api.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(api).to_bytes_with_nul() == CLAP_WINDOW_API_X11
    })
}

unsafe extern "C" fn get_preferred_api(
    _plugin: *const ClapPlugin,
    api_out: *mut *const std::ffi::c_char,
    is_floating_out: *mut bool,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if api_out.is_null() || is_floating_out.is_null() {
            return false;
        }
        *api_out = CLAP_WINDOW_API_X11.as_ptr() as *const std::ffi::c_char;
        *is_floating_out = false;
        true
    })
}

unsafe extern "C" fn create(
    plugin: *const ClapPlugin,
    api: *const std::ffi::c_char,
    is_floating: bool,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if !is_api_supported(plugin, api, is_floating) {
            return false;
        }
        let gui = gui_of(plugin);
        if gui.is_none() {
            *gui = Some(GuiState { window: None });
        }
        true
    })
}

unsafe extern "C" fn destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        // Dropping `GuiState` tears the embedded window down.
        *gui_of(plugin) = None;
    })
}

unsafe extern "C" fn set_scale(_plugin: *const ClapPlugin, _scale: f64) -> bool {
    clap_abi::ffi_guard(false, || {
        // baseview handles OS scaling itself; `false` is a valid response.
        false
    })
}

unsafe extern "C" fn get_size(
    _plugin: *const ClapPlugin,
    width_out: *mut u32,
    height_out: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if width_out.is_null() || height_out.is_null() {
            return false;
        }
        *width_out = GUI_WIDTH;
        *height_out = GUI_HEIGHT;
        true
    })
}

unsafe extern "C" fn can_resize(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || false)
}

unsafe extern "C" fn get_resize_hints(
    _plugin: *const ClapPlugin,
    _hints: *mut ClapGuiResizeHints,
) -> bool {
    clap_abi::ffi_guard(false, || false)
}

unsafe extern "C" fn adjust_size(
    _plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if width.is_null() || height.is_null() {
            return false;
        }
        *width = GUI_WIDTH;
        *height = GUI_HEIGHT;
        true
    })
}

unsafe extern "C" fn set_size(_plugin: *const ClapPlugin, _width: u32, _height: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        // Fixed size; stay lenient if a host calls this anyway.
        true
    })
}

unsafe extern "C" fn set_parent(plugin: *const ClapPlugin, window: *const ClapWindow) -> bool {
    clap_abi::ffi_guard(false, || {
        if window.is_null() {
            return false;
        }
        let window = &*window;
        if std::ffi::CStr::from_ptr(window.api).to_bytes_with_nul() != CLAP_WINDOW_API_X11 {
            return false;
        }
        let Some(gui) = gui_of(plugin).as_mut() else {
            return false;
        };
        let shared = &crate::shared_of(plugin).shared;

        let parent = ClapParentWindow {
            window_id: window.handle,
        };
        let app = PortableGainApp {
            drive_db: Arc::clone(&shared.drive_db),
            output_db: Arc::clone(&shared.output_db),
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
    })
}

unsafe extern "C" fn set_transient(_plugin: *const ClapPlugin, _window: *const ClapWindow) -> bool {
    clap_abi::ffi_guard(false, || {
        // Only meaningful for a floating GUI.
        false
    })
}

unsafe extern "C" fn suggest_title(_plugin: *const ClapPlugin, _title: *const std::ffi::c_char) {
    clap_abi::ffi_guard((), || {
        // An embedded GUI has no title bar; the host's wrapper owns it.
    })
}

unsafe extern "C" fn show(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        match gui_of(plugin).as_ref().and_then(|g| g.window.as_ref()) {
            Some(win) => win.show().is_ok(),
            None => false,
        }
    })
}

unsafe extern "C" fn hide(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        match gui_of(plugin).as_ref().and_then(|g| g.window.as_ref()) {
            Some(win) => win.hide().is_ok(),
            None => false,
        }
    })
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
