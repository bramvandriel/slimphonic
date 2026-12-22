//! `clap.mini-curve-display/3`: the EQ's total gain response (dB over log
//! Hz) as one static curve, for the host to draw small (Slimphonic's
//! effect slot). Rendered on the main thread from the band atomics with
//! `biquad::eq_curve_db`, the function the host's EQ panel draws its
//! curve with, plus the Output Gain and Mid Gain (a Side band is left out:
//! it is what a mono listener does not hear). When a band or the Output Gain moves
//! (in `process`, a `params.flush` or a state load), the curve is marked dirty and the host asked for
//! `on_main_thread` (`request_callback`, once until served), which tells
//! the host `changed` (`[main-thread]`), and only while it observes the
//! curve: observing again invalidates the curve anyway. That bookkeeping
//! is `clap_plugin_support::MiniCurveHost`, shared with the Wummsgeber.

use super::*;
use clap_plugin_support::{curve_value, MiniCurve, MiniCurveHost};

/// The axis ranges used when the host doesn't answer `get_hints`.
const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints = ClapMiniCurveDisplayCurveHints {
    x_min: 20.0,
    x_max: 20_000.0,
    y_min: -18.0,
    y_max: 18.0,
};

/// `init`: looks up the host's extension and says the curve is static.
/// Main thread.
///
/// # Safety
/// `plugin` is a live EQ instance.
pub(crate) unsafe fn init(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .init(Plugin::host_of(plugin));
}

/// When a band or the Output Gain moved (`process`, `params.flush`, a
/// state load; either thread): `MiniCurveHost::note_changed`.
///
/// # Safety
/// `plugin` is a live EQ instance.
pub(crate) unsafe fn note_moved(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .note_changed(Plugin::host_of(plugin));
}

/// `on_main_thread`: tells the host the curve changed, if it did and the
/// host is looking.
///
/// # Safety
/// `plugin` is a live EQ instance; main thread.
pub(crate) unsafe fn on_main_thread(plugin: *const ClapPlugin) {
    Plugin::shared_of(plugin)
        .curve
        .on_main_thread(Plugin::host_of(plugin));
}

/// Every band that isn't Off and doesn't filter the Side, from its atomics, as
/// the curve takes it: the curve is what a mono listener hears.
fn curve_bands(shared: &Shared) -> Vec<biquad::EqCurveBand> {
    shared
        .band_params
        .iter()
        .filter_map(|p| {
            if Channel::from_param_value(p.channel.get()) == Channel::Side {
                return None;
            }
            match BandType::from_param_value(p.band_type.get() as f64) {
                BandType::Off => None,
                BandType::Filter(kind) => Some(biquad::EqCurveBand {
                    params: biquad::FilterParams {
                        kind,
                        freq_hz: p.freq_hz.get(),
                        gain_db: p.gain_db.get(),
                        q: p.q.get(),
                    },
                    slope_stages: p
                        .slope_stages
                        .get()
                        .round()
                        .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32)
                        as usize,
                }),
            }
        })
        .collect()
}

/// The frequency value `i` of `n` stands for: its pixel's centre on a log
/// axis from `hints.x_min` to `hints.x_max`.
pub(crate) fn curve_freq(hints: &ClapMiniCurveDisplayCurveHints, i: usize, n: usize) -> f32 {
    let t = (i as f64 + 0.5) / n.max(1) as f64;
    let (lo, hi) = (hints.x_min.max(1.0), hints.x_max.max(1.0));
    (lo * (hi / lo).powf(t)) as f32
}

/// The total response (bands, Mid Gain and Output Gain) at each of `freqs`, in dB.
pub(crate) fn response_db(shared: &Shared, freqs: &[f32]) -> Vec<f32> {
    let mut db = vec![0.0; freqs.len()];
    let rate = shared.sample_rate.get();
    biquad::eq_curve_db(
        &curve_bands(shared),
        // A latency above 0 means the 2x path runs now or is held (the 1x path then delayed): the
        // hysteresis needs it, and the two differ only inside its 10 % window.
        shared.design_rate(rate, shared.latency.get() > 0),
        freqs,
        &mut db,
    );
    let gain = shared.output_gain_db.get() + shared.mid_gain_db.get();
    for value in &mut db {
        *value += gain;
    }
    db
}

