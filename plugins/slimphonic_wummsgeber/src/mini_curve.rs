//! `clap.mini-curve-display/3`: the Wummsgeber's level curve, one cycle of
//! its shape with Mix applied, as one static time series for the host to
//! draw small (Slimphonic's effect slot). The draft has no kind for a
//! level over one repeating cycle; a time series ("x the window, y the
//! plugin's own") is the nearest, with the window being one cycle. x is
//! always one cycle across the strip, whatever x range the host answers;
//! y is the linear gain on the host's y range (Slimphonic's: 0..1), so a
//! deeper Mix reads as a deeper dip. Rendered on the main thread from the
//! param atomics with `WummsgeberEngine`, the curve `process` plays.
//!
//! A Mix or shape edit (in `process`, a `params.flush` or a state load)
//! is told to the host as `changed` from `on_main_thread`, through
//! `clap_plugin_support::MiniCurveHost`, as the Parametric EQ does. No
//! playhead: a mini curve is one value per pixel with no marker, and
//! drawing one as a dynamic curve would re-render it at 30 Hz for a line.

use super::*;
use clap_plugin_support::curve_value;

/// The axis ranges used when the host doesn't answer `get_hints`: one
/// cycle across, linear gain 0..1 up.
const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
    x_min: 0.0,
    x_max: 1.0,
    y_min: 0.0,
    y_max: 1.0,
};

/// Whether param `id` changes the curve: Mix, the point count or any
/// point slot.
pub(crate) fn moves_curve(id: u32) -> bool {
    id == PARAM_MIX || id == PARAM_SHAPE_POINTS || shape_param(id).is_some()
}

/// `init`: looks up the host's extension and says the curve is static.
/// Main thread.
///
/// # Safety
/// `plugin` is a live Wummsgeber instance.
pub(crate) unsafe fn init(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .init(Plugin::host_of(plugin));
}

/// A curve param moved (any thread): `MiniCurveHost::note_changed`.
/// Wait-free.
///
/// # Safety
/// `plugin` is a live Wummsgeber instance.
pub(crate) unsafe fn note_changed(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .note_changed(Plugin::host_of(plugin));
}

/// `on_main_thread`: tells the host the curve changed, if it did and the
/// host is looking.
///
/// # Safety
/// `plugin` is a live Wummsgeber instance; main thread.
pub(crate) unsafe fn on_main_thread(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .on_main_thread(Plugin::host_of(plugin));
}

/// The phase value `i` of `n` stands for: its pixel's centre.
pub(crate) fn curve_phase(i: usize, n: usize) -> f32 {
    (i as f32 + 0.5) / n.max(1) as f32
}

/// The linear gain at each of `n` phases across one cycle: the shape and
/// Mix the params hold, through the engine `process` plays.
pub(crate) fn cycle_gains(shared: &Shared, n: usize) -> Vec<f32> {
    let mut engine = WummsgeberEngine::new();
    let (raw, count) = shared.raw_shape();
    engine.set_points(&raw[..count]);
    engine.mix_db = shared.params[PARAM_MIX as usize].get();
    (0..n)
        .map(|i| engine.gain_linear_at_phase(curve_phase(i, n)))
        .collect()
}

unsafe extern "C" fn get_curve_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn render(
    plugin: *const ClapPlugin,
    curves: *mut ClapMiniCurveDisplayCurveData,
    curves_size: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        if curves.is_null() || curves_size == 0 {
            return 0;
        }
        let curve = &mut *curves;
        if curve.values.is_null() || curve.values_count == 0 {
            return 0;
        }
        let shared = Plugin::shared_of(plugin);
        let hints = shared.curve.hints(
            Plugin::host_of(plugin),
            CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES,
            DEFAULT_HINTS,
            |asked| asked.y_max > asked.y_min,
        );
        let n = curve.values_count as usize;
        let values = std::slice::from_raw_parts_mut(curve.values, n);
        for (value, gain) in values.iter_mut().zip(cycle_gains(shared, n)) {
            *value = curve_value(&hints, gain);
        }
        curve.curve_kind = CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES;
        1
    })
}

unsafe extern "C" fn set_observed(plugin: *const ClapPlugin, observed: bool) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).curve.set_observed(observed)
    })
}

unsafe extern "C" fn get_axis_name(
    _plugin: *const ClapPlugin,
    curve_index: u32,
    x_name: *mut c_char,
    y_name: *mut c_char,
    name_capacity: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if curve_index != 0 || x_name.is_null() || y_name.is_null() || name_capacity < 6 {
            return false;
        }
        let capacity = name_capacity as usize;
        write_c_string(std::slice::from_raw_parts_mut(x_name, capacity), "Cycle");
        write_c_string(std::slice::from_raw_parts_mut(y_name, capacity), "Gain");
        true
    })
}

