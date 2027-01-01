//! `ClapMainThread`, the main-thread half of a hosted CLAP instance.

use super::*;
use crate::plugin_gui::FileLoad;
use crate::soundfont::SoundfontInfo;

/// The parts of a SoundFont Player's status that change what it describes.
#[derive(PartialEq)]
struct SoundfontChanges {
    revision: u32,
    loading: bool,
    /// Done, total, memory.
    bytes: [u64; 3],
    switch: i32,
}

/// The main-thread half of a hosted CLAP instance (an effect or an
/// instrument): every `[main-thread]` call the host makes (`clap.gui`,
/// param reads and adoption, state save and load, latency, note names,
/// presets, the context menu, `on_main_thread`, and the bundled plugins'
/// pad and sample calls), all without the audio mutex. Owned by
/// `TrackHandle::native_gui`/`EffectSlot::native_gui` behind the
/// `plugin_gui::NativeGui` trait object, so every call is serialized by
/// that GUI-only mutex.
pub struct ClapMainThread {
    pub(super) core: Arc<ClapPluginCore>,
    gui: ClapGui,
    /// Shared with the audio half (the same atomics the controls hold);
    /// see `ParamMirror` and `adopt_plugin_param_value`.
    params: ParamMirror,
    /// `clap.note-name`'s list, read once and again only after a change
    /// (a pad edit, a state load, the plugin's own `changed`).
    note_names: Option<Vec<ClapNoteNameEntry>>,
    /// The SoundFont Player's description, and what it was read at.
    soundfont: Option<(SoundfontChanges, Arc<SoundfontInfo>)>,
    /// What the Status bar has said of its load.
    pub(crate) soundfont_said: crate::soundfont::Said,
    /// A Drum Kit load was asked for whose unreadable files nobody has heard of yet, and
    /// those already told.
    drum_unheard: bool,
    drum_told: std::collections::HashSet<String>,
    /// The params the plugin's own param events named, read back first
    /// (`NativeGui::next_dirty_param`), and the param index by CLAP id.
    dirty_params: crate::plugin_readouts::DirtyParamCursor,
    /// When `latency.get` last ran; see `latency_if_due`.
    last_latency_query: Option<std::time::Instant>,
    /// `clap.voice-info`, read at load and again after the plugin's
    /// `changed`; `None` without the extension or if `get` failed.
    pub(super) voice_info: Option<ClapVoiceInfo>,
    /// The automation indication last sent per param index; see
    /// `sync_automation_indications`.
    sent_indications: std::collections::HashMap<usize, AutomationIndication>,
    /// The plugin's state as instantiated, kept for a preset bar's Init
    /// (`remember_init_state`); `None` unless asked for.
    init_state: Option<Vec<u8>>,
    /// `params.value_to_text` per param index: the value it was asked for
    /// and the text (empty when the plugin refused). A generic panel asks
    /// every frame; the plugin is asked again only when the value moved.
    param_text: crate::plugin_gui::ParamTextCache,
    /// `clap.mini-curve-display/3`, if the plugin offers it.
    pub(super) mini_curve: Option<MiniCurve>,
    /// Recent restarts, so a plugin that keeps asking is stopped
    /// (`service_restart`).
    pub(super) restart_limiter: super::restart::RestartLimiter,
    /// `gui_is_external_window`'s answer, once asked.
    external_window: Option<bool>,
    /// The plugin's own window is open, or would be but for a hidden
    /// wrapper (`gui_external_window_visible`).
    external_window_open: bool,
    /// `clap.render` was set to offline (`set_render_offline`).
    render_offline: bool,
    /// How many `value_to_text` calls reached the plugin.
    #[cfg(test)]
    pub(crate) text_queries: usize,
}

// `ClapGui` holds extension pointers, fixed at construction; see
// `ClapPluginCore`'s SAFETY comment for the rest.
unsafe impl Send for ClapMainThread {}

impl Drop for ClapMainThread {
    fn drop(&mut self) {
        self.gui_destroy();
    }
}

/// `RESCAN_ALL` log lines written, for the test (the log queue is shared
/// with every other test's drain).
#[cfg(test)]
pub(crate) static ALL_RESCANS_LOGGED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How often `ClapMainThread::latency_if_due` re-queries a plugin that
/// didn't announce a change: the bundled EQ and Saturation change latency
/// with a parameter without calling `latency.changed`.
pub(super) const LATENCY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// More names than a key range times its channels is a plugin bug.
const MAX_NOTE_NAMES: u32 = 128 * 16;

impl ClapMainThread {
    pub(super) fn new(core: Arc<ClapPluginCore>, params: ParamMirror) -> Self {
        let gui = unsafe { ClapGui::lookup(core.plugin_ptr) };
        let voice_info = core.read_voice_info();
        // SAFETY: main thread, as every constructor of this half.
        let mini_curve = unsafe { MiniCurve::lookup(core.plugin_ptr) };
        let dirty_params = crate::plugin_readouts::DirtyParamCursor::new(&core.param_ids);
        Self {
            dirty_params,
            core,
            gui,
            params,
            note_names: None,
            soundfont: None,
            soundfont_said: Default::default(),
            drum_unheard: false,
            drum_told: Default::default(),
            last_latency_query: None,
            voice_info,
            sent_indications: std::collections::HashMap::new(),
            init_state: None,
            param_text: Default::default(),
            mini_curve,
            restart_limiter: Default::default(),
            external_window: None,
            external_window_open: false,
            render_offline: false,
            #[cfg(test)]
            text_queries: 0,
        }
    }

    /// The plugin's own text for `value` of the param at `index` ("Saw",
    /// "440 Hz"); `None` if it has no `value_to_text` or refused. Cached
    /// per param, so an unchanged value costs one compare, not an FFI call.
    pub fn param_text(&mut self, index: usize, value: f32) -> Option<String> {
        let id = *self.core.param_ids.get(index)?;
        if self.core.params_ext.is_null() {
            return None;
        }
        let (params_ext, plugin) = (self.core.params_ext, self.core.plugin_ptr);
        #[cfg(test)]
        let queries = &mut self.text_queries;
        self.param_text
            .get_or_query(index, self.core.param_ids.len(), value, || {
                #[cfg(test)]
                {
                    *queries += 1;
                }
                let mut buf = [0 as std::ffi::c_char; 256];
                // SAFETY: main thread, `params_ext` is non-null and fixed at load.
                let ok = unsafe {
                    ((*params_ext).value_to_text)(
                        plugin,
                        id,
                        value as f64,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                    )
                };
                ok.then(|| super::c_char_array_to_string(&buf))
            })
    }

    /// The value the plugin reads `text` as for the param at `index`
    /// (`text_to_value`); `None` if it has none or refused.
    pub fn param_value_from_text(&mut self, index: usize, text: &str) -> Option<f32> {
        let id = *self.core.param_ids.get(index)?;
        if self.core.params_ext.is_null() {
            return None;
        }
        let text = std::ffi::CString::new(text).ok()?;
        let mut value = 0.0f64;
        // SAFETY: main thread, `params_ext` is non-null and fixed at load.
        let ok = unsafe {
            ((*self.core.params_ext).text_to_value)(
                self.core.plugin_ptr,
                id,
                text.as_ptr(),
                &mut value,
            )
        };
        (ok && value.is_finite()).then_some(value as f32)
    }

