//! `clap.mini-curve-display/3`: the Compressor's static transfer curve
//! (output dB over input dB) as one curve for the host to draw small
//! (Slimphonic's effect slot). Rendered on the main thread from the
//! Threshold, Amount and Knee atomics with `transfer_curve`, the curve
//! `process` compresses with. No makeup: the level-matched makeup moves
//! with the program, and the curve's job is to show the shape.
//!
//! x is the input level in dB, y the output level in dB, both on the
//! host's ranges for a transfer curve (Slimphonic's: -60..0 dB each, so
//! 1:1 is the diagonal and the bend reads where it sits); a host that
//! doesn't answer gets the same ranges. A Threshold, Amount or Knee edit
//! (in `process`, a `params.flush` or a state load) is told to the host
//! as `changed` from `on_main_thread`, through `clap_plugin_support::
//! MiniCurveHost`, as the Parametric EQ and the Wummsgeber do.

use super::*;
use clap_plugin_support::curve_value;

/// The axis ranges used when the host doesn't answer `get_hints`: the
/// panel graph's -60..0 dB on both axes.
const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
    x_min: -60.0,
    x_max: 0.0,
    y_min: -60.0,
    y_max: 0.0,
};

/// Whether param `id` changes the curve.
pub(crate) fn moves_curve(id: u32) -> bool {
    matches!(id, PARAM_THRESHOLD | PARAM_AMOUNT | PARAM_KNEE)
}

/// `init`: looks up the host's extension and says the curve is static.
/// Main thread.
///
/// # Safety
/// `plugin` is a live Compressor instance.
pub(crate) unsafe fn init(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .init(Plugin::host_of(plugin));
}

/// A curve param moved (any thread): `MiniCurveHost::note_changed`.
/// Wait-free.
///
/// # Safety
/// `plugin` is a live Compressor instance.
pub(crate) unsafe fn note_changed(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .note_changed(Plugin::host_of(plugin));
}

/// `on_main_thread`: tells the host the curve changed, if it did and the
/// host is looking.
///
/// # Safety
/// `plugin` is a live Compressor instance; main thread.
pub(crate) unsafe fn on_main_thread(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .on_main_thread(Plugin::host_of(plugin));
}

/// The input level value `i` of `n` stands for: its pixel's centre on a
/// linear dB axis from `hints.x_min` to `hints.x_max`.
pub(crate) fn curve_input_db(hints: &ClapMiniCurveDisplayCurveHints, i: usize, n: usize) -> f32 {
    let t = (i as f64 + 0.5) / n.max(1) as f64;
    (hints.x_min + t * (hints.x_max - hints.x_min)) as f32
}

