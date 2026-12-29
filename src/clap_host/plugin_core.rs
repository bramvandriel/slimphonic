//! `ClapPluginCore` (one hosted instance, shared by both halves), its load
//! and activation, the warm-up block, state output and the context menu.

use super::*;
use crate::plugin_source::MAX_PLUGIN_STATE_BYTES;

/// Every extension id the host asks a plugin for (stable ids and the draft ids its header calls
/// compatible), in the order the contract goldens record which of them answer. A new query joins
/// this list: `contract_tests` checks it against the sources. `clap.state-context` and
/// `clap.undo` are not queried on the plugin; they stay listed to keep the recorded contract.
#[cfg(test)]
pub(super) const QUERIED_EXTENSIONS: &[&[u8]] = &[
    CLAP_EXT_AUDIO_PORTS,
    CLAP_EXT_NOTE_PORTS,
    CLAP_EXT_VOICE_INFO,
    CLAP_EXT_PARAMS,
    CLAP_EXT_STATE,
    CLAP_EXT_LATENCY,
    CLAP_EXT_TAIL,
    CLAP_EXT_GUI,
    CLAP_EXT_TIMER_SUPPORT,
    CLAP_EXT_THREAD_POOL,
    CLAP_EXT_CONTEXT_MENU,
    CLAP_EXT_PRESET_LOAD,
    CLAP_EXT_STATE_CONTEXT,
    CLAP_EXT_UNDO,
    CLAP_EXT_NOTE_NAME,
    CLAP_EXT_SAMPLER_PLAYHEAD,
    CLAP_EXT_SAMPLER_SLICES,
    CLAP_EXT_DYNAMICS_METER,
    CLAP_EXT_ENVELOPE_PHASE,
    CLAP_EXT_SWEEP,
    CLAP_EXT_KEY_RANGE,
    CLAP_EXT_SOUNDFONT,
    CLAP_EXT_DRUMKIT_LAYERS,
    CLAP_EXT_DRUMKIT_PAD,
    CLAP_EXT_LUTHIER_READOUTS,
    CLAP_EXT_ZUIVER_READOUTS,
    CLAP_EXT_MINI_CURVE_DISPLAY,
    CLAP_EXT_RENDER,
    CLAP_EXT_TRACK_INFO,
    CLAP_EXT_PARAM_INDICATION,
    CLAP_EXT_POSIX_FD_SUPPORT,
    CLAP_EXT_VOICE_INFO_COMPAT,
    CLAP_EXT_CONTEXT_MENU_COMPAT,
    CLAP_EXT_PRESET_LOAD_COMPAT,
    CLAP_EXT_TRACK_INFO_COMPAT,
    CLAP_EXT_PARAM_INDICATION_COMPAT,
];

/// A `clap.context-menu` item decoded for `ui/effects_ui.rs`.
pub(crate) enum ClapMenuItem {
    Entry {
        label: String,
        enabled: bool,
        action_id: u32,
    },
    CheckEntry {
        label: String,
        enabled: bool,
        checked: bool,
        action_id: u32,
    },
    Separator,
    BeginSubmenu {
        label: String,
        enabled: bool,
    },
    EndSubmenu,
    Title {
        title: String,
        enabled: bool,
    },
}

/// A `clap.note-name` entry; a `key` of `-1` means "any". The entry's port
/// and channel are dropped: the piano roll is single-port. Serialized for a sandboxed
/// plugin's host child, which sends its plugin's list to the app.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClapNoteNameEntry {
    pub name: String,
    pub key: i16,
}