    /// Brings the plugin's `clap.param-indication` automation marks to
    /// `wanted` (param index, indication; every param not listed is
    /// `NONE`), calling `set_automation` only for what changed since the
    /// last call. Once per frame; a no-op without the extension.
    pub(crate) fn sync_automation_indications(&mut self, wanted: &[(usize, AutomationIndication)]) {
        let Some(ext) = self.core.param_indication_ext else {
            return;
        };
        let updates = indication_updates(&mut self.sent_indications, wanted);
        unsafe { send_indications(&*ext, self.core.plugin_ptr, &self.core.param_ids, &updates) };
    }

    /// The audio ports' names (inputs, then outputs), read again only after
    /// the plugin's `NAMES` rescan or a restart. No panel shows them yet.
    #[cfg(test)]
    pub fn audio_port_names(&mut self) -> Vec<String> {
        // SAFETY: main thread; no reference lives across the plugin call.
        if let Some(names) = &unsafe { self.core.gui_host() }.audio_port_names {
            return names.clone();
        }
        let names = self.core.audio_port_names();
        unsafe { self.core.gui_host() }.audio_port_names = Some(names.clone());
        names
    }

    /// The plugin's `clap.voice-info`, cached; re-read only after the
    /// plugin announced a change. `None` if it doesn't implement it.
    pub fn voice_info(&mut self) -> Option<ClapVoiceInfo> {
        // SAFETY: main thread; the reference ends before the plugin call.
        let state = unsafe { self.core.gui_host() };
        if std::mem::take(&mut state.voice_info_changed) {
            self.voice_info = self.core.read_voice_info();
        }
        self.voice_info
    }

    /// What `clap.track-info`'s `get` currently answers.
    #[cfg(test)]
    pub(crate) fn track_info_for_test(&self) -> Option<crate::plugin_gui::OwnedTrackInfo> {
        unsafe { self.core.gui_host() }.track_info.clone()
    }

