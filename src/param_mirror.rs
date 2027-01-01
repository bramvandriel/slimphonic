//! The host's side of a hosted plugin's parameters, shared by the CLAP and
//! VST3 audio halves: each param's host value and what the plugin last
//! applied, and the per-block delivery between the two.
//!
//! Delivery is shared, and so is the adoption rule for a value the plugin
//! itself reports (`adopt_plugin_param_value`: CLAP's live value, VST3's
//! processor output), compared against `delivered` here. A VST3
//! controller's value has its own rule, `vst3_host::reconcile_with_
//! controller`: the controller never sees what the processor is sent, so
//! it is compared against the host's controller mirror instead.

use crate::atomic_value::{AtomicF32, HeardSlot, LANE_ABSOLUTE, LANE_ADJUST};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Each param's host value (the atomics the `EffectControl`s hold, written
/// by knobs, automation and adoption) and the value the plugin last
/// applied (`delivered`). A param whose two differ is pending: the next
/// block sends it.
///
/// A value counts as delivered only once the plugin has applied it:
/// `queue_pending` lists what a block sends in an `InFlight`, and the
/// audio half `commit`s it after `process`/`flush` returns. Recorded any
/// earlier, a main-thread read in between would still see the plugin's
/// old value while `delivered` already holds the new one, and CLAP's
/// adoption would take that old value for a change of the plugin's own and
/// latch the automation override.
///
/// A clone shares both: CLAP's audio half and `ClapMainThread` each hold
/// one, and the main thread writes `delivered` only through adoption and a
/// state load (`set_delivered`, `resync`). VST3's audio half and
/// `Vst3Gui` share one the same way, the main thread writing `delivered`
/// only when it adopts what the processor reported.
#[derive(Clone)]
pub(crate) struct ParamMirror {
    values: Vec<Arc<AtomicF32>>,
    delivered: Arc<[AtomicF32]>,
    /// Per param, the control's heard slot (`EffectControl::heard`, attached with
    /// `with_heard`): an adjustment lane's value for the current block.
    heard: Vec<HeardSlot>,
    /// Per param, `EffectControl::gesture_seq`: odd while a gesture is
    /// open, +1 on every open and close.
    gestures: Vec<Arc<AtomicU32>>,
    /// Raised by every host-side write to a value (the hook inside
    /// `AtomicF32`, attached in `with_gestures`) and by every gesture edge;
    /// `queue_pending` walks the params only after taking it. Shared with
    /// every clone and with the controls' atomics.
    dirty: Arc<AtomicBool>,
    /// The newest block serial `queue_pending` was asked for (0 before the first): the
    /// GUI's clock for which heard values are current (`HeardSlot::delivered_near`).
    last_serial: Arc<AtomicU64>,
}

/// How many blocks may pass without a walk even when nothing raised the
/// flag. A net under a writer that forgot the flag (it then delays
/// delivery by this long instead of losing it), not a licence to forget:
/// every writer goes through the atomic's hook.
const FULL_SCAN_INTERVAL_BLOCKS: u32 = 128;

/// One thing a block sends the plugin for a param, in the order it must
/// arrive: a gesture's begin, then the value, then the gesture's end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ParamEvent {
    GestureBegin(usize),
    Value(usize, f32),
    GestureEnd(usize),
}

/// What one block queued, by param index, until `commit` records it, and
/// the gesture state the plugin has been told so far. Sized for every
/// param, so a block never grows it.
pub(crate) struct InFlight {
    values: Vec<(usize, f32)>,
    /// `(param, gesture_seq read)` for each param whose gesture state this
    /// block sent.
    gestures: Vec<(usize, u32)>,
    /// Per param, the `gesture_seq` the plugin has been told up to
    /// (committed blocks only).
    told: Vec<u32>,
    /// Blocks since the last walk, for `FULL_SCAN_INTERVAL_BLOCKS`.
    blocks_since_walk: u32,
    /// The last walk met a heard value: walk the next block too, so the fall back to the
    /// host value (nobody writes anything when a heard value lapses) is sent.
    walk_again: bool,
}

impl ParamMirror {
    /// Mirrors `values`, each counted as delivered at its current value
    /// (what the plugin holds right after it was enumerated).
    pub(crate) fn new(values: Vec<Arc<AtomicF32>>) -> Self {
        let gestures = values.iter().map(|_| Arc::new(AtomicU32::new(0))).collect();
        Self::with_gestures(values, gestures)
    }

