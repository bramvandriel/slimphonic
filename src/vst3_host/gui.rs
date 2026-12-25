//! `Vst3Gui`, the main-thread half: controller, view, and VST3's own
//! param adoption rule (`reconcile_with_controller`).

use super::*;
use crate::platform::os::Os;

/// The platform type a view is asked for and attached with on `os`, NUL-terminated.
pub(super) fn platform_type(os: Os) -> &'static [u8] {
    match os {
        Os::Linux => K_PLATFORM_TYPE_X11_EMBED_WINDOW_ID,
        Os::Windows => K_PLATFORM_TYPE_HWND,
        Os::MacOs => K_PLATFORM_TYPE_NSVIEW,
    }
}

// ============================================================
// Vst3Gui — the GUI-thread-only VST3 side of `plugin_gui::NativeGui`.
// Owns the controller (moved out of `Vst3Effect`/`Vst3Instrument`,
// `plans/20260920.Vst3Gui.md`'s own design), the view once created, and
// every host object above. Never touched by the audio thread.
// ============================================================

const VIEW_TYPE_EDITOR: &[u8] = b"editor\0";

pub(crate) struct Vst3Gui {
    pub(super) controller_obj: Option<*mut c_void>,
    pub(super) controller_is_separate_object: bool,
    /// `IConnectionPoint*` on each side, only when a split controller
    /// actually connected (never for a same-object controller, where
    /// connecting to itself would be meaningless).
    pub(super) component_connection: Option<*mut c_void>,
    pub(super) controller_connection: Option<*mut c_void>,
    pub(super) host_app_ptr: *mut c_void,
    pub(super) host_handler_ptr: *mut c_void,
    pub(super) host_frame_ptr: *mut c_void,
    /// Parallel to `controls`: the controller's own `ParamID` for each,
    /// what `performEdit`/`getParamNormalized` address by.
    pub(super) param_ids: Vec<u32>,
    /// `param_ids` reversed (an edit names its parameter by id), and the
    /// params the processor reported changing, read back first
    /// (`NativeGui::next_dirty_param`).
    pub(super) dirty_params: crate::plugin_readouts::DirtyParamCursor,
    pub(super) controls: Vec<EffectControl>,
    /// The audio half's param mirror (the controls' atomics and what the
    /// processor last applied), for adopting what the processor reports
    /// without sending it back (`adopt_processor_value`).
    pub(super) params: ParamMirror,
    /// Host -> editor mirror: the value each control held as of the
    /// last `setParamNormalized` push, so `pump` only pushes changes.
    pub(super) last_synced: Vec<f32>,
    /// What the controller itself reported at that sync (a plugin may
    /// quantize what it is given): a later read that differs from this is
    /// a change of the plugin's own; see `reconcile_with_controller`.
    pub(super) controller_seen: Vec<f32>,
    /// The editor view, once created; its size lives on the frame
    /// (`ViewSizing`), where `resizeView` lands.
    pub(super) editor: EditorView,
    /// When `getLatencySamples` last ran; see `latency_if_due`.
    pub(super) last_latency_query: Option<std::time::Instant>,
    /// The plugin's name, for log lines.
    pub(super) name: String,
    /// The class this instance was made from: what a `.vstpreset` must name to load into it.
    pub(super) class_id: TUid,
    /// `restartComponent` cycles this instance has had (`plugin_restart`).
    pub(super) restart_limiter: crate::plugin_restart::RestartLimiter,
    /// The no-consumer restart flags already logged once (`restart.rs`).
    pub(super) acknowledged_restart_bits: i32,
    /// The parameters (indices) the last `IMidiMapping` table targets, so
    /// a `ParameterInfo` re-read can hide them again (`midi_map.rs`).
    pub(super) midi_targets: Vec<usize>,
    /// `getParamStringByValue` per control (`param_info.rs`).
    pub(super) param_text: crate::plugin_gui::ParamTextCache,
    /// The controller's `ChannelContext::IInfoListener`, if it has one
    /// (our own reference, released in `Drop`), and the track info last
    /// passed to it; see `set_track_info`.
    pub(super) info_listener: Option<*mut c_void>,
    pub(super) last_track_info: Option<crate::plugin_gui::OwnedTrackInfo>,
    /// The instance's attention bits (`plugin_readouts`), shared with the
    /// slot or track that owns this half: the run loop's ready fds land
    /// here (`ATTENTION_FD`).
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// The plugin itself, shared with the audio half. Last, so it drops
    /// after `Drop::drop` has released the controller: the SDK tears the
    /// controller down before the component. `None` only in a synthetic
    /// test GUI.
    pub(super) core: Option<Arc<Vst3Core>>,
}

/// The host's side of the editor view, beside the frame's `ViewSizing`.
#[derive(Default)]
pub(super) struct EditorView {
    view: Option<*mut c_void>,
    /// `createView` was asked (whatever it answered).
    created: bool,
    /// The view exists and embeds in this system's windows.
    platform_type_confirmed: bool,
    /// `canResize` answered true when the view was created.
    resizable: bool,
    /// The host doesn't resize it: not resizable, or it refused an `onSize`.
    resize_refused: bool,
    /// `set_size`'s last request and what it answered (see `set_size`).
    last_request: Option<(u32, u32)>,
    last_answer: Option<(u32, u32)>,
    /// The display scale last passed with `setContentScaleFactor`.
    content_scale: Option<f32>,
    /// The host chose a size before `attached` (fitting the first open on
    /// screen); `onSize` sends it once attached.
    size_on_attach: bool,
    /// The view lacks content-scale support but can resize, so its size was
    /// asked for as natural x scale.
    scale_fallback_applied: bool,
    /// What `onFocus` last told the view.
    focused: bool,
}

