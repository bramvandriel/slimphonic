//! The plugin side of `clap.mini-curve-display/3` (draft) that every
//! curve shares, whatever it draws: the host's extension looked up at
//! `init`, the curve said static there, `observed` kept from
//! `set_observed`, and a change noted from any thread (`process`, a
//! `params.flush`, a state load) told to the host as `changed` from
//! `on_main_thread` (`[main-thread]`), once, and only while the host
//! observes the curve: observing again invalidates it anyway. Plus the
//! value scale every curve renders onto (`curve_value`). The extension's
//! own functions are shared too: a plugin implements [`MiniCurve`] (its
//! curve's values and what names it) and offers `mini_curve_ext::<P>()`.

use crate::{host_extension, request_callback, write_c_string};
use clap_abi::{
    ffi_guard, ClapHost, ClapHostMiniCurveDisplay, ClapMiniCurveDisplayCurveData,
    ClapMiniCurveDisplayCurveHints, ClapPlugin, ClapPluginMiniCurveDisplay,
    CLAP_EXT_MINI_CURVE_DISPLAY, CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED,
};
use std::ffi::c_char;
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

/// What differs between plugins' single mini curves: the rest of
/// `clap.mini-curve-display/3` is [`mini_curve_ext`].
pub trait MiniCurve {
    /// `CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_*`.
    const KIND: i32;
    /// The axis ranges used when the host doesn't answer `get_hints`.
    const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints;
    /// The axis names the host labels the curve with.
    const X_NAME: &'static str;
    const Y_NAME: &'static str;

    /// Whether the ranges the host answered can be drawn onto, else
    /// `DEFAULT_HINTS` stand.
    fn usable(asked: &ClapMiniCurveDisplayCurveHints) -> bool;

    /// The instance's curve bookkeeping and host.
    ///
    /// # Safety
    /// `plugin` is a live instance of this plugin.
    unsafe fn host_of(plugin: *const ClapPlugin) -> (&'static MiniCurveHost, *const ClapHost);

    /// Fills `values` (never empty) with the curve on `hints`' scale,
    /// one value per pixel, through [`curve_value`]. Main thread.
    ///
    /// # Safety
    /// `plugin` is a live instance of this plugin.
    unsafe fn fill(
        plugin: *const ClapPlugin,
        hints: &ClapMiniCurveDisplayCurveHints,
        values: &mut [u16],
    );
}

/// The plugin's `clap.mini-curve-display/3`: one curve of kind `P::KIND`,
/// every function in `ffi_guard`.
pub fn mini_curve_ext<P: MiniCurve>() -> &'static ClapPluginMiniCurveDisplay {
    &ClapPluginMiniCurveDisplay {
        get_curve_count,
        render: render::<P>,
        set_observed: set_observed::<P>,
        get_axis_name: get_axis_name::<P>,
    }
}

unsafe extern "C" fn get_curve_count(_plugin: *const ClapPlugin) -> u32 {
    ffi_guard(0, || 1)
}

unsafe extern "C" fn render<P: MiniCurve>(
    plugin: *const ClapPlugin,
    curves: *mut ClapMiniCurveDisplayCurveData,
    curves_size: u32,
) -> u32 {
    ffi_guard(0, || {
        if curves.is_null() || curves_size == 0 {
            return 0;
        }
        let curve = &mut *curves;
        if curve.values.is_null() || curve.values_count == 0 {
            return 0;
        }
        let (host_state, host) = P::host_of(plugin);
        let hints = host_state.hints(host, P::KIND, P::DEFAULT_HINTS, P::usable);
        let values = std::slice::from_raw_parts_mut(curve.values, curve.values_count as usize);
        P::fill(plugin, &hints, values);
        curve.curve_kind = P::KIND;
        1
    })
}

unsafe extern "C" fn set_observed<P: MiniCurve>(plugin: *const ClapPlugin, observed: bool) {
    ffi_guard((), || P::host_of(plugin).0.set_observed(observed))
}

