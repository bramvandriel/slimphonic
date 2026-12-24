//! Probe: load a third-party CLAP plugin, ask it for its
//! `clap.gui` (x11) extension, hand it a plain X11 window we own, and pump
//! just enough of a host to keep it alive (timer-support, thread-check).
//! Deliberately standalone — see Cargo.toml's comment.
//!
//! Usage: cargo run -- [path/to/plugin.clap] [plugin-id]
//! With no args, defaults to ~/.clap/Vital.clap and its first plugin.

use std::ffi::{c_char, c_void, CStr, CString};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, EventMask, WindowClass};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

// --- raw FFI layout, transcribed field-for-field from the CLAP headers
// (github.com/free-audio/clap, include/clap/{entry,plugin,host}.h and
// ext/{gui,timer-support,thread-check}.h, version 1.2.10) — same sourcing
// discipline as src/clap_host.rs in the main crate: a wrong field order or
// size here is a memory-safety bug, not just a logic bug. ---

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapVersion {
    major: u32,
    minor: u32,
    revision: u32,
}
const CLAP_VERSION: ClapVersion = ClapVersion {
    major: 1,
    minor: 2,
    revision: 10,
};

#[repr(C)]
struct ClapPluginEntry {
    clap_version: ClapVersion,
    init: unsafe extern "C" fn(*const c_char) -> bool,
    deinit: unsafe extern "C" fn(),
    get_factory: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

#[repr(C)]
struct ClapPluginFactory {
    get_plugin_count: unsafe extern "C" fn(*const ClapPluginFactory) -> u32,
    get_plugin_descriptor:
        unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    create_plugin: unsafe extern "C" fn(
        *const ClapPluginFactory,
        *const ClapHost,
        *const c_char,
    ) -> *const ClapPlugin,
}

#[repr(C)]
struct ClapPluginDescriptor {
    clap_version: ClapVersion,
    id: *const c_char,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    manual_url: *const c_char,
    support_url: *const c_char,
    version: *const c_char,
    description: *const c_char,
    features: *const *const c_char,
}

#[repr(C)]
struct ClapHost {
    clap_version: ClapVersion,
    host_data: *mut c_void,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    version: *const c_char,
    get_extension: unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void,
    request_restart: unsafe extern "C" fn(*const ClapHost),
    request_process: unsafe extern "C" fn(*const ClapHost),
    request_callback: unsafe extern "C" fn(*const ClapHost),
}

#[repr(C)]
struct ClapPlugin {
    desc: *const ClapPluginDescriptor,
    plugin_data: *mut c_void,
    init: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    activate: unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool,
    deactivate: unsafe extern "C" fn(*const ClapPlugin),
    start_processing: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    stop_processing: unsafe extern "C" fn(*const ClapPlugin),
    reset: unsafe extern "C" fn(*const ClapPlugin),
    process: unsafe extern "C" fn(*const ClapPlugin, *const c_void) -> i32,
    get_extension: unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void,
    on_main_thread: unsafe extern "C" fn(*const ClapPlugin),
}

// --- clap.gui ---

#[repr(C)]
struct ClapWindow {
    api: *const c_char,
    // The union's widest member (clap_hwnd/clap_xwnd/void*) is a pointer-
    // sized value on every platform CLAP targets; we only ever populate the
    // x11 (clap_xwnd = unsigned long) variant, so a raw u64 here is
    // bit-compatible with the C union's layout on 64-bit Linux.
    handle: u64,
}

#[repr(C)]
struct ClapGuiResizeHints {
    can_resize_horizontally: bool,
    can_resize_vertically: bool,
    preserve_aspect_ratio: bool,
    aspect_ratio_width: u32,
    aspect_ratio_height: u32,
}

#[repr(C)]
struct ClapPluginGui {
    is_api_supported: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    get_preferred_api:
        unsafe extern "C" fn(*const ClapPlugin, *mut *const c_char, *mut bool) -> bool,
    create: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    set_scale: unsafe extern "C" fn(*const ClapPlugin, f64) -> bool,
    get_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    can_resize: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    get_resize_hints: unsafe extern "C" fn(*const ClapPlugin, *mut ClapGuiResizeHints) -> bool,
    adjust_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    set_size: unsafe extern "C" fn(*const ClapPlugin, u32, u32) -> bool,
    set_parent: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    set_transient: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    suggest_title: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
    show: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    hide: unsafe extern "C" fn(*const ClapPlugin) -> bool,
}

#[repr(C)]
struct ClapHostGui {
    resize_hints_changed: unsafe extern "C" fn(*const ClapHost),
    request_resize: unsafe extern "C" fn(*const ClapHost, u32, u32) -> bool,
    request_show: unsafe extern "C" fn(*const ClapHost) -> bool,
    request_hide: unsafe extern "C" fn(*const ClapHost) -> bool,
    closed: unsafe extern "C" fn(*const ClapHost, bool),
}

// --- clap.timer-support ---

#[repr(C)]
struct ClapHostTimerSupport {
    register_timer: unsafe extern "C" fn(*const ClapHost, u32, *mut u32) -> bool,
    unregister_timer: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
}

#[repr(C)]
struct ClapPluginTimerSupport {
    on_timer: unsafe extern "C" fn(*const ClapPlugin, u32),
}

// --- clap.thread-check ---

#[repr(C)]
struct ClapHostThreadCheck {
    is_main_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
    is_audio_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
}

unsafe fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

// --- host-side state (the plugin calls back into this via ClapHost::host_data) ---

struct TimerEntry {
    id: u32,
    period: Duration,
    next_due: Instant,
}

struct HostState {
    timers: Vec<TimerEntry>,
    next_timer_id: u32,
    pending_resize: Option<(u32, u32)>,
    should_exit: bool,
}

static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: host_gui_noop,
    request_resize: host_gui_request_resize,
    request_show: host_gui_request_show,
    request_hide: host_gui_request_hide,
    closed: host_gui_closed,
};
static HOST_TIMER: ClapHostTimerSupport = ClapHostTimerSupport {
    register_timer: host_register_timer,
    unregister_timer: host_unregister_timer,
};
static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck {
    is_main_thread: host_is_main_thread,
    is_audio_thread: host_is_audio_thread,
};