/// A view rectangle's width and height, at least 1 each.
pub(super) fn rect_size(rect: &ViewRect) -> (u32, u32) {
    (
        rect.right.saturating_sub(rect.left).max(1) as u32,
        rect.bottom.saturating_sub(rect.top).max(1) as u32,
    )
}

/// How often `Vst3Gui::latency_if_due` re-queries without a
/// `kLatencyChanged`: not every plugin sends one.
const LATENCY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

unsafe impl Send for Vst3Gui {}

impl Drop for Vst3Gui {
    fn drop(&mut self) {
        unsafe {
            // Before the lock: see `NativeGui::destroy`.
            self.destroy_view();
            // The host application's reference to the frame goes first
            // (`link_run_loop`), so ours, with the view gone, is normally the
            // last. Its release releases every handler still registered and
            // closes its fd watches. Outside the lock like the view: the
            // handlers are the editor's.
            super::host_objects::unlink_run_loop(self.host_app_ptr);
            release(self.host_frame_ptr);
        }
        // The controller's teardown; see `lock_module_entry`.
        let _vst3_entry_guard = crate::plugin_library::lock_module_entry();
        // The processor stops before its controller goes away. The audio
        // half drops first (so this is normally the last holder); if it
        // somehow still lives, it may be processing, so leave it be.
        if let Some(core) = &self.core {
            if Arc::strong_count(core) == 1 {
                core.shutdown_processing();
            }
        }
        unsafe {
            if let (Some(cc), Some(comp_c)) =
                (self.controller_connection, self.component_connection)
            {
                let cc_vtbl = &*(*(cc as *const *const IConnectionPointVtbl));
                (cc_vtbl.disconnect)(cc, comp_c);
                let comp_vtbl = &*(*(comp_c as *const *const IConnectionPointVtbl));
                (comp_vtbl.disconnect)(comp_c, cc);
            }
            if let Some(cc) = self.controller_connection {
                release(cc);
            }
            if let Some(comp_c) = self.component_connection {
                release(comp_c);
            }
            if let Some(listener) = self.info_listener.take() {
                release(listener);
            }
            if let Some(controller) = self.controller_obj {
                let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
                (controller_vtbl.set_component_handler)(controller, std::ptr::null_mut());
                if self.controller_is_separate_object {
                    (controller_vtbl.terminate)(controller);
                }
                release(controller);
            }
            release(self.host_handler_ptr);
            release(self.host_app_ptr);
        }
    }
}

impl Vst3Gui {
    /// The instance's attention bits, for the owning slot or track.
    pub(crate) fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    /// The view's size state, on the frame.
    fn sizing(&self) -> &ViewSizing {
        // SAFETY: the frame lives as long as this GUI (released in `Drop`).
        unsafe { frame_sizing(self.host_frame_ptr) }
    }

    unsafe fn destroy_view(&mut self) {
        if let Some(view) = self.editor.view.take() {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            if self.editor.focused {
                (view_vtbl.on_focus)(view, 0);
            }
            if self.sizing().attached.get() {
                (view_vtbl.removed)(view);
            }
            // The spec's teardown: the frame is taken back before release.
            (view_vtbl.set_frame)(view, std::ptr::null_mut());
            release(view);
        }
        self.sizing().clear();
        self.editor = EditorView::default();
    }

    /// Creates the view if it doesn't exist yet and reports whether it
    /// supports this system's `platform_type` -- the one operation that genuinely needs a
    /// live view to answer at all (unlike CLAP's `is_api_supported`,
    /// answerable on the plugin itself; see `NativeGui::supported`'s own
    /// doc comment). Its size is read by `create`, after the display scale.
    unsafe fn ensure_view(&mut self) -> bool {
        if self.editor.created {
            return self.editor.platform_type_confirmed;
        }
        self.editor.created = true;
        let Some(controller) = self.controller_obj else {
            return false;
        };
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        let view_ptr = (controller_vtbl.create_view)(controller, VIEW_TYPE_EDITOR.as_ptr());
        if view_ptr.is_null() {
            return false;
        }
        let view_vtbl = &*(*(view_ptr as *const *const IPlugViewVtbl));
        let supported =
            (view_vtbl.is_platform_type_supported)(view_ptr, platform_type(Os::CURRENT).as_ptr())
                == K_RESULT_TRUE;
        if !supported {
            release(view_ptr);
            return false;
        }
        self.sizing().view.set(view_ptr);
        (view_vtbl.set_frame)(view_ptr, self.host_frame_ptr);
        // As CLAP's `can_resize`: a fixed-size view is never sent `onSize`
        // by the host, only for a size it asked for itself.
        self.editor.resizable = (view_vtbl.can_resize)(view_ptr) == K_RESULT_TRUE;
        self.editor.resize_refused = !self.editor.resizable;
        self.editor.view = Some(view_ptr);
        self.editor.platform_type_confirmed = true;
        true
    }