    // `clap.gui`/`clap.timer-support` delegations.
    pub fn gui_supported(&self) -> bool {
        self.gui.supported(self.core.plugin_ptr)
    }
    pub fn gui_create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)> {
        self.gui.create(self.core.plugin_ptr, pixels_per_point)
    }
    pub fn gui_embed(&mut self, x11_window: u64) -> bool {
        self.gui.embed(self.core.plugin_ptr, x11_window)
    }
    pub fn gui_show(&mut self) {
        self.gui.show(self.core.plugin_ptr)
    }
    pub fn gui_hide(&mut self) {
        self.gui.hide(self.core.plugin_ptr)
    }
    pub fn gui_set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui.set_size(self.core.plugin_ptr, width, height)
    }
    pub fn gui_can_resize(&mut self) -> bool {
        self.gui.can_resize(self.core.plugin_ptr)
    }
    #[cfg(test)]
    pub fn gui_adjust_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui.adjust_size(self.core.plugin_ptr, width, height)
    }
    /// Services the run loop (due timers, ready fds); returns how long
    /// until the next timer is due. Also takes a size a fixed-size GUI
    /// settled on by itself (`ClapGui::refresh_size`) as if the plugin had
    /// asked for it, so the wrapper grows to the whole GUI.
    pub fn gui_pump(&mut self) -> Option<std::time::Duration> {
        if let Some((width, height)) = self.gui.refresh_size(self.core.plugin_ptr) {
            self.core
                .host_data
                .pending_resize
                .store(super::host_ext::pack_size(width, height), Ordering::Release);
        }
        self.service_fds();
        let run_loop = self.core.run_loop_ptr();
        let plugin_ptr = self.core.plugin_ptr;
        let now = std::time::Instant::now();
        match self.gui.timer_ext {
            // SAFETY: main thread; the loop is reached only through this
            // pointer and the plugin's own host callbacks.
            Some(ext) => unsafe {
                ClapRunLoop::service_timers(run_loop, now, |id| ((*ext).on_timer)(plugin_ptr, id))
            },
            // Timers registered without `on_timer` to call: none to fire.
            None => None,
        }
    }

    /// Calls the plugin's `on_fd` for each registered fd that is ready, and
    /// rearms the fd waker for them; returns how many calls it made. A
    /// plugin without `clap.posix-fd-support` is never serviced (the waker
    /// then fires once for its fd and stays quiet).
    pub fn service_fds(&mut self) -> usize {
        let Some(ext) = self.core.posix_fd_ext else {
            return 0;
        };
        let plugin_ptr = self.core.plugin_ptr;
        // SAFETY: as in `gui_pump`.
        unsafe {
            ClapRunLoop::service_fds(
                self.core.run_loop_ptr(),
                |(), fd, flags| ((*ext).on_fd)(plugin_ptr, fd, flags),
                // A CLAP fd registration holds no reference.
                |()| {},
            )
        }
    }
    /// A size the plugin requested via `request_resize`, once.
    pub fn gui_take_pending_resize(&mut self) -> Option<(u32, u32)> {
        unpack_size(
            self.core
                .host_data
                .pending_resize
                .swap(NO_PENDING_RESIZE, Ordering::AcqRel),
        )
    }
    /// Whether the plugin reported its GUI closed (unusual for an embedded
    /// GUI, handled anyway).
    pub fn gui_was_closed(&mut self) -> bool {
        self.gui_take_closed() != GUI_OPEN
    }
    /// What the plugin reported about its GUI closing since the last take:
    /// `GUI_OPEN` (nothing), `GUI_CLOSED` or `GUI_DESTROYED`.
    fn gui_take_closed(&mut self) -> u8 {
        self.core
            .host_data
            .gui_closed
            .swap(GUI_OPEN, Ordering::AcqRel)
    }

    /// Whether this plugin's GUI is its own floating window: it offers
    /// `clap.gui` on X11 floating but not embedded (asked once).
    pub fn gui_is_external_window(&mut self) -> bool {
        *self.external_window.get_or_insert_with(|| {
            !self.gui.supported(self.core.plugin_ptr)
                && self.gui.api_supported(self.core.plugin_ptr, true)
        })
    }

    /// Opens (`create(x11, floating)` the first time, then `show`) or hides
    /// the plugin's own window and returns whether it is open now. Closing
    /// hides it; it is destroyed only with the plugin (an open one is never
    /// timed out, `destroy_long_hidden_editors`).
    pub fn gui_set_external_window_visible(
        &mut self,
        visible: bool,
        title: &str,
        pixels_per_point: f32,
    ) -> bool {
        if !self.gui_is_external_window() {
            return false;
        }
        if visible {
            self.external_window_open =
                self.gui
                    .open_floating(self.core.plugin_ptr, pixels_per_point, title);
        } else {
            self.external_window_open = false;
            self.gui.hide(self.core.plugin_ptr);
        }
        self.external_window_open
    }

    /// Whether the plugin's own window is open: opened by the host and not
    /// closed by the plugin since (`clap_host_gui.closed`; one it says it
    /// destroyed is destroyed here, as the spec asks). `hide` (the wrapper
    /// closing) leaves this set, so the window comes back with the wrapper.
    pub fn gui_external_window_visible(&mut self) -> bool {
        if !self.gui.is_floating() {
            return false;
        }
        match self.gui_take_closed() {
            GUI_DESTROYED => {
                self.gui_destroy();
                self.external_window_open = false;
            }
            GUI_CLOSED => {
                self.gui.closed_by_plugin();
                self.external_window_open = false;
            }
            _ => {}
        }
        self.external_window_open
    }
    pub fn gui_destroy(&mut self) {
        if !self.gui.created {
            return;
        }
        self.gui.destroy(self.core.plugin_ptr);
        // Timers and fds stay: they are the plugin's, not its GUI's. Vital
        // and Surge XT register their timer once per instance; dropped
        // here, a recreated GUI came back deaf to input (Vital) or black
        // (Surge XT).
        self.core
            .host_data
            .pending_resize
            .store(NO_PENDING_RESIZE, Ordering::Release);
    }

    /// The result of the last `load_preset`, once.
    pub fn take_preset_result(&mut self) -> Option<Result<(), String>> {
        unsafe { self.core.gui_host() }.pending_preset_result.take()
    }

    /// `clap.undo` callbacks since the last poll.
    pub fn drain_undo_events(&mut self) -> Vec<PendingUndoEvent> {
        std::mem::take(&mut unsafe { self.core.gui_host() }.pending_undo_events)
    }

    /// Calls `on_main_thread` if the plugin asked for it (`request_callback`).
    #[cfg(test)]
    pub fn run_requested_main_thread_callback(&mut self) -> bool {
        self.core
            .run_requested_main_thread_callback(&self.core.host_data.readouts)
    }

    /// The real CLAP param id for `controls[index]` (ids need not be
    /// positional).
    pub fn param_id_at_index(&self, index: usize) -> Option<u32> {
        self.core.param_ids.get(index).copied()
    }

    /// Whether the plugin offers `clap.context-menu`.
    pub fn context_menu_supported(&self) -> bool {
        self.core.context_menu_ext.is_some()
    }

    /// See `ClapPluginCore::context_menu_populate`.
    pub fn context_menu_populate(&self, target_kind: u32, target_id: u32) -> Vec<ClapMenuItem> {
        self.core.context_menu_populate(target_kind, target_id)
    }
    /// See `ClapPluginCore::context_menu_perform`.
    pub fn context_menu_perform(&self, target_kind: u32, target_id: u32, action_id: u32) -> bool {
        self.core
            .context_menu_perform(target_kind, target_id, action_id)
    }

    /// See `ClapPluginCore::load_preset`. Always the user's pick, so an
    /// accepted load counts as an unsaved change.
    pub fn load_preset(&self, path: &str, load_key: Option<&str>) -> bool {
        let accepted = self.core.load_preset(path, load_key);
        if accepted {
            self.core.host_changed_state();
        }
        accepted
    }

    /// `clap.preset-load` from the file at `path`, offered only when the plugin's preset
    /// discovery says it is one of its own (`preset_discovery`): a provider declares the
    /// extension and names this plugin in the file, whose load key the load then carries.
    /// Otherwise `NotOffered` with the reason; a blind offer would have plugins answer "loaded"
    /// to files they cannot use. Then the plugin's answer, with the message it gave `on_error`,
    /// which outranks a `true`. A plugin that reports later than its return is taken at its
    /// return. Re-reads every parameter after a load, as `load_state` does.
    pub fn load_preset_file(&mut self, path: &std::path::Path) -> FileLoad {
        if self.core.preset_load_ext.is_none() {
            return FileLoad::Unsupported;
        }
        let discovery = self.core.preset_discovery.clone();
        if !discovery.exists() {
            return FileLoad::NotOffered(
                "it does not say which files it opens; use its own browser".to_string(),
            );
        }
        let load_key = match discovery.presets_for(path, &self.core.plugin_id) {
            Ok(Some(found)) => found.load_key,
            Ok(None) => return FileLoad::NotOffered(not_its_file(&discovery, path)),
            Err(message) => return FileLoad::Refused(Some(message)),
        };
        // A late report of an earlier load is not this one's.
        self.take_preset_result();
        let Some(location) = path.to_str() else {
            return FileLoad::Refused(Some("its path is not valid text".to_string()));
        };
        let accepted = self.load_preset(location, load_key.as_deref());
        match (accepted, self.take_preset_result()) {
            (_, Some(Err(message))) => FileLoad::Refused(Some(message)),
            (false, _) => FileLoad::Refused(None),
            (true, _) => {
                for i in 0..self.core.param_ids.len() {
                    if let Some(live) = self.core.live_param_value(i) {
                        self.params.resync(i, live);
                    }
                }
                self.note_names = None;
                FileLoad::Loaded
            }
        }
    }

    /// Counts a state load the user asked for (a preset, the editor's
    /// undo) as an unsaved change: `load_state` itself is silent, being
    /// also how a project opens.
    pub fn note_user_state_load(&self) {
        self.core.host_changed_state();
    }

    /// The plugin's own current value of param `index` via
    /// `clap.params.get_value`.
    pub fn live_param_value(&self, index: usize) -> Option<f32> {
        self.core.live_param_value(index)
    }

    /// Reads param `index` from the plugin and adopts it into `control`
    /// (the host control for that param) if the plugin changed it on its
    /// own; see the free function of the same name.
    pub fn adopt_plugin_param_value(
        &self,
        index: usize,
        epsilon: f32,
        control: &EffectControl,
    ) -> Option<f32> {
        adopt_plugin_param_value(
            || self.live_param_value(index),
            control,
            &self.params,
            index,
            epsilon,
        )
    }

    /// The edits the plugin's own GUI made since the last call, for the controls an
    /// automation adjusts (`ParamMirror::is_adjusted`), where no `get_value` poll may
    /// adopt: a value event inside the plugin's gesture for it becomes the base; one
    /// without a gesture is ignored (it may be a late echo of a heard value) and noted
    /// once per plugin. Returns the controls adopted, by index. Every event is drained,
    /// adjusted or not.
    pub fn adopt_plugin_edits(&mut self, controls: &[EffectControl]) -> Vec<usize> {
        let readouts = self.core.host_data.readouts.clone();
        let mut adopted = Vec::new();
        while let Some(edit) = readouts.take_param_edit() {
            let Some(index) = self.dirty_params.index_of(edit.id) else {
                continue;
            };
            let Some(control) = controls.get(index) else {
                continue;
            };
            if !self.params.is_adjusted(index) {
                continue;
            }
            if edit.gestured {
                if crate::param_mirror::adopt_plugin_edit(control, edit.value) {
                    self.params.set_delivered(index, edit.value);
                    adopted.push(index);
                }
            } else {
                self.core.host_data.guard.log_once(
                    CLAP_LOG_INFO,
                    b"value event without a gesture",
                    b"sent a parameter value from its GUI without a gesture; ignored while an \
                      automation adjusts that parameter",
                );
            }
        }
        adopted
    }

    /// Acts on what the plugin asked through `clap_host_params` since the
    /// last call (the GUI's per-frame poll, `controls` being this
    /// instance's): `RESCAN_INFO` re-reads each control's name, range,
    /// default and metadata by param id (the id set is fixed while
    /// activated, and an instance is activated for its whole life, so
    /// `RESCAN_ALL` is INFO + VALUES, not a re-enumeration); `RESCAN_VALUES`
    /// adopts what the plugin now holds, through the `delivered` rule and
    /// without an override latch; `RESCAN_TEXT` (and INFO) drops the cached
    /// `value_to_text` answers. Returns the controls whose automation the
    /// plugin cleared (`clap_host_params.clear`), by index.
    pub fn apply_param_rescan(&mut self, controls: &[EffectControl]) -> Vec<usize> {
        let readouts = self.core.host_data.readouts.clone();
        let mut flags = readouts.take_param_rescan();
        if flags == 0 {
            return Vec::new();
        }
        if flags & CLAP_PARAM_RESCAN_ALL != 0 {
            let msg = b"clap_host_params.rescan(ALL): treated as INFO + VALUES";
            let data = &self.core.host_data;
            data.guard.log.push(CLAP_LOG_INFO, &data.guard.name, msg);
            #[cfg(test)]
            ALL_RESCANS_LOGGED.fetch_add(1, Ordering::Relaxed);
            flags |= CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_VALUES;
        }
        if flags & (CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_TEXT) != 0 {
            self.param_text.clear();
        }
        if flags & CLAP_PARAM_RESCAN_INFO != 0 {
            self.reread_param_info(controls);
        }
        if flags & CLAP_PARAM_RESCAN_VALUES != 0 {
            for (index, control) in controls.iter().enumerate() {
                let epsilon = control.change_epsilon();
                adopt_rescanned_param_value(
                    || self.live_param_value(index),
                    control,
                    &self.params,
                    index,
                    epsilon,
                );
            }
        }
        if flags & crate::plugin_readouts::RESCAN_CLEAR_PENDING == 0 {
            return Vec::new();
        }
        // SAFETY: main thread.
        let ids = std::mem::take(&mut unsafe { self.core.gui_host() }.cleared_params);
        ids.iter()
            .filter_map(|&id| self.dirty_params.index_of(id))
            .collect()
    }

    /// [`Self::apply_param_rescan`] right after a state load: the new names and values now,
    /// while a parameter the load cleared stays asked for, since only the frame's pass knows
    /// the lanes on it.
    pub fn reread_after_state_load(&mut self, controls: &[EffectControl]) {
        // SAFETY: main thread, here and below.
        let cleared = std::mem::take(&mut unsafe { self.core.gui_host() }.cleared_params);
        self.apply_param_rescan(controls);
        if !cleared.is_empty() {
            unsafe { self.core.gui_host() }.cleared_params = cleared;
            let readouts = &self.core.host_data.readouts;
            readouts.request_param_rescan(crate::plugin_readouts::RESCAN_CLEAR_PENDING);
        }
    }

    /// The plugin's side of `clap_host_params`, called through the real
    /// host extension table, as the plugin would.
    #[cfg(test)]
    pub(crate) fn host_params_for_test(&self) -> (&'static ClapHostParams, *const ClapHost) {
        let host: *const ClapHost = &*self.core._host;
        // SAFETY: the table is a static; `host` outlives the borrow.
        let ext = unsafe {
            super::host_ext::clap_host_get_extension(host, CLAP_EXT_PARAMS.as_ptr() as *const _)
        };
        assert!(!ext.is_null(), "the host offers clap.params");
        (unsafe { &*(ext as *const ClapHostParams) }, host)
    }

    /// `RESCAN_INFO`: `get_info` for every param the plugin lists, applied
    /// to the control with that id.
    fn reread_param_info(&self, controls: &[EffectControl]) {
        if self.core.params_ext.is_null() {
            return;
        }
        // SAFETY: main thread; `params_ext` is non-null and fixed at load.
        unsafe {
            let params = &*self.core.params_ext;
            for i in 0..(params.count)(self.core.plugin_ptr) {
                let mut info: ClapParamInfo = std::mem::zeroed();
                if !(params.get_info)(self.core.plugin_ptr, i, &mut info) {
                    continue;
                }
                let Some(index) = self.dirty_params.index_of(info.id) else {
                    continue;
                };
                // A rescan may hand out new cookies (the old ones are void after
                // `RESCAN_ALL`); events from the next block on carry these.
                if let Some(cookie) = self.core.param_cookies.get(index) {
                    cookie.store(info.cookie, std::sync::atomic::Ordering::Relaxed);
                }
                if let Some(control) = controls.get(index) {
                    control.set_info(
                        &c_char_array_to_string(&info.name),
                        super::params::control_meta(&info),
                        info.min_value as f32,
                        info.max_value as f32,
                        info.default_value as f32,
                    );
                }
            }
        }
    }

    /// Asks the audio half to deliver every host-side param change made so
    /// far, and waits until a block did: at most `PARAM_DELIVERY_TIMEOUT`,
    /// and only while `heartbeat` (the callback's) advances. Returns at
    /// once when nothing is pending. The audio half acknowledges from
    /// `process`, or through `deliver_pending_params` in a block where
    /// it isn't processed. `false` if it gave up; a save then misses only
    /// changes made in that window, which the host's atomics still hold.
    pub fn await_param_delivery(&self, heartbeat: &AtomicU64) -> bool {
        self.core
            .param_delivery
            .await_delivery(self.params.any_pending(), heartbeat)
    }

    /// The plugin's full `clap.state` blob, for project save. Pending host
    /// param changes must have reached the plugin first
    /// (`await_param_delivery`, or `flush_pending_params_offline` on the
    /// audio half with no stream).
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        self.core.save_state()
    }

    /// Keeps the plugin's current state as its Init state. Called right
    /// after instantiation, before any saved state is loaded, so it is
    /// the plugin's own start-up patch, whatever that holds beyond its
    /// param defaults.
    pub fn remember_init_state(&mut self) {
        self.init_state = self.core.save_state();
    }

    /// What `remember_init_state` kept.
    pub fn init_state(&self) -> Option<&[u8]> {
        self.init_state.as_deref()
    }

    /// Restores a `save_state` blob, then re-reads every parameter into
    /// the host's mirror (`ParamMirror::resync`). The audio half may run
    /// meanwhile; see `adopt_plugin_param_value` for why sharing the
    /// mirror that way is safe. The plugin's `mark_dirty` during it is
    /// ignored (`while_host_loads_state`); a load the user asked for is
    /// counted by `note_user_state_load`.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(ext) = self.core.state_ext else {
            return false;
        };
        let mut reader = SliceIStream {
            data: bytes,
            pos: 0,
        };
        let stream = ClapIStream {
            ctx: &mut reader as *mut SliceIStream as *mut c_void,
            read: slice_istream_read,
        };
        let plugin = self.core.plugin_ptr;
        if !self
            .core
            .while_host_loads_state(|| unsafe { ((*ext).load)(plugin, &stream) })
        {
            return false;
        }
        for i in 0..self.core.param_ids.len() {
            if let Some(live) = self.core.live_param_value(i) {
                self.params.resync(i, live);
            }
        }
        self.note_names = None;
        self.drum_unheard = self.core.drumkit_ext.is_some();
        // A sleeping plugin runs a block, to act on what it loaded before a note arrives.
        let wake = &self.core.host_data.process_requested;
        wake.store(true, std::sync::atomic::Ordering::Release);
        true
    }

    /// Loads `buffer` via `clap.state.load()` (the bundled Sampler's sample message); `false`
    /// without the extension or for a sample longer than the Sampler accepts.
    pub fn load_sample(&mut self, buffer: &audio::AudioBuffer) -> bool {
        let Some(state_ext) = self.core.state_ext else {
            return false;
        };
        if buffer.frames > CLAP_SAMPLER_MAX_SAMPLE_FRAMES as usize {
            return false;
        }
        let mut bytes = Vec::with_capacity(8 + buffer.samples.len() * 4);
        bytes.extend_from_slice(&CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&(buffer.frames as u32).to_le_bytes());
        for s in &buffer.samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut reader = SliceIStream {
            data: &bytes,
            pos: 0,
        };
        let istream = ClapIStream {
            ctx: &mut reader as *mut SliceIStream as *mut c_void,
            read: slice_istream_read,
        };
        let plugin = self.core.plugin_ptr;
        self.core
            .while_host_loads_state(|| unsafe { ((*state_ext).load)(plugin, &istream) })
    }

    /// The plugin's `clap.note-name` list (empty without the extension),
    /// cached until something changes it.
    pub fn note_names(&mut self) -> Vec<ClapNoteNameEntry> {
        if std::mem::take(&mut unsafe { self.core.gui_host() }.note_names_changed) {
            self.note_names = None;
        }
        if let Some(names) = &self.note_names {
            return names.clone();
        }
        let names = self.read_note_names();
        self.note_names = Some(names.clone());
        names
    }

    /// The keys the plugin sounds as a 128-bit mask (`com.slimphonic.key-range`), every key
    /// without the extension.
    pub fn playable_keys(&self) -> u128 {
        let Some(ext) = self.core.key_range_ext else {
            return u128::MAX;
        };
        let mut words = [0u64; 2];
        unsafe { ((*ext).get)(self.core.plugin_ptr, &mut words) };
        u128::from(words[0]) | u128::from(words[1]) << 64
    }

    /// The status of the SoundFont Player's or Drum Kit's load; asking takes in a load that
    /// has just finished. `None` for other plugins.
    fn soundfont_status(&self) -> Option<ClapSoundfontStatus> {
        let (read, _) = self.sound_font_calls()?;
        let mut status: ClapSoundfontStatus = unsafe { std::mem::zeroed() };
        unsafe { read(self.core.plugin_ptr, &mut status) }.then_some(status)
    }

    /// For a SoundFont Player, whose names and values change with its file: reads them anew,
    /// after a state load and before they are saved beside a state. `false` while the file
    /// asked for is not taken in, as they are still the last file's.
    pub fn current_params(&mut self, controls: &[EffectControl]) -> bool {
        let player = self.core.soundfont_ext.is_some();
        let Some(status) = self.soundfont_status().filter(|_| player) else {
            return true;
        };
        self.reread_after_state_load(controls);
        !status.pending
    }

    /// What the SoundFont Player or Drum Kit says about its SoundFont, built anew only when
    /// that changed; `None` for other plugins.
    pub fn soundfont_info(&mut self) -> Option<Arc<SoundfontInfo>> {
        let status = self.soundfont_status()?;
        let (_, describe) = self.sound_font_calls()?;
        let plugin = self.core.plugin_ptr;
        let changes = SoundfontChanges {
            revision: status.revision,
            loading: status.loading,
            bytes: [status.done, status.total, status.memory],
            switch: status.switch,
        };
        if let Some((_, info)) = self.soundfont.as_ref().filter(|(of, _)| *of == changes) {
            return Some(info.clone());
        }
        let text = read_grown(1024, |buf: &mut [u8]| unsafe {
            Some(describe(plugin, buf.as_mut_ptr(), buf.len() as u32) as usize)
        })?;
        let text = String::from_utf8_lossy(&text);
        let info = Arc::new(SoundfontInfo::read(&status, &text));
        self.soundfont = Some((changes, info.clone()));
        Some(info)
    }

    /// Picks a file for the SoundFont Player; it loads in the background. With `moved` it is
    /// the one asked for at another place, and the knobs keep their values. A Drum Kit takes
    /// only that: its `.sfz` found again.
    pub fn load_soundfont(&mut self, path: &std::path::Path, moved: bool) -> Result<(), String> {
        if moved && self.core.drumkit_ext.is_some() {
            let path = path.to_str().ok_or("the path is not valid UTF-8")?;
            let found = self.drum_edit(|ext, plugin| unsafe {
                (ext.set_kit_path)(plugin, path.as_ptr(), path.len() as u32)
            });
            return match found {
                true => Ok(()),
                false => Err("the plugin refused the file".to_string()),
            };
        }
        let Some(ext) = self.core.soundfont_ext else {
            return Err("the plugin is no SoundFont Player".to_string());
        };
        // A preset of an `.sf2` goes as its file and number; an `.sfz` holds one instrument.
        let whole = if crate::file_kind::has_extension(path, &["sf2"]) {
            sf2::FIRST
        } else {
            0
        };
        let (path, preset) = crate::file_kind::sf2_preset(path).unwrap_or((path, whole));
        let path = path.to_str().and_then(|p| std::ffi::CString::new(p).ok());
        let path = path.ok_or("the path is not valid UTF-8")?;
        if !unsafe { ((*ext).load)(self.core.plugin_ptr, path.as_ptr(), preset, moved) } {
            return Err("the plugin refused the file".to_string());
        }
        self.core.host_changed_state();
        Ok(())
    }

    fn read_note_names(&self) -> Vec<ClapNoteNameEntry> {
        let Some(ext) = self.core.note_name_ext else {
            return Vec::new();
        };
        let plugin_ptr = self.core.plugin_ptr;
        unsafe {
            // One name per MIDI key at most; a garbage count must not size an allocation.
            let count = ((*ext).count)(plugin_ptr).min(MAX_NOTE_NAMES);
            let mut names = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut raw: ClapNoteName = std::mem::zeroed();
                if ((*ext).get)(plugin_ptr, i, &mut raw) {
                    names.push(ClapNoteNameEntry {
                        name: c_char_array_to_string(&raw.name),
                        key: raw.key,
                    });
                }
            }
            names
        }
    }

    /// Replaces the Drum Kit's whole kit: the `.sfz` ("" none) and the pads from the first
    /// on. It loads in the background; `false` for other plugins.
    pub fn set_drum_kit(&mut self, sfz: &str, pads: &[DrumPad]) -> bool {
        let data: Vec<_> = pads.iter().map(DrumPad::data).collect();
        self.drum_edit(|ext, plugin| unsafe {
            let (sfz_len, count) = (sfz.len() as u32, data.len() as u32);
            (ext.set_kit)(plugin, sfz.as_ptr(), sfz_len, data.as_ptr(), count)
        })
    }

    /// Sets one pad; `false` for other plugins or a bad index.
    pub fn set_drum_pad(&mut self, pad_index: u32, pad: &DrumPad) -> bool {
        self.drum_edit(|ext, plugin| unsafe { (ext.set_pad)(plugin, pad_index, &pad.data()) })
    }

    /// Puts the file at `path` on a pad.
    pub fn load_drum_pad(&mut self, pad_index: u32, path: &str) -> bool {
        let pad = DrumPad {
            source: DrumSource::File(path.to_string()),
            ..DrumPad::default()
        };
        self.set_drum_pad(pad_index, &pad)
    }

    /// Empties a pad: no sound, no name.
    pub fn clear_drum_pad(&mut self, pad_index: u32) -> bool {
        self.set_drum_pad(pad_index, &DrumPad::default())
    }

    /// Overrides a pad's display name.
    pub fn set_drum_pad_name(&mut self, pad_index: u32, name: &str) -> bool {
        self.drum_edit(|ext, plugin| unsafe {
            (ext.set_pad_name)(plugin, pad_index, name.as_ptr(), name.len() as u32)
        })
    }

    /// One edit through the Drum Kit's extension (`false` for other plugins): the cached
    /// note names dropped and a change marked here, once, so no edit leaves the project
    /// reading saved.
    fn drum_edit(
        &mut self,
        edit: impl FnOnce(&ClapPluginDrumkit, *const ClapPlugin) -> bool,
    ) -> bool {
        let Some(ext) = self.core.drumkit_ext else {
            return false;
        };
        self.note_names = None;
        // The extension table lives as long as the plugin.
        let changed = edit(unsafe { &*ext }, self.core.plugin_ptr);
        if changed {
            self.drum_unheard = true;
            self.core.host_changed_state();
        }
        changed
    }

    /// The MIDI key pad `pad_index` plays on; `None` for none or another plugin.
    pub fn drum_pad_key(&self, pad_index: u32) -> Option<u8> {
        let ext = unsafe { &*self.core.drumkit_ext? };
        u8::try_from(unsafe { (ext.get_pad_key)(self.core.plugin_ptr, pad_index) }).ok()
    }

    /// The MIDI key each of the first `count` pads plays on, `None` for none; empty for
    /// other plugins.
    pub fn drum_pad_keys(&self, count: u32) -> Vec<Option<u8>> {
        if self.core.drumkit_ext.is_none() {
            return Vec::new();
        }
        (0..count).map(|pad| self.drum_pad_key(pad)).collect()
    }

    /// The path one of the extension's per-pad getters gives, `None` for none.
    fn drum_path(
        &self,
        pad_index: u32,
        get: impl Fn(&ClapPluginDrumkit) -> DrumPathGetter,
    ) -> Option<String> {
        let get = get(unsafe { &*self.core.drumkit_ext? });
        let path = read_grown(1024, |buf: &mut [u8]| unsafe {
            Some(get(
                self.core.plugin_ptr,
                pad_index,
                buf.as_mut_ptr(),
                buf.len() as u32,
            ) as usize)
        })?;
        (!path.is_empty()).then(|| String::from_utf8_lossy(&path).into_owned())
    }

    /// The sound file pad `pad_index` plays first; `None` for an empty pad or another plugin.
    pub fn drum_pad_path(&self, pad_index: u32) -> Option<String> {
        self.drum_path(pad_index, |ext| ext.get_pad_path)
    }

    /// What pad `pad_index` plays, with its key; its name is left out.
    pub fn drum_pad(&self, pad_index: u32) -> DrumPad {
        let source = self.core.drumkit_ext.map_or(0, |ext| unsafe {
            ((*ext).get_pad_source)(self.core.plugin_ptr, pad_index)
        });
        DrumPad {
            key: self.drum_pad_key(pad_index),
            source: match source {
                CLAP_DRUMKIT_SOURCE_KIT => DrumSource::Kit,
                CLAP_DRUMKIT_SOURCE_FILE => {
                    DrumSource::File(self.drum_pad_path(pad_index).unwrap_or_default())
                }
                _ => DrumSource::Empty,
            },
            name: String::new(),
        }
    }

    /// The files a pad names that are not there or cannot be read (the `.sfz` itself when
    /// that is), each once with the first pad that does; empty for other plugins.
    pub fn unloaded_drum_pads(&self) -> Vec<(u32, String)> {
        let mut named = std::collections::HashSet::new();
        (0..CLAP_DRUMKIT_MAX_PADS)
            .filter_map(|pad| Some((pad, self.drum_path(pad, |ext| ext.get_unloaded_path)?)))
            .filter(|(_, path)| named.insert(path.clone()))
            .collect()
    }

    /// Waits until the sounds are read; the next block takes them.
    #[cfg(test)]
    pub(crate) fn wait_for_sounds(&mut self) {
        let started = std::time::Instant::now();
        while self.soundfont_status().is_some_and(|status| status.loading) {
            assert!(
                started.elapsed().as_secs() < 30,
                "the sounds are still loading"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Once a load has finished: the files that are there and could not be read, those
    /// already told left out. `None` while there is nothing to hear of.
    pub(crate) fn drum_unreadable(&mut self) -> Option<Vec<String>> {
        if !self.drum_unheard || self.soundfont_status()?.loading {
            return None;
        }
        self.drum_unheard = false;
        let info = self.soundfont_info()?;
        let there = info
            .missing
            .iter()
            .filter(|p| std::path::Path::new(p).exists());
        let new = there.filter(|p| self.drum_told.insert((*p).clone()));
        Some(new.cloned().collect())
    }

    /// Tells a Drum Kit or a SoundFont Player that a file it names at `from` is at `to`;
    /// nothing is loaded anew. Whether it named it.
    pub(crate) fn file_moved(&mut self, from: &std::path::Path, to: &std::path::Path) -> bool {
        // The extension tables live as long as the plugin.
        let moved = unsafe {
            let kit = self.core.drumkit_ext.map(|ext| (*ext).file_moved);
            kit.or_else(|| self.core.soundfont_ext.map(|ext| (*ext).file_moved))
        };
        let text = |p: &std::path::Path| p.to_str().and_then(|p| std::ffi::CString::new(p).ok());
        let (Some(moved), Some(from), Some(to)) = (moved, text(from), text(to)) else {
            return false;
        };
        unsafe { moved(self.core.plugin_ptr, from.as_ptr(), to.as_ptr()) }
    }
}

/// What a Drum Kit pad plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DrumSource {
    #[default]
    Empty,
    /// The kit's `.sfz`, its regions of the pad's key.
    Kit,
    /// One sound file.
    File(String),
}

/// One Drum Kit pad as it is set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrumPad {
    /// `None` keeps the pad's key, or gives it one when it sounds.
    pub key: Option<u8>,
    pub source: DrumSource,
    /// Empty shows the sound's.
    pub name: String,
}

