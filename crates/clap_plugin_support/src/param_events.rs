//! A block's parameter events as a bundled effect collects them from the
//! host's list: one reader that decodes them ([`param_values`]), a
//! fixed-capacity list that never grows on the audio thread and a sort that
//! allocates nothing.

use clap_abi::{
    ClapEventParamValue, ClapInputEvents, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE,
};

/// Param events a block can carry. A host sends a block's parameter changes
/// time-sorted and ours stays far below this; past it an event is dropped
/// and counted, never a reallocation on the audio thread.
pub const PARAM_EVENT_CAPACITY: usize = 4096;

/// `(time, param id, value)` of one `CLAP_EVENT_PARAM_VALUE`.
pub type ParamEvent = (u32, u32, f64);

/// Every core-space `CLAP_EVENT_PARAM_VALUE` of `in_events` with a finite
/// value, in the host's order. A null list is empty.
///
/// # Safety
/// `in_events` is null or the host's list for this call, and outlives the
/// iterator.
pub unsafe fn param_values(in_events: *const ClapInputEvents) -> impl Iterator<Item = ParamEvent> {
    // SAFETY: the caller's contract; every deref below is behind the null check.
    let count = if in_events.is_null() {
        0
    } else {
        unsafe { ((*in_events).size)(in_events) }
    };
    (0..count).filter_map(move |i| unsafe {
        let header = ((*in_events).get)(in_events, i);
        if header.is_null()
            || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
            || (*header).event_type != CLAP_EVENT_PARAM_VALUE
        {
            return None;
        }
        let ev = &*(header as *const ClapEventParamValue);
        ev.value
            .is_finite()
            .then_some(((*header).time, ev.param_id, ev.value))
    })
}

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

/// Host event lists for this crate's tests.
#[cfg(test)]
pub(crate) mod test_events {
    use super::*;
    use clap_abi::ClapEventHeader;
    use std::ffi::c_void;

    pub fn event(
        space_id: u16,
        event_type: u16,
        time: u32,
        id: u32,
        value: f64,
    ) -> ClapEventParamValue {
        ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time,
                space_id,
                event_type,
                flags: 0,
            },
            param_id: id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        }
    }

    unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
        let events = &*((*list).ctx as *const Vec<ClapEventParamValue>);
        events.len() as u32
    }
    unsafe extern "C" fn get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
        let events = &*((*list).ctx as *const Vec<ClapEventParamValue>);
        &events[i as usize].header
    }

    /// A host list over `events`, valid while `events` lives.
    pub fn list(events: &Vec<ClapEventParamValue>) -> ClapInputEvents {
        ClapInputEvents {
            ctx: events as *const _ as *mut c_void,
            size,
            get,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_events::*;
    use super::*;

    #[test]
    fn param_values_skips_other_spaces_types_and_non_finite_values() {
        let events = vec![
            event(CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 3, 1, 0.5),
            event(7, CLAP_EVENT_PARAM_VALUE, 4, 2, 0.6),
            event(
                CLAP_CORE_EVENT_SPACE_ID,
                CLAP_EVENT_PARAM_VALUE + 1,
                5,
                3,
                0.7,
            ),
            event(
                CLAP_CORE_EVENT_SPACE_ID,
                CLAP_EVENT_PARAM_VALUE,
                6,
                4,
                f64::NAN,
            ),
            event(
                CLAP_CORE_EVENT_SPACE_ID,
                CLAP_EVENT_PARAM_VALUE,
                7,
                5,
                f64::INFINITY,
            ),
            event(CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 8, 6, -2.0),
        ];
        let list = list(&events);
        let got: Vec<ParamEvent> = unsafe { param_values(&list) }.collect();
        assert_eq!(got, vec![(3, 1, 0.5), (8, 6, -2.0)]);
        assert_eq!(unsafe { param_values(std::ptr::null()) }.count(), 0);
    }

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
