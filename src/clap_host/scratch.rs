//! `clap.scratch-memory/1` (host side): a buffer the plugin asks for at activation and
//! gets back, uninitialised, inside `process`. One per instance, not shared across
//! instances: the draft lets a host share one, this host does not need the saving.

use super::*;
use std::cell::UnsafeCell;
use std::sync::atomic::AtomicPtr;

/// 64-byte units, so the pointer `access` returns is cache-line aligned.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Line([u8; 64]);

/// The most a plugin may reserve: far above any real scratch need, so a bad size cannot
/// ask for gigabytes.
const MAX_SCRATCH_BYTES: u32 = 64 << 20;

/// Lives in `ClapHostData`.
#[derive(Default)]
pub(super) struct ScratchMemory {
    /// Written only by `reserve`/`release`, `[main-thread]`, never while the plugin
    /// processes (`reserve` refuses then; `release` runs after `deactivate`).
    buffer: UnsafeCell<Vec<Line>>,
    /// The buffer's start, or null: what the audio thread reads. A plain atomic load,
    /// no lock and no allocation.
    ptr: AtomicPtr<u8>,
}

// SAFETY: `buffer` is touched only by `reserve` and `release`, which run on the main
// thread while nothing processes the plugin, so the audio thread's pointer is never to
// freed memory. The audio thread reads `ptr` only; the bytes behind it are the
// plugin's to use during `process`, and the host never touches them then.
unsafe impl Sync for ScratchMemory {}
unsafe impl Send for ScratchMemory {}

impl ScratchMemory {
    /// Makes the buffer `size` bytes (a later call replaces the earlier). `false` if
    /// nothing can be reserved.
    fn reserve(&self, size: u32) -> bool {
        if size > MAX_SCRATCH_BYTES {
            return false;
        }
        let lines = (size as usize).div_ceil(64).max(1);
        let mut fresh = Vec::new();
        if fresh.try_reserve_exact(lines).is_err() {
            return false;
        }
        fresh.resize(lines, Line([0; 64]));
        // SAFETY: see the `Sync` impl.
        let buffer = unsafe { &mut *self.buffer.get() };
        self.ptr.store(std::ptr::null_mut(), Ordering::Release);
        *buffer = fresh;
        self.ptr
            .store(buffer.as_mut_ptr().cast(), Ordering::Release);
        true
    }

    /// Frees the buffer (deactivation releases the scratch memory).
    pub(super) fn release(&self) {
        self.ptr.store(std::ptr::null_mut(), Ordering::Release);
        // SAFETY: see the `Sync` impl.
        unsafe { *self.buffer.get() = Vec::new() };
    }
}

unsafe extern "C" fn host_scratch_reserve(
    host: *const ClapHost,
    scratch_size_bytes: u32,
    max_concurrency_hint: u32,
) -> bool {
    // One buffer for the whole instance: a plugin that wants several threads to have
    // their own is told no and may ask again for less.
    if max_concurrency_hint > 1 {
        return false;
    }
    let Some(data) = super::host_ext::main_thread_data(host, "clap_host_scratch_memory.reserve")
    else {
        return false;
    };
    // `[main-thread & being-activated]`: never while the plugin may be in `process`.
    if data.lifecycle.is_processing() {
        return false;
    }
    data.scratch.reserve(scratch_size_bytes)
}

/// `[audio-thread]`, called from inside `process`: a single atomic load.
unsafe extern "C" fn host_scratch_access(host: *const ClapHost) -> *mut c_void {
    if host.is_null() || (*host).host_data.is_null() {
        return std::ptr::null_mut();
    }
    let data = &*((*host).host_data as *const super::host_ext::ClapHostData);
    data.scratch.ptr.load(Ordering::Acquire).cast()
}

pub(super) static HOST_SCRATCH_MEMORY: ClapHostScratchMemory = ClapHostScratchMemory {
    reserve: host_scratch_reserve,
    access: host_scratch_access,
};

#[cfg(test)]
#[path = "scratch_tests.rs"]
mod tests;
