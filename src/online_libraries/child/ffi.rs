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

/// `WebKitLoadEvent`'s last step.
pub(crate) const WEBKIT_LOAD_FINISHED: c_int = 3;
/// `GtkWindowType`'s ordinary window.
pub(crate) const GTK_WINDOW_TOPLEVEL: c_int = 0;
pub(crate) const G_SOURCE_REMOVE: c_int = 0;

const SONAMES: [&str; 4] = [
    "libglib-2.0.so.0",
    "libgobject-2.0.so.0",
    "libgtk-3.so.0",
    "libwebkit2gtk-4.1.so.0",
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
        g_timeout_add: unsafe extern "C" fn(c_uint, GSourceFunc, GPointer) -> c_uint,
        g_free: unsafe extern "C" fn(GPointer),
    }
    1 => {
        g_signal_connect_data: unsafe extern "C" fn(
            GPointer, *const c_char, GCallback, GPointer, GPointer, c_int,
        ) -> c_ulong,
        g_object_new: unsafe extern "C" fn(usize, *const c_char, ...) -> GPointer,
        g_object_unref: unsafe extern "C" fn(GPointer),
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
        gtk_container_add: unsafe extern "C" fn(GPointer, GPointer),
        gtk_widget_show_all: unsafe extern "C" fn(GPointer),
        gtk_widget_show: unsafe extern "C" fn(GPointer),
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