impl DrumPad {
    /// As the extension takes it; it borrows `self`.
    fn data(&self) -> ClapDrumkitPadData {
        let (source, path) = match &self.source {
            DrumSource::Empty => (CLAP_DRUMKIT_SOURCE_EMPTY, ""),
            DrumSource::Kit => (CLAP_DRUMKIT_SOURCE_KIT, ""),
            DrumSource::File(path) => (CLAP_DRUMKIT_SOURCE_FILE, path.as_str()),
        };
        ClapDrumkitPadData {
            key: self.key.map_or(-1, i32::from),
            source,
            path: path.as_ptr(),
            path_len: path.len() as u32,
            name: self.name.as_ptr(),
            name_len: self.name.len() as u32,
        }
    }
}

type DrumPathGetter = unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32;
type DescribeFn = unsafe extern "C" fn(*const ClapPlugin, *mut u8, u32) -> u32;
type StatusFn = unsafe extern "C" fn(*const ClapPlugin, *mut ClapSoundfontStatus) -> bool;

impl ClapMainThread {
    /// The status and description calls of whichever extension the plugin loads its
    /// SoundFont by: the SoundFont Player's or the Drum Kit's.
    fn sound_font_calls(&self) -> Option<(StatusFn, DescribeFn)> {
        // The extension tables live as long as the plugin.
        if let Some(ext) = self.core.soundfont_ext {
            let ext = unsafe { &*ext };
            return Some((ext.status, ext.describe));
        }
        let ext = unsafe { &*self.core.drumkit_ext? };
        Some((ext.status, ext.describe))
    }
}

