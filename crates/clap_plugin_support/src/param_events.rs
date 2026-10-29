//! A block's parameter events as a bundled effect collects them from the
//! host's list: a fixed-capacity list that never grows on the audio thread
//! and a sort that allocates nothing.

/// Param events a block can carry. A host sends a block's parameter changes
/// time-sorted and ours stays far below this; past it an event is dropped
/// and counted, never a reallocation on the audio thread.
pub const PARAM_EVENT_CAPACITY: usize = 4096;

/// `(time, param id, value)` of one `CLAP_EVENT_PARAM_VALUE`.
pub type ParamEvent = (u32, u32, f64);

/// The parameter events of one block, in time order once [`sort`](Self::sort)
/// ran. Built once with its capacity ([`new`](Self::new)); `Default` is the
/// empty list, for a `std::mem::take` on the main thread.
#[derive(Default)]
pub struct ParamEvents {
    events: Vec<ParamEvent>,
    /// Events refused this block for want of room (tests read it).
    pub dropped: u32,
}

impl ParamEvents {
    pub fn new() -> Self {
        Self {
            events: Vec::with_capacity(PARAM_EVENT_CAPACITY),
            dropped: 0,
        }
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.dropped = 0;
    }

    /// Takes `event` while there is room, else counts it dropped.
    pub fn push(&mut self, event: ParamEvent) {
        if self.events.len() < PARAM_EVENT_CAPACITY {
            self.events.push(event);
        } else {
            self.dropped += 1;
        }
    }

    /// Puts the events in time order, keeping the host's order among equal
    /// times (a later value of the same parameter still wins). A host sends
    /// them sorted, so this is one pass; a host that does not gets a stable
    /// insertion sort, which allocates nothing (`sort_by_key` does, past 256).
    pub fn sort(&mut self) {
        if self.events.is_sorted_by_key(|e| e.0) {
            return;
        }
        for i in 1..self.events.len() {
            let mut j = i;
            while j > 0 && self.events[j - 1].0 > self.events[j].0 {
                self.events.swap(j - 1, j);
                j -= 1;
            }
        }
    }
}

impl std::ops::Deref for ParamEvents {
    type Target = [ParamEvent];
    fn deref(&self) -> &[ParamEvent] {
        &self.events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_drops_and_counts_past_the_capacity() {
        let mut events = ParamEvents::new();
        let ptr = events.events.as_ptr();
        for i in 0..PARAM_EVENT_CAPACITY as u32 + 7 {
            events.push((i, 0, 0.0));
        }
        assert_eq!(events.len(), PARAM_EVENT_CAPACITY);
        assert_eq!(events.dropped, 7);
        assert_eq!(events.events.as_ptr(), ptr, "never reallocated");
        events.clear();
        assert_eq!((events.len(), events.dropped), (0, 0));
    }

    #[test]
    fn sort_orders_by_time_and_keeps_the_hosts_order_among_equal_times() {
        let mut events = ParamEvents::new();
        for e in [
            (5, 1, 0.1),
            (0, 2, 0.2),
            (5, 1, 0.3),
            (3, 3, 0.4),
            (0, 2, 0.5),
        ] {
            events.push(e);
        }
        events.sort();
        let got: Vec<ParamEvent> = events.to_vec();
        assert_eq!(
            got,
            vec![
                (0, 2, 0.2),
                (0, 2, 0.5),
                (3, 3, 0.4),
                (5, 1, 0.1),
                (5, 1, 0.3)
            ]
        );
    }

    #[test]
    fn sort_is_a_single_pass_on_a_sorted_list() {
        let mut events = ParamEvents::new();
        for i in 0..PARAM_EVENT_CAPACITY as u32 {
            events.push((i / 3, i % 5, f64::from(i)));
        }
        let before: Vec<ParamEvent> = events.to_vec();
        events.sort();
        assert_eq!(events.to_vec(), before);
    }
}