    /// As `new`, with each param's gesture counter (`EffectControl::
    /// gesture_seq`) so `queue_pending` can report gestures.
    pub(crate) fn with_gestures(
        values: Vec<Arc<AtomicF32>>,
        gestures: Vec<Arc<AtomicU32>>,
    ) -> Self {
        debug_assert_eq!(values.len(), gestures.len());
        let delivered = values.iter().map(|v| AtomicF32::new(v.get())).collect();
        // Atomics already tied to a mirror (a restart rebuilds one over the
        // same controls) keep that flag, so both see every write.
        let dirty = values
            .iter()
            .find_map(|v| v.dirty_flag())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(true)));
        for v in &values {
            v.attach_dirty(&dirty);
        }
        // The first block after a load scans.
        dirty.store(true, Ordering::Release);
        Self {
            heard: values.iter().map(|_| HeardSlot::default()).collect(),
            values,
            delivered,
            gestures,
            dirty,
            last_serial: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Reads the params' heard values from `heard` (the controls' slots, in param order)
    /// instead of slots of its own.
    pub(crate) fn with_heard(mut self, heard: Vec<HeardSlot>) -> Self {
        debug_assert_eq!(self.len(), heard.len());
        self.heard = heard;
        self
    }

    /// See the field.
    pub(crate) fn last_serial(&self) -> u64 {
        self.last_serial.load(Ordering::Relaxed)
    }

    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }

    /// An empty `InFlight` with room for every param.
    pub(crate) fn in_flight(&self) -> InFlight {
        InFlight {
            values: Vec::with_capacity(self.len()),
            gestures: Vec::with_capacity(self.len()),
            // Starts at each counter's current value: a gesture already
            // open when the plugin loads is not announced retroactively.
            told: self
                .gestures
                .iter()
                .map(|g| g.load(Ordering::Acquire))
                .collect(),
            blocks_since_walk: 0,
            walk_again: false,
        }
    }

    /// Raises the dirty flag: something the plugin should hear about
    /// changed (a gesture edge; value writes raise it themselves).
    pub(crate) fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Tests only: stamps param `index`'s heard value the way the automation pass does.
    #[cfg(test)]
    pub(crate) fn stamp_heard(&self, index: usize, serial: u64, heard: f32) {
        self.heard[index].stamp(&self.values[index], serial, heard);
    }

    /// Tests only: param `index`'s host value.
    #[cfg(test)]
    pub(crate) fn value(&self, index: usize) -> &AtomicF32 {
        &self.values[index]
    }

    /// Whether param `index`'s host value differs from what the plugin last
    /// applied: a host change the plugin hasn't received.
    pub(crate) fn is_pending(&self, index: usize) -> bool {
        (self.values[index].get() - self.delivered[index].get()).abs() > f32::EPSILON
    }

    pub(crate) fn any_pending(&self) -> bool {
        (0..self.len()).any(|i| self.is_pending(i))
    }

    /// Calls `send` for every pending value and every gesture edge since
    /// the last committed block, and lists them in `in_flight` (cleared
    /// first), without recording any as delivered: the caller `commit`s
    /// once the plugin has applied them. Per param the order is begin,
    /// value, end. A gesture opened and closed between two blocks (its
    /// counter moved by two or more) yields both edges; one still open
    /// across blocks yields only the first block's begin, and one that was
    /// closed and reopened in between none. Returns whether anything was
    /// sent. Never allocates.
    ///
    /// Walks only when a writer raised the dirty flag (or the one-second
    /// net `FULL_SCAN_INTERVAL_BLOCKS` is due, or the last walk sent a heard value); a
    /// block with nothing written costs one swap.
    ///
    /// Each param is read through `HeardSlot::delivered(serial)`: its heard value if an
    /// adjustment lane stamped one in block `serial`, else the host value. Serial 0 (a flush
    /// outside any block) hears none.
    pub(crate) fn queue_pending(
        &self,
        in_flight: &mut InFlight,
        serial: u64,
        mut send: impl FnMut(ParamEvent),
    ) -> bool {
        in_flight.values.clear();
        in_flight.gestures.clear();
        if serial != 0 {
            self.last_serial.store(serial, Ordering::Relaxed);
        }
        // Taken before the reads below: a write landing during the walk
        // raises it again for the next block.
        let dirty = self.dirty.swap(false, Ordering::Acquire);
        in_flight.blocks_since_walk = in_flight.blocks_since_walk.saturating_add(1);
        if !dirty
            && !in_flight.walk_again
            && in_flight.blocks_since_walk < FULL_SCAN_INTERVAL_BLOCKS
        {
            return false;
        }
        in_flight.blocks_since_walk = 0;
        in_flight.walk_again = false;
        let mut any = false;
        for (i, value) in self.values.iter().enumerate() {
            let seq = self.gestures[i].load(Ordering::Acquire);
            let told = in_flight.told[i];
            let (begin, end) = gesture_edges(told, seq);
            if begin {
                send(ParamEvent::GestureBegin(i));
            }
            let heard = self.heard[i].at(serial);
            // The plugin holds a heard value from here on: the fall back to the host
            // value, when the stamp lapses, is a change nobody else raises a flag for.
            in_flight.walk_again |= heard.is_some();
            let current = heard.unwrap_or_else(|| value.get());
            if (current - self.delivered[i].get()).abs() > f32::EPSILON {
                send(ParamEvent::Value(i, current));
                in_flight.values.push((i, current));
                any = true;
            }
            if end {
                send(ParamEvent::GestureEnd(i));
            }
            if seq != told {
                in_flight.gestures.push((i, seq));
                any |= begin || end;
            }
        }
        any
    }

    /// Calls `f(index, heard, value)` for every param an adjustment lane stamped in block
    /// `serial`, moved or not, after `queue_pending` walked `in_flight` for that block (a walk
    /// that met no heard value means none is stamped). The walk sends a heard value only when
    /// it moves; a mirror in another process holds the stamp only through this.
    pub(crate) fn for_each_heard(
        &self,
        in_flight: &InFlight,
        serial: u64,
        mut f: impl FnMut(usize, f32, f32),
    ) {
        if !in_flight.walk_again {
            return;
        }
        for (i, heard) in self.heard.iter().enumerate() {
            if let Some(value) = heard.at(serial) {
                f(i, value, self.values[i].get());
            }
        }
    }

    /// Records the values `queue_pending` sent as delivered, once the
    /// plugin has applied them, and empties `in_flight`. Audio half only.
    pub(crate) fn commit(&self, in_flight: &mut InFlight) {
        for &(i, value) in in_flight.values.iter() {
            self.delivered[i].set(value);
        }
        for &(i, seq) in in_flight.gestures.iter() {
            in_flight.told[i] = seq;
        }
        in_flight.values.clear();
        in_flight.gestures.clear();
    }

    /// Forgets the values `queue_pending` sent without recording them as
    /// delivered, for a block the plugin failed (`CLAP_PROCESS_ERROR`):
    /// nothing says it applied them, so they stay pending and the next
    /// block sends them again. Gestures follow the same rule: `told` stays
    /// put, so a begin the failed block carried goes out again (with its
    /// end, if the gesture has closed since) rather than the plugin seeing
    /// an end for a gesture it never saw begin. Audio half only.
    pub(crate) fn discard(&self, in_flight: &mut InFlight) {
        // The flag was taken for this block; the values stay pending.
        if !in_flight.values.is_empty() || !in_flight.gestures.is_empty() {
            self.mark_dirty();
        }
        in_flight.values.clear();
        in_flight.gestures.clear();
    }

    /// What the plugin last applied for param `index`.
    pub(crate) fn delivered(&self, index: usize) -> Option<f32> {
        self.delivered.get(index).map(AtomicF32::get)
    }

    /// Records `value` as what the plugin holds for param `index`, for a
    /// value adopted from the plugin itself, so the next block doesn't
    /// send the old one back.
    pub(crate) fn set_delivered(&self, index: usize, value: f32) {
        self.delivered[index].set(value);
    }

    /// Sets both the host value and `delivered` to `value`, the plugin's
    /// own after a state load: otherwise the next block sends the host's
    /// pre-load value straight back and undoes the load.
    ///
    /// A control an adjustment lane covers keeps its host value, the base: the loaded
    /// value may be a heard sample (a blob saved mid-adjustment), and only `delivered`
    /// takes it, so the next block sends the plugin the base-derived value.
    pub(crate) fn resync(&self, index: usize, value: f32) {
        if self.heard[index].lanes() & LANE_ADJUST != 0 {
            self.delivered[index].set(value);
            self.mark_dirty();
            return;
        }
        self.values[index].set_unmarked(value);
        self.delivered[index].set(value);
    }

    /// Whether an adjustment lane stamped param `index` within the last two blocks: the
    /// plugin's live value may then be a heard sample, so no poll adopts it.
    pub(crate) fn is_adjusted(&self, index: usize) -> bool {
        self.heard
            .get(index)
            .is_some_and(|h| h.adjusted_near(self.last_serial()))
    }
}