    /// `IPlugViewContentScaleSupport::setContentScaleFactor(scale)`, when
    /// the view has it and `scale` is new, as CLAP gets `set_scale`: sizes
    /// stay physical pixels, so a JUCE or VSTGUI editor draws larger on a
    /// scaled display. Before `attached` its size is read again (a JUCE
    /// editor resizes itself to the scale); after, the plugin asks with
    /// `resizeView`.
    unsafe fn apply_content_scale(&mut self, view: *mut c_void, scale: f32) {
        if self.editor.content_scale == Some(scale) {
            return;
        }
        self.editor.content_scale = Some(scale);
        let Some(support) = qi(view, &IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT) else {
            self.scale_by_size(view, scale);
            return;
        };
        let vtbl = &*(*(support as *const *const IPlugViewContentScaleSupportVtbl));
        (vtbl.set_content_scale_factor)(support, scale);
        release(support);
        if !self.sizing().attached.get() {
            self.read_view_size(view);
        }
    }

    /// For a view that declines the content scale: when it can resize and
    /// is not yet attached, its natural size times `scale` is asked for once
    /// (`size_for`), to be sent by `embed`.
    unsafe fn scale_by_size(&mut self, view: *mut c_void, scale: f32) {
        if !self.editor.resizable || self.sizing().attached.get() || (scale - 1.0).abs() <= 1e-3 {
            return;
        }
        self.read_view_size(view);
        let Some(natural) = self.sizing().size.get() else {
            return;
        };
        let want = (
            (natural.0 as f32 * scale).round() as u32,
            (natural.1 as f32 * scale).round() as u32,
        );
        if let Some(applied) = self.size_for(view, want, Some(natural)) {
            self.editor.scale_fallback_applied = applied != natural;
        }
    }

    /// `getSize` into the frame's record of the view's size.
    unsafe fn read_view_size(&self, view: *mut c_void) {
        let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
        let mut rect = ViewRect::default();
        if (view_vtbl.get_size)(view, &mut rect) == K_RESULT_OK {
            self.sizing().size.set(Some(rect_size(&rect)));
        } else if self.sizing().size.get().is_none() {
            self.sizing().size.set(Some((1, 1)));
        }
    }

