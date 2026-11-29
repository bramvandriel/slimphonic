//! CLAP param delivery on top of `ParamMirror` (events, `flush`) and
//! CLAP's rule for adopting the plugin's own changes.

use super::*;

/// Param `index`'s cookie from `get_info`, null past the end.
pub(super) fn param_cookie(
    cookies: &[std::sync::atomic::AtomicPtr<std::ffi::c_void>],
    index: usize,
) -> *mut std::ffi::c_void {
    cookies.get(index).map_or(std::ptr::null_mut(), |c| {
        c.load(std::sync::atomic::Ordering::Relaxed)
    })
}

/// Queues, all at time 0, a `CLAP_EVENT_PARAM_VALUE` for every pending
/// param and a `PARAM_GESTURE_BEGIN`/`_END` for every gesture edge, each
/// gesture around its param's value (`ParamMirror::queue_pending`, which
/// lists them in `in_flight`). The caller commits after `process`/`flush`
/// (`ParamMirror::commit`). `serial` is the block's (`TransportInfo::block_serial`).
/// Returns whether it queued anything.
pub(super) fn push_param_changes(
    events: &mut EventList,
    param_ids: &[u32],
    param_cookies: &[std::sync::atomic::AtomicPtr<std::ffi::c_void>],
    params: &ParamMirror,
    serial: u64,
    in_flight: &mut InFlight,
) -> bool {
    let header = |size: usize, event_type: u16| ClapEventHeader {
        size: size as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        event_type,
        flags: 0,
    };
    params.queue_pending(in_flight, serial, |event| match event {
        ParamEvent::Value(i, value) => events.push(ClapEventParamValue {
            header: header(
                std::mem::size_of::<ClapEventParamValue>(),
                CLAP_EVENT_PARAM_VALUE,
            ),
            param_id: param_ids[i],
            cookie: param_cookie(param_cookies, i),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: value as f64,
        }),
        ParamEvent::GestureBegin(i) | ParamEvent::GestureEnd(i) => {
            let begin = matches!(event, ParamEvent::GestureBegin(_));
            events.push(ClapEventParamGesture {
                header: header(
                    std::mem::size_of::<ClapEventParamGesture>(),
                    if begin {
                        CLAP_EVENT_PARAM_GESTURE_BEGIN
                    } else {
                        CLAP_EVENT_PARAM_GESTURE_END
                    },
                ),
                param_id: param_ids[i],
            })
        }
    })
}

/// Delivers every pending host-side param change through
/// `clap.params.flush`, for when no `process` call will: a muted track, a
/// bypassed slot, or no stream at all. `[audio-thread]` while active, so
/// the caller is the audio half on the audio thread, or runs this through
/// `run_as_audio_role` while nothing processes the plugin. `events` is
/// the audio half's reused list, so nothing allocates. `force` calls
/// `flush` even with nothing queued (the plugin asked for one through
/// `request_flush`, to emit output events).
///
/// Does nothing while the plugin isn't processing (a refused reactivation
/// leaves it inactive): `flush` on an inactive plugin is `[main-thread]`,
/// and the audio thread calling it would race the GUI's main-thread
/// calls. The values stay pending and go out once it processes again.
pub(super) unsafe fn flush_pending_param_changes(
    core: &ClapPluginCore,
    params: &ParamMirror,
    in_flight: &mut InFlight,
    events: &mut EventList,
    readouts: &Arc<crate::plugin_readouts::PluginReadouts>,
    force: bool,
) {
    if core.params_ext.is_null() || !core.is_processing() {
        return;
    }
    events.clear();
    if !push_param_changes(
        events,
        &core.param_ids,
        &core.param_cookies,
        params,
        // Not a block: a flush hears no heard value, the next block sends it again.
        0,
        in_flight,
    ) && !force
    {
        return;
    }
    let in_events = ClapInputEvents {
        ctx: events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_context = OutputContext::new(readouts, None);
    let out_events = out_context.events();
    ((*core.params_ext).flush)(core.plugin_ptr, &in_events, &out_events);
    params.commit(in_flight);
}

// The adoption rule is shared with VST3's processor output; see
// `param_mirror::adopt_plugin_param_value`.
pub(super) use crate::param_mirror::{adopt_plugin_param_value, adopt_rescanned_param_value};

/// A `clap_param_info` as a control's metadata (at load and on
/// `RESCAN_INFO`): a stepped param steps through whole numbers.
pub(super) fn control_meta(info: &ClapParamInfo) -> crate::effects::ControlMeta {
    crate::effects::ControlMeta {
        module: c_char_array_to_string(&info.module).into(),
        flags: crate::effects::ControlFlags::from_clap(info.flags),
        step_count: 0,
    }
}

/// Enumerates `core`'s params once, filling `core.param_ids`, and mirrors
/// each into a shared atomic the GUI writes; the audio half turns changes
/// into `CLAP_EVENT_PARAM_VALUE` events each block. Returns the mirror
/// (shared by both halves) and the controls.
pub(super) unsafe fn enumerate_params(
    core: &mut ClapPluginCore,
) -> (ParamMirror, Vec<EffectControl>) {
    let plugin_ptr = core.plugin_ptr;
    let params_ext = core.params_ext;
    let mut controls = Vec::new();
    let mut param_ids = Vec::new();
    let mut param_cookies = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut param_gestures = Vec::new();
    let mut param_heard = Vec::new();
    if !params_ext.is_null() {
        let params = &*params_ext;
        let count = (params.count)(plugin_ptr);
        for i in 0..count {
            let mut param_info: ClapParamInfo = std::mem::zeroed();
            if !(params.get_info)(plugin_ptr, i, &mut param_info) {
                continue;
            }
            let name = c_char_array_to_string(&param_info.name);
            // A plugin's NaN or infinity never becomes a control's value: it would
            // wedge the parameter (no delta check against NaN is ever true).
            let min = param_info.min_value as f32;
            let default = [param_info.default_value as f32, min]
                .into_iter()
                .find(|v| v.is_finite())
                .unwrap_or(0.0);
            // The plugin's *current* value, not its declared default: the
            // two differ whenever an instance starts from something other
            // than its defaults (a restored state, a plugin's own init
            // patch), and the host's copy must match what's really there.
            let mut current = param_info.default_value;
            let read = (params.get_value)(plugin_ptr, param_info.id, &mut current);
            let current = if read && (current as f32).is_finite() {
                current as f32
            } else {
                default
            };
            let atomic = Arc::new(AtomicF32::new(current));
            if param_ids.contains(&param_info.id) {
                let data = &core.host_data;
                let msg = format!(
                    "params: id {} reported twice; the first one is used",
                    param_info.id
                );
                data.guard
                    .log
                    .push(CLAP_LOG_INFO, &data.guard.name, msg.as_bytes());
            }
            param_ids.push(param_info.id);
            param_cookies.push(std::sync::atomic::AtomicPtr::new(param_info.cookie));
            param_atomics.push(atomic.clone());
            let control =
                EffectControl::new(name, atomic, min, param_info.max_value as f32, default)
                    .with_meta(control_meta(&param_info))
                    .with_stable_id(Some(param_info.id));
            param_gestures.push(control.gesture_seq.clone());
            param_heard.push(control.heard.clone());
            controls.push(control);
        }
    }
    core.param_ids = param_ids;
    core.param_cookies = param_cookies;
    (
        ParamMirror::with_gestures(param_atomics, param_gestures).with_heard(param_heard),
        controls,
    )
}