unsafe extern "C" fn get_axis_name<P: MiniCurve>(
    _plugin: *const ClapPlugin,
    curve_index: u32,
    x_name: *mut c_char,
    y_name: *mut c_char,
    name_capacity: u32,
) -> bool {
    ffi_guard(false, || {
        let longest = P::X_NAME.len().max(P::Y_NAME.len());
        if curve_index != 0
            || x_name.is_null()
            || y_name.is_null()
            || (name_capacity as usize) <= longest
        {
            return false;
        }
        let capacity = name_capacity as usize;
        write_c_string(std::slice::from_raw_parts_mut(x_name, capacity), P::X_NAME);
        write_c_string(std::slice::from_raw_parts_mut(y_name, capacity), P::Y_NAME);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-ramp curve on a 0..10 y range, with its host state in a
    /// static.
    struct Ramp;

    static RAMP_HOST: MiniCurveHost = MiniCurveHost::new();

    impl MiniCurve for Ramp {
        const KIND: i32 = 5;
        const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 10.0,
        };
        const X_NAME: &'static str = "T";
        const Y_NAME: &'static str = "Level";

        fn usable(asked: &ClapMiniCurveDisplayCurveHints) -> bool {
            asked.y_max > asked.y_min
        }

        unsafe fn host_of(_plugin: *const ClapPlugin) -> (&'static MiniCurveHost, *const ClapHost) {
            (&RAMP_HOST, std::ptr::null())
        }

        unsafe fn fill(
            _plugin: *const ClapPlugin,
            hints: &ClapMiniCurveDisplayCurveHints,
            values: &mut [u16],
        ) {
            let n = values.len();
            for (i, v) in values.iter_mut().enumerate() {
                *v = curve_value(hints, 10.0 * i as f32 / (n - 1).max(1) as f32);
            }
        }
    }

    /// The shared functions render the trait's curve on its default
    /// hints (no host answers), refuse empty or short requests, name the
    /// axes only when they fit, and keep `observed` on the trait's host.
    #[test]
    fn the_shared_extension_serves_a_mini_curve_impl() {
        let ext = mini_curve_ext::<Ramp>();
        let plugin = std::ptr::null();
        unsafe {
            assert_eq!((ext.get_curve_count)(plugin), 1);
            let mut values = [0u16; 5];
            let mut curve = ClapMiniCurveDisplayCurveData {
                curve_kind: -1,
                values: values.as_mut_ptr(),
                values_count: 5,
            };
            assert_eq!((ext.render)(plugin, &mut curve, 0), 0);
            assert_eq!((ext.render)(plugin, std::ptr::null_mut(), 1), 0);
            assert_eq!((ext.render)(plugin, &mut curve, 1), 1);
            assert_eq!(curve.curve_kind, 5);
            assert_eq!(values[0], 1);
            assert_eq!(values[4], 65534);
            assert!(values.windows(2).all(|w| w[0] < w[1]));
            curve.values_count = 0;
            assert_eq!((ext.render)(plugin, &mut curve, 1), 0);

            let (mut x, mut y) = ([1 as c_char; 6], [1 as c_char; 6]);
            let mut name = |cap, index| {
                (ext.get_axis_name)(plugin, index, x.as_mut_ptr(), y.as_mut_ptr(), cap)
            };
            assert!(!name(5, 0), "\"Level\" and its NUL need 6");
            assert!(!name(6, 1), "one curve");
            assert!(name(6, 0));
            assert_eq!(std::ffi::CStr::from_ptr(x.as_ptr()), c"T");
            assert_eq!(std::ffi::CStr::from_ptr(y.as_ptr()), c"Level");

            (ext.set_observed)(plugin, true);
            assert!(RAMP_HOST.observed.load(Ordering::Relaxed));
            (ext.set_observed)(plugin, false);
            assert!(!RAMP_HOST.observed.load(Ordering::Relaxed));
        }
    }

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