    /// What `set_size` answers for `request` against the view's `current`
    /// size, making the calls that needs.
    fn size_for(
        &mut self,
        view: *mut c_void,
        request: (u32, u32),
        current: Option<(u32, u32)>,
    ) -> Option<(u32, u32)> {
        if current == Some(request) {
            return current;
        }
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: request.0 as i32,
            bottom: request.1 as i32,
        };
        let constrained = unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            if (view_vtbl.check_size_constraint)(view, &mut rect) == K_RESULT_TRUE {
                rect_size(&rect)
            } else {
                request
            }
        };
        // Larger than the window it must fit in: it would be cropped.
        if constrained.0 > request.0 || constrained.1 > request.1 || Some(constrained) == current {
            return current;
        }
        if !self.sizing().attached.get() {
            self.sizing().size.set(Some(constrained));
            self.editor.size_on_attach = true;
            return Some(constrained);
        }
        if unsafe { self.sizing().on_size(constrained) } {
            Some(constrained)
        } else {
            self.editor.resize_refused = true;
            None
        }
    }

    /// `onFocus` when it changes; only an attached view is told.
    fn set_view_focus(&mut self, focused: bool) {
        let Some(view) = self.editor.view else {
            return;
        };
        if focused == self.editor.focused || !self.sizing().attached.get() {
            return;
        }
        self.editor.focused = focused;
        unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            (view_vtbl.on_focus)(view, TBool::from(focused));
        }
    }

    /// Runs `load` (a host-initiated `setState`/`setComponentState` on this
    /// plugin) with the plugin's own dirty signal ignored: the handler
    /// checks the flag when `setDirty` and `performEdit` arrive, so a
    /// signal the load raised never counts. Edits already queued are
    /// drained before it clears. A reload's state round trip runs in it
    /// (`restart.rs`); a load's own state goes in before this GUI exists.
    pub(crate) fn while_host_loads_state<R>(&mut self, load: impl FnOnce(&mut Self) -> R) -> R {
        let readouts = self.readouts.clone();
        readouts.while_host_loads_state(|| {
            let result = load(self);
            // SAFETY: `host_handler_ptr` is this GUI's own live handler.
            unsafe { self.apply_pending_component_edits() };
            result
        })
    }

    /// Editor -> host, the eager path: drains `HostComponentHandlerObj`'s
    /// edit queue (written from any thread), applying each edit to the
    /// matching control (by `ParamID`) or, for a queue that overflowed,
    /// re-reading every control fresh from the controller. The restart
    /// flags are `service_restart`'s (`restart.rs`). See
    /// `plans/20260920.Vst3Gui.md`'s "Parameters, both directions".
    pub(super) unsafe fn apply_pending_component_edits(&mut self) {
        let handler = &*(self.host_handler_ptr as *const HostComponentHandlerObj);
        let mut resync_all = false;
        // Bounded, so a plugin pushing as fast as it is drained cannot
        // hold the GUI thread here.
        for _ in 0..2 * EDIT_CAPACITY {
            let Some(edit) = handler.edits.pop() else {
                break;
            };
            match edit {
                ComponentEdit::Begin(id) => {
                    if let Some(index) = self.dirty_params.index_of(id) {
                        self.controls[index].set_user_controlled(true);
                    }
                }
                ComponentEdit::End(id) => {
                    if let Some(index) = self.dirty_params.index_of(id) {
                        self.controls[index].set_user_controlled(false);
                    }
                }
                ComponentEdit::Perform(id, value) => {
                    if let Some(index) = self.dirty_params.index_of(id) {
                        let v = value as f32;
                        if !v.is_finite() {
                            continue;
                        }
                        let v = v.clamp(0.0, 1.0);
                        if self.params.is_adjusted(index) {
                            // The plugin's own signal: the base, whatever the lane holds.
                            crate::param_mirror::adopt_plugin_edit(&self.controls[index], v);
                            crate::parameters::record_control_touch(&self.controls[index]);
                        } else {
                            crate::parameters::apply_user_edit(&self.controls[index], v);
                        }
                        self.last_synced[index] = v;
                        self.controller_seen[index] = v;
                    }
                }
            }
        }
        if handler.edits.take_dropped() > 0 {
            // Edits were lost, possibly an `End` among them: no control may
            // stay latched as mid-drag, and values moved since are re-read.
            for control in &self.controls {
                control.set_user_controlled(false);
            }
            resync_all = true;
        }
        if resync_all {
            self.resync_all_from_controller();
        }
    }

    /// Every control re-read from the controller (`kParamValuesChanged`,
    /// a reload, a lost edit, a state load), as the plugin's own value, so the next block
    /// does not send the host's old one back. A non-finite answer keeps the control.
    pub(super) unsafe fn resync_all_from_controller(&mut self) {
        let Some(controller) = self.controller_obj else {
            return;
        };
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        for (index, &id) in self.param_ids.iter().enumerate() {
            let v = (controller_vtbl.get_param_normalized)(controller, id) as f32;
            if !v.is_finite() {
                continue;
            }
            let v = v.clamp(0.0, 1.0);
            self.params.resync(index, v);
            self.last_synced[index] = v;
            self.controller_seen[index] = v;
        }
    }

    /// Host -> editor: pushes any control whose value moved since the
    /// last sync into the controller, skipping one the editor itself is
    /// mid-drag on (`user_controlled`) so the eager path above is never
    /// echoed straight back at it.
    unsafe fn sync_controls_to_editor(&mut self) {
        let Some(controller) = self.controller_obj else {
            return;
        };
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        for (index, id) in self.param_ids.iter().enumerate() {
            if self.controls[index].is_user_controlled() {
                continue;
            }
            // What the plugin is handed (`ParamMirror::queue_pending`), the heard value
            // while an adjustment lane runs.
            let control = &self.controls[index];
            let current = control
                .heard
                .delivered_near(&control.value, self.params.last_serial());
            if (current - self.last_synced[index]).abs() > f32::EPSILON {
                (controller_vtbl.set_param_normalized)(controller, *id, current as f64);
                self.last_synced[index] = current;
                self.controller_seen[index] =
                    (controller_vtbl.get_param_normalized)(controller, *id) as f32;
            }
        }
    }

    /// The controller's own current value for `index`, `[main-thread]`,
    /// independent of whether a view is even open -- `poll_plugin_
    /// params`' catch-all (`app_tracks.rs`) uses this to notice a
    /// parameter the plugin changed on its own while its editor is
    /// closed, the one case `sync_controls_to_editor`/`Vst3Gui::pump`
    /// can't reach (both only run while a view exists and is being
    /// pumped). `None` when this instance never had a controller
    /// at all (no parameters were ever found, so nothing to poll) or the
    /// controller reports a non-finite value; the rest is clamped to 0..=1.
    pub(crate) fn live_param_value(&self, index: usize) -> Option<f64> {
        let param_id = *self.param_ids.get(index)?;
        let controller = self.controller_obj?;
        unsafe {
            let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let value = (controller_vtbl.get_param_normalized)(controller, param_id);
            value.is_finite().then(|| value.clamp(0.0, 1.0))
        }
    }

    /// `IComponent::getState`, `[main-thread]`, allowed while the audio
    /// thread processes; takes no audio lock. `None` when the plugin
    /// declines (or in a synthetic test GUI).
    pub(crate) fn await_param_delivery(&self, heartbeat: &std::sync::atomic::AtomicU64) -> bool {
        self.core.as_ref().is_none_or(|core| {
            core.param_delivery
                .await_delivery(self.params.any_pending(), heartbeat)
        })
    }

    /// See `get_component_state`.
    pub(crate) fn get_component_state(&self) -> Option<Vec<u8>> {
        self.core.as_ref()?.get_component_state()
    }

    /// Adopts control `index`'s value if the plugin changed it on its own:
    /// first what the processor reported through its output parameter
    /// changes (`adopt_processor_value`), else the controller's, which may
    /// instead get a host write it hasn't had yet (`reconcile_with_
    /// controller`). Takes no audio lock. Returns the adopted value.
    pub(crate) fn adopt_plugin_param_value(&mut self, index: usize, epsilon: f32) -> Option<f32> {
        if self.params.is_adjusted(index) {
            // No poll adopts under an adjustment (`performEdit` is the plugin's edit
            // signal); a processor value waiting is a heard sample, dropped.
            if let Some(core) = &self.core {
                core.processor_out.take(index);
            }
            return None;
        }
        if let Some(value) = self.adopt_processor_value(index, epsilon) {
            return Some(value);
        }
        let live = self.live_param_value(index)? as f32;
        let control = self.controls.get(index)?;
        match reconcile_with_controller(
            live,
            control,
            &mut self.last_synced[index],
            &mut self.controller_seen[index],
            epsilon,
        ) {
            ControllerSync::Adopted(value) => Some(value),
            ControllerSync::PushToController(value) => {
                self.set_controller_value(index, value);
                None
            }
            ControllerSync::InSync => None,
        }
    }

    /// The value the processor last reported for `index`, if one is
    /// waiting (`ProcessorOutput`), adopted by the rule a plugin's own value
    /// takes (`param_mirror::adopt_plugin_param_value`: not over a host
    /// write still on its way, the automation override latched). Adoption
    /// records it as delivered, so the audio half doesn't send the
    /// processor its own value back; the controller, which never saw it,
    /// gets it with `setParamNormalized`, and the controller mirror follows
    /// so `reconcile_with_controller` sees nothing to do.
    fn adopt_processor_value(&mut self, index: usize, epsilon: f32) -> Option<f32> {
        let processor_out = &self.core.as_ref()?.processor_out;
        let control = self.controls.get(index)?;
        let value = crate::param_mirror::adopt_plugin_param_value(
            || processor_out.take(index),
            control,
            &self.params,
            index,
            epsilon,
        )?;
        self.last_synced[index] = value;
        self.set_controller_value(index, value);
        Some(value)
    }

    /// The values the processor reported while it was brought up (JUCE
    /// reports them in its first block, the warm-up): where it starts, not
    /// a change of its own, so they become the controls' values, delivered
    /// and handed to the controller with no override latched and nothing
    /// queued for the poll. Surge XT Effects' controller, which never gets
    /// the processor's state, starts at its real values this way. At load,
    /// before the instance is shared.
    pub(super) fn settle_processor_values(&mut self) {
        let Some(core) = self.core.clone() else {
            return;
        };
        while self.readouts.take_changed_param().is_some() {}
        self.readouts.take_params_dirty();
        for index in 0..self.controls.len() {
            if let Some(value) = core.processor_out.take(index) {
                self.params.resync(index, value);
                self.last_synced[index] = value;
                self.set_controller_value(index, value);
            }
        }
    }

    /// Hands the controller `value` for `index`, and records what it then
    /// reports (`controller_seen`; it may quantize). Main thread.
    fn set_controller_value(&mut self, index: usize, value: f32) {
        self.controller_seen[index] = value;
        let Some(controller) = self.controller_obj else {
            return;
        };
        let id = self.param_ids[index];
        unsafe {
            let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            (vtbl.set_param_normalized)(controller, id, value as f64);
            let seen = (vtbl.get_param_normalized)(controller, id) as f32;
            if seen.is_finite() {
                self.controller_seen[index] = seen;
            }
        }
    }

    /// `IEditController::getState`, `[main-thread]`. `None` when there's
    /// no controller at all, or the plugin declines.
    pub(crate) fn get_controller_state(&self) -> Option<Vec<u8>> {
        let controller = self.controller_obj?;
        unsafe {
            let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (controller_vtbl.get_state)(controller, state_ptr) == K_RESULT_OK {
                Some(state.data)
            } else {
                None
            }
        }
    }
}

