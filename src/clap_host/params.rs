//! CLAP param delivery on top of `ParamMirror` (events, `flush`) and
//! CLAP's rule for adopting the plugin's own changes.

use super::*;

/// Queues, all at time 0, a `CLAP_EVENT_PARAM_VALUE` for every pending
/// param and a `PARAM_GESTURE_BEGIN`/`_END` for every gesture edge, each
/// gesture around its param's value (`ParamMirror::queue_pending`, which
/// lists them in `in_flight`). The caller commits after `process`/`flush`
/// (`ParamMirror::commit`). Returns whether it queued anything.
pub(super) fn push_param_changes(
    events: &mut EventList,
    param_ids: &[u32],
    params: &ParamMirror,
    in_flight: &mut InFlight,
) -> bool {
    let header = |size: usize, event_type: u16| ClapEventHeader {
        size: size as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        event_type,
        flags: 0,
    };
    params.queue_pending(in_flight, |event| match event {
        ParamEvent::Value(i, value) => events.push(ClapEventParamValue {
            header: header(
                std::mem::size_of::<ClapEventParamValue>(),
                CLAP_EVENT_PARAM_VALUE,
            ),
            param_id: param_ids[i],
            cookie: std::ptr::null_mut(),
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
    if !push_param_changes(events, &core.param_ids, params, in_flight) && !force {
        return;
    }
    let in_events = ClapInputEvents {
        ctx: events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_events = ClapOutputEvents {
        ctx: Arc::as_ptr(readouts) as *mut c_void,
        try_push: out_events_try_push,
    };
    ((*core.params_ext).flush)(core.plugin_ptr, &in_events, &out_events);
    params.commit(in_flight);
}

/// CLAP's adoption rule. Adopts `live` (the plugin's own value, read on
/// the main thread by `read_live`) into the host's control if the plugin
/// changed it on its own: `live` differs from what the plugin last applied
/// (`ParamMirror::delivered`) by more than `epsilon`, and the host has no
/// write of its own waiting for the next block (the atomic still equals
/// `delivered`). The atomic takes `live` by compare-exchange from the
/// value just checked, then `delivered` does, so the next block doesn't
/// send the old value back. Returns the adopted value. `control` is the
/// host control holding the atomic; its automation override is latched
/// before the exchange (see `EffectControl::latched_for`), so automation
/// can't overwrite the adopted value before the latch lands.
///
/// Races with the audio half, which reads the atomic every block and
/// records `delivered` only after the plugin has processed what it sent
/// (`ParamMirror::commit`), so a read while a host write is in flight
/// sees the atomic differ from `delivered` and declines. `delivered` and
/// the atomic are read before `live`: read after it, a whole block could
/// run in between, sending and committing a host write, and the plugin's
/// pre-block `live` would look like a change of its own.
/// - It reads the new atomic before `delivered` is stored, and sends
///   `live`, which the plugin already has. Harmless.
/// - A knob or automation write between the check and the exchange makes
///   the exchange fail, so nothing is adopted and the write wins.
/// - An ABA case: the check sees `S`; the user moves to `X`; the audio
///   thread sends `X`; the user moves back to `S`; the exchange `S -> L`
///   succeeds. The plugin then holds `X` while the host shows `L`. The
///   next poll sees `live = X != delivered = L` and adopts `X`, so it heals
///   within a frame or two. Accepted rather than guarded against.
pub(super) fn adopt_plugin_param_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &EffectControl,
    params: &ParamMirror,
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    adopt_value(read_live, control, params, index, epsilon, true)
}

/// `adopt_plugin_param_value` without the override latch: for a
/// `RESCAN_VALUES`, where the plugin re-reports values after a patch load
/// rather than the user touching a control.
pub(super) fn adopt_rescanned_param_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &EffectControl,
    params: &ParamMirror,
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    adopt_value(read_live, control, params, index, epsilon, false)
}

fn adopt_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &EffectControl,
    params: &ParamMirror,
    index: usize,
    epsilon: f32,
    latch: bool,
) -> Option<f32> {
    let sent = params.delivered(index)?;
    let current = control.value.get();
    let live = read_live()?;
    if (current - sent).abs() > epsilon || (live - sent).abs() <= epsilon {
        return None;
    }
    let exchange = || control.value.compare_exchange(current, live).ok();
    if latch {
        control.latched_for(exchange)?;
    } else {
        exchange()?;
    }
    params.set_delivered(index, live);
    Some(live)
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
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut param_gestures = Vec::new();
    if !params_ext.is_null() {
        let params = &*params_ext;
        let count = (params.count)(plugin_ptr);
        for i in 0..count {
            let mut param_info: ClapParamInfo = std::mem::zeroed();
            if !(params.get_info)(plugin_ptr, i, &mut param_info) {
                continue;
            }
            let name = c_char_array_to_string(&param_info.name);
            let default = param_info.default_value as f32;
            // The plugin's *current* value, not its declared default: the
            // two differ whenever an instance starts from something other
            // than its defaults (a restored state, a plugin's own init
            // patch), and the host's copy must match what's really there.
            let mut current = param_info.default_value;
            let current = if (params.get_value)(plugin_ptr, param_info.id, &mut current) {
                current as f32
            } else {
                default
            };
            let atomic = Arc::new(AtomicF32::new(current));
            param_ids.push(param_info.id);
            param_atomics.push(atomic.clone());
            let control = EffectControl::new(
                name,
                atomic,
                param_info.min_value as f32,
                param_info.max_value as f32,
                default,
            )
            .with_meta(crate::effects::ControlMeta {
                module: c_char_array_to_string(&param_info.module).into(),
                flags: crate::effects::ControlFlags::from_clap(param_info.flags),
            });
            param_gestures.push(control.gesture_seq.clone());
            controls.push(control);
        }
    }
    core.param_ids = param_ids;
    (
        ParamMirror::with_gestures(param_atomics, param_gestures),
        controls,
    )
}