unsafe extern "C" fn host_is_main_thread(_host: *const ClapHost) -> bool {
    true
}
unsafe extern "C" fn host_is_audio_thread(_host: *const ClapHost) -> bool {
    false
}

unsafe extern "C" fn host_gui_noop(_host: *const ClapHost) {}

unsafe extern "C" fn host_gui_request_resize(
    host: *const ClapHost,
    width: u32,
    height: u32,
) -> bool {
    let state = &mut *((*host).host_data as *mut HostState);
    println!("[host] plugin requested resize to {width}x{height}");
    state.pending_resize = Some((width, height));
    true
}

unsafe extern "C" fn host_gui_request_show(_host: *const ClapHost) -> bool {
    true
}

unsafe extern "C" fn host_gui_request_hide(_host: *const ClapHost) -> bool {
    true
}

unsafe extern "C" fn host_gui_closed(host: *const ClapHost, was_destroyed: bool) {
    println!("[host] plugin gui closed (was_destroyed={was_destroyed})");
    let state = &mut *((*host).host_data as *mut HostState);
    state.should_exit = true;
}

unsafe extern "C" fn host_register_timer(
    host: *const ClapHost,
    period_ms: u32,
    timer_id_out: *mut u32,
) -> bool {
    let state = &mut *((*host).host_data as *mut HostState);
    let id = state.next_timer_id;
    state.next_timer_id += 1;
    // "30 Hz should be allowed" per the spec — clamp anything shorter than
    // that up to our own event-loop tick (16ms) rather than rejecting it.
    let period = Duration::from_millis(period_ms.max(16) as u64);
    state.timers.push(TimerEntry {
        id,
        period,
        next_due: Instant::now() + period,
    });
    *timer_id_out = id;
    println!("[host] plugin registered timer id={id} period={period_ms}ms");
    true
}

