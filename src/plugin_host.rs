//! The GUI-side host of one plugin, shared by an effect slot and an instrument track: the
//! main-thread half (`NativeGui`) with the calls that reach it. The audio half stays with its
//! owner behind that owner's `AudioMutex`, so a restart or a state save takes it as a parameter.

use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use crate::lock::{AudioMutex, LockIgnorePoison};
use crate::plugin_gui::{
    GuiSupportedCache, NativeGui, RenderSwitch, RestartContext, RestartReport,
};

#[derive(Default)]
pub(crate) struct PluginHost {
    /// The plugin's main-thread half (`ClapMainThread` or `Vst3Gui`), behind its own mutex the
    /// audio thread never touches. `None` for LADSPA and for an empty instrument slot.
    native_gui: Mutex<Option<Box<dyn NativeGui>>>,
    /// Whether the plugin implements a native GUI, cached after the first check so a transient
    /// `try_lock` miss can't read as "no GUI" (Vital flickers); a VST3 answers by creating a
    /// view. Reset when the main-thread half is replaced: the answer belongs to one plugin.
    pub gui_supported_cache: GuiSupportedCache,
}

impl PluginHost {
    pub fn new(native_gui: Option<Box<dyn NativeGui>>) -> Self {
        Self {
            native_gui: Mutex::new(native_gui),
            gui_supported_cache: GuiSupportedCache::default(),
        }
    }

    /// Runs `f` on the main-thread half, if there is one.
    pub fn with_native_gui_mut<R>(&self, f: impl FnOnce(&mut dyn NativeGui) -> R) -> Option<R> {
        let mut guard = self.native_gui.lock_ignore_poison();
        Some(f(&mut **guard.as_mut()?))
    }