/// The gesture edges `(begin, end)` that take a listener told counter `told` to counter `seq`
/// (`EffectControl::gesture_seq`: odd while open, +1 at every edge). A gesture opened since
/// gives its begin, one closed since its end, one opened and closed in between both, and one
/// closed and reopened in between neither.
pub(crate) fn gesture_edges(told: u32, seq: u32) -> (bool, bool) {
    let was_open = told % 2 == 1;
    let now_open = seq % 2 == 1;
    let moved_twice = seq.wrapping_sub(told) >= 2;
    (
        !was_open && (now_open || moved_twice),
        !now_open && (was_open || moved_twice),
    )
}

/// The adoption rule for a value the plugin itself holds (CLAP's
/// `params.get_value`, VST3's processor output parameter changes; never a
/// VST3 controller's, `vst3_host::reconcile_with_controller`). Adopts
/// `live` (read on the main thread by `read_live`) into the host's control if the plugin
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
///
/// Never while the control is adjusted (`ParamMirror::is_adjusted`): the base never
/// equals the heard value then, and no poll can tell a sample of the lane from an edit.
/// The plugin's own edit signal takes over (`adopt_plugin_edit`).
pub(crate) fn adopt_plugin_param_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &crate::effects::EffectControl,
    params: &ParamMirror,
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    if params.is_adjusted(index) {
        return None;
    }
    adopt_value(read_live, control, params, index, epsilon, true)
}

