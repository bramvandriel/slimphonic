//! The host's side of a hosted plugin's parameters, shared by the CLAP and
//! VST3 audio halves: each param's host value and what the plugin last
//! applied, and the per-block delivery between the two.
//!
//! Only delivery is shared. Reading a plugin's own changes back differs by
//! format, so each host keeps its own adoption rule:
//! `clap_host::adopt_plugin_param_value` compares the plugin's live value
//! against `delivered` here, while `vst3_host::reconcile_with_controller`
//! reads the controller, which never sees what the processor is sent, and
//! compares against its own controller mirror instead.

use crate::atomic_value::AtomicF32;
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
/// state load (`set_delivered`, `resync`). VST3's audio half keeps its
/// mirror to itself.
#[derive(Clone)]
pub(crate) struct ParamMirror {
    values: Vec<Arc<AtomicF32>>,
    delivered: Arc<[AtomicF32]>,
}

/// The values one block queued, by param index, until `commit` records
/// them. Sized for every param, so a block never grows it.
pub(crate) struct InFlight(Vec<(usize, f32)>);

impl ParamMirror {
    /// Mirrors `values`, each counted as delivered at its current value
    /// (what the plugin holds right after it was enumerated).
    pub(crate) fn new(values: Vec<Arc<AtomicF32>>) -> Self {
        let delivered = values.iter().map(|v| AtomicF32::new(v.get())).collect();
        Self { values, delivered }
    }

    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }

    /// An empty `InFlight` with room for every param.
    pub(crate) fn in_flight(&self) -> InFlight {
        InFlight(Vec::with_capacity(self.len()))
    }

    /// Param `index`'s host value.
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

    /// Calls `send(index, value)` for every pending param and lists it in
    /// `in_flight` (cleared first), without recording it as delivered: the
    /// caller `commit`s once the plugin has applied the values. Returns
    /// whether anything was sent. Never allocates.
    pub(crate) fn queue_pending(
        &self,
        in_flight: &mut InFlight,
        mut send: impl FnMut(usize, f32),
    ) -> bool {
        in_flight.0.clear();
        for (i, value) in self.values.iter().enumerate() {
            let current = value.get();
            if (current - self.delivered[i].get()).abs() <= f32::EPSILON {
                continue;
            }
            send(i, current);
            in_flight.0.push((i, current));
        }
        !in_flight.0.is_empty()
    }

    /// Records the values `queue_pending` sent as delivered, once the
    /// plugin has applied them, and empties `in_flight`. Audio half only.
    pub(crate) fn commit(&self, in_flight: &mut InFlight) {
        for &(i, value) in in_flight.0.iter() {
            self.delivered[i].set(value);
        }
        in_flight.0.clear();
    }

    /// Forgets the values `queue_pending` sent without recording them as
    /// delivered, for a block the plugin failed (`CLAP_PROCESS_ERROR`):
    /// nothing says it applied them, so they stay pending and the next
    /// block sends them again. Audio half only.
    pub(crate) fn discard(&self, in_flight: &mut InFlight) {
        in_flight.0.clear();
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
    pub(crate) fn resync(&self, index: usize, value: f32) {
        self.values[index].set(value);
        self.delivered[index].set(value);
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
        m.queue_pending(in_flight, |i, v| out.push((i, v)));
        out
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
        assert!(m.queue_pending(&mut in_flight, |_, _| {}));
        m.value(0).set(0.8);
        m.commit(&mut in_flight);
        assert_eq!(m.delivered(0), Some(0.6));
        assert!(m.is_pending(0));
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
        let before = counts();
        let mut n = 0;
        assert!(m.queue_pending(&mut in_flight, |_, _| n += 1));
        m.commit(&mut in_flight);
        assert_eq!(counts(), before);
        assert_eq!(n, 8);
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
}
