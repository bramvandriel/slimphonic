//! `clap.latency` written once: the cell a plugin keeps its latency in, and
//! the extension answering from it.

use crate::Instance;
use clap_abi::{ffi_guard, ClapHost, ClapPlugin, ClapPluginLatency};
use std::sync::atomic::{AtomicU32, Ordering};

/// The latency in frames the plugin currently has, for `clap.latency.get`
/// (`[main-thread]`).
#[derive(Default)]
pub struct LatencyCell(AtomicU32);

impl LatencyCell {
    pub fn new(frames: u32) -> Self {
        Self(AtomicU32::new(frames))
    }

    /// Stores a latency that only the host's next `activate` reads, such as
    /// one fixed at `activate` itself.
    pub fn set(&self, frames: u32) {
        self.0.store(frames, Ordering::Relaxed);
    }

    pub fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }

    /// Stores `frames` and, when that changed the latency, asks the host to
    /// restart the plugin so it reads it (`clap_host.request_restart` is
    /// `[thread-safe]`, so `process` may call this; `latency.changed` is
    /// main-thread only). Nothing without a host. Returns whether it changed.
    ///
    /// # Safety
    /// `host` is null or the host the plugin was created with.
    pub unsafe fn publish(&self, host: *const ClapHost, frames: u32) -> bool {
        let changed = self.0.swap(frames, Ordering::Relaxed) != frames;
        if changed && !host.is_null() {
            ((*host).request_restart)(host);
        }
        changed
    }
}

/// Shared state with a latency, for [`Instance::latency_ext`].
pub trait PluginLatency {
    fn latency(&self) -> &LatencyCell;
}

impl<S: PluginLatency, A> Instance<S, A> {
    /// A whole `clap.latency` answering from the shared [`LatencyCell`].
    pub const fn latency_ext() -> ClapPluginLatency {
        ClapPluginLatency {
            get: Self::latency_get,
        }
    }

    unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
        ffi_guard(0, || Self::shared_of(plugin).latency().get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::CLAP_VERSION;
    use std::ffi::{c_char, c_void};

    static RESTARTS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "C" fn restart(_: *const ClapHost) {
        RESTARTS.fetch_add(1, Ordering::Relaxed);
    }
    unsafe extern "C" fn noop(_: *const ClapHost) {}
    unsafe extern "C" fn no_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    #[test]
    fn a_latency_cell_answers_the_host_and_publishes_only_a_change() {
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: no_extension,
            request_restart: restart,
            request_process: noop,
            request_callback: noop,
        };
        let cell = LatencyCell::new(7);
        assert_eq!(cell.get(), 7);
        unsafe {
            assert!(!cell.publish(&host, 7));
            assert_eq!(RESTARTS.load(Ordering::Relaxed), 0);
            assert!(cell.publish(&host, 31));
            assert_eq!((cell.get(), RESTARTS.load(Ordering::Relaxed)), (31, 1));
            assert!(
                cell.publish(std::ptr::null(), 0),
                "no host: stored, no call"
            );
        }
        assert_eq!((cell.get(), RESTARTS.load(Ordering::Relaxed)), (0, 1));
        cell.set(5);
        assert_eq!(cell.get(), 5);
    }
}