/// A value the user set in the plugin's own GUI while an adjustment lane runs on the
/// control (a CLAP value event inside its gesture, a VST3 `performEdit`): it becomes
/// the base. It latches Absolute automation only if an Absolute lane covers the control.
/// `delivered` is the caller's: a CLAP plugin holds the value, a VST3 processor does not
/// (it was edited in the controller).
/// A non-finite value is refused (it would wedge the control): `false`.
pub(crate) fn adopt_plugin_edit(control: &crate::effects::EffectControl, value: f32) -> bool {
    if !value.is_finite() {
        return false;
    }
    if control.heard.lanes() & LANE_ABSOLUTE != 0 {
        control.latch_automation_override();
    }
    control.value.set(value);
    true
}

/// `adopt_plugin_param_value` without the override latch: for a
/// `RESCAN_VALUES`, where the plugin re-reports values after a patch load
/// rather than the user touching a control.
pub(crate) fn adopt_rescanned_param_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &crate::effects::EffectControl,
    params: &ParamMirror,
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    if params.is_adjusted(index) {
        // The plugin's patch is the new base; the delivered value is not comparable.
        let live = read_live()?;
        if (live - control.value.get()).abs() <= epsilon {
            return None;
        }
        control.value.set(live);
        params.set_delivered(index, live);
        return Some(live);
    }
    adopt_value(read_live, control, params, index, epsilon, false)
}

fn adopt_value(
    read_live: impl FnOnce() -> Option<f32>,
    control: &crate::effects::EffectControl,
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
    let exchange = || control.value.compare_exchange_unmarked(current, live).ok();
    if latch {
        control.latched_for(exchange)?;
    } else {
        exchange()?;
    }
    params.set_delivered(index, live);
    Some(live)
}

/// How long a save waits for the audio thread to deliver pending param
/// changes (`ParamDeliveryGate::await_delivery`): a few blocks even at the
/// largest buffer size.
const PARAM_DELIVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(50);

/// The handshake a project save uses to make pending host-side param
/// changes reach the plugin before its state is read, shared by both
/// formats. The main thread bumps `request`; the audio half reads it
/// before it builds a block's param events and stores it into `ack` once
/// that block (or, for a plugin it may not call, a visit without one) is
/// done, so a value written before the request is in the plugin when the
/// ack lands. Wait-free on the audio side, no allocation.
#[derive(Default)]
pub(crate) struct ParamDeliveryGate {
    request: AtomicU64,
    ack: AtomicU64,
}

