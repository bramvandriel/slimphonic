//! The JACK C ABI, bound by hand from a dlopened `libjack.so.0` (pipewire-jack on today's
//! desktops): no SDK crate, nothing linked, so a machine without JACK still starts the app.
//! The real-time scheduling symbols (`jack_acquire_real_time_scheduling`, `jack_is_realtime`,
//! `jack_client_real_time_priority`) are deliberately not bound: pipewire-jack reports success
//! from them while nothing changed.

use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::OnceLock;

pub type JackClient = *mut c_void;
pub type JackPort = *mut c_void;
#[allow(non_camel_case_types)]
pub type jack_nframes_t = u32;

pub const JACK_NO_START_SERVER: c_int = 0x01;
pub const JACK_USE_EXACT_NAME: c_int = 0x02;

#[allow(dead_code)] // the ABI's full set
pub const JACK_FAILURE: c_int = 0x01;
// jack/types.h: 0x02 is JackInvalidOption, the name collision is 0x04.
pub const JACK_NAME_NOT_UNIQUE: c_int = 0x04;
#[allow(dead_code)] // the ABI's full set
pub const JACK_SERVER_STARTED: c_int = 0x08;
#[allow(dead_code)] // the ABI's full set
pub const JACK_SERVER_FAILED: c_int = 0x10;

pub const PORT_IS_INPUT: c_ulong = 0x01;
pub const PORT_IS_OUTPUT: c_ulong = 0x02;
pub const PORT_IS_PHYSICAL: c_ulong = 0x04;
pub const PORT_CAN_MONITOR: c_ulong = 0x08;
#[allow(dead_code)] // the ABI's full set
pub const PORT_IS_TERMINAL: c_ulong = 0x10;

pub const LATENCY_CAPTURE: c_int = 0;
pub const LATENCY_PLAYBACK: c_int = 1;

/// The port type string of a mono 32-bit float audio port.
pub const AUDIO_PORT_TYPE: &str = "32 bit float mono audio";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(non_camel_case_types)]
pub struct jack_latency_range_t {
    pub min: u32,
    pub max: u32,
}

type ProcessCb = extern "C" fn(jack_nframes_t, *mut c_void) -> c_int;