impl ClapMainThread {
    /// The Sampler's slice table settings (`com.slimphonic.sampler.slices`); `None` for other
    /// plugins. What the plugin holds is whole, so a read never drops a value.
    pub fn sampler_slice_table(&self) -> Option<sample_asset::SliceTable> {
        let ext = self.core.sampler_slices_ext?;
        let plugin = self.core.plugin_ptr;
        let bytes = read_grown(256, |buf: &mut [u8]| unsafe {
            Some(((*ext).get_settings)(plugin, buf.as_mut_ptr(), buf.len() as u32) as usize)
        })?;
        Some(sample_asset::SliceTable::from_bytes(&bytes).0)
    }

    /// Replaces the Sampler's slice table settings; the plugin resolves them at once (so
    /// `sampler_slices` reads the result) and installs them without cutting a voice. `false`
    /// for other plugins or a table it refused.
    pub fn set_sampler_slice_table(&mut self, table: &sample_asset::SliceTable) -> bool {
        let Some(ext) = self.core.sampler_slices_ext else {
            return false;
        };
        let bytes = table.to_bytes();
        let set = unsafe {
            ((*ext).set_settings)(self.core.plugin_ptr, bytes.as_ptr(), bytes.len() as u32)
        };
        if set {
            // The slice keys' names follow the table.
            self.note_names = None;
            self.core.host_changed_state();
        }
        set
    }