unsafe extern "C" fn host_unregister_timer(host: *const ClapHost, timer_id: u32) -> bool {
    let state = &mut *((*host).host_data as *mut HostState);
    let before = state.timers.len();
    state.timers.retain(|t| t.id != timer_id);
    state.timers.len() != before
}

unsafe extern "C" fn host_get_extension(host: *const ClapHost, id: *const c_char) -> *const c_void {
    let id_str = c_str_to_string(id);
    match id_str.as_str() {
        "clap.gui" => &HOST_GUI as *const ClapHostGui as *const c_void,
        "clap.timer-support" => &HOST_TIMER as *const ClapHostTimerSupport as *const c_void,
        "clap.thread-check" => &HOST_THREAD_CHECK as *const ClapHostThreadCheck as *const c_void,
        other => {
            println!("[host] plugin asked for unimplemented host extension: {other}");
            let _ = host;
            std::ptr::null()
        }
    }
}
unsafe extern "C" fn host_noop(_host: *const ClapHost) {}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let default_path = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .map(|home| home.join(".clap").join("Vital.clap"))
        .expect("HOME not set");
    let path = args
        .get(1)
        .map(std::path::PathBuf::from)
        .unwrap_or(default_path);
    let requested_id = args.get(2).cloned();

    println!("Loading {}", path.display());

    unsafe {
        run(&path, requested_id.as_deref());
    }
}