/// Every function pointer, resolved once. The first block is required; the last two may be
/// missing from an older or alternative libjack.
// Bound whole: a few entries (set_buffer_size, cycle times) wait for later units.
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub struct JackFns {
    pub client_open: unsafe extern "C" fn(*const c_char, c_int, *mut c_int, ...) -> JackClient,
    pub client_close: unsafe extern "C" fn(JackClient) -> c_int,
    pub activate: unsafe extern "C" fn(JackClient) -> c_int,
    pub deactivate: unsafe extern "C" fn(JackClient) -> c_int,
    pub get_sample_rate: unsafe extern "C" fn(JackClient) -> jack_nframes_t,
    pub get_buffer_size: unsafe extern "C" fn(JackClient) -> jack_nframes_t,
    pub set_buffer_size: unsafe extern "C" fn(JackClient, jack_nframes_t) -> c_int,
    pub port_register: unsafe extern "C" fn(
        JackClient,
        *const c_char,
        *const c_char,
        c_ulong,
        c_ulong,
    ) -> JackPort,
    pub port_unregister: unsafe extern "C" fn(JackClient, JackPort) -> c_int,
    pub port_get_buffer: unsafe extern "C" fn(JackPort, jack_nframes_t) -> *mut c_void,
    pub port_name: unsafe extern "C" fn(JackPort) -> *const c_char,
    pub port_flags: unsafe extern "C" fn(JackPort) -> c_int,
    pub port_by_name: unsafe extern "C" fn(JackClient, *const c_char) -> JackPort,
    pub get_ports: unsafe extern "C" fn(
        JackClient,
        *const c_char,
        *const c_char,
        c_ulong,
    ) -> *mut *const c_char,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub connect: unsafe extern "C" fn(JackClient, *const c_char, *const c_char) -> c_int,
    pub disconnect: unsafe extern "C" fn(JackClient, *const c_char, *const c_char) -> c_int,
    pub port_get_all_connections: unsafe extern "C" fn(JackClient, JackPort) -> *mut *const c_char,
    pub port_get_latency_range: unsafe extern "C" fn(JackPort, c_int, *mut jack_latency_range_t),
    pub set_process_callback: unsafe extern "C" fn(JackClient, ProcessCb, *mut c_void) -> c_int,
    pub set_buffer_size_callback: unsafe extern "C" fn(JackClient, ProcessCb, *mut c_void) -> c_int,
    pub set_sample_rate_callback: unsafe extern "C" fn(JackClient, ProcessCb, *mut c_void) -> c_int,
    pub set_xrun_callback:
        unsafe extern "C" fn(JackClient, extern "C" fn(*mut c_void) -> c_int, *mut c_void) -> c_int,
    pub on_shutdown: unsafe extern "C" fn(JackClient, extern "C" fn(*mut c_void), *mut c_void),
    pub set_latency_callback:
        unsafe extern "C" fn(JackClient, extern "C" fn(c_int, *mut c_void), *mut c_void) -> c_int,
    pub set_port_registration_callback: unsafe extern "C" fn(
        JackClient,
        extern "C" fn(u32, c_int, *mut c_void),
        *mut c_void,
    ) -> c_int,
    pub set_freewheel_callback:
        unsafe extern "C" fn(JackClient, extern "C" fn(c_int, *mut c_void), *mut c_void) -> c_int,
    pub set_error_function: unsafe extern "C" fn(extern "C" fn(*const c_char)),
    pub get_client_name: unsafe extern "C" fn(JackClient) -> *const c_char,
    // Optional.
    pub get_cycle_times:
        Option<unsafe extern "C" fn(JackClient, *mut u32, *mut u64, *mut u64, *mut f32) -> c_int>,
    pub get_version_string: Option<unsafe extern "C" fn() -> *const c_char>,
}

/// Reinterprets a resolved symbol address as the function type `T`.
///
/// # Safety
/// `T` must be the C signature of the symbol `p` came from.
unsafe fn cast<T: Copy>(p: *const c_void) -> T {
    debug_assert_eq!(
        std::mem::size_of::<T>(),
        std::mem::size_of::<*const c_void>()
    );
    std::mem::transmute_copy(&p)
}

/// Binds every symbol through `lookup` (name to address). The error names the first missing
/// required symbol. Split from the library so a test can hand it a table.
pub fn resolve(lookup: &dyn Fn(&str) -> Option<*const c_void>) -> Result<JackFns, String> {
    macro_rules! req {
        ($n:literal) => {
            // SAFETY: the field's type is the documented C signature of this symbol.
            unsafe { cast(lookup($n).ok_or_else(|| format!("libjack has no {}", $n))?) }
        };
    }
    macro_rules! opt {
        ($n:literal) => {
            // SAFETY: as above.
            lookup($n).map(|p| unsafe { cast(p) })
        };
    }
    Ok(JackFns {
        client_open: req!("jack_client_open"),
        client_close: req!("jack_client_close"),
        activate: req!("jack_activate"),
        deactivate: req!("jack_deactivate"),
        get_sample_rate: req!("jack_get_sample_rate"),
        get_buffer_size: req!("jack_get_buffer_size"),
        set_buffer_size: req!("jack_set_buffer_size"),
        port_register: req!("jack_port_register"),
        port_unregister: req!("jack_port_unregister"),
        port_get_buffer: req!("jack_port_get_buffer"),
        port_name: req!("jack_port_name"),
        port_flags: req!("jack_port_flags"),
        port_by_name: req!("jack_port_by_name"),
        get_ports: req!("jack_get_ports"),
        free: req!("jack_free"),
        connect: req!("jack_connect"),
        disconnect: req!("jack_disconnect"),
        port_get_all_connections: req!("jack_port_get_all_connections"),
        port_get_latency_range: req!("jack_port_get_latency_range"),
        set_process_callback: req!("jack_set_process_callback"),
        set_buffer_size_callback: req!("jack_set_buffer_size_callback"),
        set_sample_rate_callback: req!("jack_set_sample_rate_callback"),
        set_xrun_callback: req!("jack_set_xrun_callback"),
        on_shutdown: req!("jack_on_shutdown"),
        set_latency_callback: req!("jack_set_latency_callback"),
        set_port_registration_callback: req!("jack_set_port_registration_callback"),
        set_freewheel_callback: req!("jack_set_freewheel_callback"),
        set_error_function: req!("jack_set_error_function"),
        get_client_name: req!("jack_get_client_name"),
        get_cycle_times: opt!("jack_get_cycle_times"),
        get_version_string: opt!("jack_get_version_string"),
    })
}