impl ParamDeliveryGate {
    /// Main thread: asks for a delivery; returns the request's number.
    pub(crate) fn request_delivery(&self) -> u64 {
        self.request.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Audio half: the latest request, read before the block's events are
    /// built and passed back to `acknowledge`.
    pub(crate) fn requested(&self) -> u64 {
        self.request.load(Ordering::Acquire)
    }

    /// Audio half: whether a request is waiting for its ack.
    pub(crate) fn is_pending(&self) -> bool {
        self.requested() != self.ack.load(Ordering::Relaxed)
    }

    /// Audio half: latest-wins ack of `request`. A plugin the host may not
    /// call (inactive, bypassed) acknowledges without a delivery, so a save
    /// doesn't wait out its timeout; the values stay pending.
    pub(crate) fn acknowledge(&self, request: u64) {
        if self.ack.load(Ordering::Relaxed) != request {
            self.ack.store(request, Ordering::Release);
        }
    }

    /// The last acknowledged request.
    pub(crate) fn acknowledged(&self) -> u64 {
        self.ack.load(Ordering::Acquire)
    }

    /// Main thread: when `anything_pending` (the format's own check, or
    /// `true` when the main half can't tell), requests a delivery and
    /// waits for its ack: at most `PARAM_DELIVERY_TIMEOUT`, and only while
    /// `heartbeat` (the callback's) advances. `false` if it gave up; a save
    /// then misses only changes made in that window, which the host's
    /// atomics still hold.
    pub(crate) fn await_delivery(&self, anything_pending: bool, heartbeat: &AtomicU64) -> bool {
        if !anything_pending {
            return true;
        }
        let request = self.request_delivery();
        crate::audio::wait_while_callback_runs(
            heartbeat,
            PARAM_DELIVERY_TIMEOUT,
            std::time::Duration::from_millis(1),
            || self.acknowledged() >= request,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(initial: &[f32]) -> ParamMirror {
        ParamMirror::new(
            initial
                .iter()
                .map(|&v| Arc::new(AtomicF32::new(v)))
                .collect(),
        )
    }

    fn sent(m: &ParamMirror, in_flight: &mut InFlight) -> Vec<(usize, f32)> {
        let mut out = Vec::new();
        m.queue_pending(in_flight, 0, |e| {
            if let ParamEvent::Value(i, v) = e {
                out.push((i, v));
            }
        });
        out
    }

    fn sent_at(m: &ParamMirror, in_flight: &mut InFlight, serial: u64) -> Vec<(usize, f32)> {
        let mut out = Vec::new();
        m.queue_pending(in_flight, serial, |e| {
            if let ParamEvent::Value(i, v) = e {
                out.push((i, v));
            }
        });
        m.commit(in_flight);
        out
    }

    /// The heard value goes to the plugin while its stamp is current; the block after the
    /// stamp lapses sends the host value back, though nothing raised the dirty flag.
    #[test]
    fn a_heard_value_is_sent_while_current_and_the_host_value_when_it_lapses() {
        let m = mirror(&[0.25]);
        let mut in_flight = m.in_flight();
        assert_eq!(sent_at(&m, &mut in_flight, 1), vec![]);
        m.stamp_heard(0, 2, 0.75);
        assert_eq!(sent_at(&m, &mut in_flight, 2), vec![(0, 0.75)]);
        assert_eq!(m.value(0).get(), 0.25, "the host value is untouched");
        // Block 3: nobody stamped.
        assert_eq!(sent_at(&m, &mut in_flight, 3), vec![(0, 0.25)]);
        assert_eq!(sent_at(&m, &mut in_flight, 4), vec![]);
    }

    /// A plugin's own modulation is drawn and nothing else: not sent, not in the value a
    /// save or a read-back sees, gone once the blocks move on.
    #[test]
    fn a_motion_value_is_drawn_but_never_sent_and_lapses() {
        let value = Arc::new(AtomicF32::new(0.25));
        let control = crate::effects::EffectControl::new("Level".into(), value, 0.0, 1.0, 0.0);
        let m = ParamMirror::new(vec![control.value.clone()]);
        let mut in_flight = m.in_flight();
        sent_at(&m, &mut in_flight, 1);
        let cell = control.cell();
        cell.stamp_motion(2, 5.0);
        control.value.mark_dirty();
        assert_eq!(sent_at(&m, &mut in_flight, 2), vec![]);
        assert_eq!(control.value.get(), 0.25);
        let shown = |now| crate::atomic_value::with_shown_block(now, || control.shown_value());
        assert_eq!(shown(2), 1.0, "kept in the range");
        assert_eq!(shown(3), 1.0, "block 3 still renders");
        assert_eq!(shown(4), 0.25);
        crate::atomic_value::with_shown_block(2, || assert!(!control.is_adjusted()));
        cell.stamp_motion(5, f32::NAN);
        assert_eq!(shown(5), 0.25);
        // The GUI's clock may lag the audio by several blocks within a frame.
        cell.stamp_motion(20, 0.5);
        assert_eq!(shown(15), 0.5);
        control.heard.stamp(&control.value, 40, 0.75);
        assert_eq!(shown(35), 0.75);
    }

    /// A heard value equal to what was sent still arms the fall back: the stamp can lapse
    /// in the block after a walk that sent nothing.
    #[test]
    fn a_steady_heard_value_still_falls_back_to_the_host_value() {
        let m = mirror(&[0.25]);
        let mut in_flight = m.in_flight();
        sent_at(&m, &mut in_flight, 1);
        m.stamp_heard(0, 2, 0.75);
        assert_eq!(sent_at(&m, &mut in_flight, 2), vec![(0, 0.75)]);
        m.stamp_heard(0, 3, 0.75);
        assert_eq!(
            sent_at(&m, &mut in_flight, 3),
            vec![],
            "unchanged: nothing to send"
        );
        assert_eq!(sent_at(&m, &mut in_flight, 4), vec![(0, 0.25)]);
    }

    #[test]
    fn a_flush_outside_any_block_hears_no_heard_value() {
        let m = mirror(&[0.25]);
        let mut in_flight = m.in_flight();
        sent_at(&m, &mut in_flight, 1);
        m.stamp_heard(0, 0, 0.75);
        m.value(0).mark_dirty();
        assert_eq!(
            sent_at(&m, &mut in_flight, 0),
            vec![],
            "serial 0 never matches"
        );
        assert_eq!(m.last_serial(), 1, "and does not move the GUI's clock");
    }

    #[test]
    fn a_new_mirror_has_nothing_pending() {
        let m = mirror(&[0.2, 0.7]);
        assert!(!m.any_pending());
        assert_eq!(sent(&m, &mut m.in_flight()), vec![]);
    }

    #[test]
    fn only_moved_params_are_sent() {
        let m = mirror(&[0.2, 0.1, 0.5]);
        m.value(1).set(0.4);
        assert!(m.is_pending(1) && !m.is_pending(0) && !m.is_pending(2));
        assert_eq!(sent(&m, &mut m.in_flight()), vec![(1, 0.4)]);
    }

    /// Sent is not delivered: until `commit`, `delivered` keeps the old
    /// value and the param stays pending (a block that never commits sends
    /// it again); after it, the param is delivered once and only once.
    #[test]
    fn a_value_counts_as_delivered_only_after_commit() {
        let m = mirror(&[0.3]);
        let mut in_flight = m.in_flight();
        m.value(0).set(0.9);
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.9)]);
        assert_eq!(m.delivered(0), Some(0.3), "not applied yet");
        assert!(m.is_pending(0));

        m.commit(&mut in_flight);
        assert_eq!(m.delivered(0), Some(0.9));
        assert!(!m.any_pending());
        assert_eq!(sent(&m, &mut in_flight), vec![], "delivered once");
    }