unsafe fn run(path: &std::path::Path, requested_id: Option<&str>) {
    let lib = libloading::Library::new(path).expect("dlopen failed");
    let entry_ptr: *const ClapPluginEntry = {
        let sym: libloading::Symbol<*const ClapPluginEntry> =
            lib.get(b"clap_entry\0").expect("no clap_entry symbol");
        *sym
    };
    assert!(!entry_ptr.is_null(), "clap_entry is null");
    let entry = &*entry_ptr;
    println!(
        "CLAP ABI {}.{}.{}",
        entry.clap_version.major, entry.clap_version.minor, entry.clap_version.revision
    );

    let path_c = CString::new(path.to_string_lossy().as_bytes()).unwrap();
    assert!((entry.init)(path_c.as_ptr()), "entry.init failed");

    let factory_ptr =
        (entry.get_factory)(c"clap.plugin-factory".as_ptr()) as *const ClapPluginFactory;
    assert!(!factory_ptr.is_null(), "no plugin factory");
    let factory = &*factory_ptr;

    let count = (factory.get_plugin_count)(factory_ptr);
    println!("{count} plugin(s) in this file:");
    let mut chosen_id: Option<String> = None;
    for i in 0..count {
        let desc_ptr = (factory.get_plugin_descriptor)(factory_ptr, i);
        if desc_ptr.is_null() {
            continue;
        }
        let desc = &*desc_ptr;
        let id = c_str_to_string(desc.id);
        let name = c_str_to_string(desc.name);
        println!("  [{i}] id={id} name={name}");
        if chosen_id.is_none() {
            if let Some(want) = requested_id {
                if id == want {
                    chosen_id = Some(id.clone());
                }
            } else {
                chosen_id = Some(id.clone());
            }
        }
    }
    let plugin_id = chosen_id.expect("no matching plugin id found in this file");
    println!("Using plugin id: {plugin_id}");
    let plugin_id_c = CString::new(plugin_id).unwrap();

    let mut host_state = HostState {
        timers: Vec::new(),
        next_timer_id: 1,
        pending_resize: None,
        should_exit: false,
    };
    let host_name = CString::new("minimal DAW (clap_gui_probe)").unwrap();
    let host_vendor = CString::new("minimal DAW").unwrap();
    let host_url = CString::new("").unwrap();
    let host_version = CString::new("0.1.0").unwrap();
    let host = Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: &mut host_state as *mut HostState as *mut c_void,
        name: host_name.as_ptr(),
        vendor: host_vendor.as_ptr(),
        url: host_url.as_ptr(),
        version: host_version.as_ptr(),
        get_extension: host_get_extension,
        request_restart: host_noop,
        request_process: host_noop,
        request_callback: host_noop,
    });
    let host_ptr: *const ClapHost = &*host;

    let plugin_ptr = (factory.create_plugin)(factory_ptr, host_ptr, plugin_id_c.as_ptr());
    assert!(!plugin_ptr.is_null(), "create_plugin failed");
    let plugin = &*plugin_ptr;
    assert!((plugin.init)(plugin_ptr), "plugin.init failed");

    let gui_ptr = (plugin.get_extension)(plugin_ptr, c"clap.gui".as_ptr()) as *const ClapPluginGui;
    assert!(!gui_ptr.is_null(), "plugin has no clap.gui extension");
    let gui = &*gui_ptr;

    let api_x11 = CString::new("x11").unwrap();
    let supported = (gui.is_api_supported)(plugin_ptr, api_x11.as_ptr(), false);
    println!("x11 (embedded) api supported: {supported}");
    assert!(supported, "plugin doesn't support embedded x11 GUI");

    assert!(
        (gui.create)(plugin_ptr, api_x11.as_ptr(), false),
        "gui.create failed"
    );
    println!("gui created");

    let mut width: u32 = 0;
    let mut height: u32 = 0;
    assert!(
        (gui.get_size)(plugin_ptr, &mut width, &mut height),
        "gui.get_size failed"
    );
    println!("initial size: {width}x{height}");

    // --- our side: a plain X11 container window ---
    let (conn, screen_num) = x11rb::connect(None).expect("X11 connect failed");
    let screen = &conn.setup().roots[screen_num];
    let win_id = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win_id,
        screen.root,
        0,
        0,
        width as u16,
        height as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::EXPOSURE),
    )
    .unwrap();
    conn.change_property8(
        x11rb::protocol::xproto::PropMode::REPLACE,
        win_id,
        x11rb::protocol::xproto::AtomEnum::WM_NAME,
        x11rb::protocol::xproto::AtomEnum::STRING,
        b"CLAP GUI Probe (Vital)",
    )
    .unwrap();
    conn.map_window(win_id).unwrap();
    conn.flush().unwrap();
    println!("host container window mapped: {win_id:#x}");

    let window = ClapWindow {
        api: api_x11.as_ptr(),
        handle: win_id as u64,
    };
    assert!(
        (gui.set_parent)(plugin_ptr, &window),
        "gui.set_parent failed"
    );
    assert!((gui.show)(plugin_ptr), "gui.show failed");
    println!("gui shown — embedded in window {win_id:#x}. Close the window or Ctrl+C to quit.");

    // --- minimal event loop: pump X11 events for our container window,
    // service registered timers, and watch for the plugin telling us its
    // gui was closed. ---
    let tick = Duration::from_millis(8);
    loop {
        if host_state.should_exit {
            println!("exiting: plugin closed its gui");
            break;
        }
        while let Ok(Some(event)) = conn.poll_for_event() {
            match event {
                Event::DestroyNotify(e) if e.window == win_id => {
                    println!("our window was destroyed");
                    host_state.should_exit = true;
                }
                Event::ConfigureNotify(e) if e.window == win_id => {
                    println!("container resized/moved: {}x{}", e.width, e.height);
                }
                _ => {}
            }
        }
        if let Some((w, h)) = host_state.pending_resize.take() {
            conn.configure_window(
                win_id,
                &x11rb::protocol::xproto::ConfigureWindowAux::new()
                    .width(w)
                    .height(h),
            )
            .unwrap();
            conn.flush().unwrap();
        }
        let now = Instant::now();
        if let Some(gui_timer) = (plugin.get_extension)(plugin_ptr, c"clap.timer-support".as_ptr())
            .cast::<ClapPluginTimerSupport>()
            .as_ref()
        {
            for t in &mut host_state.timers {
                if now >= t.next_due {
                    (gui_timer.on_timer)(plugin_ptr, t.id);
                    t.next_due = now + t.period;
                }
            }
        }
        std::thread::sleep(tick);
    }

    (gui.destroy)(plugin_ptr);
    (plugin.destroy)(plugin_ptr);
    (entry.deinit)();
}