impl crate::plugin_gui::NativeGui for Vst3Gui {
    fn raise_owed_restart(&mut self) {
        if self.restart_limiter.owed(std::time::Instant::now()) {
            (self.readouts).request_attention(crate::plugin_readouts::ATTENTION_RESTART);
        }
    }

    fn adopt_param_value(
        &mut self,
        index: usize,
        epsilon: f32,
        _control: &crate::effects::EffectControl,
    ) -> Option<f32> {
        // The controller's own mirror of the control (`controls`) is the one
        // `reconcile_with_controller` compares against.
        Vst3Gui::adopt_plugin_param_value(self, index, epsilon)
    }

    fn await_param_delivery(&mut self, heartbeat: &std::sync::atomic::AtomicU64) -> bool {
        Vst3Gui::await_param_delivery(self, heartbeat)
    }

    fn save_state(&mut self) -> Option<crate::plugin_source::SavedPluginState> {
        Some(crate::plugin_source::SavedPluginState::Vst3(
            Vst3SavedState {
                component: self.get_component_state()?,
                controller: self.get_controller_state(),
            },
        ))
    }

    /// `IComponent::setState` is a main-thread call the spec allows on an active
    /// component (hosts do it for every preset load), so this takes no restart cycle and
    /// no audio lock; the controls are re-read from the controller before the next frame.
    fn load_state(&mut self, state: &crate::plugin_source::SavedPluginState) -> bool {
        let crate::plugin_source::SavedPluginState::Vst3(saved) = state else {
            return false;
        };
        let Some(core) = self.core.clone() else {
            return false;
        };
        self.while_host_loads_state(|gui| unsafe {
            let refused = saved.restore_into(core.component_obj, gui.controller_obj);
            gui.resync_all_from_controller();
            !refused
        })
    }