    /// The Sampler's slices as its last resolve gave them; `None` for other plugins.
    pub fn sampler_slices(&self) -> Option<SamplerSlices> {
        let ext = self.core.sampler_slices_ext?;
        let mut info = ClapSamplerSlicesInfo::default();
        let mut raw = vec![ClapSamplerSlice::default(); CLAP_SAMPLER_MAX_SLICES as usize];
        let read = unsafe {
            ((*ext).get_slices)(
                self.core.plugin_ptr,
                &mut info,
                raw.as_mut_ptr(),
                raw.len() as u32,
            )
        };
        if !read {
            return None;
        }
        raw.truncate((info.count as usize).min(raw.len()));
        let slices = raw
            .iter()
            .map(|s| SamplerSlice {
                slice: sample_asset::Slice {
                    start: s.point,
                    end: s.end,
                    key: u8::try_from(s.key).ok().filter(|k| *k < 128),
                    gain_db: s.gain_db,
                    pitch: s.pitch,
                    reverse: s.reverse,
                    manual: s.manual,
                    active: s.active,
                },
                played_start: s.start,
            })
            .collect();
        Some(SamplerSlices {
            slices,
            over_max: info.over_max as usize,
            keys_over_127: info.keys_over_127 as usize,
            base_key: u8::try_from(info.base_key).unwrap_or(0),
            provisional: info.provisional,
        })
    }