/// The plugin's one curve, for `clap_plugin_support::mini_curve_ext`.
pub(crate) struct Curve;

impl MiniCurve for Curve {
    const KIND: i32 = CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE;
    const DEFAULT_HINTS: ClapMiniCurveDisplayCurveHints = DEFAULT_HINTS;
    const X_NAME: &'static str = "Hz";
    const Y_NAME: &'static str = "dB";

    fn usable(asked: &ClapMiniCurveDisplayCurveHints) -> bool {
        asked.x_min > 0.0 && asked.x_max > asked.x_min && asked.y_max > asked.y_min
    }

    unsafe fn host_of(plugin: *const ClapPlugin) -> (&'static MiniCurveHost, *const ClapHost) {
        (&Plugin::shared_of(plugin).curve, Plugin::host_of(plugin))
    }

    unsafe fn fill(
        plugin: *const ClapPlugin,
        hints: &ClapMiniCurveDisplayCurveHints,
        values: &mut [u16],
    ) {
        let n = values.len();
        let freqs: Vec<f32> = (0..n).map(|i| curve_freq(hints, i, n)).collect();
        let db = response_db(Plugin::shared_of(plugin), &freqs);
        for (value, &db) in values.iter_mut().zip(&db) {
            *value = curve_value(hints, db);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_test_host::{param_event, TestPlugin, TEST_CURVE_HINTS};

    fn ext(plugin: &TestPlugin) -> &ClapPluginMiniCurveDisplay {
        unsafe { plugin.extension(CLAP_EXT_MINI_CURVE_DISPLAY) }.expect("the EQ offers a curve")
    }

    /// Renders curve 0 into `n` values, with a second buffer offered (the
    /// EQ fills one).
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

    fn type_value(kind: FilterKind) -> f64 {
        BandType::Filter(kind).to_param_value()
    }

    /// One curve, declared static at `init`. With two bands on (a +6 dB
    /// bell at 1 kHz, a 24 dB/oct high pass at 80 Hz) and the Output Gain
    /// at -2 dB, every rendered value is `biquad::eq_curve_db` of exactly
    /// those bands plus the gain, at its pixel's frequency, on the host's
    /// axis ranges (the test host's are ±12 dB).
    #[test]
    fn the_curve_is_the_summed_band_response_on_the_hosts_axes() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(unsafe { (ext(&plugin).get_curve_count)(plugin.ptr()) }, 1);
        assert_eq!(plugin.curve_dynamic(), Some(false), "static, said at init");
        let mut values: Vec<(u32, f64)> = (0..BAND_COUNT)
            .map(|band| (band_param_id(band, SLOT_TYPE), 0.0))
            .collect();
        values.extend([
            (band_param_id(2, SLOT_TYPE), type_value(FilterKind::Peaking)),
            (band_param_id(2, SLOT_FREQ), 1_000.0),
            (band_param_id(2, SLOT_GAIN), 6.0),
            (band_param_id(2, SLOT_Q), 1.4),
            (
                band_param_id(0, SLOT_TYPE),
                type_value(FilterKind::HighPass),
            ),
            (band_param_id(0, SLOT_FREQ), 80.0),
            (band_param_id(0, SLOT_Q), 0.9),
            (band_param_id(0, SLOT_SLOPE), 2.0),
            (PARAM_OUTPUT_GAIN, -2.0),
        ]);
        plugin.flush_values(&values);
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };

        let n = 300;
        let (rendered, kind, curve) = render_curve(&plugin, n);
        assert_eq!(rendered, 1);
        assert_eq!(kind, CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE);
        let bands = [
            biquad::EqCurveBand {
                params: biquad::FilterParams {
                    kind: FilterKind::HighPass,
                    freq_hz: 80.0,
                    gain_db: 0.0,
                    q: 0.9,
                },
                slope_stages: 2,
            },
            biquad::EqCurveBand {
                params: biquad::FilterParams {
                    kind: FilterKind::Peaking,
                    freq_hz: 1_000.0,
                    gain_db: 6.0,
                    q: 1.4,
                },
                slope_stages: 1,
            },
        ];
        for i in [0, 37, 150, 211, n - 1] {
            let freq = curve_freq(&TEST_CURVE_HINTS, i, n);
            let mut db = [0.0];
            biquad::eq_curve_db(&bands, 48_000.0, &[freq], &mut db);
            let expected = curve_value(&TEST_CURVE_HINTS, db[0] - 2.0);
            assert_eq!(curve[i], expected, "value {i} at {freq} Hz");
        }
        // On ±12 dB, +4 dB (the bell less the gain) sits two thirds up.
        let at_1k = (0..n)
            .min_by_key(|&i| (curve_freq(&TEST_CURVE_HINTS, i, n) - 1_000.0).abs() as u32)
            .unwrap();
        let expected_4db = 1.0 + (16.0 / 24.0) * 65533.0;
        assert!((f64::from(curve[at_1k]) - expected_4db).abs() < 400.0);
        assert!(curve[0] < 1_000, "the high pass pulls 20 Hz to the floor");
    }

