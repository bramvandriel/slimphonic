//! Calls a plugin makes into its host, null-safe (a unit test's plugin
//! has no host).

use clap_abi::ClapHost;
use std::ffi::c_char;

/// Asks the host to call the plugin's `on_main_thread` soon
/// (`clap_host.request_callback`, `[thread-safe]`: fine from `process`).
/// Nothing without a host.
///
/// # Safety
/// `host` is null or the host the plugin was created with, which outlives
/// the plugin.
pub unsafe fn request_callback(host: *const ClapHost) {
    if !host.is_null() {
        ((*host).request_callback)(host);
    }
}

/// The host's extension `id` (a NUL-terminated id, as `clap_abi`'s
/// `CLAP_EXT_*` constants are) as `T`; `None` without a host or if the
/// host doesn't offer it. CLAP allows `get_extension` from `init` on.
///
/// # Safety
/// As for [`request_callback`], and `T` must be the struct the host
/// answers `id` with. The reference lives as long as the host, so it may
/// be kept for the plugin's lifetime, never beyond.
pub unsafe fn host_extension<T>(host: *const ClapHost, id: &[u8]) -> Option<&'static T> {
    debug_assert_eq!(id.last(), Some(&0), "a NUL-terminated id");
    if host.is_null() {
        return None;
    }
    let ext = ((*host).get_extension)(host, id.as_ptr() as *const c_char) as *const T;
    ext.as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{ClapHostLatency, CLAP_EXT_LATENCY, CLAP_VERSION};
    use std::ffi::{c_void, CStr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLBACKS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn latency_changed(_: *const ClapHost) {}
    static LATENCY: ClapHostLatency = ClapHostLatency {
        changed: latency_changed,
    };
    unsafe extern "C" fn get_extension(_: *const ClapHost, id: *const c_char) -> *const c_void {
        if CStr::from_ptr(id).to_bytes_with_nul() == CLAP_EXT_LATENCY {
            &LATENCY as *const ClapHostLatency as *const c_void
        } else {
            std::ptr::null()
        }
    }
    unsafe extern "C" fn noop(_: *const ClapHost) {}
    unsafe extern "C" fn count_callback(_: *const ClapHost) {
        CALLBACKS.fetch_add(1, Ordering::Relaxed);
    }

    /// Without a host both are no-ops; with one, `request_callback` reaches
    /// it and `host_extension` answers what it offers, `None` otherwise.
    #[test]
    fn host_calls_are_null_safe_and_reach_the_host() {
        unsafe {
            request_callback(std::ptr::null());
            assert!(
                host_extension::<ClapHostLatency>(std::ptr::null(), CLAP_EXT_LATENCY).is_none()
            );
        }
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension,
            request_restart: noop,
            request_process: noop,
            request_callback: count_callback,
        };
        unsafe {
            request_callback(&host);
            assert_eq!(CALLBACKS.load(Ordering::Relaxed), 1);
            let latency = host_extension::<ClapHostLatency>(&host, CLAP_EXT_LATENCY);
            assert!(std::ptr::eq(latency.unwrap(), &LATENCY));
            assert!(host_extension::<ClapHostLatency>(&host, b"clap.nope\0").is_none());
        }
    }
}