pub(crate) static MINI_CURVE_EXT: ClapPluginMiniCurveDisplay = ClapPluginMiniCurveDisplay {
    get_curve_count,
    render,
    set_observed,
    get_axis_name,
};

#[cfg(test)]
mod tests {
    use super::*;
    use clap_test_host::{param_event, TestPlugin, TEST_TIME_SERIES_HINTS};

    fn ext(plugin: &TestPlugin) -> &ClapPluginMiniCurveDisplay {
        unsafe { plugin.extension(CLAP_EXT_MINI_CURVE_DISPLAY) }
            .expect("the Wummsgeber offers a curve")
    }

    /// Renders curve 0 into `n` values, with a second buffer offered (the
    /// Wummsgeber fills one).
    fn render_curve(plugin: &TestPlugin, n: usize) -> (u32, i32, Vec<u16>) {
        let mut first = vec![0u16; n];
        let mut second = vec![0u16; n];
        let mut curves = [
            ClapMiniCurveDisplayCurveData {
                curve_kind: -1,
                values: first.as_mut_ptr(),
                values_count: n as u32,
            },
            ClapMiniCurveDisplayCurveData {
                curve_kind: -1,
                values: second.as_mut_ptr(),
                values_count: n as u32,
            },
        ];
        let rendered = unsafe { (ext(plugin).render)(plugin.ptr(), curves.as_mut_ptr(), 2) };
        assert!(second.iter().all(|&v| v == 0), "one curve only");
        (rendered, curves[0].curve_kind, first)
    }

    /// `gain` on the test host's time-series scale (linear gain 0..2).
    fn on_test_scale(gain: f32) -> u16 {
        curve_value(&TEST_TIME_SERIES_HINTS, gain)
    }

    /// A three-point shape: unity at the cycle's ends, level 0 at 40 %
    /// with a straight fall and an eased rise.
    fn shape_values(mix: f64) -> Vec<(u32, f64)> {
        let point = |slot, time, level, tension| {
            [
                (shape_param_id(slot, ShapeField::Time), time),
                (shape_param_id(slot, ShapeField::Level), level),
                (shape_param_id(slot, ShapeField::Tension), tension),
            ]
        };
        let mut values = vec![(PARAM_SHAPE_POINTS, 3.0), (PARAM_MIX, mix)];
        values.extend(point(0, 0.0, 100.0, 0.0));
        values.extend(point(1, 0.4, 0.0, 0.5));
        values.extend(point(2, 1.0, 100.0, 0.0));
        values
    }