/// Every item kind this host knows how to decode — used both to answer
/// `supports` honestly and to decode `add_item`.
unsafe extern "C" fn context_menu_builder_supports(
    _builder: *const ClapContextMenuBuilder,
    item_kind: u32,
) -> bool {
    matches!(
        item_kind,
        CLAP_CONTEXT_MENU_ITEM_ENTRY
            | CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY
            | CLAP_CONTEXT_MENU_ITEM_SEPARATOR
            | CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU
            | CLAP_CONTEXT_MENU_ITEM_END_SUBMENU
            | CLAP_CONTEXT_MENU_ITEM_TITLE
    )
}
/// `builder.ctx` is a `*mut Vec<ClapMenuItem>` for the `populate` call.
unsafe extern "C" fn context_menu_builder_add_item(
    builder: *const ClapContextMenuBuilder,
    item_kind: u32,
    item_data: *const c_void,
) -> bool {
    let items = &mut *((*builder).ctx as *mut Vec<ClapMenuItem>);
    match item_kind {
        CLAP_CONTEXT_MENU_ITEM_ENTRY => {
            let e = &*(item_data as *const ClapContextMenuEntry);
            items.push(ClapMenuItem::Entry {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
                action_id: e.action_id,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY => {
            let e = &*(item_data as *const ClapContextMenuCheckEntry);
            items.push(ClapMenuItem::CheckEntry {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
                checked: e.is_checked,
                action_id: e.action_id,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_SEPARATOR => items.push(ClapMenuItem::Separator),
        CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU => {
            let e = &*(item_data as *const ClapContextMenuSubmenu);
            items.push(ClapMenuItem::BeginSubmenu {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_END_SUBMENU => items.push(ClapMenuItem::EndSubmenu),
        CLAP_CONTEXT_MENU_ITEM_TITLE => {
            let e = &*(item_data as *const ClapContextMenuItemTitle);
            items.push(ClapMenuItem::Title {
                title: c_str_to_string(e.title),
                enabled: e.is_enabled,
            });
        }
        _ => return false,
    }
    true
}

/// One hosted CLAP instance: the library, the host structs the plugin
/// points into, the plugin pointer and every extension pointer. Shared,
/// through an `Arc`, by the audio half (`ClapEffect`/`ClapInstrument`) and
/// the main-thread half (`ClapMainThread`); dropping the last one
/// deactivates and destroys the plugin, so the host state it points into
/// outlives `destroy()` by construction.
pub(crate) struct ClapPluginCore {
    _library: Arc<LeakedLibrary>,
    pub(super) _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    // `ClapHost::host_data` points into this.
    pub(super) host_data: Box<ClapHostData>,
    /// `ClapHostData::gui` points into this. Only `[main-thread]` host
    /// callbacks and `ClapMainThread` touch it, each deriving a `&mut`
    /// just for its own body, never across a call into the plugin.
    gui_host: Box<std::cell::UnsafeCell<ClapGuiHostState>>,
    pub(super) plugin_ptr: *const ClapPlugin,
    /// `clap.params`, null if the plugin has none.
    pub(super) params_ext: *const ClapPluginParams,
    /// The real CLAP id of each param, by index (ids need not be
    /// positional).
    pub(super) param_ids: Vec<u32>,
    /// Each param's `clap_param_info.cookie`, by index, sent back in every
    /// event that addresses it. The spec lets a host send null, and says a
    /// plugin must cope, but some do not: Charlatan 3 crashes on its first
    /// param event with a null cookie (2026-11-04). Atomic because a
    /// `RESCAN_INFO` re-read (main thread) refreshes them while the audio
    /// half reads them.
    pub(super) param_cookies: Vec<std::sync::atomic::AtomicPtr<std::ffi::c_void>>,
    latency_ext: Option<*const ClapPluginLatency>,
    tail_ext: Option<*const ClapPluginTail>,
    /// `clap.render`, `None` for a plugin that doesn't care.
    render_ext: Option<*const ClapPluginRender>,
    pub(super) state_ext: Option<*const ClapPluginState>,
    pub(super) context_menu_ext: Option<*const ClapPluginContextMenu>,
    pub(super) preset_load_ext: Option<*const ClapPluginPresetLoad>,
    /// The library's preset-discovery factory: which files this plugin opens, and whether one
    /// is for it (`preset_discovery.rs`). `None` when the library has none.
    pub(super) preset_discovery: Arc<PresetDiscovery>,
    /// The plugin's CLAP id, as a preset names it.
    pub(super) plugin_id: String,
    /// `clap.note-name` (the Drum Kit names its pads).
    pub(super) note_name_ext: Option<*const ClapPluginNoteName>,
    /// Slimphonic's own extensions, `None` on every other plugin.
    pub(super) drumkit_pad_ext: Option<*const ClapPluginDrumkitPad>,
    pub(super) drumkit_layers_ext: Option<*const ClapPluginDrumkitLayers>,
    pub(super) sampler_playhead_ext: Option<*const ClapPluginSamplerPlayhead>,
    pub(super) sampler_slices_ext: Option<*const ClapPluginSamplerSlices>,
    pub(super) dynamics_meter_ext: Option<*const ClapPluginDynamicsMeter>,
    pub(super) envelope_phase_ext: Option<*const ClapPluginEnvelopePhase>,
    pub(super) sweep_ext: Option<*const ClapPluginSweep>,
    pub(super) key_range_ext: Option<*const ClapPluginKeyRange>,
    pub(super) soundfont_ext: Option<*const ClapPluginSoundfont>,
    pub(super) luthier_readouts_ext: Option<*const ClapPluginLuthierReadouts>,
    pub(super) zuiver_readouts_ext: Option<*const ClapPluginZuiverReadouts>,
    /// `clap.track-info` (or its draft id): told when the track changes.
    pub(super) track_info_ext: Option<*const ClapPluginTrackInfo>,
    pub(super) voice_info_ext: Option<*const ClapPluginVoiceInfo>,
    /// `clap.param-indication` (or its draft id).
    pub(super) param_indication_ext: Option<*const ClapPluginParamIndication>,
    /// `clap.posix-fd-support`'s `on_fd`, for the fds the plugin registers.
    pub(super) posix_fd_ext: Option<*const ClapPluginPosixFdSupport>,
    /// The rate the plugin was last activated at, so a restart activates it
    /// at the same one.
    sample_rate: std::sync::atomic::AtomicU32,
    /// The block size every activation promises (`max_frames_count`).
    pub(super) max_block: usize,
    /// An instrument without `clap.audio-ports` is assumed to have one
    /// stereo output (`query_ports`); an effect without it has no ports.
    pub(super) default_stereo_output: bool,
    /// `request_restart`'s handshake with the audio half; see `restart.rs`.
    pub(super) restart: super::restart::RestartHandshake,
    /// A save's request that every host-side param change reach the
    /// plugin (`ClapMainThread::await_param_delivery`); the audio half
    /// acknowledges once a block delivered everything pending when it
    /// read the request.
    pub(super) param_delivery: crate::param_mirror::ParamDeliveryGate,
    /// The port buffers the load's warm-up block used, for the audio half
    /// to take (`take_ports`) before the core is shared.
    initial_ports: Option<PortBuffers>,
    /// `warm_up` calls, for the tests.
    #[cfg(test)]
    pub(super) warm_ups: std::sync::atomic::AtomicU32,
}

// SAFETY: every pointer is fixed at construction. `[main-thread]` calls
// run on the main thread only: through `&mut ClapMainThread`, behind a
// GUI-only mutex (`TrackHandle::native_gui`, `EffectSlot::native_gui`), or
// through the audio half while the main thread holds its mutex.
// `[audio-thread]` calls go through `&mut ClapEffect`/`ClapInstrument`,
// behind the audio mutex, or through `run_as_audio_role` while nothing
// processes the plugin. CLAP allows the two sets to overlap. `gui_host`
// is touched only on the main thread, synchronously inside a main-thread
// call or `Drop`. The atomics are the only state both halves write, and
// the only state `[thread-safe]` host callbacks (`request_callback`,
// `latency_changed`, `clap.gui`'s `request_resize`/`closed`, ...) touch.
unsafe impl Send for ClapPluginCore {}
unsafe impl Sync for ClapPluginCore {}

impl ClapPluginCore {
    /// The port buffers of the load's warm-up block, for the audio half.
    /// Before the core is shared; panics if taken twice.
    pub(super) fn take_ports(&mut self) -> PortBuffers {
        self.initial_ports
            .take()
            .expect("port buffers are taken once")
    }

    /// Whether the plugin is activated and processing, so the audio half
    /// may call `process` (after a refused `reactivate` it isn't).
    pub(super) fn is_processing(&self) -> bool {
        self.host_data.lifecycle.is_processing()
    }

    /// The spec's full cycle for a new sample rate: `stop_processing` and
    /// `start_processing` on an audio-role thread, `deactivate` and
    /// `activate` here. Main thread, while nothing processes the plugin.
    /// `false` if it refused to activate or start; it then stays stopped.
    /// The audio half's own `ports` serve the warm-up: its port set
    /// doesn't change, so they are not rebuilt.
    pub(super) fn reactivate(
        &self,
        sample_rate: u32,
        max_block: usize,
        ports: &mut PortBuffers,
    ) -> bool {
        self.stop_processing();
        let started = self.activate_and_start(sample_rate, max_block);
        if started {
            self.warm_up(ports, max_block);
        }
        started
    }

    /// `deactivate` (if active), `activate` at `sample_rate`, then
    /// `start_processing` on an audio-role thread. Main thread, with
    /// processing already stopped and nothing processing the plugin.
    /// `false` if the plugin refused either; it is then inactive, or active
    /// but not processing, and the audio half leaves it alone.
    pub(super) fn activate_and_start(&self, sample_rate: u32, max_block: usize) -> bool {
        debug_assert!(!self.is_processing(), "stopped before a reactivation");
        let plugin = unsafe { &*self.plugin_ptr };
        self.host_data
            .lifecycle
            .deactivate_if_active(|| unsafe { (plugin.deactivate)(self.plugin_ptr) });
        // The audio-role thread gets the entry point and the pointer, not
        // `&ClapPlugin` (whose raw pointers aren't `Sync`).
        struct PluginPtr(*const ClapPlugin);
        // SAFETY: only the helper thread touches it, while this one waits.
        unsafe impl Send for PluginPtr {}
        let start = PluginPtr(self.plugin_ptr);
        let started = self.host_data.lifecycle.activate_and_start(
            || unsafe {
                (plugin.activate)(self.plugin_ptr, sample_rate as f64, 1, max_block as u32)
            },
            move || unsafe {
                let start = start;
                ((*start.0).start_processing)(start.0)
            },
        );
        if self.host_data.lifecycle.is_activated() {
            self.sample_rate.store(sample_rate, Ordering::Relaxed);
        }
        started
    }

    /// The rate of the last activation.
    pub(super) fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed)
    }

    /// Whether the plugin is activated (a refused activation leaves it
    /// inactive).
    pub(super) fn is_activated(&self) -> bool {
        self.host_data.lifecycle.is_activated()
    }

    /// The buffers for every audio port the plugin declares now, sized
    /// for `max_block`; see `default_stereo_output`. `[main-thread]`.
    pub(super) fn query_ports(&self) -> PortBuffers {
        // SAFETY: main thread; the plugin pointer lives as long as `self`.
        unsafe {
            let plugin = &*self.plugin_ptr;
            let has_ext =
                query_ext::<ClapPluginAudioPorts>(plugin, self.plugin_ptr, CLAP_EXT_AUDIO_PORTS)
                    .is_some();
            if self.default_stereo_output && !has_ext {
                let main_stereo = PortSpec {
                    channels: 2,
                    flags: CLAP_AUDIO_PORT_IS_MAIN,
                };
                PortBuffers::from_specs(&[], &[main_stereo], self.max_block)
            } else {
                PortBuffers::query(self.plugin_ptr, self.max_block)
            }
        }
    }

    /// The dialect notes go out in: the first note input port's
    /// (`clap.note-ports`), CLAP's when accepted, CLAP without the
    /// extension. `[main-thread]`.
    pub(super) fn note_dialect(&self) -> u32 {
        // SAFETY: main thread; the plugin pointer lives as long as `self`.
        unsafe {
            let plugin = &*self.plugin_ptr;
            let mut dialect = CLAP_NOTE_DIALECT_CLAP;
            if let Some(ext) =
                query_ext::<ClapPluginNotePorts>(plugin, self.plugin_ptr, CLAP_EXT_NOTE_PORTS)
            {
                let count = ((*ext).count)(self.plugin_ptr, true);
                let mut info: ClapNotePortInfo = std::mem::zeroed();
                if count > 0 && ((*ext).get)(self.plugin_ptr, 0, true, &mut info) {
                    // `preferred_dialect` is only a preference.
                    dialect = if info.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0 {
                        CLAP_NOTE_DIALECT_CLAP
                    } else {
                        info.preferred_dialect
                    };
                }
            }
            dialect
        }
    }

    /// Whether the plugin declares a note input port (`clap.note-ports`);
    /// without the extension it has none. `[main-thread]`.
    pub(super) fn has_note_input(&self) -> bool {
        // SAFETY: main thread; the plugin pointer lives as long as `self`.
        unsafe {
            let plugin = &*self.plugin_ptr;
            query_ext::<ClapPluginNotePorts>(plugin, self.plugin_ptr, CLAP_EXT_NOTE_PORTS)
                .is_some_and(|ext| ((*ext).count)(self.plugin_ptr, true) > 0)
        }
    }

    /// Whether the plugin declares a note output port (`clap.note-ports`): a
    /// MIDI effect whose notes the host collects. `[main-thread]`.
    pub(super) fn has_note_output(&self) -> bool {
        // SAFETY: main thread; the plugin pointer lives as long as `self`.
        unsafe {
            let plugin = &*self.plugin_ptr;
            query_ext::<ClapPluginNotePorts>(plugin, self.plugin_ptr, CLAP_EXT_NOTE_PORTS)
                .is_some_and(|ext| ((*ext).count)(self.plugin_ptr, false) > 0)
        }
    }

    /// The audio ports' names, inputs then outputs. `[main-thread]`.
    #[cfg(test)]
    pub(super) fn audio_port_names(&self) -> Vec<String> {
        // SAFETY: main thread; the plugin pointer lives as long as `self`.
        unsafe {
            let plugin = &*self.plugin_ptr;
            let Some(ext) =
                query_ext::<ClapPluginAudioPorts>(plugin, self.plugin_ptr, CLAP_EXT_AUDIO_PORTS)
            else {
                return Vec::new();
            };
            let mut names = Vec::new();
            for is_input in [true, false] {
                for i in 0..((*ext).count)(self.plugin_ptr, is_input).min(MAX_AUDIO_PORTS) {
                    let mut info: ClapAudioPortInfo = std::mem::zeroed();
                    if ((*ext).get)(self.plugin_ptr, i, is_input, &mut info) {
                        let last = info.name.len() - 1;
                        info.name[last] = 0;
                        names.push(c_str_to_string(info.name.as_ptr()));
                    }
                }
            }
            names
        }
    }

    /// Renders one silent `max_block`-frame block on an audio-role thread
    /// right after every (re)activation, before the audio thread can
    /// process the instance: a new one isn't published yet, and a
    /// reactivation runs with no stream. Plugins that allocate lazily on
    /// their first `process` (Vital: ≈8.4 MB in `setOversampleAmount` →
    /// `Delay::setMaxSamples`) then do it here, not on the audio thread.
    ///
    /// Nothing audible changes: the block has no events, silent inputs, a
    /// stopped transport and no steady time, which is what any host sends
    /// first after `start_processing`. It still runs with the default
    /// params, before the project's values arrive, so state it leaves
    /// behind (an envelope follower, a gain smoother, an LFO's phase)
    /// could colour the first real block; `reset` right after it (CLAP:
    /// "clears all buffers, ... filters, oscillators, envelopes, lfo")
    /// puts that back while keeping whatever the block allocated. The
    /// output is discarded and the status ignored: a failing plugin shows
    /// that on its first real block. The audio halves count steady time
    /// on their own from 0, which "not available" (`-1`) here leaves
    /// valid.
    pub(super) fn warm_up(&self, ports: &mut PortBuffers, max_block: usize) {
        crate::audio_role::run_as_audio_role(|| unsafe {
            process_silent_block(self.plugin_ptr, ports, max_block);
            ((*self.plugin_ptr).reset)(self.plugin_ptr);
        });
        #[cfg(test)]
        self.warm_ups.fetch_add(1, Ordering::Relaxed);
    }

    /// `stop_processing`, if processing, on this thread, which is the
    /// audio thread: the audio half suspending for a restart
    /// (`plugin_restart::RestartHandshake::audio_gate`).
    pub(super) fn stop_processing_here(&self) {
        self.host_data
            .lifecycle
            .stop_here(|| unsafe { ((*self.plugin_ptr).stop_processing)(self.plugin_ptr) });
    }

    /// Lets the plugin sleep: `stop_processing` on this thread, the audio
    /// thread, while it stays processing for the gate (`plugin_sleep.rs`).
    pub(super) fn sleep_here(&self) {
        self.host_data
            .lifecycle
            .sleep_here(|| unsafe { ((*self.plugin_ptr).stop_processing)(self.plugin_ptr) });
    }

    /// Wakes a sleeping plugin: `start_processing` on this thread, the
    /// audio thread. `false` if it may not be called (it refused to start,
    /// which shuts the gate, or isn't processing).
    pub(super) fn wake_here(&self) -> bool {
        self.host_data
            .lifecycle
            .wake_here(|| unsafe { ((*self.plugin_ptr).start_processing)(self.plugin_ptr) })
    }

    /// Whether the audio half let the plugin sleep.
    pub(super) fn is_asleep(&self) -> bool {
        self.host_data.lifecycle.is_asleep()
    }

    /// `stop_processing`, if processing, on an audio-role thread. The
    /// caller guarantees nothing processes the plugin any more.
    pub(super) fn stop_processing(&self) {
        self.host_data
            .lifecycle
            .stop_as_role(|| unsafe { ((*self.plugin_ptr).stop_processing)(self.plugin_ptr) });
    }

    /// The main-thread host state. SAFETY: main thread only, and the
    /// reference must not live across a call into the plugin (whose host
    /// callbacks derive their own).
    #[allow(clippy::mut_from_ref)]
    pub(super) unsafe fn gui_host(&self) -> &mut ClapGuiHostState {
        &mut *self.gui_host.get()
    }

    /// The instance's run loop, as a pointer for `RunLoop::service_timers`/
    /// `service_fds`, which call into the plugin and so may hold no
    /// reference across those calls. Main thread only.
    pub(super) fn run_loop_ptr(&self) -> *mut ClapRunLoop {
        // SAFETY: a place projection, no reference formed.
        unsafe { std::ptr::addr_of_mut!((*self.gui_host.get()).run_loop) }
    }

    /// Latest-wins ack from the audio half; `request` is what it
    /// read from `param_delivery.requested()` before building that block's events.
    /// Also ends a plugin's `request_flush`: a `process` or `flush` call
    /// just served it.
    pub(super) fn acknowledge_flush(&self, request: u64) {
        if self.host_data.flush_forced.load(Ordering::Relaxed) {
            self.host_data.flush_forced.store(false, Ordering::Release);
        }
        self.param_delivery.acknowledge(request);
    }

    /// Runs `load` (a host-initiated `clap.state.load`) with the plugin's
    /// `clap_host_state.mark_dirty` ignored: a plugin that reports its own
    /// load as a change must not make an opened project, or an undone one,
    /// read as unsaved. Main thread only.
    pub(super) fn while_host_loads_state<R>(&self, load: impl FnOnce() -> R) -> R {
        self.host_data.readouts.while_host_loads_state(load)
    }

    /// The instance's dirty epoch, bumped for a state change the host made
    /// on the user's behalf (a preset, a pad sample), which the plugin may
    /// not report itself.
    pub(super) fn host_changed_state(&self) {
        self.host_data.readouts.mark_state_dirty();
    }
}

// Calls both halves make, each on the thread its CLAP annotation names.
impl ClapPluginCore {
    /// `clap.params.get_value` for the param at `index` (`[main-thread]`);
    /// `None` without the extension or if the plugin refuses.
    pub(super) fn live_param_value(&self, index: usize) -> Option<f32> {
        let id = *self.param_ids.get(index)?;
        if self.params_ext.is_null() {
            return None;
        }
        let mut out = 0.0f64;
        #[cfg(test)]
        plugin_calls::note_get_value();
        let ok = unsafe { ((*self.params_ext).get_value)(self.plugin_ptr, id, &mut out) };
        let value = out as f32;
        (ok && value.is_finite()).then_some(value)
    }

    /// The plugin's full `clap.state` blob (a synth's patch, a drum kit's
    /// pads, ...); `None` without the extension or if it declines.
    /// `[main-thread]`.
    pub(super) fn save_state(&self) -> Option<Vec<u8>> {
        let ext = self.state_ext?;
        let mut out = VecOStream(Vec::new());
        let stream = ClapOStream {
            ctx: &mut out as *mut VecOStream as *mut c_void,
            write: vec_ostream_write,
        };
        unsafe { ((*ext).save)(self.plugin_ptr, &stream) }.then_some(out.0)
    }

    /// `clap.latency.get` (`[main-thread]`), 0 without the extension.
    /// `clap.voice-info.get` (`[main-thread & active]`: not asked of an
    /// instance a refused reactivation left inactive).
    pub(super) fn read_voice_info(&self) -> Option<ClapVoiceInfo> {
        let ext = self.voice_info_ext?;
        if !self.is_processing() {
            return None;
        }
        let mut info = ClapVoiceInfo::default();
        unsafe { ((*ext).get)(self.plugin_ptr, &mut info) }.then_some(info)
    }

    /// `[main-thread & active]`: 0 for an instance a refused activation
    /// left inactive.
    pub(super) fn latency(&self) -> u32 {
        if !self.is_activated() {
            return 0;
        }
        match self.latency_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        }
    }

    /// `clap.tail.get` (`[main-thread,audio-thread]`), `None` without the
    /// extension; `i32::MAX` or more is an infinite tail. Read by the audio
    /// half after a block that returned `CLAP_PROCESS_TAIL` (`sleep.rs`).
    pub(super) fn tail(&self) -> Option<u32> {
        self.tail_ext
            .map(|ext| unsafe { ((*ext).get)(self.plugin_ptr) })
    }

    /// `clap.render.has_hard_realtime_requirement` (`[main-thread]`); `false`
    /// without the extension.
    pub(super) fn has_hard_realtime_requirement(&self) -> bool {
        self.render_ext
            .is_some_and(|ext| unsafe { ((*ext).has_hard_realtime_requirement)(self.plugin_ptr) })
    }

    /// `clap.render.set` (`[main-thread]`); `None` without the extension,
    /// else whether the plugin applied the mode.
    pub(super) fn set_render_mode(&self, offline: bool) -> Option<bool> {
        let ext = self.render_ext?;
        let mode = if offline {
            CLAP_RENDER_OFFLINE
        } else {
            CLAP_RENDER_REALTIME
        };
        Some(unsafe { ((*ext).set)(self.plugin_ptr, mode) })
    }

    /// The plugin's menu items for a target (`GLOBAL`/`PARAM`); empty if
    /// unsupported. `[main-thread]`.
    pub(super) fn context_menu_populate(
        &self,
        target_kind: u32,
        target_id: u32,
    ) -> Vec<ClapMenuItem> {
        let Some(ext) = self.context_menu_ext else {
            return Vec::new();
        };
        let mut items: Vec<ClapMenuItem> = Vec::new();
        unsafe {
            let target = ClapContextMenuTarget {
                kind: target_kind,
                id: target_id,
            };
            let builder = ClapContextMenuBuilder {
                ctx: &mut items as *mut Vec<ClapMenuItem> as *mut c_void,
                add_item: context_menu_builder_add_item,
                supports: context_menu_builder_supports,
            };
            ((*ext).populate)(self.plugin_ptr, &target, &builder);
        }
        items
    }

    /// Performs `action_id` from `context_menu_populate`. `[main-thread]`.
    pub(super) fn context_menu_perform(
        &self,
        target_kind: u32,
        target_id: u32,
        action_id: u32,
    ) -> bool {
        let Some(ext) = self.context_menu_ext else {
            return false;
        };
        unsafe {
            let target = ClapContextMenuTarget {
                kind: target_kind,
                id: target_id,
            };
            ((*ext).perform)(self.plugin_ptr, &target, action_id)
        }
    }

    /// Loads the preset file at `path` (the only location kind this host
    /// supports), the preset `load_key` names inside it when the plugin gave one.
    /// Returns whether the call was accepted; the result
    /// arrives via `ClapMainThread::take_preset_result`. `[main-thread]`.
    pub(super) fn load_preset(&self, path: &str, load_key: Option<&str>) -> bool {
        let Some(ext) = self.preset_load_ext else {
            return false;
        };
        let Ok(location) = std::ffi::CString::new(path) else {
            return false;
        };
        let key = match load_key.map(std::ffi::CString::new) {
            Some(Ok(key)) => Some(key),
            Some(Err(_)) => return false,
            None => None,
        };
        unsafe {
            ((*ext).from_location)(
                self.plugin_ptr,
                CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                location.as_ptr(),
                key.as_ref().map_or(std::ptr::null(), |k| k.as_ptr()),
            )
        }
    }

    /// Calls `on_main_thread` if `readouts` holds a request
    /// (`request_callback`). `[main-thread]`.
    #[cfg(test)]
    pub(super) fn run_requested_main_thread_callback(
        &self,
        readouts: &crate::plugin_readouts::PluginReadouts,
    ) -> bool {
        unsafe { run_requested_main_thread_callback(readouts, self.plugin_ptr) }
    }

    /// Feeds one `CLAP_EVENT_PARAM_VALUE` through `clap.params.flush`, with
    /// `readouts` as the output-events context so the plugin's own echo (if
    /// any) marks it dirty exactly as a `process()` call would: a change
    /// made inside the plugin behind the host's back, as its native GUI
    /// would. The test runs no process thread, so this thread may flush.
    #[cfg(test)]
    pub(super) fn inject_param_value_for_test(
        &self,
        index: usize,
        value: f32,
        readouts: &Arc<crate::plugin_readouts::PluginReadouts>,
    ) {
        assert!(!self.params_ext.is_null(), "plugin has no clap.params");
        let mut events = EventList::default();
        events.push(ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: self.param_ids[index],
            cookie: super::params::param_cookie(&self.param_cookies, index),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: value as f64,
        });
        let in_events = ClapInputEvents {
            ctx: &mut events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_context = OutputContext::new(readouts, None);
        let out_events = out_context.events();
        unsafe { ((*self.params_ext).flush)(self.plugin_ptr, &in_events, &out_events) };
    }
}

impl Drop for ClapPluginCore {
    fn drop(&mut self) {
        #[cfg(test)]
        crate::lock::test_counters::note_plugin_code();
        debug_assert_eq!(
            std::thread::current().id(),
            self.host_data.guard.main,
            "a CLAP plugin must be destroyed on the thread that loaded it"
        );
        // Normally already stopped by the audio half's drop.
        self.stop_processing();
        // The instance's teardown can end the module's last instance (a
        // JUCE plugin's message thread); see `lock_module_entry`.
        let _entry = crate::plugin_library::lock_module_entry();
        unsafe {
            let plugin = &*self.plugin_ptr;
            // No `entry.deinit()` here: the library is shared and cached,
            // possibly backing other live instances (it caused test-suite
            // segfaults); `deinit_entries` calls it as the process ends.
            self.host_data
                .lifecycle
                .deactivate_if_active(|| (plugin.deactivate)(self.plugin_ptr));
            (plugin.destroy)(self.plugin_ptr);
        }
    }
}

/// dlopen, entry, factory, create+init+activate, every extension, and
/// `start_processing` (on an audio-role thread): what `instantiate` and
/// `instantiate_instrument` share. `param_ids` is left empty for
/// `enumerate_params` to fill.
pub(super) unsafe fn load_and_activate(
    path: &std::path::Path,
    plugin_id: &str,
    name: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<ClapPluginCore, String> {
    // Held for the whole load; see `lock_module_entry`.
    let _entry = crate::plugin_library::lock_module_entry();
    let library = open_library(path).map_err(|e| e.message(Some(name)))?;
    if library.factory.is_null() {
        return Err(format!("{name} has no plugin factory"));
    }
    let plugin_id_c = CString::new(plugin_id).map_err(|e| e.to_string())?;
    create_and_activate(
        library.lib.clone(),
        library.factory,
        library.preset_discovery.clone(),
        &plugin_id_c,
        name,
        sample_rate,
        max_block,
    )
}

/// `load_and_activate` from the factory on: the host structs, create,
/// init, activate, every extension, `start_processing` and the warm-up.
/// A plugin that fails `init` or `activate` is destroyed here, while the
/// host structs it points into are still alive (`plugin.h`: "the host
/// must destroy the plugin instance"). Under the module entry lock
/// (`lock_module_entry`; `load_and_activate` already holds it).
pub(super) unsafe fn create_and_activate(
    lib: Arc<LeakedLibrary>,
    factory_ptr: *const ClapPluginFactory,
    preset_discovery: Arc<PresetDiscovery>,
    plugin_id_c: &CStr,
    name: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<ClapPluginCore, String> {
    let _entry = crate::plugin_library::lock_module_entry();
    let factory = &*factory_ptr;

    let host_strings = ClapHostStrings::new();
    // Both boxed so the plugin can hold pointers into them for its whole
    // lifetime, and both must exist before `create_plugin`.
    let gui_host = Box::new(std::cell::UnsafeCell::new(ClapGuiHostState::new()));
    let mut host_data = Box::new(ClapHostData::new(gui_host.get()));
    host_data.guard.name = crate::plugin_log::LogName::new(name);
    // Before `create_plugin`: a plugin may register fds from `init` on.
    let readouts = host_data.readouts.clone();
    (*gui_host.get()).run_loop.set_waker(
        Arc::new(move || readouts.request_attention(crate::plugin_readouts::ATTENTION_FD)),
        name,
    );
    let host_data_ptr: *mut ClapHostData = &mut *host_data;

    // Boxed for a stable address; the plugin keeps this pointer.
    let host = Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: host_data_ptr as *mut c_void,
        name: host_strings.name.as_ptr(),
        vendor: host_strings.vendor.as_ptr(),
        url: host_strings.url.as_ptr(),
        version: host_strings.version.as_ptr(),
        get_extension: clap_host_get_extension,
        request_restart: host_request_restart,
        request_process: host_request_process,
        request_callback: host_request_callback,
    });
    let host_ptr: *const ClapHost = &*host;

    let plugin_ptr = (factory.create_plugin)(factory_ptr, host_ptr, plugin_id_c.as_ptr());
    if plugin_ptr.is_null() {
        return Err(format!("{name} failed to create_plugin"));
    }
    let plugin = &*plugin_ptr;

    // On either failure `host`, `host_data` and `gui_host` are dropped
    // only on return, after `destroy`: the plugin may still call back
    // into them until then.
    if !(plugin.init)(plugin_ptr) {
        (plugin.destroy)(plugin_ptr);
        return Err(format!("{name} failed to init"));
    }

    let max_frames = max_block as u32;
    if !(plugin.activate)(plugin_ptr, sample_rate as f64, 1, max_frames) {
        (plugin.destroy)(plugin_ptr);
        return Err(format!("{name} failed to activate"));
    }

    // Before `start_processing`, so `ClapThreadCheckState` is final by the
    // time any audio-role thread can read it.
    host_data.lifecycle = crate::plugin_lifecycle::PluginLifecycle::activated();
    host_data.thread_check.plugin_ptr = plugin_ptr;
    host_data.thread_check.offer_exec(
        query_ext::<ClapPluginThreadPool>(plugin, plugin_ptr, CLAP_EXT_THREAD_POOL)
            .map(|ext| (*ext).exec),
    );
    let params_ext = query_ext::<ClapPluginParams>(plugin, plugin_ptr, CLAP_EXT_PARAMS)
        .unwrap_or(std::ptr::null());
    let mut core = ClapPluginCore {
        _library: lib,
        _host: host,
        _host_strings: host_strings,
        host_data,
        gui_host,
        plugin_ptr,
        params_ext,
        param_ids: Vec::new(),
        param_cookies: Vec::new(),
        latency_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_LATENCY),
        tail_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_TAIL),
        render_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_RENDER),
        state_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_STATE),
        context_menu_ext: query_ext_any(
            plugin,
            plugin_ptr,
            &[CLAP_EXT_CONTEXT_MENU, CLAP_EXT_CONTEXT_MENU_COMPAT],
        ),
        preset_load_ext: query_ext_any(
            plugin,
            plugin_ptr,
            &[CLAP_EXT_PRESET_LOAD, CLAP_EXT_PRESET_LOAD_COMPAT],
        ),
        preset_discovery,
        plugin_id: plugin_id_c.to_string_lossy().into_owned(),
        note_name_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_NOTE_NAME),
        drumkit_pad_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_DRUMKIT_PAD),
        drumkit_layers_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_DRUMKIT_LAYERS),
        sampler_playhead_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_SAMPLER_PLAYHEAD),
        sampler_slices_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_SAMPLER_SLICES),
        dynamics_meter_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_DYNAMICS_METER),
        envelope_phase_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_ENVELOPE_PHASE),
        sweep_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_SWEEP),
        key_range_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_KEY_RANGE),
        soundfont_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_SOUNDFONT),
        luthier_readouts_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_LUTHIER_READOUTS),
        zuiver_readouts_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_ZUIVER_READOUTS),
        track_info_ext: query_ext_any(
            plugin,
            plugin_ptr,
            &[CLAP_EXT_TRACK_INFO, CLAP_EXT_TRACK_INFO_COMPAT],
        ),
        voice_info_ext: query_ext_any(
            plugin,
            plugin_ptr,
            &[CLAP_EXT_VOICE_INFO, CLAP_EXT_VOICE_INFO_COMPAT],
        ),
        param_indication_ext: query_ext_any(
            plugin,
            plugin_ptr,
            &[CLAP_EXT_PARAM_INDICATION, CLAP_EXT_PARAM_INDICATION_COMPAT],
        ),
        posix_fd_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_POSIX_FD_SUPPORT),
        sample_rate: std::sync::atomic::AtomicU32::new(sample_rate),
        max_block,
        default_stereo_output: false,
        restart: Default::default(),
        param_delivery: Default::default(),
        #[cfg(test)]
        warm_ups: Default::default(),
        initial_ports: None,
    };
    // From here on, a failure drops `core`, which deactivates and destroys.
    let started = crate::audio_role::run_as_audio_role(|| {
        let core = &core;
        ((*core.plugin_ptr).start_processing)(core.plugin_ptr)
    });
    if !started {
        return Err(format!("{name} failed to start processing"));
    }
    core.host_data.lifecycle.mark_started();
    // `clap.audio-ports` is `[main-thread]`: queried here, not inside the
    // audio role.
    let mut ports = unsafe { PortBuffers::query(core.plugin_ptr, max_block) };
    core.warm_up(&mut ports, max_block);
    core.initial_ports = Some(ports);
    // A restart asked for during the load (a port rescan from `init`, a
    // request from `activate` or the warm-up) is answered by it: the ports
    // were just read after `activate`.
    core.host_data
        .readouts
        .take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART);
    Ok(core)
}