    fn note_user_state_load(&mut self) {
        self.readouts.mark_state_dirty();
    }

    fn loads_files(&mut self) -> bool {
        true
    }

    /// A `.vstpreset` made for this plugin's class loads as a state (`load_state`); a file of
    /// any other kind is not offered, and a preset for another class never reaches the plugin.
    fn load_file(&mut self, path: &std::path::Path) -> crate::plugin_gui::FileLoad {
        use crate::plugin_gui::FileLoad;
        if !crate::file_kind::has_extension(path, &["vstpreset"]) {
            return FileLoad::NotOffered("it lists only .vstpreset files".to_string());
        }
        let preset = match super::preset_file::read_preset_file(path) {
            Ok(preset) => preset,
            Err(reason) => return FileLoad::Refused(Some(reason)),
        };
        let own = crate::plugin_key::vst3_class_id_hex(&self.class_id);
        if !preset.class_id_hex.eq_ignore_ascii_case(&own) {
            return FileLoad::NotOffered("it is a preset for another plugin".to_string());
        }
        let state = crate::plugin_source::SavedPluginState::Vst3(preset.state);
        if !crate::plugin_gui::NativeGui::load_state(self, &state) {
            return FileLoad::Refused(None);
        }
        self.note_user_state_load();
        FileLoad::Loaded
    }

    fn decode_state(&mut self, bytes: Vec<u8>) -> Option<crate::plugin_source::SavedPluginState> {
        Vst3SavedState::decode(&bytes).map(crate::plugin_source::SavedPluginState::Vst3)
    }

    fn supported(&mut self) -> bool {
        unsafe { self.ensure_view() }
    }

    fn param_text(&mut self, index: usize, value: f32) -> Option<String> {
        self.controller_param_text(index, value)
    }

    fn param_value_from_text(&mut self, index: usize, text: &str) -> Option<f32> {
        self.controller_param_value(index, text)
    }