    /// The Sampler's ranked onsets, ascending; `None` for other plugins and while they are
    /// being found (asking starts that: ask again on a later frame).
    pub fn sampler_onsets(&self) -> Option<Vec<sample_asset::OnsetPoint>> {
        let ext = self.core.sampler_slices_ext?;
        let plugin = self.core.plugin_ptr;
        // A negative count: still being found.
        let onsets = read_grown(256, |buf: &mut [ClapSamplerOnset]| unsafe {
            usize::try_from(((*ext).get_onsets)(
                plugin,
                buf.as_mut_ptr(),
                buf.len() as u32,
            ))
            .ok()
        })?;
        Some(
            onsets
                .iter()
                .map(|o| sample_asset::OnsetPoint {
                    position: o.position,
                    strength: o.strength,
                })
                .collect(),
        )
    }
}

/// One slice the Sampler plays: what an edit names (`slice.start` is the stored or computed
/// point) and where it starts playing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerSlice {
    pub slice: sample_asset::Slice,
    /// `slice.start` moved back to a zero crossing.
    pub played_start: f32,
}

/// The Sampler's last resolve: its slices, ascending, and the counts the panel reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SamplerSlices {
    pub slices: Vec<SamplerSlice>,
    /// Slices left out over `sample_asset::MAX_SLICES`.
    pub over_max: usize,
    /// Active slices with no key, above 127.
    pub keys_over_127: usize,
    /// The first active slice's key.
    pub base_key: u8,
    /// Resolved without the onsets the Onsets method needs (still being found).
    pub provisional: bool,
}

impl crate::plugin_gui::NativeGui for ClapMainThread {
    fn raise_owed_restart(&mut self) {
        if self.restart_limiter.owed(std::time::Instant::now()) {
            (self.core.host_data.readouts)
                .request_attention(crate::plugin_readouts::ATTENTION_RESTART);
        }
    }

    fn adopt_param_value(
        &mut self,
        index: usize,
        epsilon: f32,
        control: &EffectControl,
    ) -> Option<f32> {
        ClapMainThread::adopt_plugin_param_value(self, index, epsilon, control)
    }

    fn adopt_plugin_edits(&mut self, controls: &[EffectControl]) -> Vec<usize> {
        ClapMainThread::adopt_plugin_edits(self, controls)
    }

    fn await_param_delivery(&mut self, heartbeat: &AtomicU64) -> bool {
        ClapMainThread::await_param_delivery(self, heartbeat)
    }

    fn save_state(&mut self) -> Option<crate::plugin_source::SavedPluginState> {
        ClapMainThread::save_state(self).map(crate::plugin_source::SavedPluginState::Clap)
    }

    fn load_state(&mut self, state: &crate::plugin_source::SavedPluginState) -> bool {
        match state {
            crate::plugin_source::SavedPluginState::Clap(bytes) => {
                ClapMainThread::load_state(self, bytes)
            }
            _ => false,
        }
    }

    fn decode_state(&mut self, bytes: Vec<u8>) -> Option<crate::plugin_source::SavedPluginState> {
        Some(crate::plugin_source::SavedPluginState::Clap(bytes))
    }

    fn init_state(&mut self) -> Option<Vec<u8>> {
        ClapMainThread::init_state(self).map(<[u8]>::to_vec)
    }

    fn loads_files(&mut self) -> bool {
        self.core.preset_load_ext.is_some()
    }

    fn load_file(&mut self, path: &std::path::Path) -> FileLoad {
        self.load_preset_file(path)
    }

    fn note_user_state_load(&mut self) {
        ClapMainThread::note_user_state_load(self);
    }

    fn note_names(&mut self) -> Vec<ClapNoteNameEntry> {
        ClapMainThread::note_names(self)
    }

    fn playable_keys(&mut self) -> u128 {
        ClapMainThread::playable_keys(self)
    }