/// The most audio ports per direction this host builds buffers for; a
/// plugin claiming more (a bug, or garbage) gets the first this many.
const MAX_AUDIO_PORTS: u32 = 64;
/// The most channels per port this host builds buffers for; see
/// `MAX_AUDIO_PORTS`.
const MAX_PORT_CHANNELS: u32 = 64;

/// One audio port as `clap.audio-ports` declares it.
#[derive(Clone, Copy)]
pub(super) struct PortSpec {
    pub channels: u32,
    pub flags: u32,
}

/// Every audio buffer `process` is handed: one per declared port in each
/// direction (`process.h`: the arrays "must have the same count as
/// specified by `count()`"), channel data, pointer arrays and
/// `ClapAudioBuffer`s all built once, so a block only fills samples.
/// Owned by an audio half; the warm-up block borrows the same one. The
/// main port carries the real audio, the first non-main input the
/// sidechain, every other port is scratch (inputs stay zero, outputs are
/// written by the plugin and ignored). Sized by `max_block` and never
/// resized: a plugin that changes its ports (`clap_host_audio_ports.
/// rescan`) gets a new set, built on the main thread by its restart and
/// handed to the audio half (`restart.rs`).
pub(super) struct PortBuffers {
    in_data: Vec<Vec<Vec<f32>>>,
    out_data: Vec<Vec<Vec<f32>>>,
    // The `ClapAudioBuffer`s point into these (heap storage, so stable
    // when the struct moves); kept only to own them.
    _in_ptrs: Vec<Vec<*mut f32>>,
    _out_ptrs: Vec<Vec<*mut f32>>,
    inputs: Vec<ClapAudioBuffer>,
    outputs: Vec<ClapAudioBuffer>,
    main_in: Option<usize>,
    sidechain_in: Option<usize>,
    main_out: Option<usize>,
}

