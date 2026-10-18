//! The plugin side of `clap.render`: the host tells the plugin when it
//! renders offline (Export), so it may use a costlier, higher-quality
//! algorithm. A plugin whose latency or buffers depend on the mode rebuilds
//! them at its next activation; this module asks the host for that restart
//! when the mode changes while the plugin is active, and Export services it
//! before the render starts.
//!
//! A plugin opts in with [`PluginRender`] on its shared state, a static
//! `Plugin::render_ext()` answered for `CLAP_EXT_RENDER`, and
//! [`RenderMode::set_active`] from `activate` (true) and `deactivate`
//! (false). In `activate` it reads [`RenderMode::is_offline`].

use crate::Instance;
use clap_abi::{ffi_guard, ClapPlugin, ClapPluginRender, CLAP_RENDER_OFFLINE};
use std::sync::atomic::{AtomicBool, Ordering};

/// The mode the host last set and whether the plugin is activated.
#[derive(Default)]
pub struct RenderMode {
    offline: AtomicBool,
    active: AtomicBool,
}

impl RenderMode {
    /// Whether the host set the offline mode. Read in `activate` (and by
    /// the audio thread; a plain atomic).
    pub fn is_offline(&self) -> bool {
        self.offline.load(Ordering::Relaxed)
    }

    /// The plugin's activation code calls this: `true` at the end of
    /// `activate`, `false` in `deactivate`.
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    /// `clap.render.set`'s effect: stores the mode; true if it changed
    /// while the plugin is active, when the host must restart it for the
    /// change to apply.
    pub fn set(&self, offline: bool) -> bool {
        let changed = self.offline.swap(offline, Ordering::Relaxed) != offline;
        changed && self.active.load(Ordering::Relaxed)
    }
}

/// Shared state that supports `clap.render`.
pub trait PluginRender {
    fn render_mode(&self) -> &RenderMode;

    /// Whether the plugin can only run in real time (a proxy for hardware).
    fn has_hard_realtime_requirement(&self) -> bool {
        false
    }

    /// Whether a mode change needs the restart at all (a plugin whose
    /// rebuild would come out the same can say no); asked only when the
    /// mode changed while active.
    fn render_mode_needs_restart(&self) -> bool {
        true
    }

    /// After the mode was stored, before any restart request.
    fn render_mode_set(&self, _offline: bool) {}
}

impl<S: PluginRender, A> Instance<S, A> {
    /// A whole `clap.render` answering from the shared [`RenderMode`].
    pub const fn render_ext() -> ClapPluginRender {
        ClapPluginRender {
            has_hard_realtime_requirement: Self::render_hard_realtime,
            set: Self::render_set,
        }
    }

    unsafe extern "C" fn render_hard_realtime(plugin: *const ClapPlugin) -> bool {
        ffi_guard(false, || {
            Self::shared_of(plugin).has_hard_realtime_requirement()
        })
    }

    unsafe extern "C" fn render_set(plugin: *const ClapPlugin, mode: i32) -> bool {
        ffi_guard(false, || {
            let shared = Self::shared_of(plugin);
            let offline = mode == CLAP_RENDER_OFFLINE;
            let restart = shared.render_mode().set(offline);
            shared.render_mode_set(offline);
            let host = Self::host_of(plugin);
            if restart && shared.render_mode_needs_restart() && !host.is_null() {
                ((*host).request_restart)(host);
            }
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{ClapHost, CLAP_RENDER_REALTIME, CLAP_VERSION};
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Shared {
        mode: RenderMode,
    }

    impl PluginRender for Shared {
        fn render_mode(&self) -> &RenderMode {
            &self.mode
        }
    }

    type TestPlugin = Instance<Shared, ()>;

    static RESTARTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn restart(_: *const ClapHost) {
        RESTARTS.fetch_add(1, Ordering::Relaxed);
    }
    unsafe extern "C" fn noop(_: *const ClapHost) {}
    unsafe extern "C" fn no_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    fn host() -> ClapHost {
        ClapHost {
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
        }
    }

    /// A plugin object whose `plugin_data` is a `TestPlugin`; the rest of
    /// the vtable is never called.
    fn plugin(host: *const ClapHost) -> (ClapPlugin, *mut c_void) {
        unsafe extern "C" fn init(_: *const ClapPlugin) -> bool {
            true
        }
        unsafe extern "C" fn destroy(_: *const ClapPlugin) {}
        unsafe extern "C" fn activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
            true
        }
        unsafe extern "C" fn deactivate(_: *const ClapPlugin) {}
        unsafe extern "C" fn process(_: *const ClapPlugin, _: *const clap_abi::ClapProcess) -> i32 {
            0
        }
        unsafe extern "C" fn get_extension(
            _: *const ClapPlugin,
            _: *const c_char,
        ) -> *const c_void {
            std::ptr::null()
        }
        let data = TestPlugin::new(host, Shared::default(), ()).into_plugin_data();
        (
            ClapPlugin {
                desc: std::ptr::null(),
                plugin_data: data,
                init,
                destroy,
                activate,
                deactivate,
                start_processing: init,
                stop_processing: deactivate,
                reset: deactivate,
                process,
                get_extension,
                on_main_thread: deactivate,
            },
            data,
        )
    }

    /// While the plugin is active a mode change asks the host to restart it,
    /// and a repeat of the same mode does not; while inactive nothing is
    /// asked, but the mode is stored for the next activation.
    #[test]
    fn a_mode_change_while_active_requests_a_restart() {
        let host = host();
        let (plugin, data) = plugin(&host);
        let ext = TestPlugin::render_ext();
        let before = RESTARTS.load(Ordering::Relaxed);
        unsafe {
            assert!((ext.set)(&plugin, CLAP_RENDER_OFFLINE));
            assert_eq!(RESTARTS.load(Ordering::Relaxed), before, "inactive");
            let shared = TestPlugin::shared_of(&plugin);
            assert!(shared.mode.is_offline());

            shared.mode.set_active(true);
            assert!((ext.set)(&plugin, CLAP_RENDER_OFFLINE));
            assert_eq!(RESTARTS.load(Ordering::Relaxed), before, "no change");
            assert!((ext.set)(&plugin, CLAP_RENDER_REALTIME));
            assert_eq!(RESTARTS.load(Ordering::Relaxed), before + 1);
            assert!(!shared.mode.is_offline());
            assert!(!(ext.has_hard_realtime_requirement)(&plugin));
            drop(Box::from_raw(data as *mut TestPlugin));
        }
    }
}
