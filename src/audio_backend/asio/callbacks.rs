//! The four functions a driver calls. They carry no user pointer, so each set reaches its
//! stream through a static [`Slot`].

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};

use super::api::{Callbacks, HiLo, Long, Time, SAMPLE_POSITION_VALID};
use super::stream::StreamState;

/// One set of callbacks and the stream it plays.
pub struct Slot {
    pub callbacks: Callbacks,
    state: AtomicPtr<StreamState>,
    /// Callbacks between entry and exit. Raised before `state` is read, so once `detach` has
    /// cleared the pointer and seen 0 here, none can hold it.
    inside: AtomicU32,
    taken: AtomicBool,
}

/// Several sets, not one: a hung driver may still call the set it was given, so that set is
/// never reused and cannot reach the next driver's stream.
static SLOTS: [Slot; 4] = [slot::<0>(), slot::<1>(), slot::<2>(), slot::<3>()];

const fn slot<const N: usize>() -> Slot {
    Slot {
        callbacks: Callbacks {
            buffer_switch: buffer_switch::<N>,
            sample_rate_did_change: sample_rate_did_change::<N>,
            asio_message: asio_message::<N>,
            buffer_switch_time_info: buffer_switch_time_info::<N>,
        },
        state: AtomicPtr::new(null_mut()),
        inside: AtomicU32::new(0),
        taken: AtomicBool::new(false),
    }
}

impl Slot {
    /// A free slot; `None` when hung drivers hold them all.
    pub fn take() -> Option<&'static Slot> {
        SLOTS.iter().find(|s| !s.taken.swap(true, SeqCst))
    }

    /// Only once its driver is released: nothing calls this set any more.
    pub fn release(&self) {
        self.taken.store(false, SeqCst);
    }

    /// From here the callbacks reach `state`, which must outlive a `detach` that answered `true`.
    pub fn attach(&self, state: *mut StreamState) {
        self.state.store(state, SeqCst);
    }

    /// From here a callback finds no stream. `false`: one that found it is still running after
    /// `limit`, so the state must never be freed.
    pub fn detach(&self, limit: Duration) -> bool {
        self.state.store(null_mut(), SeqCst);
        let end = Instant::now() + limit;
        while self.inside.load(SeqCst) != 0 {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn with_state(&self, body: impl FnOnce(&StreamState)) {
        self.inside.fetch_add(1, SeqCst);
        // SAFETY: `inside` was raised first, so `detach` waits for this use.
        if let Some(state) = unsafe { self.state.load(SeqCst).as_ref() } {
            body(state);
        }
        self.inside.fetch_sub(1, SeqCst);
    }
}

unsafe extern "system" fn buffer_switch<const N: usize>(half: Long, _direct: Long) {
    SLOTS[N].with_state(|s| s.buffer_switch(half, None));
}

unsafe extern "system" fn buffer_switch_time_info<const N: usize>(
    time: *mut Time,
    half: Long,
    _direct: Long,
) -> *mut Time {
    // SAFETY: the driver's own block, valid for this call; a packed field is copied out.
    let position = unsafe { time.as_ref() }.and_then(|t| {
        let (flags, HiLo { hi, lo }) = (t.time_info.flags, t.time_info.sample_position);
        (flags & SAMPLE_POSITION_VALID != 0).then(|| u64::from(hi) << 32 | u64::from(lo))
    });
    SLOTS[N].with_state(|s| s.buffer_switch(half, position));
    time
}

unsafe extern "system" fn sample_rate_did_change<const N: usize>(rate: f64) {
    SLOTS[N].with_state(|s| s.rate_changed(rate));
}

/// A driver may ask while no stream is attached (during `createBuffers`), so the answer never
/// depends on one.
unsafe extern "system" fn asio_message<const N: usize>(
    selector: Long,
    value: Long,
    _message: *mut c_void,
    _opt: *mut f64,
) -> Long {
    match selector {
        // Is the selector in `value` supported?
        1 => return Long::from(matches!(value, 2 | 3 | 5 | 6 | 7)),
        // The interface version.
        2 => return 2,
        // A reset, a buffer size change.
        3 | 4 => SLOTS[N].with_state(StreamState::reset_requested),
        // Out of sync, overloaded.
        5 | 15 => SLOTS[N].with_state(|s| s.events.xrun()),
        // Latencies changed: enough for playback, but driver inputs (A3) must read the new value.
        6 => SLOTS[N].with_state(|s| s.events.latency_changed()),
        // Is `bufferSwitchTimeInfo` wanted?
        7 => {}
        _ => return 0,
    }
    1
}
