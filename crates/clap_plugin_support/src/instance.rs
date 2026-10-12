//! The object behind a plugin's `plugin_data`, split by who may touch
//! what, so no `&mut` to the whole instance is ever formed.

use clap_abi::{ClapHost, ClapPlugin};
use std::cell::UnsafeCell;
use std::ffi::c_void;

/// One plugin instance: `shared` (typically atomics) is read and written
/// by every callback on any thread; `audio` is reached only through
/// [`Instance::audio_of`], from the callbacks CLAP never runs
/// concurrently with each other.
pub struct Instance<S, A> {
    /// The host, for its `[thread-safe]` callbacks (`request_restart`,
    /// `request_callback`, ...); null in unit tests.
    host: *const ClapHost,
    shared: S,
    audio: UnsafeCell<A>,
}

// SAFETY: `host` is never changed after construction; which host function
// may be called from which thread is the calling plugin's concern, the
// same rule as for any CLAP plugin. `shared` is only ever handed out as
// `&S`, so `S: Sync` covers it. `audio` is only dereferenced through
// `audio_of`, whose contract restricts it to `activate`, `deactivate`,
// `reset`, `start_processing`, `stop_processing` and `process`, plus
// `destroy`. CLAP runs `process`/`reset`/`start`/`stop_processing` on the
// audio thread only while activated, and `activate`/`deactivate`/`destroy`
// on the main thread only while not processing, so at most one
// `&mut A` exists at a time; it may be formed on either thread, which is
// what `A: Send` permits (the same bounds as `Mutex<A>: Sync`).
unsafe impl<S: Sync, A: Send> Sync for Instance<S, A> {}
// SAFETY: as above; moving the instance moves `S` and `A` with it.
unsafe impl<S: Send, A: Send> Send for Instance<S, A> {}

impl<S, A> Instance<S, A> {
    pub fn new(host: *const ClapHost, shared: S, audio: A) -> Self {
        Self {
            host,
            shared,
            audio: UnsafeCell::new(audio),
        }
    }

    /// Boxes the instance for `ClapPlugin::plugin_data`; [`Self::destroy`]
    /// frees it.
    pub fn into_plugin_data(self) -> *mut c_void {
        Box::into_raw(Box::new(self)) as *mut c_void
    }

    /// The audio state of an instance owned outright (tests).
    pub fn audio_mut(&mut self) -> &mut A {
        self.audio.get_mut()
    }

    /// The shared state of an instance owned outright (tests).
    pub fn shared(&self) -> &S {
        &self.shared
    }

    /// Both halves of an instance owned outright (tests).
    pub fn parts_mut(&mut self) -> (&S, &mut A) {
        (&self.shared, self.audio.get_mut())
    }

    /// # Safety
    /// `plugin` must be a live plugin whose `plugin_data` came from
    /// [`Self::into_plugin_data`] of this same `Instance<S, A>` type.
    unsafe fn of<'a>(plugin: *const ClapPlugin) -> &'a Self
    where
        Self: 'a,
    {
        &*((*plugin).plugin_data as *const Self)
    }

    /// The shared state, for any callback on any thread. Never `&mut`.
    ///
    /// # Safety
    /// As for every function here taking `plugin`: it must be a live
    /// plugin whose `plugin_data` came from [`Self::into_plugin_data`] of
    /// this same `Instance<S, A>` type.
    pub unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a S
    where
        Self: 'a,
    {
        &Self::of(plugin).shared
    }

    /// The host pointer given at creation (may be null).
    ///
    /// # Safety
    /// As for [`Self::shared_of`].
    pub unsafe fn host_of(plugin: *const ClapPlugin) -> *const ClapHost {
        Self::of(plugin).host
    }

    /// Asks the instance's host for `on_main_thread` (see
    /// [`crate::request_callback`]); any thread, nothing without a host.
    ///
    /// # Safety
    /// As for [`Self::shared_of`].
    pub unsafe fn request_callback(plugin: *const ClapPlugin) {
        crate::request_callback(Self::host_of(plugin));
    }

    /// The audio state. Only from `activate`, `deactivate`, `reset`,
    /// `start_processing`, `stop_processing` or `process`, once per call,
    /// and never kept past it.
    ///
    /// # Safety
    /// As for [`Self::shared_of`], plus the caller restriction above,
    /// which is what keeps this the only live `&mut A` (see the `Sync`
    /// argument on [`Instance`]).
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut A
    where
        Self: 'a,
    {
        &mut *Self::of(plugin).audio.get()
    }

    /// `clap_plugin.destroy`: frees the instance and the guarded plugin
    /// wrapper `clap_abi::into_guarded_plugin` made. Teardown beyond
    /// dropping (joining a worker thread, ...) belongs in a `Drop` impl on
    /// `S` or `A`.
    ///
    /// # Safety
    /// Called by the host only, once, on a plugin created with
    /// `plugin_data` from [`Self::into_plugin_data`] and wrapped by
    /// `clap_abi::into_guarded_plugin`.
    pub unsafe extern "C" fn destroy(plugin: *const ClapPlugin) {
        clap_abi::ffi_guard((), || {
            drop(Box::from_raw((*plugin).plugin_data as *mut Self));
            clap_abi::drop_guarded_plugin(plugin);
        })
    }
}