    /// One static time series. Every value is the linear gain of the
    /// shape with Mix applied (level 100 unity, level 0 at -Mix dB, the
    /// level linear in dB between) at its pixel's phase, on the host's y
    /// range (the test host's is 0..2): checked against the shape's own
    /// curve (`curve::evaluate_curve` through `level_at_phase`) and the
    /// Mix law written out here, plus the landmarks: unity at the ends,
    /// -30 dB at the bottom of the duck.
    #[test]
    fn the_curve_is_one_cycle_of_the_shape_with_mix_applied() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(unsafe { (ext(&plugin).get_curve_count)(plugin.ptr()) }, 1);
        assert_eq!(plugin.curve_dynamic(), Some(false), "static, said at init");
        plugin.flush_values(&shape_values(30.0));
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };

        let n = 250;
        let (rendered, kind, curve) = render_curve(&plugin, n);
        assert_eq!(rendered, 1);
        assert_eq!(kind, CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES);
        let mut shape = WummsgeberEngine::new();
        shape.set_points(&[(0.0, 100.0, 0.0), (0.4, 0.0, 0.5), (1.0, 100.0, 0.0)]);
        for (i, &value) in curve.iter().enumerate() {
            let phase = curve_phase(i, n);
            let level = shape.level_at_phase(phase);
            let gain = 10f32.powf(-(1.0 - level / 100.0) * 30.0 / 20.0);
            assert_eq!(value, on_test_scale(gain), "value {i} at phase {phase}");
        }
        // The first and last pixels' centres sit just inside the cycle.
        let near_unity = on_test_scale(0.95)..=on_test_scale(1.0);
        assert!(near_unity.contains(&curve[0]), "unity at the start");
        assert!(near_unity.contains(&curve[n - 1]), "and at the end");
        let lowest = *curve.iter().min().unwrap();
        let bottom = on_test_scale(10f32.powf(-30.0 / 20.0));
        assert!(lowest.abs_diff(bottom) < 40, "{lowest} vs {bottom}");
        let at = curve.iter().position(|&v| v == lowest).unwrap();
        assert!((99..=100).contains(&at), "at 40 %: {at}");

        // A shallower Mix lifts the dip to -6 dB.
        plugin.flush_values(&[(PARAM_MIX, 6.0)]);
        let (_, _, shallow) = render_curve(&plugin, n);
        assert!(shallow[at].abs_diff(on_test_scale(10f32.powf(-6.0 / 20.0))) < 100);
    }

    /// While observed, a Mix or shape move in `process` asks for
    /// `on_main_thread` once, however many blocks move it, and a param
    /// that doesn't shape the curve asks nothing; `on_main_thread` then
    /// tells the host `changed`, once, never off the main thread.
    /// Unobserved, nothing is asked or told.
    #[test]
    fn a_shape_or_mix_edit_fires_changed_on_the_main_thread() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let curve_ext = ext(&plugin);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let input = vec![0.0f32; 64];
        let callbacks = || plugin.callback_requests();
        let level = shape_param_id(1, ShapeField::Level);

        unsafe { (curve_ext.set_observed)(plugin.ptr(), true) };
        let before = callbacks();
        let mut block = |events: &[ClapEventParamValue]| {
            plugin.process_params(Some((&input, &input)), &mut l, &mut r, events);
        };
        block(&[param_event(0, PARAM_SENSITIVITY, -10.0)]);
        assert_eq!(callbacks(), before, "Sensitivity doesn't shape the curve");
        block(&[param_event(0, PARAM_MIX, 20.0)]);
        block(&[param_event(3, level, 40.0)]);
        assert_eq!(callbacks(), before + 1, "asked once for two moves");
        plugin.on_main_thread();
        assert_eq!(
            plugin.curve_changed(),
            (1, 0),
            "told once, on the main thread"
        );
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0), "told once");

        unsafe { (curve_ext.set_observed)(plugin.ptr(), false) };
        let mut block = |events: &[ClapEventParamValue]| {
            plugin.process_params(Some((&input, &input)), &mut l, &mut r, events);
        };
        block(&[param_event(0, PARAM_MIX, 25.0)]);
        plugin.on_main_thread();
        assert_eq!(callbacks(), before + 1, "unobserved: nothing asked");
        assert_eq!(plugin.curve_changed(), (1, 0), "unobserved: nothing told");
    }

    /// A bypassed slot gets its changes through `params.flush`, and a
    /// preset through a state load, with no `process` after: each fires
    /// `changed` too, and the new curve renders. An empty flush (a save's
    /// forced one) or one of other params marks nothing.
    #[test]
    fn a_flush_or_a_state_load_fires_changed_without_process() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };
        let (_, _, before) = render_curve(&plugin, 64);
        let saved = plugin.save().expect("saves");

        plugin.flush_values(&[]);
        plugin.flush_values(&[(PARAM_RETRIGGER_GUARD, 80.0)]);
        assert_eq!(plugin.callback_requests(), 0, "nothing that shapes it");
        plugin.flush_values(&[(PARAM_MIX, 35.0)]);
        assert_eq!(plugin.callback_requests(), 1);
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0));
        let (_, _, after) = render_curve(&plugin, 64);
        assert_ne!(before, after, "the flushed Mix is in the curve");

        assert!(plugin.load(&saved));
        assert_eq!(plugin.callback_requests(), 2);
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (2, 0));
        assert_eq!(
            render_curve(&plugin, 64).2,
            before,
            "the loaded state's curve"
        );
    }

    /// The axis names, and a buffer too small for them refused.
    #[test]
    fn axis_names_are_cycle_and_gain() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let mut x = [1 as c_char; 8];
        let mut y = [1 as c_char; 8];
        let get = |x: &mut [c_char], y: &mut [c_char], cap| unsafe {
            (ext(&plugin).get_axis_name)(plugin.ptr(), 0, x.as_mut_ptr(), y.as_mut_ptr(), cap)
        };
        assert!(get(&mut x, &mut y, 8));
        assert_eq!(unsafe { CStr::from_ptr(x.as_ptr()) }, c"Cycle");
        assert_eq!(unsafe { CStr::from_ptr(y.as_ptr()) }, c"Gain");
        assert!(!get(&mut x, &mut y, 5));
    }
}