/// The output level (dB) for `input_db`, from the params' atomics.
pub(crate) fn output_db(shared: &Shared, input_db: f32) -> f32 {
    let param = |id: u32| shared.params[id as usize].get();
    let curve = transfer_curve(
        param(PARAM_THRESHOLD),
        param(PARAM_AMOUNT),
        param(PARAM_KNEE),
    );
    input_db + curve.gain_db(input_db)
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
            CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE,
            DEFAULT_HINTS,
            |asked| asked.x_max > asked.x_min && asked.y_max > asked.y_min,
        );
        let n = curve.values_count as usize;
        let values = std::slice::from_raw_parts_mut(curve.values, n);
        for (i, value) in values.iter_mut().enumerate() {
            *value = curve_value(&hints, output_db(shared, curve_input_db(&hints, i, n)));
        }
        curve.curve_kind = CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE;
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
        if curve_index != 0 || x_name.is_null() || y_name.is_null() || name_capacity < 7 {
            return false;
        }
        let capacity = name_capacity as usize;
        write_c_string(std::slice::from_raw_parts_mut(x_name, capacity), "In dB");
        write_c_string(std::slice::from_raw_parts_mut(y_name, capacity), "Out dB");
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
    use clap_test_host::{param_event, TestPlugin};

    fn ext(plugin: &TestPlugin) -> &ClapPluginMiniCurveDisplay {
        unsafe { plugin.extension(CLAP_EXT_MINI_CURVE_DISPLAY) }
            .expect("the Compressor offers a curve")
    }

    /// Renders curve 0 into `n` values, with a second buffer offered (the
    /// Compressor fills one).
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

    /// A value back in dB on the -60..0 scale (the test host answers no
    /// hints for a transfer curve, so the plugin's own ranges apply).
    fn value_db(value: u16) -> f32 {
        -60.0 + (f32::from(value) - 1.0) / 65533.0 * 60.0
    }

    /// One static transfer curve. With Threshold -30, Amount 75 and Knee
    /// 6, every value is `GainComputer`'s output at its pixel's input
    /// level, within 0.1 dB, on -60..0 dB: 1:1 below the knee, bent
    /// under the diagonal above it.
    #[test]
    fn the_curve_is_the_gain_computers_transfer_curve() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(unsafe { (ext(&plugin).get_curve_count)(plugin.ptr()) }, 1);
        assert_eq!(plugin.curve_dynamic(), Some(false), "static, said at init");
        plugin.flush_values(&[
            (PARAM_THRESHOLD, -30.0),
            (PARAM_AMOUNT, 75.0),
            (PARAM_KNEE, 6.0),
        ]);
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };

        let n = 240;
        let (rendered, kind, curve) = render_curve(&plugin, n);
        assert_eq!(rendered, 1);
        assert_eq!(kind, CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE);
        let computer = GainComputer::new(GainMode::Compress, -30.0, amount_to_ratio(0.75), 6.0);
        for (i, &value) in curve.iter().enumerate() {
            let x = curve_input_db(&DEFAULT_HINTS, i, n);
            let want = x + computer.gain_db(x);
            let got = value_db(value);
            assert!(
                (got - want).abs() < 0.1,
                "value {i} at {x} dB: {got} vs {want}"
            );
        }
        let at = |db: f32| value_db(curve[((db + 60.0) / 60.0 * n as f32) as usize]);
        assert!((at(-45.0) - -45.0).abs() < 0.2, "1:1 below the threshold");
        assert!(at(-5.0) < -15.0, "well under the diagonal at the top");
    }

    /// While observed, a Threshold, Amount or Knee move in `process` asks
    /// for `on_main_thread` once, however many blocks move it, and a param
    /// that doesn't shape the curve asks nothing; `on_main_thread` then
    /// tells the host `changed`, once, on the main thread. Unobserved,
    /// nothing is asked or told.
    #[test]
    fn a_curve_param_edit_fires_changed_on_the_main_thread() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let curve_ext = ext(&plugin);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let input = vec![0.0f32; 64];
        let callbacks = || plugin.callback_requests();

        unsafe { (curve_ext.set_observed)(plugin.ptr(), true) };
        let before = callbacks();
        let mut block = |events: &[ClapEventParamValue]| {
            plugin.process_params(Some((&input, &input)), &mut l, &mut r, events);
        };
        block(&[param_event(0, PARAM_ATTACK, 30.0)]);
        block(&[param_event(0, PARAM_BASS_FREQ, 200.0)]);
        assert_eq!(callbacks(), before, "Attack and Bass Freq don't shape it");
        block(&[param_event(0, PARAM_KNEE, 3.0)]);
        block(&[param_event(5, PARAM_THRESHOLD, -12.0)]);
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
        block(&[param_event(0, PARAM_AMOUNT, 90.0)]);
        plugin.on_main_thread();
        assert_eq!(callbacks(), before + 1, "unobserved: nothing asked");
        assert_eq!(plugin.curve_changed(), (1, 0), "unobserved: nothing told");
    }

    /// A bypassed slot gets its changes through `params.flush`, and a
    /// preset through a state load, with no `process` after: each fires
    /// `changed` too, and the new curve renders. A flush of other params
    /// marks nothing.
    #[test]
    fn a_flush_or_a_state_load_fires_changed_without_process() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };
        let (_, _, before) = render_curve(&plugin, 64);
        let saved = plugin.save().expect("saves");

        plugin.flush_values(&[]);
        plugin.flush_values(&[(PARAM_MIX, 50.0)]);
        assert_eq!(plugin.callback_requests(), 0, "nothing that shapes it");
        plugin.flush_values(&[(PARAM_AMOUNT, 100.0)]);
        assert_eq!(plugin.callback_requests(), 1);
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0));
        let (_, _, after) = render_curve(&plugin, 64);
        assert_ne!(before, after, "the flushed Amount is in the curve");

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
    fn axis_names_are_input_and_output_db() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let mut x = [1 as c_char; 8];
        let mut y = [1 as c_char; 8];
        let get = |x: &mut [c_char], y: &mut [c_char], cap| unsafe {
            (ext(&plugin).get_axis_name)(plugin.ptr(), 0, x.as_mut_ptr(), y.as_mut_ptr(), cap)
        };
        assert!(get(&mut x, &mut y, 8));
        assert_eq!(unsafe { CStr::from_ptr(x.as_ptr()) }, c"In dB");
        assert_eq!(unsafe { CStr::from_ptr(y.as_ptr()) }, c"Out dB");
        assert!(!get(&mut x, &mut y, 6));
    }
}
