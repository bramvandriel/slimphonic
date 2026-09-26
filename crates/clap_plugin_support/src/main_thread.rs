//! State only the main thread touches (a `clap.gui` window and the
//! like), kept inside a plugin's shared state so that state stays `Sync`.

use std::cell::UnsafeCell;

/// A value reached only from `[main-thread]` callbacks.
pub struct MainThreadCell<T>(UnsafeCell<T>);

// SAFETY: the value is only reached through `get`, whose contract limits it
// to `[main-thread]` callbacks. CLAP calls those on one thread, one at a
// time, so no two threads ever touch the value at once. It may still be
// created and dropped elsewhere than where it is used (the plugin is built
// and destroyed by the host, possibly on another thread than a later
// callback), hence `T: Send`.
unsafe impl<T: Send> Sync for MainThreadCell<T> {}

impl<T> MainThreadCell<T> {
    pub const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    /// The value, from a `[main-thread]` callback.
    ///
    /// # Safety
    /// Only on the main thread, from a callback CLAP marks `[main-thread]`,
    /// once per call and not kept past it, so no other reference to the
    /// value is live.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get(&self) -> &mut T {
        &mut *self.0.get()
    }

    /// The value of a cell owned outright (tests, teardown).
    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_and_get_mut_reach_the_same_value() {
        let mut cell = MainThreadCell::new(Some(3));
        // SAFETY: this test is the only thread, and no other borrow is live.
        *unsafe { cell.get() } = Some(4);
        assert_eq!(*cell.get_mut(), Some(4));
        *cell.get_mut() = None;
        assert_eq!(*unsafe { cell.get() }, None);
    }

    #[test]
    fn a_shared_state_holding_one_stays_sync() {
        fn assert_sync<T: Sync>() {}
        struct Shared {
            _gui: MainThreadCell<Option<String>>,
            _value: std::sync::atomic::AtomicU32,
        }
        assert_sync::<Shared>();
    }
}
