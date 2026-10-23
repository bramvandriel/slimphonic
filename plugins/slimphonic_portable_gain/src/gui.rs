//! The `clap.gui` implementation, the actual experiment. Scope: Linux/
//! X11 embedding only, fixed size (`can_resize` is false), embedded
//! only (no floating window).
//!
//! Scale: baseview opens the window at the logical size times the system
//! scale, which is not the host's. The app therefore sets egui's zoom factor
//! to `host scale / system scale` each frame (`wanted_zoom`), and
//! egui-baseview resizes its window to match, so the window ends up at exactly
//! the physical size reported to the host.

use clap_abi::*;
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};
use std::sync::Arc;

/// Fixed window size in logical pixels — see this module's own
/// top-of-file doc comment on why resizing is out of scope for now.
/// `clap.gui` sizes on X11 are physical pixels and the window is zoomed to
/// this size times the host's scale (`wanted_zoom`), so the size reported to
/// the host is `physical_size`: reporting the logical one cropped the GUI by
/// the scale (the "Drive"/"Output" labels fell off the edge at 1.5x).
const GUI_WIDTH: u32 = 260;
const GUI_HEIGHT: u32 = 180;

/// The fixed size in physical pixels at the host's `scale`.
fn physical_size(scale: f64) -> (u32, u32) {
    (
        (GUI_WIDTH as f64 * scale).round() as u32,
        (GUI_HEIGHT as f64 * scale).round() as u32,
    )
}

/// egui's zoom factor that makes one point `host_scale` physical pixels, given
/// that baseview already draws at `native_ppp` pixels per point.
fn wanted_zoom(host_scale: f32, native_ppp: f32) -> f32 {
    if native_ppp.is_finite() && native_ppp > 0.0 {
        host_scale / native_ppp
    } else {
        host_scale
    }
}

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
    /// The display scale the host last announced (`set_scale`), 1.0 until
    /// then; shared with the app, which zooms to it.
    scale: Arc<AtomicF32>,
}

/// The egui app, reading/writing the plugin's live parameter atomics
/// directly.
struct PortableGainApp {
    drive_db: Arc<AtomicF32>,
    output_db: Arc<AtomicF32>,
    host_scale: Arc<AtomicF32>,
}

impl egui_baseview::App for PortableGainApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut egui_baseview::Frame) {
        let native = ui.ctx().native_pixels_per_point().unwrap_or(1.0);
        let want = wanted_zoom(self.host_scale.get(), native);
        if want.is_finite() && want > 0.0 && (ui.ctx().zoom_factor() - want).abs() > 1e-3 {
            ui.ctx().set_zoom_factor(want);
        }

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
/// `MainThreadCell`), and only once per call.
unsafe fn gui_of<'a>(plugin: *const ClapPlugin) -> &'a mut Option<GuiState> {
    crate::Plugin::shared_of(plugin).gui.get()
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
            *gui = Some(GuiState {
                window: None,
                scale: Arc::new(AtomicF32::new(1.0)),
            });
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

unsafe extern "C" fn set_scale(plugin: *const ClapPlugin, scale: f64) -> bool {
    clap_abi::ffi_guard(false, || {
        // The size reported to the host, and what the app zooms to.
        match gui_of(plugin).as_mut() {
            Some(gui) if scale.is_finite() && scale > 0.0 => {
                gui.scale.set(scale as f32);
                true
            }
            _ => false,
        }
    })
}

unsafe extern "C" fn get_size(
    plugin: *const ClapPlugin,
    width_out: *mut u32,
    height_out: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if width_out.is_null() || height_out.is_null() {
            return false;
        }
        let scale = gui_of(plugin)
            .as_ref()
            .map_or(1.0, |g| f64::from(g.scale.get()));
        (*width_out, *height_out) = physical_size(scale);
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
    plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if width.is_null() || height.is_null() {
            return false;
        }
        let scale = gui_of(plugin)
            .as_ref()
            .map_or(1.0, |g| f64::from(g.scale.get()));
        (*width, *height) = physical_size(scale);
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
        let shared = crate::Plugin::shared_of(plugin);

        let parent = ClapParentWindow {
            window_id: window.handle,
        };
        let app = PortableGainApp {
            drive_db: Arc::clone(&shared.drive_db),
            output_db: Arc::clone(&shared.output_db),
            host_scale: Arc::clone(&gui.scale),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wanted_zoom_divides_the_host_scale_by_the_system_scale() {
        assert_eq!(wanted_zoom(1.5, 1.0), 1.5);
        assert_eq!(wanted_zoom(1.5, 1.5), 1.0);
        assert!((wanted_zoom(2.0, 1.25) - 1.6).abs() < 1e-6);
    }

    #[test]
    fn wanted_zoom_ignores_a_useless_system_scale() {
        assert_eq!(wanted_zoom(1.5, 0.0), 1.5);
        assert_eq!(wanted_zoom(1.5, f32::NAN), 1.5);
        assert_eq!(wanted_zoom(1.5, f32::INFINITY), 1.5);
    }
}