/// Where to look for the library, in order: pipewire-jack's private directory (it must win
/// over a real JACK's, which would talk to a different server), then the loader's search.
pub fn library_candidates() -> Vec<PathBuf> {
    let triplet = if cfg!(target_arch = "aarch64") {
        "aarch64-linux-gnu"
    } else {
        "x86_64-linux-gnu"
    };
    vec![
        PathBuf::from(format!("/usr/lib/{triplet}/pipewire-0.3/jack/libjack.so.0")),
        PathBuf::from("/usr/lib64/pipewire-0.3/jack/libjack.so.0"),
        PathBuf::from("libjack.so.0"),
    ]
}

/// The loaded library: never `dlclose`d (the process owns it until exit).
pub struct JackApi {
    pub fns: JackFns,
    /// The candidate that opened, for the backend report.
    pub library_path: String,
}

/// The process-wide library, loaded on first use; the `Err` is the reason it is missing.
pub fn library() -> &'static Result<JackApi, String> {
    static API: OnceLock<Result<JackApi, String>> = OnceLock::new();
    API.get_or_init(JackApi::load)
}

impl JackApi {
    fn load() -> Result<JackApi, String> {
        let mut tried = Vec::new();
        for path in library_candidates() {
            // SAFETY: libjack has no load-time side effects beyond its deps'.
            match unsafe { libloading::Library::new(&path) } {
                Ok(lib) => {
                    let fns = resolve(&|name| {
                        let mut z = name.as_bytes().to_vec();
                        z.push(0);
                        // SAFETY: only the symbol's address is read; `cast` fixes the type.
                        unsafe { lib.get::<*const c_void>(&z) }.ok().map(|s| *s)
                    })
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                    // The library must outlive every pointer taken from it.
                    std::mem::forget(lib);
                    // SAFETY: the declared type is the C signature.
                    unsafe { (fns.set_error_function)(quiet_error) };
                    return Ok(JackApi {
                        fns,
                        library_path: path.display().to_string(),
                    });
                }
                Err(e) => tried.push(format!("{}: {e}", path.display())),
            }
        }
        Err(format!("libjack.so.0 not found ({})", tried.join("; ")))
    }
}

/// Copies a NULL-terminated array JACK allocated into owned names, then frees it.
///
/// # Safety
/// `list` is NULL or a `jack_free`-able array of NUL-terminated strings.
unsafe fn take_names(api: &JackApi, list: *mut *const c_char) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    if list.is_null() {
        return names;
    }
    let mut at = list;
    while !(*at).is_null() {
        names.push(CStr::from_ptr(*at).to_bytes().to_vec());
        at = at.add(1);
    }
    (api.fns.free)(list.cast());
    names
}

/// The audio ports whose flags include all of `flags`, with their flags. The raw array is
/// walked here only. A name `jack_port_by_name` cannot resolve (listing gives description
/// names on pipewire-jack) carries the asked-for `flags`, which the server matched.
pub fn port_list(api: &JackApi, client: JackClient, flags: c_ulong) -> Vec<(Vec<u8>, c_ulong)> {
    let pattern = CString::new("audio").expect("no NUL");
    // SAFETY: `client` is open; the pattern outlives the call; the array is freed by
    // `take_names`.
    let names = unsafe {
        take_names(
            api,
            (api.fns.get_ports)(client, std::ptr::null(), pattern.as_ptr(), flags),
        )
    };
    names
        .into_iter()
        .map(|name| {
            let found = CString::new(name.clone())
                .ok()
                // SAFETY: `client` is open; the string outlives the call.
                .map(|c| unsafe { (api.fns.port_by_name)(client, c.as_ptr()) })
                .filter(|p| !p.is_null())
                // SAFETY: a port the server just resolved.
                .map(|p| unsafe { (api.fns.port_flags)(p) } as c_ulong);
            (name, found.unwrap_or(flags))
        })
        .collect()
}

