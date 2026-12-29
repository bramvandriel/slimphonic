//! The C functions the web child calls from GLib, GObject, GTK 3 and WebKitGTK 4.1, loaded
//! with dlopen in the child process only: the app never loads GTK. Signatures follow the
//! 4.1 headers (`webkit2/webkit2.h`, `gtk/gtk.h`); a machine without these libraries loses
//! Online libraries, never the app (`load` says which library is missing).

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::sync::OnceLock;

pub(crate) type GPointer = *mut c_void;
/// `GSourceFunc`: returns `G_SOURCE_CONTINUE` (1) or `G_SOURCE_REMOVE` (0).
pub(crate) type GSourceFunc = unsafe extern "C" fn(GPointer) -> c_int;
/// `GCallback`: every signal handler is cast to this when connected.
pub(crate) type GCallback = unsafe extern "C" fn();

/// `WebKitLoadEvent`'s first step.
pub(crate) const WEBKIT_LOAD_STARTED: c_int = 0;
/// `WebKitLoadEvent`'s last step.
pub(crate) const WEBKIT_LOAD_FINISHED: c_int = 3;
/// `WEBKIT_POLICY_DECISION_TYPE_RESPONSE`: the decision on a response that arrived.
pub(crate) const WEBKIT_POLICY_DECISION_TYPE_RESPONSE: c_int = 2;
/// `SOUP_STATUS_NO_CONTENT`.
pub(crate) const HTTP_NO_CONTENT: u32 = 204;
/// `GtkWindowType`'s ordinary window.
pub(crate) const GTK_WINDOW_TOPLEVEL: c_int = 0;
pub(crate) const G_SOURCE_REMOVE: c_int = 0;
/// `WebKitCookiePersistentStorage`'s SQLite file.
pub(crate) const WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE: c_int = 1;
/// `WebKitUserContentInjectedFrames`: the top frame only.
pub(crate) const WEBKIT_USER_CONTENT_INJECT_TOP_FRAME: c_int = 1;
/// `WebKitUserStyleLevel`: a user stylesheet, which wins over the page's own.
pub(crate) const WEBKIT_USER_STYLE_LEVEL_USER: c_int = 0;
/// `WebKitUserScriptInjectionTime`: once the document is parsed.
pub(crate) const WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END: c_int = 1;

/// `GError`'s layout, to read its message.
#[repr(C)]
pub(crate) struct GError {
    pub domain: u32,
    pub code: c_int,
    pub message: *const c_char,
}

const SONAMES: [&str; 6] = [
    "libglib-2.0.so.0",
    "libgobject-2.0.so.0",
    "libgtk-3.so.0",
    "libwebkit2gtk-4.1.so.0",
    "libjavascriptcoregtk-4.1.so.0",
    "libgdk-3.so.0",
];

macro_rules! web_api {
    ($( $lib:literal => { $( $name:ident : $ty:ty ),* $(,)? } )*) => {
        /// The resolved functions; the libraries stay loaded for the process's life.
        pub(crate) struct Web {
            _libs: Vec<libloading::Library>,
            $( $( pub $name: $ty, )* )*
        }

        impl Web {
            fn load() -> Result<Web, String> {
                let mut libs = Vec::new();
                for soname in SONAMES {
                    // SAFETY: loading a system library runs its constructors, as any
                    // GTK program does at start-up.
                    let lib = unsafe { libloading::Library::new(soname) }
                        .map_err(|e| format!("{soname} is not installed ({e})"))?;
                    libs.push(lib);
                }
                let find = |lib: usize, name: &str| -> Result<*const c_void, String> {
                    // SAFETY: the symbol is only read as an address here; its type is
                    // the one the headers give, fixed in the table below.
                    unsafe { libs[lib].get::<*const c_void>(name.as_bytes()) }
                        .map(|s| *s)
                        .map_err(|_| format!("{} lacks {name}", SONAMES[lib]))
                };
                $( $(
                    let $name: $ty = {
                        let at = find($lib, stringify!($name))?;
                        // SAFETY: `at` is the address of the C function the headers
                        // declare with exactly this signature.
                        unsafe { std::mem::transmute::<*const c_void, $ty>(at) }
                    };
                )* )*
                Ok(Web { _libs: libs, $( $( $name, )* )* })
            }
        }
    };
}

