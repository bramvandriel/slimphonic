use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Lock-free f32 storage for a parameter shared between the GUI thread and
/// the real-time audio callback thread: the GUI writes a new value with
/// `set`, the audio thread reads the latest one with `get`, and neither
/// side ever blocks the other.
///
/// A hosted plugin's parameter atomic can carry a dirty flag
/// (`attach_dirty`, done by `ParamMirror`): every write that comes from the
/// host raises it, so the audio thread's parameter walk runs only when
/// something was written. A hook on the atomic rather than a duty on each
/// caller, so no writer (panel, link, automation, undo, preset) can forget.
pub struct AtomicF32 {
    bits: AtomicU32,
    dirty: OnceLock<Arc<AtomicBool>>,
}

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self {
            bits: AtomicU32::new(value.to_bits()),
            dirty: OnceLock::new(),
        }
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.bits.load(Ordering::Relaxed))
    }

    /// Stores `value` and raises the dirty flag, if one is attached.
    pub fn set(&self, value: f32) {
        self.bits.store(value.to_bits(), Ordering::Relaxed);
        self.mark_dirty();
    }

    /// `set` without the flag: for a value the plugin already holds.
    pub fn set_unmarked(&self, value: f32) {
        self.bits.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Ties this atomic to `flag` (the first one wins).
    pub fn attach_dirty(&self, flag: &Arc<AtomicBool>) {
        let _ = self.dirty.set(flag.clone());
    }

    /// The attached flag, if any.
    pub fn dirty_flag(&self) -> Option<Arc<AtomicBool>> {
        self.dirty.get().cloned()
    }

    /// Raises the attached flag (Release, after the value store it
    /// publishes).
    pub fn mark_dirty(&self) {
        if let Some(flag) = self.dirty.get() {
            flag.store(true, Ordering::Release);
        }
    }

    /// Replaces the value, returning the previous one.
    pub fn swap(&self, value: f32) -> f32 {
        let old = f32::from_bits(self.bits.swap(value.to_bits(), Ordering::Relaxed));
        self.mark_dirty();
        old
    }

    /// Stores `new` only if the value is still bit-for-bit `current`;
    /// `Err` holds what it was instead.
    pub fn compare_exchange(&self, current: f32, new: f32) -> Result<f32, f32> {
        let result = self.compare_exchange_unmarked(current, new);
        if result.is_ok() {
            self.mark_dirty();
        }
        result
    }

    /// `compare_exchange` without the flag: adopting a value the plugin
    /// already holds.
    pub fn compare_exchange_unmarked(&self, current: f32, new: f32) -> Result<f32, f32> {
        self.bits
            .compare_exchange(
                current.to_bits(),
                new.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .map(f32::from_bits)
            .map_err(f32::from_bits)
    }

    /// Raises the stored value to `value` if that is larger, wait-free (one
    /// integer `fetch_max`). For non-negative values only: non-negative
    /// finite `f32`s order the same as their bit patterns, negatives and
    /// NaN don't, so `value` is clamped into `[+0, f32::MAX]` first (NaN
    /// and -0.0 become +0). The stored value must be non-negative too, which holds
    /// as long as it is only ever written by this and `swap(0.0)`/`new(0.0)`.
    pub fn fetch_max(&self, value: f32) {
        // One comparison covers NaN and every negative, -0.0 included
        // (its sign bit would otherwise outrank every positive float).
        let value = if value > 0.0 {
            value.min(f32::MAX)
        } else {
            0.0
        };
        self.bits.fetch_max(value.to_bits(), Ordering::Relaxed);
    }
}

/// An f32 stamped with the audio block it holds for, both in one `AtomicU64`: the serial's low
/// 32 bits and the f32 bits; 0 is "never stamped" (the engine's serials start at 1). A value
/// lapses by its serial, so nothing has to clear it. A clone shares the slot.
#[derive(Clone, Default)]
pub struct StampedF32(Arc<AtomicU64>);

impl StampedF32 {
    pub fn stamp(&self, serial: u64, value: f32) {
        self.0.store(
            (u64::from(value.to_bits()) << 32) | (serial & 0xFFFF_FFFF),
            Ordering::Relaxed,
        );
    }

    /// The value, if it was stamped in block `serial`. Serial 0 (a block outside the engine)
    /// never matches.
    pub fn at(&self, serial: u64) -> Option<f32> {
        let packed = self.0.load(Ordering::Relaxed);
        (serial != 0 && packed & 0xFFFF_FFFF == serial & 0xFFFF_FFFF)
            .then(|| f32::from_bits((packed >> 32) as u32))
    }

    /// The GUI's read, whose `now` is the newest block known when its frame began: the value,
    /// if stamped at most `older` blocks before it, or since.
    pub fn near(&self, now: u64, older: i32) -> Option<f32> {
        let packed = self.0.load(Ordering::Relaxed);
        stamp_age(packed, now)
            .is_some_and(|age| age <= older)
            .then(|| f32::from_bits((packed >> 32) as u32))
    }
}

/// Blocks from `packed`'s stamp to `now`, negative for a newer stamp; `None` when never stamped,
/// without a clock, or further ahead than a frame can lag (a new engine restarts its serials).
fn stamp_age(packed: u64, now: u64) -> Option<i32> {
    let stamped = packed as u32;
    let age = (now as u32).wrapping_sub(stamped) as i32;
    (stamped != 0 && now != 0 && age >= -64).then_some(age)
}

/// A control's *heard* slot, beside its value (`AtomicF32`): what an Add or Multiply
/// automation lane makes of the control for one block, stamped with that block's serial and
/// read through [`HeardSlot::delivered`]. A clone shares the slot, as clones of an
/// `EffectControl` share its value.
///
/// Beside it, which kinds of lane cover the control (`LANE_*`), kept by the GUI each frame
/// from the published lanes: the host-side rules for a plugin's own edits and state loads
/// (`param_mirror`) need it before any block has stamped anything.
#[derive(Clone, Default)]
pub struct HeardSlot(StampedF32, Arc<AtomicU32>, Arc<AtomicU32>);

/// An Absolute automation lane covers the control.
pub const LANE_ABSOLUTE: u32 = 1;
/// An Add or Multiply lane covers the control.
pub const LANE_ADJUST: u32 = 2;

/// A stamp within this many blocks of the newest block counts as an adjustment in progress.
const ADJUSTED_WITHIN_BLOCKS: i32 = 2;

/// The newest audio block serial the GUI knows, set once per frame by the app: the clock
/// every drawing read of a heard value uses, so no panel function is handed a `now`.
static SHOWN_BLOCK: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// A test's own clock, so it never writes the process-wide static its neighbours read.
    static SHOWN_BLOCK_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The app's once-per-frame write of the engine's newest block serial (0 with no engine).
pub fn set_shown_block(serial: u64) {
    SHOWN_BLOCK.store(serial, Ordering::Relaxed);
}

/// The block serial the GUI draws heard values for.
pub fn shown_block() -> u64 {
    #[cfg(test)]
    if let Some(serial) = SHOWN_BLOCK_OVERRIDE.with(|c| c.get()) {
        return serial;
    }
    SHOWN_BLOCK.load(Ordering::Relaxed)
}

/// Runs a test with the shown block fixed at `serial` on this thread.
#[cfg(test)]
pub fn with_shown_block<R>(serial: u64, f: impl FnOnce() -> R) -> R {
    SHOWN_BLOCK_OVERRIDE.with(|c| c.set(Some(serial)));
    let out = f();
    SHOWN_BLOCK_OVERRIDE.with(|c| c.set(None));
    out
}

impl HeardSlot {
    /// The audio pass's one write: `heard` is what the control sounds like in block
    /// `serial`. Raises `value`'s dirty flag, so a plugin's parameter walk runs for it.
    pub fn stamp(&self, value: &AtomicF32, serial: u64, heard: f32) {
        self.0.stamp(serial, heard);
        value.mark_dirty();
    }

    /// The heard value, if it was stamped in block `serial` (`StampedF32::at`).
    pub fn at(&self, serial: u64) -> Option<f32> {
        self.0.at(serial)
    }

    /// The one read of what a plugin or the mix is handed: the heard value if it is current
    /// in block `serial`, else `value` itself.
    pub fn delivered(&self, value: &AtomicF32, serial: u64) -> f32 {
        self.at(serial).unwrap_or_else(|| value.get())
    }

    /// The GUI's read, which has no block of its own: `now` is the newest block the audio
    /// half is known to have started; a heard value stamped for that block or a later one is
    /// current.
    pub fn delivered_near(&self, value: &AtomicF32, now: u64) -> f32 {
        self.0.near(now, 0).unwrap_or_else(|| value.get())
    }

    /// Whether an adjustment lane stamped this control within the last
    /// `ADJUSTED_WITHIN_BLOCKS` blocks of `now` (the newest block started): the GUI's
    /// test for "the plugin's live value may be a heard sample, not the base".
    pub fn adjusted_near(&self, now: u64) -> bool {
        stamp_age(self.0 .0.load(Ordering::Relaxed), now)
            .is_some_and(|age| age <= ADJUSTED_WITHIN_BLOCKS)
    }

    /// The GUI's statement of which lanes cover this control (`LANE_*` bits).
    pub fn set_lanes(&self, lanes: u32) {
        if self.1.load(Ordering::Relaxed) != lanes {
            self.1.store(lanes, Ordering::Relaxed);
        }
    }

    pub fn lanes(&self) -> u32 {
        self.1.load(Ordering::Relaxed)
    }

    /// The GUI's statement of the colour (RGB) the control's knob glows in while an
    /// automation track aims at it; `None` when none does. One slot, so every knob drawn for
    /// the control reads the same colour without being handed a set.
    pub fn set_glow(&self, rgb: Option<[u8; 3]>) {
        let packed = rgb.map_or(0, |[r, g, b]| {
            0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
        });
        if self.2.load(Ordering::Relaxed) != packed {
            self.2.store(packed, Ordering::Relaxed);
        }
    }

    pub fn glow(&self) -> Option<[u8; 3]> {
        let packed = self.2.load(Ordering::Relaxed);
        (packed != 0).then_some([(packed >> 16) as u8, (packed >> 8) as u8, packed as u8])
    }
}

#[cfg(test)]
mod tests {
    use super::AtomicF32;

    #[test]
    fn compare_exchange_stores_only_over_the_expected_value() {
        let atomic = AtomicF32::new(0.25);
        assert_eq!(atomic.compare_exchange(0.5, 1.0), Err(0.25));
        assert_eq!(atomic.get(), 0.25);
        assert_eq!(atomic.compare_exchange(0.25, 1.0), Ok(0.25));
        assert_eq!(atomic.get(), 1.0);
    }

    #[test]
    fn fetch_max_on_bits_is_the_float_maximum_for_non_negative_values() {
        // Deterministic pseudo-random values across [0, 1e6], plus edges.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut values = vec![0.0f32, 1e6, f32::MIN_POSITIVE, 1.0, 0.5, 100.0];
        for _ in 0..10_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            values.push((x >> 11) as f32 / (1u64 << 53) as f32 * 1e6);
        }
        let atomic = AtomicF32::new(0.0);
        let mut expected = 0.0f32;
        for v in values {
            atomic.fetch_max(v);
            expected = expected.max(v);
            assert_eq!(atomic.get(), expected, "after fetch_max({v})");
        }
    }

    #[test]
    fn fetch_max_clamps_what_would_break_the_bit_ordering() {
        let atomic = AtomicF32::new(0.0);
        atomic.fetch_max(-5.0);
        atomic.fetch_max(f32::NAN);
        atomic.fetch_max(-0.0);
        assert_eq!(atomic.get().to_bits(), 0.0f32.to_bits(), "must stay +0");
        atomic.fetch_max(0.5);
        assert_eq!(atomic.get(), 0.5, "a -0.0 must never outrank a real peak");
        atomic.fetch_max(f32::INFINITY);
        assert_eq!(atomic.get(), f32::MAX);
    }

    #[test]
    fn swap_returns_the_previous_value() {
        let atomic = AtomicF32::new(3.0);
        assert_eq!(atomic.swap(0.0), 3.0);
        assert_eq!(atomic.get(), 0.0);
    }
}
