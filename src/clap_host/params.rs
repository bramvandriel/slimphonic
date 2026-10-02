//! Host-side param bookkeeping: the atomics, what was last delivered, and
//! adoption of the plugin's own changes.

use super::*;

/// Whether param `i`'s host atomic differs from what was last delivered
/// to the plugin (`last_sent`): a host change the plugin hasn't received.
pub(super) fn param_pending(
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
    i: usize,
) -> bool {
    (param_atomics[i].get() - last_sent[i].get()).abs() > f32::EPSILON
}

/// Queues a `CLAP_EVENT_PARAM_VALUE` at time 0 for every pending param
/// (`param_pending`), and lists it in `in_flight` (capacity: one per
/// param, so it never allocates). Not yet in `last_sent`: until the
/// plugin has processed the event, a main-thread read still returns its
/// old value, and with `last_sent` already updated, adoption would take
/// that old value for a change of the plugin's own and latch the
/// automation override. The caller commits after `process`/`flush`
/// (`commit_param_changes`). Returns whether it queued anything.
pub(super) fn push_param_changes(
    events: &mut EventList,
    param_ids: &[u32],
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
    in_flight: &mut Vec<(usize, f32)>,
) -> bool {
    in_flight.clear();
    let mut any = false;
    for (i, &param_id) in param_ids.iter().enumerate() {
        if !param_pending(param_atomics, last_sent, i) {
            continue;
        }
        let current = param_atomics[i].get();
        events.push(ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: current as f64,
        });
        in_flight.push((i, current));
        any = true;
    }
    any
}

/// Records the values `push_param_changes` queued as delivered, once the
/// plugin has processed them. Audio half only: the one writer of
/// `last_sent` besides the main thread's adoption and state load (see
/// `adopt_plugin_param_value`).
pub(super) fn commit_param_changes(in_flight: &mut Vec<(usize, f32)>, last_sent: &[AtomicF32]) {
    for &(i, value) in in_flight.iter() {
        last_sent[i].set(value);
    }
    in_flight.clear();
}

/// Delivers every pending host-side param change through
/// `clap.params.flush`, for when no `process` call will: a muted track, a
/// bypassed slot, or no stream at all. `[audio-thread]` while active, so
/// the caller is the audio half on the audio thread, or runs this through
/// `run_as_audio_role` while nothing processes the plugin. `events` is
/// the audio half's reused list, so nothing allocates.
pub(super) unsafe fn flush_pending_param_changes(
    core: &ClapPluginCore,
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
    in_flight: &mut Vec<(usize, f32)>,
    events: &mut EventList,
    readouts: &Arc<crate::plugin_readouts::PluginReadouts>,
) {
    if core.params_ext.is_null() {
        return;
    }
    events.clear();
    if !push_param_changes(events, &core.param_ids, param_atomics, last_sent, in_flight) {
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
    commit_param_changes(in_flight, last_sent);
}

/// Adopts `live` (the plugin's own value, read on the main thread) into
/// the host's control if the plugin changed it on its own: `live` differs
/// from what the host last delivered (`last_sent`) by more than `epsilon`,
/// and the host has no write of its own waiting for the next block (the
/// atomic still equals `last_sent`). The atomic takes `live` by
/// compare-exchange from the value just checked, then `last_sent` does,
/// so the next block doesn't send the old value back. Returns the adopted
/// value. `control` is the host control holding the atomic; its
/// automation override is latched before the exchange (see
/// `EffectControl::latched_for`), so automation can't overwrite the
/// adopted value before the latch lands.
///
/// Races with the audio half, which reads the atomic every block and
/// writes `last_sent` only after the plugin has processed what it sent
/// (`commit_param_changes`), so a read while a host write is in flight
/// sees the atomic differ from `last_sent` and declines:
/// - It reads the new atomic before `last_sent` is stored, and sends
///   `live`, which the plugin already has. Harmless.
/// - A knob or automation write between the check and the exchange makes
///   the exchange fail, so nothing is adopted and the write wins.
/// - An ABA case: the check sees `S`; the user moves to `X`; the audio
///   thread sends `X`; the user moves back to `S`; the exchange `S -> L`
///   succeeds. The plugin then holds `X` while the host shows `L`. The
///   next poll sees `live = X != last_sent = L` and adopts `X`, so it heals
///   within a frame or two. Accepted rather than guarded against.
pub(super) fn adopt_plugin_param_value(
    live: f32,
    control: &EffectControl,
    last_sent: &[AtomicF32],
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    let sent = last_sent.get(index)?.get();
    let current = control.value.get();
    if (current - sent).abs() > epsilon || (live - sent).abs() <= epsilon {
        return None;
    }
    control.latched_for(|| control.value.compare_exchange(current, live).ok())?;
    last_sent[index].set(live);
    Some(live)
}

/// Enumerates `core`'s params once, filling `core.param_ids`, and mirrors
/// each into a shared atomic the GUI writes; the audio half turns changes
/// into `CLAP_EVENT_PARAM_VALUE` events each block. Returns the atomics,
/// the values last delivered (`last_sent`, shared by both halves) and the
/// controls.
pub(super) unsafe fn enumerate_params(
    core: &mut ClapPluginCore,
) -> (Vec<Arc<AtomicF32>>, Arc<[AtomicF32]>, Vec<EffectControl>) {
    let plugin_ptr = core.plugin_ptr;
    let params_ext = core.params_ext;
    let mut controls = Vec::new();
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut last_values: Vec<f32> = Vec::new();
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
            last_values.push(current);
            controls.push(EffectControl::new(
                name,
                atomic,
                param_info.min_value as f32,
                param_info.max_value as f32,
                default,
            ));
        }
    }
    core.param_ids = param_ids;
    let last_sent = last_values.into_iter().map(AtomicF32::new).collect();
    (param_atomics, last_sent, controls)
}