    /// A failed block's values stay pending and go out again next block.
    #[test]
    fn a_discarded_block_sends_its_values_again() {
        let m = mirror(&[0.3]);
        let mut in_flight = m.in_flight();
        m.value(0).set(0.9);
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.9)]);
        m.discard(&mut in_flight);
        assert_eq!(m.delivered(0), Some(0.3), "a failed block applied nothing");
        assert!(m.is_pending(0));
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.9)], "sent again");
        m.commit(&mut in_flight);
        assert!(!m.any_pending());
    }

    /// A host write landing after the block queued its value is pending
    /// again after the commit, which records only what was sent.
    #[test]
    fn a_write_during_the_block_stays_pending() {
        let m = mirror(&[0.3]);
        let mut in_flight = m.in_flight();
        m.value(0).set(0.6);
        assert!(m.queue_pending(&mut in_flight, 0, |_| {}));
        m.value(0).set(0.8);
        m.commit(&mut in_flight);
        assert_eq!(m.delivered(0), Some(0.6));
        assert!(m.is_pending(0));
    }

    fn count_events(m: &ParamMirror, in_flight: &mut InFlight) -> usize {
        let mut n = 0;
        m.queue_pending(in_flight, 0, |_| n += 1);
        n
    }

    #[test]
    fn a_block_with_nothing_written_skips_the_walk() {
        let m = mirror(&[0.2, 0.7]);
        let mut in_flight = m.in_flight();
        assert!(
            !m.queue_pending(&mut in_flight, 0, |_| {}),
            "first block scans"
        );
        // A pending value the flag does not know about stays unseen...
        m.value(1).set_unmarked(0.1);
        assert_eq!(count_events(&m, &mut in_flight), 0, "walk skipped");
        // ...until the safety net walks.
        let mut blocks = 1;
        while count_events(&m, &mut in_flight) == 0 {
            blocks += 1;
            assert!(
                blocks <= FULL_SCAN_INTERVAL_BLOCKS as usize,
                "net never walked"
            );
        }
        assert!(blocks >= (FULL_SCAN_INTERVAL_BLOCKS / 2) as usize);
    }

    #[test]
    fn a_knob_style_write_is_sent_by_the_next_block() {
        let m = mirror(&[0.2, 0.7]);
        let mut in_flight = m.in_flight();
        assert_eq!(sent(&m, &mut in_flight), vec![]);
        m.value(0).set(0.5);
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.5)]);
        m.commit(&mut in_flight);
        assert_eq!(sent(&m, &mut in_flight), vec![], "delivered once");
    }

    #[test]
    fn a_resync_and_an_adoption_send_nothing() {
        let m = mirror(&[0.2, 0.7]);
        let mut in_flight = m.in_flight();
        assert_eq!(sent(&m, &mut in_flight), vec![]);
        m.resync(0, 0.9);
        assert_eq!(count_events(&m, &mut in_flight), 0);
        m.set_delivered(1, 0.3);
        assert_eq!(count_events(&m, &mut in_flight), 0);
        assert!(!m.queue_pending(&mut in_flight, 0, |_| {}));
    }

    /// A control and a mirror over its atomic, past the first (always
    /// scanning) block.
    fn wired() -> (crate::effects::EffectControl, ParamMirror, InFlight) {
        let control = crate::effects::EffectControl::new(
            "p".into(),
            Arc::new(AtomicF32::new(0.0)),
            0.0,
            100.0,
            0.0,
        );
        let m = ParamMirror::with_gestures(
            vec![control.value.clone()],
            vec![control.gesture_seq.clone()],
        );
        let mut in_flight = m.in_flight();
        assert!(!m.queue_pending(&mut in_flight, 0, |_| {}));
        (control, m, in_flight)
    }

    #[test]
    fn a_knob_edit_through_apply_user_edit_is_sent() {
        let (control, m, mut f) = wired();
        crate::parameters::apply_user_edit(&control, 40.0);
        assert_eq!(sent(&m, &mut f), vec![(0, 40.0)]);
    }

    /// A MIDI link moves a param through `apply_edit` without a touch; an
    /// undo restores one through `apply_user_edit` (`param_undo::write`).
    #[test]
    fn a_link_move_through_apply_edit_is_sent() {
        let (control, m, mut f) = wired();
        crate::parameters::apply_edit(&control, 25.0, false);
        assert_eq!(sent(&m, &mut f), vec![(0, 25.0)]);
    }

    #[test]
    fn an_automation_write_is_sent_for_both_ways_automation_writes() {
        let (control, m, mut f) = wired();
        control.apply_automated_percent(50.0);
        assert_eq!(sent(&m, &mut f), vec![(0, 50.0)]);
        m.commit(&mut f);
        control.cell().apply_automated_percent(80.0);
        assert_eq!(sent(&m, &mut f), vec![(0, 80.0)]);
    }

    #[test]
    fn a_preset_load_is_sent() {
        let (control, m, mut f) = wired();
        let preset = crate::presets::PresetFile::new(
            "id",
            String::new(),
            String::new(),
            String::new(),
            [("p".to_string(), 70.0)].into(),
        );
        crate::presets::apply_preset(&preset, std::slice::from_ref(&control));
        assert_eq!(sent(&m, &mut f), vec![(0, 70.0)]);
    }

    #[test]
    fn a_gesture_with_no_value_change_sends_its_edges() {
        let control = crate::effects::EffectControl::new(
            "p".into(),
            Arc::new(AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        );
        let m = ParamMirror::with_gestures(
            vec![control.value.clone()],
            vec![control.gesture_seq.clone()],
        );
        let mut in_flight = m.in_flight();
        assert!(!m.queue_pending(&mut in_flight, 0, |_| {}));
        control.set_user_controlled(true);
        let mut events = Vec::new();
        assert!(m.queue_pending(&mut in_flight, 0, |e| events.push(e)));
        m.commit(&mut in_flight);
        control.set_user_controlled(false);
        assert!(m.queue_pending(&mut in_flight, 0, |e| events.push(e)));
        assert_eq!(
            events,
            vec![ParamEvent::GestureBegin(0), ParamEvent::GestureEnd(0)]
        );
    }

    #[test]
    fn a_discarded_block_scans_again_next_block() {
        let m = mirror(&[0.3]);
        let mut in_flight = m.in_flight();
        m.value(0).set(0.9);
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.9)]);
        m.discard(&mut in_flight);
        assert_eq!(sent(&m, &mut in_flight), vec![(0, 0.9)]);
    }

    #[test]
    fn a_mirror_rebuilt_over_the_same_atomics_shares_the_flag() {
        let atomics = vec![Arc::new(AtomicF32::new(0.2))];
        let first = ParamMirror::new(atomics.clone());
        let second = ParamMirror::new(atomics.clone());
        let mut in_flight = second.in_flight();
        second.queue_pending(&mut in_flight, 0, |_| {});
        atomics[0].set(0.6);
        assert_eq!(sent(&second, &mut in_flight), vec![(0, 0.6)]);
        drop(first);
    }

    #[test]
    fn queueing_and_committing_never_allocate() {
        let m = mirror(&[0.0; 8]);
        let mut in_flight = m.in_flight();
        for i in 0..8 {
            m.value(i).set(1.0);
        }
        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        // A gesture in the pass too, so the edge bookkeeping is counted.
        let gesture = m.gestures[3].clone();
        let before = counts();
        let mut n = 0;
        gesture.store(1, Ordering::Release);
        assert!(m.queue_pending(&mut in_flight, 0, |_| n += 1));
        m.commit(&mut in_flight);
        gesture.store(2, Ordering::Release);
        m.mark_dirty();
        assert!(m.queue_pending(&mut in_flight, 0, |_| n += 1));
        m.discard(&mut in_flight);
        assert_eq!(counts(), before);
        assert_eq!(n, 8 + 1 + 1);
    }

    #[test]
    fn a_clone_shares_values_and_delivered() {
        let audio = mirror(&[0.1]);
        let main = audio.clone();
        main.value(0).set(0.5);
        assert!(audio.is_pending(0));
        main.set_delivered(0, 0.5);
        assert!(!audio.is_pending(0));
        main.resync(0, 0.25);
        assert_eq!(audio.value(0).get(), 0.25);
        assert_eq!(audio.delivered(0), Some(0.25));
    }

    fn events(m: &ParamMirror, in_flight: &mut InFlight) -> Vec<ParamEvent> {
        let mut out = Vec::new();
        m.queue_pending(in_flight, 0, |e| out.push(e));
        out
    }

    use ParamEvent::{GestureBegin as Begin, GestureEnd as End, Value};

    /// What `EffectControl::set_user_controlled` does to the counter.
    fn open(m: &ParamMirror, i: usize) {
        m.gestures[i].fetch_add(1, Ordering::Release);
        m.mark_dirty();
    }

    fn adjusted_rig() -> (crate::effects::EffectControl, ParamMirror, InFlight) {
        let control = crate::effects::EffectControl::new(
            "P".to_string(),
            Arc::new(AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.0,
        );
        control.heard.set_lanes(LANE_ADJUST);
        let m =
            ParamMirror::new(vec![control.value.clone()]).with_heard(vec![control.heard.clone()]);
        let mut in_flight = m.in_flight();
        control.heard.stamp(&control.value, 10, 0.8);
        m.queue_pending(&mut in_flight, 10, |_| {});
        (control, m, in_flight)
    }

    #[test]
    fn an_adjusted_control_is_never_adopted_by_the_poll_but_a_lapsed_one_is() {
        let (control, m, _) = adjusted_rig();
        assert!(m.is_adjusted(0));
        // The plugin reports the heard value late: delivered is still the old one.
        assert_eq!(
            adopt_plugin_param_value(|| Some(0.8), &control, &m, 0, 1e-6),
            None
        );
        assert_eq!(control.value.get(), 0.5);
        // Three blocks on with no stamp, and with nothing pending, the poll adopts again.
        let mut in_flight = m.in_flight();
        m.queue_pending(&mut in_flight, 13, |_| {});
        assert!(!m.is_adjusted(0));
        m.set_delivered(0, 0.5);
        assert_eq!(
            adopt_plugin_param_value(|| Some(0.9), &control, &m, 0, 1e-6),
            Some(0.9)
        );
    }

    #[test]
    fn a_resync_keeps_the_host_value_of_a_control_a_lane_adjusts() {
        let (control, m, _) = adjusted_rig();
        m.resync(0, 0.8);
        assert_eq!(control.value.get(), 0.5);
        assert_eq!(m.delivered(0), Some(0.8));
        control.heard.set_lanes(0);
        m.resync(0, 0.8);
        assert_eq!(control.value.get(), 0.8);
    }

    #[test]
    fn a_gesture_begins_before_its_first_value_and_ends_after_its_last() {
        let m = mirror(&[0.0, 0.0]);
        let mut f = m.in_flight();
        open(&m, 1);
        m.value(1).set(0.5);
        assert_eq!(events(&m, &mut f), vec![Begin(1), Value(1, 0.5)]);
        m.commit(&mut f);
        m.value(1).set(0.6);
        assert_eq!(events(&m, &mut f), vec![Value(1, 0.6)], "begins once");
        m.commit(&mut f);
        open(&m, 1);
        assert_eq!(events(&m, &mut f), vec![End(1)], "end without a value");
        m.commit(&mut f);
        assert_eq!(events(&m, &mut f), vec![]);
    }

    #[test]
    fn a_gesture_opened_and_closed_within_one_block_brackets_its_value() {
        let m = mirror(&[0.0]);
        let mut f = m.in_flight();
        open(&m, 0);
        m.value(0).set(0.5);
        open(&m, 0);
        assert_eq!(events(&m, &mut f), vec![Begin(0), Value(0, 0.5), End(0)]);
        m.commit(&mut f);
        assert_eq!(events(&m, &mut f), vec![]);
    }

    #[test]
    fn a_gesture_reopened_between_blocks_stays_one_gesture() {
        let m = mirror(&[0.0]);
        let mut f = m.in_flight();
        open(&m, 0);
        assert_eq!(events(&m, &mut f), vec![Begin(0)]);
        m.commit(&mut f);
        open(&m, 0); // closed
        open(&m, 0); // and open again
        assert_eq!(events(&m, &mut f), vec![], "still open, nothing to say");
        m.commit(&mut f);
        open(&m, 0);
        assert_eq!(events(&m, &mut f), vec![End(0)]);
    }

    /// A failed block's begin goes out again, and so does its end if the
    /// gesture has closed meanwhile: the plugin never sees an end for a
    /// gesture it didn't see begin, nor loses a begin whose end is yet to
    /// come.
    #[test]
    fn a_discarded_block_sends_its_gesture_edges_again() {
        let m = mirror(&[0.0]);
        let mut f = m.in_flight();
        open(&m, 0);
        m.value(0).set(0.5);
        assert_eq!(events(&m, &mut f), vec![Begin(0), Value(0, 0.5)]);
        m.discard(&mut f);
        assert_eq!(
            events(&m, &mut f),
            vec![Begin(0), Value(0, 0.5)],
            "begin resent while the gesture is open"
        );
        m.discard(&mut f);
        open(&m, 0);
        assert_eq!(
            events(&m, &mut f),
            vec![Begin(0), Value(0, 0.5), End(0)],
            "closed meanwhile: the whole bracket"
        );
        m.commit(&mut f);
        assert_eq!(events(&m, &mut f), vec![]);
    }

    #[test]
    fn a_gesture_already_open_at_construction_is_not_announced() {
        let values = vec![Arc::new(AtomicF32::new(0.0))];
        let seq = Arc::new(AtomicU32::new(1));
        let m = ParamMirror::with_gestures(values, vec![seq.clone()]);
        let mut f = m.in_flight();
        assert_eq!(events(&m, &mut f), vec![]);
        seq.store(2, Ordering::Release);
        m.mark_dirty();
        assert_eq!(events(&m, &mut f), vec![End(0)]);
    }
}
