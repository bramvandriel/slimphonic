//! The plugin side of `clap.mini-curve-display/3` (draft) that every
//! curve shares, whatever it draws: the host's extension looked up at
//! `init`, the curve said static there, `observed` kept from
//! `set_observed`, and a change noted from any thread (`process`, a
//! `params.flush`, a state load) told to the host as `changed` from
//! `on_main_thread` (`[main-thread]`), once, and only while the host
//! observes the curve: observing again invalidates it anyway. Plus the
//! value scale every curve renders onto (`curve_value`). The plugin keeps
//! its own `render`, `get_curve_count` and `get_axis_name`.

use crate::{host_extension, request_callback};
use clap_abi::{
    ClapHost, ClapHostMiniCurveDisplay, ClapMiniCurveDisplayCurveHints,
    CLAP_EXT_MINI_CURVE_DISPLAY, CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED,
};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

/// The host's side of one instance's curve, in the plugin's shared state.
pub struct MiniCurveHost {
    /// The host's extension, looked up in `init`; null without one.
    host_ext: AtomicPtr<ClapHostMiniCurveDisplay>,
    /// The host's `set_observed`.
    observed: AtomicBool,
    /// The curve changed since the host was last told.
    dirty: AtomicBool,
}

impl Default for MiniCurveHost {
    fn default() -> Self {
        Self::new()
    }
}

impl MiniCurveHost {
    pub const fn new() -> Self {
        Self {
            host_ext: AtomicPtr::new(std::ptr::null_mut()),
            observed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
        }
    }

    fn host_ext(&self) -> Option<&'static ClapHostMiniCurveDisplay> {
        // SAFETY: set once in `init` from the host, which outlives us.
        unsafe { self.host_ext.load(Ordering::Acquire).as_ref() }
    }

    /// `init`: looks up the host's extension and says the curve is static
    /// (the draft asks the plugin to state it). Main thread.
    ///
    /// # Safety
    /// `host` is null or the plugin's host, which outlives the plugin.
    pub unsafe fn init(&self, host: *const ClapHost) {
        let Some(ext) =
            host_extension::<ClapHostMiniCurveDisplay>(host, CLAP_EXT_MINI_CURVE_DISPLAY)
        else {
            return;
        };
        self.host_ext.store(
            ext as *const ClapHostMiniCurveDisplay as *mut ClapHostMiniCurveDisplay,
            Ordering::Release,
        );
        (ext.set_dynamic)(host, false);
    }

    /// What the curve shows changed (any thread, `process` included):
    /// marks it dirty and, the first time, asks for `on_main_thread`.
    /// Wait-free; only while the host has the extension and observes the
    /// curve.
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn note_changed(&self, host: *const ClapHost) {
        if self.host_ext().is_some()
            && self.observed.load(Ordering::Relaxed)
            && !self.dirty.swap(true, Ordering::AcqRel)
        {
            request_callback(host);
        }
    }

    /// `on_main_thread`: tells the host the curve changed, if it did and
    /// the host is looking.
    ///
    /// # Safety
    /// As for [`Self::init`]; main thread.
    pub unsafe fn on_main_thread(&self, host: *const ClapHost) {
        if self.dirty.swap(false, Ordering::AcqRel) && self.observed.load(Ordering::Relaxed) {
            if let Some(ext) = self.host_ext() {
                (ext.changed)(host, CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED);
            }
        }
    }

    /// The plugin's `set_observed`.
    pub fn set_observed(&self, observed: bool) {
        self.observed.store(observed, Ordering::Relaxed);
        if observed {
            // Observing invalidates the curve on the host's side.
            self.dirty.store(false, Ordering::Relaxed);
        }
    }

    /// The axis ranges the host wants for `kind` when it answers and
    /// `usable` accepts them, else `fallback`. Main thread (`render`).
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn hints(
        &self,
        host: *const ClapHost,
        kind: i32,
        fallback: ClapMiniCurveDisplayCurveHints,
        usable: impl Fn(&ClapMiniCurveDisplayCurveHints) -> bool,
    ) -> ClapMiniCurveDisplayCurveHints {
        let Some(ext) = self.host_ext() else {
            return fallback;
        };
        let mut asked = fallback;
        if (ext.get_hints)(host, kind as u32, &mut asked) && usable(&asked) {
            asked
        } else {
            fallback
        }
    }
}

/// `y` on the host's scale: 1 at `hints.y_min` to 65534 at `hints.y_max`,
/// clamped to the edges; NaN (or an empty range) is 0, not drawn.
pub fn curve_value(hints: &ClapMiniCurveDisplayCurveHints, y: f32) -> u16 {
    if y.is_nan() || hints.y_max <= hints.y_min {
        return 0;
    }
    let t = ((f64::from(y) - hints.y_min) / (hints.y_max - hints.y_min)).clamp(0.0, 1.0);
    (1.0 + t * 65533.0).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_value_spans_one_to_65534_and_skips_nan() {
        let hints = ClapMiniCurveDisplayCurveHints {
            x_min: 0.0,
            x_max: 1.0,
            y_min: -10.0,
            y_max: 10.0,
        };
        assert_eq!(curve_value(&hints, -10.0), 1);
        assert_eq!(curve_value(&hints, -30.0), 1, "clamped");
        assert_eq!(curve_value(&hints, 10.0), 65534);
        assert_eq!(curve_value(&hints, 0.0), 32768);
        assert_eq!(curve_value(&hints, f32::NAN), 0);
        let empty = ClapMiniCurveDisplayCurveHints {
            y_max: -10.0,
            ..hints
        };
        assert_eq!(curve_value(&empty, 0.0), 0);
    }

    /// Without a host nothing is asked or told, and the fallback hints
    /// stand.
    #[test]
    fn without_a_host_it_does_nothing() {
        let curve = MiniCurveHost::new();
        unsafe {
            curve.init(std::ptr::null());
            curve.set_observed(true);
            curve.note_changed(std::ptr::null());
            curve.on_main_thread(std::ptr::null());
            let fallback = ClapMiniCurveDisplayCurveHints::default();
            assert_eq!(
                curve.hints(std::ptr::null(), 1, fallback, |_| true),
                fallback
            );
        }
    }
}