    fn note_names_changed(&mut self) -> bool {
        // SAFETY: main thread, and no call into the plugin while the reference lives.
        self.note_names.is_none() || unsafe { self.core.gui_host() }.note_names_changed
    }

    fn supported(&mut self) -> bool {
        self.gui_supported()
    }
    fn param_text(&mut self, index: usize, value: f32) -> Option<String> {
        ClapMainThread::param_text(self, index, value)
    }
    fn param_value_from_text(&mut self, index: usize, text: &str) -> Option<f32> {
        ClapMainThread::param_value_from_text(self, index, text)
    }
    fn create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)> {
        self.gui_create(pixels_per_point)
    }
    fn gui_created(&mut self) -> bool {
        self.gui.created
    }
    fn embed(&mut self, x11_window: u64) -> bool {
        self.gui_embed(x11_window)
    }
    fn show(&mut self) {
        self.gui_show()
    }
    fn hide(&mut self) {
        self.gui_hide()
    }
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui_set_size(width, height)
    }
    fn can_resize(&mut self) -> bool {
        self.gui_can_resize()
    }
    fn scale_fallback_applied(&mut self) -> bool {
        self.gui.scale_fallback_applied()
    }
    fn pump(&mut self) -> Option<std::time::Duration> {
        self.gui_pump()
    }
    fn service_attention(&mut self, bits: u32) {
        use crate::plugin_readouts::{ATTENTION_CALLBACK, ATTENTION_CURVE, ATTENTION_FD};
        let mut curve_changed = bits & ATTENTION_CURVE != 0;
        if bits & ATTENTION_CALLBACK != 0 {
            // SAFETY: main thread (this half's own contract).
            unsafe { ((*self.core.plugin_ptr).on_main_thread)(self.core.plugin_ptr) };
            // `on_main_thread` is where a plugin usually reports its curve
            // changed: taken now, so this frame's draw already has it.
            curve_changed |= self
                .core
                .host_data
                .readouts
                .take_attention_bit(ATTENTION_CURVE);
        }
        if bits & ATTENTION_FD != 0 {
            self.service_fds();
        }
        if curve_changed {
            self.mini_curve_changed();
        }
    }
    fn next_dirty_param(&mut self) -> Option<usize> {
        self.dirty_params.next(&self.core.host_data.readouts)
    }
    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.gui_take_pending_resize()
    }
    fn was_closed(&mut self) -> bool {
        self.gui_was_closed()
    }
    fn external_window(&mut self) -> bool {
        self.gui_is_external_window()
    }
    fn set_external_window_visible(
        &mut self,
        visible: bool,
        title: &str,
        pixels_per_point: f32,
    ) -> bool {
        self.gui_set_external_window_visible(visible, title, pixels_per_point)
    }
    fn external_window_visible(&mut self) -> bool {
        self.gui_external_window_visible()
    }
    fn destroy(&mut self) {
        self.gui_destroy()
    }
    fn query_latency(&mut self) -> u32 {
        self.last_latency_query = Some(std::time::Instant::now());
        self.core.latency()
    }
    fn has_note_input(&mut self) -> bool {
        self.core.has_note_input()
    }
    fn has_note_output(&mut self) -> bool {
        self.core.has_note_output()
    }
    fn set_track_info(&mut self, info: &crate::plugin_gui::PluginTrackInfo) {
        // SAFETY: main thread (this half's own contract); the reference
        // ends before the call into the plugin.
        let state = unsafe { self.core.gui_host() };
        if !store_track_info(&mut state.track_info, info) {
            return;
        }
        // Counted whether or not this plugin has the extension.
        #[cfg(test)]
        plugin_calls::note_track_info_changed();
        if let Some(ext) = self.core.track_info_ext {
            unsafe { ((*ext).changed)(self.core.plugin_ptr) };
        }
    }
    fn latency_if_due(&mut self) -> Option<u32> {
        let dirty = self
            .core
            .host_data
            .readouts
            .take_attention_bit(crate::plugin_readouts::ATTENTION_LATENCY);
        let due = self
            .last_latency_query
            .is_none_or(|at| at.elapsed() >= LATENCY_POLL_INTERVAL);
        (dirty || due).then(|| self.query_latency())
    }
    fn service_restart(
        &mut self,
        ctx: &crate::plugin_gui::RestartContext,
    ) -> Option<crate::plugin_gui::RestartReport> {
        self.restart(ctx)
    }
    fn set_render_offline(
        &mut self,
        offline: bool,
        _ctx: &crate::plugin_gui::RestartContext,
    ) -> crate::plugin_gui::RenderSwitch {
        // A plugin that must run in real time stays in that mode; the render
        // is paced for it instead.
        let hard_realtime = offline && self.core.has_hard_realtime_requirement();
        let wanted = offline && !hard_realtime;
        if wanted != self.render_offline {
            // Whether the plugin applied it is its own business: CLAP gives
            // the host nothing to do about a refusal.
            if self.core.set_render_mode(wanted).is_some() {
                self.render_offline = wanted;
            }
        }
        crate::plugin_gui::RenderSwitch {
            hard_realtime,
            ..Default::default()
        }
    }
    fn as_clap_main_mut(&mut self) -> Option<&mut ClapMainThread> {
        Some(self)
    }
}

pub(super) struct SliceIStream<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
}

pub(super) unsafe extern "C" fn slice_istream_read(
    stream: *const ClapIStream,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
    clap_abi::ffi_guard(-1, || {
        if stream.is_null() || (*stream).ctx.is_null() || (buffer.is_null() && size > 0) {
            return -1;
        }
        let reader = &mut *((*stream).ctx as *mut SliceIStream);
        let remaining = reader.data.len() - reader.pos;
        let n = (size as usize).min(remaining);
        if n == 0 {
            return 0;
        }
        std::ptr::copy_nonoverlapping(reader.data.as_ptr().add(reader.pos), buffer as *mut u8, n);
        reader.pos += n;
        n as i64
    })
}

/// What a plugin's "fill `buf`, return how many it holds" call gives: asked with `start` items,
/// and once more with room for all when it says it holds more. `None` when `get` refuses.
fn read_grown<T: Clone + Default>(
    start: usize,
    get: impl Fn(&mut [T]) -> Option<usize>,
) -> Option<Vec<T>> {
    let mut buf = vec![T::default(); start];
    let mut len = get(&mut buf)?;
    if len > buf.len() {
        buf.resize(len, T::default());
        len = get(&mut buf)?.min(buf.len());
    }
    buf.truncate(len);
    Some(buf)
}

/// Why a file no provider named a preset in is not offered: the plugin opens other kinds
/// (its declared extensions, at most five), or it declares this kind but the file is not for it.
fn not_its_file(discovery: &PresetDiscovery, path: &std::path::Path) -> String {
    const SHOWN: usize = 5;
    let extensions = discovery.extensions();
    let own_kind = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.iter().any(|x| x.eq_ignore_ascii_case(e)));
    if extensions.is_empty() || own_kind {
        return "it holds no preset for this plugin".to_string();
    }
    let mut list: Vec<String> = extensions
        .iter()
        .take(SHOWN)
        .map(|e| format!(".{e}"))
        .collect();
    if extensions.len() > SHOWN {
        list.push(crate::ui::icons::ELLIPSIS.to_string());
    }
    format!("it lists only {} files", list.join(", "))
}