/// Whether `jack_port_by_name` resolves `name` for this client.
pub fn port_exists(api: &JackApi, client: JackClient, name: &str) -> bool {
    CString::new(name).is_ok_and(|c| {
        // SAFETY: `client` is open; the string outlives the call.
        !unsafe { (api.fns.port_by_name)(client, c.as_ptr()) }.is_null()
    })
}

/// The full name of one of our own ports.
pub fn port_full_name(api: &JackApi, port: JackPort) -> Vec<u8> {
    // SAFETY: `port` belongs to an open client; the string is copied at once.
    let p = unsafe { (api.fns.port_name)(port) };
    if p.is_null() {
        return Vec::new();
    }
    unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
}

/// Every port linked to `port`, by name.
pub fn connections_of(api: &JackApi, client: JackClient, port: JackPort) -> Vec<Vec<u8>> {
    // SAFETY: both belong to an open client; the array is freed by `take_names`.
    unsafe { take_names(api, (api.fns.port_get_all_connections)(client, port)) }
}

/// `jack_connect`; the raw return code (0, or EEXIST when already linked).
pub fn connect(api: &JackApi, client: JackClient, from: &[u8], to: &[u8]) -> c_int {
    let (Ok(from), Ok(to)) = (CString::new(from), CString::new(to)) else {
        return -1;
    };
    // SAFETY: `client` is open; both strings outlive the call.
    unsafe { (api.fns.connect)(client, from.as_ptr(), to.as_ptr()) }
}

/// Registers one audio port on `client`; `flags` is `PORT_IS_INPUT` or `PORT_IS_OUTPUT`.
pub fn register_port(
    api: &JackApi,
    client: JackClient,
    name: &str,
    flags: c_ulong,
) -> Result<JackPort, String> {
    let c_name = CString::new(name).map_err(|_| format!("JACK: bad port name \"{name}\""))?;
    let c_type = CString::new(AUDIO_PORT_TYPE).expect("no NUL");
    // SAFETY: `client` is open; both strings outlive the call.
    let port =
        unsafe { (api.fns.port_register)(client, c_name.as_ptr(), c_type.as_ptr(), flags, 0) };
    if port.is_null() {
        Err(format!("JACK: could not register port \"{name}\""))
    } else {
        Ok(port)
    }
}

/// Links `from` to `to`, retrying a refusal until `wait` has passed (the server must have
/// seen a new port first). Already linked counts as done.
pub fn connect_with_wait(
    api: &JackApi,
    client: JackClient,
    from: &[u8],
    to: &[u8],
    wait: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        // 0 is linked; EEXIST means a link is already there.
        let code = connect(api, client, from, to);
        if code == 0 || code == 17 {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "JACK: could not link {} to {}",
                String::from_utf8_lossy(from),
                String::from_utf8_lossy(to)
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// `jack_disconnect`.
#[cfg(test)]
pub fn disconnect(api: &JackApi, client: JackClient, from: &[u8], to: &[u8]) -> c_int {
    let (Ok(from), Ok(to)) = (CString::new(from), CString::new(to)) else {
        return -1;
    };
    // SAFETY: as `connect`.
    unsafe { (api.fns.disconnect)(client, from.as_ptr(), to.as_ptr()) }
}

/// Runs `f` for a function JACK calls: a panic must not unwind into C. Every trampoline
/// handed to JACK goes through this.
pub fn guard<R>(on_panic: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(on_panic)
}

/// JACK's error text goes nowhere: failures we act on come back as return codes.
extern "C" fn quiet_error(_message: *const c_char) {
    guard((), || {});
}