    /// The view at the display's scale (`apply_content_scale`, also when
    /// the scale changes later), and its size: `getSize` read once, then
    /// whatever `onSize` and `resizeView` made it.
    fn create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)> {
        if !unsafe { self.ensure_view() } {
            return None;
        }
        let view = self.editor.view?;
        unsafe {
            self.apply_content_scale(view, pixels_per_point);
            if self.sizing().size.get().is_none() {
                self.read_view_size(view);
            }
        }
        self.sizing().size.get()
    }

    fn gui_created(&mut self) -> bool {
        self.sizing().size.get().is_some()
    }

    /// `attached`, then one `onSize` for the size the host chose or the
    /// plugin asked for before it, if any (always for a resizable view).
    /// `window` is the companion's X11 window id or `HWND`; VST3 takes either as the pointer itself.
    fn embed(&mut self, window: u64) -> bool {
        let Some(view) = self.editor.view else {
            return false;
        };
        if self.sizing().attached.get() {
            return true;
        }
        let attached = unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            (view_vtbl.attached)(
                view,
                window as *mut c_void,
                platform_type(Os::CURRENT).as_ptr(),
            ) == K_RESULT_OK
        };
        if attached {
            self.sizing().attached.set(true);
            // A resizable view always hears its size once attached, and so
            // does any view whose `resizeView` was granted before (or from
            // inside) `attached`: a JUCE editor sizes its content only on
            // `onSize`, so a recreated Surge XT view drew 1/1.5 of itself at
            // 1.5x, and a fixed-size RipplerX drew its unscaled editor in
            // the top-left of a black, scaled frame.
            let owed = self.sizing().on_size_owed.replace(false);
            let resizable = self.editor.resizable;
            if std::mem::take(&mut self.editor.size_on_attach) || resizable || owed {
                if let Some(size) = self.sizing().size.get() {
                    if !unsafe { self.sizing().on_size(size) } {
                        self.editor.resize_refused = true;
                    }
                }
            }
        }
        attached
    }

    // No VST3 call shows or hides an attached view (`plans/20260920.
    // Vst3Gui.md`); the run loop keeps ticking regardless (see `pump`),
    // and the companion window is what actually hides. A hidden view has
    // no focus.
    fn show(&mut self) {}
    fn hide(&mut self) {
        self.set_view_focus(false);
    }

    fn set_focus(&mut self, focused: bool) {
        self.set_view_focus(focused);
    }

    /// `onKeyDown` for a press, `onKeyUp` for a release, on an attached
    /// view only; consumed when the view answers `kResultTrue` (VSTGUI
    /// and iPlug2 views do for a key they use; JUCE's never does).
    fn key_event(&mut self, key: crate::embedded_gui::GrabbedKey) -> bool {
        let Some(view) = self.editor.view else {
            return false;
        };
        if !self.sizing().attached.get() {
            return false;
        }
        let Some(code) = super::key_map::vst3_key(key.key, key.modifiers) else {
            return false;
        };
        // SAFETY: `view` is this GUI's live, attached view, on the main
        // thread, as every other view call.
        unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            let call = if key.pressed {
                view_vtbl.on_key_down
            } else {
                view_vtbl.on_key_up
            };
            call(view, code.character, code.virtual_code, code.modifiers) == K_RESULT_TRUE
        }
    }

    fn can_resize(&mut self) -> bool {
        self.editor.resizable
    }

    fn scale_fallback_applied(&mut self) -> bool {
        self.editor.scale_fallback_applied
    }

    fn has_note_input(&mut self) -> bool {
        self.core
            .as_ref()
            .is_some_and(|core| core.plan().event_in_on)
    }

    fn has_note_output(&mut self) -> bool {
        self.core
            .as_ref()
            .is_some_and(|core| core.plan().event_out_on)
    }

    fn query_latency(&mut self) -> u32 {
        self.last_latency_query = Some(std::time::Instant::now());
        let Some(core) = &self.core else {
            return 0;
        };
        unsafe { ((*core.processor_vtbl).get_latency_samples)(core.processor_obj) }
    }

    /// `pump` only runs while the editor is open, and edits can arrive at any time.
    fn tick(&mut self) {
        unsafe { self.apply_pending_component_edits() };
        // Frees a MIDI table the audio half replaced; until then it
        // can't take a newer one (`Vst3Core::midi_map`).
        if let Some(core) = &self.core {
            core.midi_map.collect_retired();
        }
    }

    /// A `kLatencyChanged` goes through a restart cycle (`restart.rs`),
    /// which re-queries; this is the poll for plugins that never say.
    fn latency_if_due(&mut self) -> Option<u32> {
        let due = self
            .last_latency_query
            .is_none_or(|at| at.elapsed() >= LATENCY_POLL_INTERVAL);
        due.then(|| self.query_latency())
    }

    /// The CLAP rule (`clap_host::gui`'s `set_size`) with VST3's calls:
    /// `checkSizeConstraint` first, and `onSize` only for a size that
    /// differs from the view's (`ViewSizing::size`, which a `resizeView`
    /// moves too). A constrained size larger than the request is not
    /// applied. Before `attached` the size is kept for `embed` to send.
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if self.editor.resize_refused {
            return None;
        }
        let view = self.editor.view?;
        let current = self.sizing().size.get();
        let request = (width.max(1), height.max(1));
        // Asked and answered before, and the view hasn't moved since.
        if self.editor.last_request == Some(request) && self.editor.last_answer == current {
            return current;
        }
        let answer = self.size_for(view, request, current);
        self.editor.last_request = Some(request);
        self.editor.last_answer = answer;
        answer
    }

    fn pump(&mut self) -> Option<std::time::Duration> {
        unsafe {
            let next = pump_host_frame(self.host_frame_ptr);
            self.apply_pending_component_edits();
            self.sync_controls_to_editor();
            next
        }
    }

    fn service_attention(&mut self, bits: u32) {
        if bits & crate::plugin_readouts::ATTENTION_FD != 0 {
            unsafe { service_host_frame_fds(self.host_frame_ptr) };
        }
        if bits & crate::plugin_readouts::ATTENTION_PARAM_EDIT != 0 {
            unsafe { self.apply_pending_component_edits() };
        }
    }

    /// The flags `restartComponent` raised (`ATTENTION_RESTART`), each as
    /// `restart.rs` says: a cycle on the suspend handshake, or handled here.
    fn service_restart(
        &mut self,
        ctx: &crate::plugin_gui::RestartContext,
    ) -> Option<crate::plugin_gui::RestartReport> {
        self.restart(ctx)
    }

    fn set_render_offline(
        &mut self,
        offline: bool,
        ctx: &crate::plugin_gui::RestartContext,
    ) -> crate::plugin_gui::RenderSwitch {
        self.switch_render_mode(offline, ctx)
    }

    fn next_dirty_param(&mut self) -> Option<usize> {
        self.dirty_params.next(&self.readouts)
    }

    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.sizing().pending_resize.take()
    }

    // An attached view has no close button of its own.
    fn was_closed(&mut self) -> bool {
        false
    }

    /// Not under `lock_module_entry`: while its view is attached, a JUCE
    /// plugin makes the attaching thread its message thread, so a load on
    /// another thread, holding the lock, can be waiting in a
    /// `MessageManagerLock` for this thread to release the view. The view is
    /// never a module's last instance (`core` outlives it).
    fn destroy(&mut self) {
        unsafe { self.destroy_view() }
    }

    /// `ChannelContext::IInfoListener::setChannelContextInfos` with the
    /// track's name (and its length) and, when it has one, its color as an
    /// ARGB `ColorSpec`; only on a change. VST3 has no bus/master flag here.
    fn set_track_info(&mut self, info: &crate::plugin_gui::PluginTrackInfo) {
        if self
            .last_track_info
            .as_ref()
            .is_some_and(|t| t.matches(info))
        {
            return;
        }
        self.last_track_info = Some(info.into());
        let Some(listener) = self.info_listener else {
            return;
        };
        unsafe {
            let list = HostAttributeListObj::new_raw();
            let list_vtbl = &*(*(list as *const *const IAttributeListVtbl));
            let name: Vec<Char16> = info.name.encode_utf16().chain(std::iter::once(0)).collect();
            (list_vtbl.set_string)(list, CHANNEL_NAME_KEY.as_ptr(), name.as_ptr());
            (list_vtbl.set_int)(
                list,
                CHANNEL_NAME_LENGTH_KEY.as_ptr(),
                (name.len() - 1) as i64,
            );
            if let Some(color) = info.color {
                let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
                let spec = color_spec(alpha, red, green, blue);
                (list_vtbl.set_int)(list, CHANNEL_COLOR_KEY.as_ptr(), i64::from(spec));
            }
            let listener_vtbl = &*(*(listener as *const *const IInfoListenerVtbl));
            (listener_vtbl.set_channel_context_infos)(listener, list);
            // The plugin `addRef`s the list if it keeps it.
            release(list);
        }
    }

    #[cfg(test)]
    fn as_vst3_gui_mut(&mut self) -> Option<&mut Vst3Gui> {
        Some(self)
    }
}