    /// A band dragged from 14 kHz down to 11.8 kHz (inside the hysteresis window, 11.4 to
    /// 12.6 kHz at 48 kHz) still sounds from the 2x path, so the curve is drawn at 2x.
    #[test]
    fn a_band_dragged_into_the_hysteresis_window_is_still_drawn_at_2x() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let bell = |freq| {
            [
                (band_param_id(2, SLOT_TYPE), type_value(FilterKind::Peaking)),
                (band_param_id(2, SLOT_FREQ), freq),
                (band_param_id(2, SLOT_GAIN), 8.0),
                (band_param_id(2, SLOT_Q), 2.0),
            ]
        };
        let mut values: Vec<(u32, f64)> = (0..BAND_COUNT)
            .map(|band| (band_param_id(band, SLOT_TYPE), 0.0))
            .collect();
        values.extend(bell(14_000.0));
        plugin.flush_values(&values);
        let silence = vec![0.0f32; 256];
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(Some((&silence, &silence)), &mut l, &mut r, &[]);
        plugin.flush_values(&bell(11_800.0));
        let n = 200;
        let (_, _, curve) = render_curve(&plugin, n);
        let bands = [biquad::EqCurveBand {
            params: biquad::FilterParams {
                kind: FilterKind::Peaking,
                freq_hz: 11_800.0,
                gain_db: 8.0,
                q: 2.0,
            },
            slope_stages: 1,
        }];
        for i in (0..n).step_by(7) {
            let freq = curve_freq(&TEST_CURVE_HINTS, i, n);
            let mut db = [0.0];
            biquad::eq_curve_db(&bands, 96_000.0, &[freq], &mut db);
            assert_eq!(curve[i], curve_value(&TEST_CURVE_HINTS, db[0]), "{freq} Hz");
        }
    }

    /// What a mono listener hears: the Stereo and Mid bands and Mid Gain; a
    /// Side band is left out.
    #[test]
    fn the_mini_curve_shows_stereo_and_mid_bands_and_mid_gain() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let bell = |band, freq, gain, channel| {
            [
                (
                    band_param_id(band, SLOT_TYPE),
                    type_value(FilterKind::Peaking),
                ),
                (band_param_id(band, SLOT_FREQ), freq),
                (band_param_id(band, SLOT_GAIN), gain),
                (band_param_id(band, SLOT_Q), 1.0),
                (band_param_id(band, SLOT_CHANNEL), channel),
            ]
        };
        let mut values: Vec<(u32, f64)> = (0..BAND_COUNT)
            .map(|band| (band_param_id(band, SLOT_TYPE), 0.0))
            .collect();
        values.extend(bell(1, 300.0, 6.0, 0.0));
        values.extend(bell(2, 1_000.0, -5.0, 1.0));
        values.extend(bell(3, 3_000.0, 9.0, 2.0));
        values.push((PARAM_MID_GAIN, 3.0));
        values.push((PARAM_SIDE_GAIN, -12.0));
        plugin.flush_values(&values);
        let n = 200;
        let (_, _, curve) = render_curve(&plugin, n);
        let band = |freq_hz, gain_db| biquad::EqCurveBand {
            params: biquad::FilterParams {
                kind: FilterKind::Peaking,
                freq_hz,
                gain_db,
                q: 1.0,
            },
            slope_stages: 1,
        };
        let bands = [band(300.0, 6.0), band(1_000.0, -5.0)];
        for i in (0..n).step_by(13) {
            let freq = curve_freq(&TEST_CURVE_HINTS, i, n);
            let mut db = [0.0];
            biquad::eq_curve_db(&bands, 48_000.0, &[freq], &mut db);
            let expected = curve_value(&TEST_CURVE_HINTS, db[0] + 3.0);
            assert_eq!(curve[i], expected, "value {i} at {freq} Hz");
        }
    }

    /// While observed, a band moving in `process` asks for
    /// `on_main_thread` once, however many blocks move it, and
    /// `on_main_thread` then tells the host `changed`, once, on the main
    /// thread. Unobserved, nothing is asked or told.
    #[test]
    fn a_band_change_fires_changed_on_the_main_thread() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let curve_ext = ext(&plugin);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let input = vec![0.0f32; 64];
        let gain_move = |value| [param_event(0, band_param_id(3, SLOT_GAIN), value)];
        let callbacks = || plugin.callback_requests();

        unsafe { (curve_ext.set_observed)(plugin.ptr(), true) };
        let before = callbacks();
        // Warm-up: the first block may set the oversampling paths up.
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &[]);
        let allocs = alloc_counter::thread_alloc_count();
        let frees = alloc_counter::thread_free_count();
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &gain_move(3.0));
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &gain_move(4.0));
        assert_eq!(
            (
                alloc_counter::thread_alloc_count() - allocs,
                alloc_counter::thread_free_count() - frees
            ),
            (0, 0),
            "marking the curve allocates nothing"
        );
        assert_eq!(callbacks(), before + 1, "asked once for two moves");
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &[]);
        assert_eq!(callbacks(), before + 1, "a quiet block asks nothing");
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0));
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0), "told once");

        unsafe { (curve_ext.set_observed)(plugin.ptr(), false) };
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &gain_move(5.0));
        plugin.on_main_thread();
        assert_eq!(callbacks(), before + 1, "unobserved: nothing asked");
        assert_eq!(plugin.curve_changed(), (1, 0), "unobserved: nothing told");
    }

    /// A bypassed slot gets its changes through `params.flush`, and a
    /// preset through a state load, with no `process` after: each marks
    /// the curve too, so the host is told `changed` and redraws the new
    /// response. An empty flush (a save's forced one) marks nothing.
    #[test]
    fn a_flush_or_a_state_load_fires_changed_without_process() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        unsafe { (ext(&plugin).set_observed)(plugin.ptr(), true) };
        let (_, _, before) = render_curve(&plugin, 64);
        let saved = plugin.save().expect("saves");

        plugin.flush_values(&[]);
        assert_eq!(plugin.callback_requests(), 0, "an empty flush");
        plugin.flush_values(&[(band_param_id(3, SLOT_GAIN), 9.0)]);
        assert_eq!(plugin.callback_requests(), 1);
        plugin.on_main_thread();
        assert_eq!(plugin.curve_changed(), (1, 0));
        let (_, _, after) = render_curve(&plugin, 64);
        assert_ne!(before, after, "the flushed band is in the curve");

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
    fn axis_names_are_hz_and_db() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let mut x = [1 as c_char; 8];
        let mut y = [1 as c_char; 8];
        let get = |x: &mut [c_char], y: &mut [c_char], cap| unsafe {
            (ext(&plugin).get_axis_name)(plugin.ptr(), 0, x.as_mut_ptr(), y.as_mut_ptr(), cap)
        };
        assert!(get(&mut x, &mut y, 8));
        assert_eq!(unsafe { CStr::from_ptr(x.as_ptr()) }, c"Hz");
        assert_eq!(unsafe { CStr::from_ptr(y.as_ptr()) }, c"dB");
        assert!(!get(&mut x, &mut y, 2));
    }
}