// SAFETY: the raw pointers only point into this struct's own heap storage,
// and it is used by one thread at a time (the audio half's owner).
unsafe impl Send for PortBuffers {}

/// The main port: the one flagged `CLAP_AUDIO_PORT_IS_MAIN`, else index 0.
fn main_port(specs: &[PortSpec]) -> Option<usize> {
    if specs.is_empty() {
        None
    } else {
        Some(
            specs
                .iter()
                .position(|s| s.flags & CLAP_AUDIO_PORT_IS_MAIN != 0)
                .unwrap_or(0),
        )
    }
}

impl PortBuffers {
    /// `[main-thread]` (`clap.audio-ports`); no ports without the extension.
    pub(super) unsafe fn query(plugin_ptr: *const ClapPlugin, max_block: usize) -> Self {
        let plugin = &*plugin_ptr;
        let ports = query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS);
        let specs = |is_input: bool| -> Vec<PortSpec> {
            let Some(ports) = ports else {
                return Vec::new();
            };
            let ports = &*ports;
            (0..(ports.count)(plugin_ptr, is_input).min(MAX_AUDIO_PORTS))
                .map(|i| {
                    let mut info: ClapAudioPortInfo = std::mem::zeroed();
                    if (ports.get)(plugin_ptr, i, is_input, &mut info) {
                        PortSpec {
                            channels: info.channel_count,
                            flags: info.flags,
                        }
                    } else {
                        PortSpec {
                            channels: 0,
                            flags: 0,
                        }
                    }
                })
                .collect()
        };
        Self::from_specs(&specs(true), &specs(false), max_block)
    }

    pub(super) fn from_specs(inputs: &[PortSpec], outputs: &[PortSpec], max_block: usize) -> Self {
        let main_in = main_port(inputs);
        let main_out = main_port(outputs);
        let sidechain_in = (0..inputs.len()).find(|&i| Some(i) != main_in);
        let build = |specs: &[PortSpec]| {
            let mut data: Vec<Vec<Vec<f32>>> = specs
                .iter()
                .map(|s| vec![vec![0.0f32; max_block]; s.channels.min(MAX_PORT_CHANNELS) as usize])
                .collect();
            let mut ptrs: Vec<Vec<*mut f32>> = data
                .iter_mut()
                .map(|port| port.iter_mut().map(|ch| ch.as_mut_ptr()).collect())
                .collect();
            let buffers: Vec<ClapAudioBuffer> = ptrs
                .iter_mut()
                .map(|p| ClapAudioBuffer {
                    data32: p.as_mut_ptr(),
                    data64: std::ptr::null_mut(),
                    channel_count: p.len() as u32,
                    latency: 0,
                    constant_mask: 0,
                })
                .collect();
            (data, ptrs, buffers)
        };
        let (in_data, _in_ptrs, inputs) = build(inputs);
        let (out_data, _out_ptrs, outputs) = build(outputs);
        Self {
            in_data,
            out_data,
            _in_ptrs,
            _out_ptrs,
            inputs,
            outputs,
            main_in,
            sidechain_in,
            main_out,
        }
    }

    /// The main input's channels; empty without one.
    pub(super) fn main_in(&mut self) -> &mut [Vec<f32>] {
        match self.main_in {
            Some(i) => &mut self.in_data[i],
            None => &mut [],
        }
    }

    /// The first non-main input's channels; `None` if the plugin has none.
    pub(super) fn sidechain_in(&mut self) -> Option<&mut [Vec<f32>]> {
        self.sidechain_in.map(|i| &mut self.in_data[i][..])
    }

    pub(super) fn has_sidechain(&self) -> bool {
        self.sidechain_in.is_some()
    }

    /// The main output's channels; empty without one.
    pub(super) fn main_out(&self) -> &[Vec<f32>] {
        match self.main_out {
            Some(i) => &self.out_data[i],
            None => &[],
        }
    }

    #[cfg(test)]
    pub(super) fn output_channel(&self, port: usize, channel: usize) -> &[f32] {
        &self.out_data[port][channel]
    }

    pub(super) fn input_count(&self) -> u32 {
        self.inputs.len() as u32
    }

    pub(super) fn output_count(&self) -> u32 {
        self.outputs.len() as u32
    }

    /// Null when there are no input ports.
    pub(super) fn inputs_ptr(&self) -> *const ClapAudioBuffer {
        if self.inputs.is_empty() {
            std::ptr::null()
        } else {
            self.inputs.as_ptr()
        }
    }

    pub(super) fn outputs_ptr(&mut self) -> *mut ClapAudioBuffer {
        if self.outputs.is_empty() {
            std::ptr::null_mut()
        } else {
            self.outputs.as_mut_ptr()
        }
    }
}