web_api! {
    0 => {
        g_idle_add: unsafe extern "C" fn(GSourceFunc, GPointer) -> c_uint,
        g_free: unsafe extern "C" fn(GPointer),
        g_timeout_add: unsafe extern "C" fn(c_uint, GSourceFunc, GPointer) -> c_uint,
        g_timeout_add_seconds: unsafe extern "C" fn(c_uint, GSourceFunc, GPointer) -> c_uint,
        g_filename_to_uri:
            unsafe extern "C" fn(*const c_char, *const c_char, *mut GPointer) -> *mut c_char,
    }
    1 => {
        g_signal_connect_data: unsafe extern "C" fn(
            GPointer, *const c_char, GCallback, GPointer, GPointer, c_int,
        ) -> c_ulong,
        g_object_unref: unsafe extern "C" fn(GPointer),
        g_object_new: unsafe extern "C" fn(usize, *const c_char, ...) -> GPointer,
    }
    2 => {
        gtk_init_check: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int,
        gtk_main: unsafe extern "C" fn(),
        gtk_main_quit: unsafe extern "C" fn(),
        gtk_window_new: unsafe extern "C" fn(c_int) -> GPointer,
        gtk_window_set_title: unsafe extern "C" fn(GPointer, *const c_char),
        gtk_window_set_default_size: unsafe extern "C" fn(GPointer, c_int, c_int),
        gtk_window_resize: unsafe extern "C" fn(GPointer, c_int, c_int),
        gtk_plug_new: unsafe extern "C" fn(c_ulong) -> GPointer,
        gtk_widget_destroy: unsafe extern "C" fn(GPointer),
        gtk_offscreen_window_new: unsafe extern "C" fn() -> GPointer,
        gtk_widget_set_size_request: unsafe extern "C" fn(GPointer, c_int, c_int),
        gtk_container_add: unsafe extern "C" fn(GPointer, GPointer),
        gtk_widget_show_all: unsafe extern "C" fn(GPointer),
        gtk_widget_show: unsafe extern "C" fn(GPointer),
        gtk_widget_get_window: unsafe extern "C" fn(GPointer) -> GPointer,
        gtk_stack_new: unsafe extern "C" fn() -> GPointer,
        gtk_stack_add_named: unsafe extern "C" fn(GPointer, GPointer, *const c_char),
        gtk_stack_set_visible_child_name: unsafe extern "C" fn(GPointer, *const c_char),
    }
    3 => {
        webkit_get_major_version: unsafe extern "C" fn() -> c_uint,
        webkit_get_minor_version: unsafe extern "C" fn() -> c_uint,
        webkit_get_micro_version: unsafe extern "C" fn() -> c_uint,
        webkit_web_view_get_type: unsafe extern "C" fn() -> usize,
        webkit_web_view_load_uri: unsafe extern "C" fn(GPointer, *const c_char),
        webkit_web_view_get_uri: unsafe extern "C" fn(GPointer) -> *const c_char,
        webkit_web_view_get_title: unsafe extern "C" fn(GPointer) -> *const c_char,
        webkit_web_view_go_back: unsafe extern "C" fn(GPointer),
        webkit_web_view_go_forward: unsafe extern "C" fn(GPointer),
        webkit_web_view_reload: unsafe extern "C" fn(GPointer),
        webkit_web_view_can_go_back: unsafe extern "C" fn(GPointer) -> c_int,
        webkit_web_view_can_go_forward: unsafe extern "C" fn(GPointer) -> c_int,
        webkit_website_data_manager_get_type: unsafe extern "C" fn() -> usize,
        webkit_web_context_new_with_website_data_manager:
            unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_web_context_get_cookie_manager: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_cookie_manager_set_persistent_storage:
            unsafe extern "C" fn(GPointer, *const c_char, c_int),
        webkit_web_context_set_sandbox_enabled: unsafe extern "C" fn(GPointer, c_int),
        webkit_user_content_manager_new: unsafe extern "C" fn() -> GPointer,
        webkit_user_content_manager_add_style_sheet: unsafe extern "C" fn(GPointer, GPointer),
        webkit_user_content_manager_remove_all_style_sheets: unsafe extern "C" fn(GPointer),
        webkit_user_content_manager_add_script: unsafe extern "C" fn(GPointer, GPointer),
        webkit_user_content_manager_register_script_message_handler_in_world:
            unsafe extern "C" fn(GPointer, *const c_char, *const c_char) -> c_int,
        webkit_user_style_sheet_new: unsafe extern "C" fn(
            *const c_char, c_int, c_int, *const *const c_char, *const *const c_char,
        ) -> GPointer,
        webkit_user_style_sheet_unref: unsafe extern "C" fn(GPointer),
        webkit_user_script_new_for_world: unsafe extern "C" fn(
            *const c_char, c_int, c_int, *const c_char, *const *const c_char,
            *const *const c_char,
        ) -> GPointer,
        webkit_user_script_unref: unsafe extern "C" fn(GPointer),
        webkit_javascript_result_get_js_value: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_download_get_web_view: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_download_set_destination: unsafe extern "C" fn(GPointer, *const c_char),
        webkit_download_cancel: unsafe extern "C" fn(GPointer),
        webkit_download_get_received_data_length: unsafe extern "C" fn(GPointer) -> u64,
        webkit_download_get_response: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_download_get_request: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_uri_request_get_uri: unsafe extern "C" fn(GPointer) -> *const c_char,
        webkit_uri_response_get_content_length: unsafe extern "C" fn(GPointer) -> u64,
        webkit_uri_response_get_status_code: unsafe extern "C" fn(GPointer) -> u32,
        webkit_response_policy_decision_get_response: unsafe extern "C" fn(GPointer) -> GPointer,
        webkit_response_policy_decision_is_mime_type_supported:
            unsafe extern "C" fn(GPointer) -> c_int,
        webkit_response_policy_decision_is_main_frame_main_resource:
            unsafe extern "C" fn(GPointer) -> c_int,
        webkit_policy_decision_download: unsafe extern "C" fn(GPointer),
    }
    4 => {
        jsc_value_to_string: unsafe extern "C" fn(GPointer) -> *mut c_char,
    }
    5 => {
        gdk_window_show: unsafe extern "C" fn(GPointer),
        gdk_window_move_resize: unsafe extern "C" fn(GPointer, c_int, c_int, c_int, c_int),
    }
}

/// The process-wide functions, loaded on first use; the `Err` says what is missing.
pub(crate) fn web() -> &'static Result<Web, String> {
    static WEB: OnceLock<Result<Web, String>> = OnceLock::new();
    WEB.get_or_init(Web::load)
}

impl Web {
    /// "2.52.6".
    pub(crate) fn webkit_version(&self) -> String {
        // SAFETY: plain getters with no arguments.
        unsafe {
            format!(
                "{}.{}.{}",
                (self.webkit_get_major_version)(),
                (self.webkit_get_minor_version)(),
                (self.webkit_get_micro_version)()
            )
        }
    }
}

/// A C string GTK owns, read once into a Rust one; `None` for a null pointer.
///
/// # Safety
/// `ptr` is null or points at a NUL-terminated string valid for this call.
pub(crate) unsafe fn borrowed_str(ptr: *const c_char) -> Option<String> {
    (!ptr.is_null()).then(|| {
        // SAFETY: the caller's contract.
        unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    })
}