/// Packages a brought-up instance for `Vst3Gui`: the controller, the host
/// objects `load_from_factory` already wired (handler, connections) and
/// the editor-side host frame. `host_app_ptr` is the context both
/// `initialize()` calls used; `Vst3Gui` becomes its one remaining owner.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn build_vst3_gui(
    core: Arc<Vst3Core>,
    wired: WiredHost,
    controller: Option<*mut c_void>,
    controller_is_separate_object: bool,
    param_ids: Vec<u32>,
    controls: Vec<EffectControl>,
    params: ParamMirror,
    plugin_name: &str,
    class_id: TUid,
) -> Box<Vst3Gui> {
    let WiredHost {
        readouts,
        handler_ptr: host_handler_ptr,
        host_app_ptr,
        component_connection,
        controller_connection,
    } = wired;
    let host_frame_ptr = new_host_frame_raw(readouts.clone(), plugin_name);
    super::host_objects::link_run_loop(host_app_ptr, host_frame_ptr);
    let last_synced: Vec<f32> = controls.iter().map(|c| c.value.get()).collect();
    let controller_seen = last_synced.clone();
    let info_listener = controller.and_then(|c| qi(c, &IID_IINFO_LISTENER));
    Box::new(Vst3Gui {
        info_listener,
        last_track_info: None,
        controller_obj: controller,
        controller_is_separate_object,
        component_connection,
        controller_connection,
        host_app_ptr,
        host_handler_ptr,
        host_frame_ptr,
        dirty_params: crate::plugin_readouts::DirtyParamCursor::new(&param_ids),
        param_ids,
        controls,
        params,
        last_synced,
        controller_seen,
        editor: EditorView::default(),
        last_latency_query: None,
        name: plugin_name.to_string(),
        class_id,
        restart_limiter: Default::default(),
        acknowledged_restart_bits: 0,
        midi_targets: Vec::new(),
        param_text: Default::default(),
        readouts,
        core: Some(core),
    })
}

/// What `Vst3Gui::adopt_plugin_param_value` does with one control.
#[derive(Debug, PartialEq)]
pub(super) enum ControllerSync {
    /// The plugin changed it on its own: the host control now holds it.
    Adopted(f32),
    /// The host changed it since the last sync: the controller gets it.
    PushToController(f32),
    InSync,
}

/// The VST3 counterpart of `clap_host::adopt_plugin_param_value` (only
/// delivery is shared, `ParamMirror`; each format keeps its own adoption
/// rule), with one difference: the value read is the *controller's*,
/// which never sees what the audio half sends the processor, so it is
/// compared against the controller's own mirror (`last_synced`, the host
/// value last pushed to it, and `seen`, what the controller reported
/// then), never against what the processor was sent. A host write (knob,
/// automation) leaves the controller stale until it is pushed here or by
/// `sync_controls_to_editor`, and must not read as the plugin's own change.
///
/// - `live` differs from `seen` by more than `epsilon` and the host has no
///   unsynced write (the control still equals `last_synced`): adopted.
///   The automation override is latched before the compare-exchange (see
///   `EffectControl::latched_for`); the audio half then sends the value
///   to the processor, as it does for any host-side change.
/// - Otherwise a host write not yet synced is pushed to the controller
///   (the host wins over a simultaneous plugin change), unless the editor
///   is mid-drag on it.
///
/// Main thread only; the audio half never touches either mirror.
pub(super) fn reconcile_with_controller(
    live: f32,
    control: &EffectControl,
    last_synced: &mut f32,
    seen: &mut f32,
    epsilon: f32,
) -> ControllerSync {
    let current = control.value.get();
    let host_moved = (current - *last_synced).abs() > f32::EPSILON;
    if !host_moved && (live - *seen).abs() > epsilon {
        if control
            .latched_for(|| control.value.compare_exchange(current, live).ok())
            .is_none()
        {
            return ControllerSync::InSync;
        }
        *last_synced = live;
        *seen = live;
        return ControllerSync::Adopted(live);
    }
    if host_moved && !control.is_user_controlled() {
        *last_synced = current;
        return ControllerSync::PushToController(current);
    }
    ControllerSync::InSync
}