/// One block of silence through `process`, with the plugin's own port
/// buffers (inputs must be silent: a fresh `PortBuffers`), no input
/// events, a stopped transport at beat 0 and no steady time. Output is
/// discarded; returns the status. Call on an audio-role thread while
/// nothing else processes the plugin.
pub(super) unsafe fn process_silent_block(
    plugin_ptr: *const ClapPlugin,
    ports: &mut PortBuffers,
    frames: usize,
) -> i32 {
    let plugin = &*plugin_ptr;
    let mut events = EventList::default();
    let in_events = ClapInputEvents {
        ctx: &mut events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_context = OutputContext::discard();
    let out_events = out_context.events();
    let transport = ClapEventTransport {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventTransport>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        // Stopped: no `CLAP_TRANSPORT_IS_PLAYING`.
        flags: CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE,
        song_pos_beats: 0,
        song_pos_seconds: 0,
        tempo: 120.0,
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: 0,
        bar_number: 0,
        tsig_num: 4,
        tsig_denom: 4,
    };
    let process = ClapProcess {
        // "Not available", so the first real block's 0 is still valid.
        steady_time: -1,
        frames_count: frames as u32,
        transport: &transport as *const ClapEventTransport as *const c_void,
        audio_inputs: ports.inputs_ptr(),
        audio_outputs: ports.outputs_ptr(),
        audio_inputs_count: ports.input_count(),
        audio_outputs_count: ports.output_count(),
        in_events: &in_events,
        out_events: &out_events,
    };
    (plugin.process)(plugin_ptr, &process)
}

/// A `clap.state` output stream into a `Vec`.
pub(super) struct VecOStream(pub(super) Vec<u8>);

pub(super) unsafe extern "C" fn vec_ostream_write(
    stream: *const ClapOStream,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    clap_abi::ffi_guard(-1, || {
        if stream.is_null() || (*stream).ctx.is_null() || (buffer.is_null() && size > 0) {
            return -1;
        }
        if size == 0 {
            return 0;
        }
        // Past the cap is a runaway plugin, not a state.
        let out = &mut *((*stream).ctx as *mut VecOStream);
        if size as usize > MAX_PLUGIN_STATE_BYTES.saturating_sub(out.0.len()) {
            return -1;
        }
        out.0.extend_from_slice(std::slice::from_raw_parts(
            buffer as *const u8,
            size as usize,
        ));
        size as i64
    })
}

/// The transport event both hosts send with every block. Beat time is in
/// quarters and a bar is the meter's true length (`MusicalFields`, through
/// `time_signature::quarters_per_bar`: 6/8 bars start every 3 quarters,
/// 7/8 every 3.5). The loop runs from `loop_start_beats` to
/// `loop_end_beats`, the cycle the engine performs this block (the song's
/// loop range, or its start to the song end once past it); an empty one
/// means the engine isn't looping, and `IS_LOOP_ACTIVE` is off while a take
/// records (the engine plays on).
pub(super) fn transport_event(transport: &crate::instrument::TransportInfo) -> ClapEventTransport {
    let m = transport.musical_fields();
    let mut flags = CLAP_TRANSPORT_HAS_TEMPO
        | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
        | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    for (on, flag) in [
        (m.playing, CLAP_TRANSPORT_IS_PLAYING),
        (m.recording, CLAP_TRANSPORT_IS_RECORDING),
        (m.looping, CLAP_TRANSPORT_IS_LOOP_ACTIVE),
    ] {
        if on {
            flags |= flag;
        }
    }
    ClapEventTransport {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventTransport>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        flags,
        song_pos_beats: (m.song_pos_beats * CLAP_BEATTIME_FACTOR) as i64,
        song_pos_seconds: 0,
        tempo: m.tempo_bpm,
        tempo_inc: m.tempo_inc,
        loop_start_beats: (m.loop_start_beats * CLAP_BEATTIME_FACTOR) as i64,
        loop_end_beats: (m.loop_end_beats * CLAP_BEATTIME_FACTOR) as i64,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: (m.bar_start_beats * CLAP_BEATTIME_FACTOR) as i64,
        bar_number: m.bar_number as i32,
        tsig_num: m.time_sig_num.min(u16::MAX as u32) as u16,
        tsig_denom: m.time_sig_den.min(u16::MAX as u32) as u16,
    }
}