    /// Runs `f` on a CLAP plugin's main-thread half. Never touches the audio half.
    pub fn with_clap_main_thread<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapMainThread) -> R,
    ) -> Option<R> {
        self.with_native_gui_mut(|gui| gui.as_clap_main_mut().map(f))
            .flatten()
    }

    /// Swaps in a new main-thread half and forgets the old plugin's GUI answer under the same
    /// lock; the caller drops the returned old half outside its other locks.
    pub fn replace_native_gui(
        &self,
        new: Option<Box<dyn NativeGui>>,
    ) -> Option<Box<dyn NativeGui>> {
        let mut guard = self.native_gui.lock_ignore_poison();
        self.gui_supported_cache.reset();
        std::mem::replace(&mut *guard, new)
    }

    /// The owner's `Drop`: the main-thread half goes before the audio half (a VST3 controller
    /// and view must go before the processor).
    pub fn drop_native_gui(&self) {
        drop(self.native_gui.lock_ignore_poison().take());
    }

    /// Why the plugin's own process stopped (`NativeGui::failure`); `None` while it runs, and
    /// for a plugin in the app's process.
    pub fn failure(&self) -> Option<crate::plugin_gui::PluginFailure> {
        self.with_native_gui_mut(|gui| gui.failure()).flatten()
    }

    /// Whether the plugin's own process left a request unanswered and has not answered since
    /// (`NativeGui::not_responding`).
    pub fn not_responding(&self) -> bool {
        self.with_native_gui_mut(|gui| gui.not_responding())
            .unwrap_or(false)
    }

    /// Whether the plugin runs in a host child (`plugin_sandbox`).
    pub fn sandboxed(&self) -> bool {
        self.with_native_gui_mut(|gui| gui.sandboxed())
            .unwrap_or(false)
    }

    /// The plugin's current latency in samples, raw; `None` without a main-thread half.
    pub fn query_latency(&self) -> Option<u32> {
        self.with_native_gui_mut(|gui| gui.query_latency())
    }

    /// Main thread, once per frame: `NativeGui::tick`, then the latency if
    /// `NativeGui::latency_if_due` says it changed.
    pub fn tick(&self) -> Option<u32> {
        self.with_native_gui_mut(|gui| {
            gui.tick();
            gui.latency_if_due()
        })
        .flatten()
    }

    /// Runs `f` on the main-thread half with a `RestartContext` for `audio`
    /// (`with_restart_context`).
    fn with_restart_context<T, R>(
        &self,
        audio: &AudioMutex<T>,
        heartbeat: Option<&AtomicU64>,
        f: impl FnOnce(&mut dyn NativeGui, &RestartContext) -> R,
    ) -> Option<R> {
        self.with_native_gui_mut(|gui| with_restart_context(audio, heartbeat, |ctx| f(gui, ctx)))
    }

    /// Main thread: services the plugin's pending restart request; the owner stores what the
    /// report says (`settled`).
    pub fn service_restart<T>(
        &self,
        audio: &AudioMutex<T>,
        heartbeat: Option<&AtomicU64>,
    ) -> Option<RestartReport> {
        self.with_restart_context(audio, heartbeat, |gui, ctx| gui.service_restart(ctx))
            .flatten()
    }

    /// Main thread, Export: `NativeGui::set_render_offline`; `None` without a main-thread half.
    pub fn set_render_offline<T>(
        &self,
        audio: &AudioMutex<T>,
        offline: bool,
        heartbeat: Option<&AtomicU64>,
    ) -> Option<RenderSwitch> {
        self.with_restart_context(audio, heartbeat, |gui, ctx| {
            gui.set_render_offline(offline, ctx)
        })
    }

    /// The plugin's whole saved state for a project save or an undo step, with every host-side
    /// param change delivered first: by the callback while the stream runs (`heartbeat` is its
    /// counter), else by `flush` on the audio half, which a busy lock skips (something renders
    /// it after all; the save goes ahead). `None` for a plugin that keeps no state or declined.
    pub fn save_state<T: Send>(
        &self,
        audio: &AudioMutex<T>,
        heartbeat: Option<&AtomicU64>,
        flush: impl FnOnce(&mut T) + Send,
    ) -> Option<crate::plugin_source::SavedPluginState> {
        #[cfg(test)]
        crate::app_state::count_state_fetch();
        match heartbeat {
            Some(heartbeat) => {
                self.with_native_gui_mut(|gui| gui.await_param_delivery(heartbeat))?;
            }
            None => {
                let _ = crate::audio_role::run_as_audio_role(|| {
                    flush(&mut *audio.try_lock_audio().ok()?);
                    Some(())
                });
            }
        }
        self.with_native_gui_mut(|gui| gui.save_state()).flatten()
    }
}

/// Runs `f` with a `RestartContext` that takes `audio`'s lock as the audio thread's stand-in.
/// `heartbeat`: see `RestartContext`.
pub(crate) fn with_restart_context<T, R>(
    audio: &AudioMutex<T>,
    heartbeat: Option<&AtomicU64>,
    f: impl FnOnce(&RestartContext) -> R,
) -> R {
    let with_audio_lock = |f: &mut dyn FnMut()| {
        crate::lock::as_audio_thread(|| match audio.try_lock_audio() {
            Ok(_held) => {
                f();
                true
            }
            Err(_) => false,
        })
    };
    f(&RestartContext {
        heartbeat,
        with_audio_lock: &with_audio_lock,
    })
}

/// The latency and sidechain flag a finished restart leaves, `None` for `GaveUp` (nothing
/// changed). A refusal leaves the plugin inactive, so its latency reads 0.
pub(crate) fn settled(report: RestartReport) -> Option<(u32, bool)> {
    match report {
        RestartReport::Restarted {
            latency,
            has_sidechain,
        }
        | RestartReport::Reloaded {
            latency,
            has_sidechain,
        } => Some((latency, has_sidechain)),
        RestartReport::Refused { has_sidechain } => Some((0, has_sidechain)),
        RestartReport::GaveUp => None,
    }
}
