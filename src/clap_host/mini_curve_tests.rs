//! `clap.mini-curve-display/3`, host side, proven with `fake_plugin`.

use super::*;
use crate::clap_host::fake_plugin::{fake_curve_value, FakeFactory, FakeState};
use crate::plugin_gui::NativeGui;

/// A fake offering `count` curves, loaded as an effect, and its readouts.
fn load(
    state: &Arc<FakeState>,
    count: u32,
) -> (Box<dyn Effect>, Arc<crate::plugin_readouts::PluginReadouts>) {
    state.curve_count.store(count, Ordering::Relaxed);
    state
        .answers
        .lock_ignore_poison()
        .push(c"clap.mini-curve-display/3");
    let core = FakeFactory::new(state.clone()).load("Fake").expect("loads");
    let readouts = core.host_data.readouts.clone();
    let (effect, _) = unsafe { effect::effect_from_core(core, 64) };
    (effect, readouts)
}

fn main_half(effect: &mut Box<dyn Effect>) -> &mut ClapMainThread {
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .main_thread_mut()
        .expect("main-thread half")
}

fn renders(state: &FakeState) -> usize {
    state.curve_renders.load(Ordering::Relaxed)
}

fn observed_calls(state: &FakeState) -> Vec<bool> {
    std::mem::take(&mut *state.set_observed_calls.lock_ignore_poison())
}

/// The strip asks in pass 10: the plugin is observed, renders once into
/// 150 values, and the host reads back exactly what it wrote. Asked again
/// in the same pass or the next, a static curve isn't rendered again. The
/// per-frame service keeps it observed while a strip drew it last pass,
/// and unobserves it once none did; drawn again, it is observed and
/// rendered afresh. `render` never runs unobserved.
#[test]
fn a_drawn_curve_is_observed_rendered_once_and_retired_when_not_drawn() {
    let state = Arc::new(FakeState::default());
    let (mut effect, _) = load(&state, 1);
    let main = main_half(&mut effect);
    assert!(main.offers_mini_curve());
    assert!(observed_calls(&state).is_empty(), "not observed at load");
    let now = Instant::now();

    let view = main.mini_curve(10, 150, now).expect("a curve");
    let curves: Vec<(i32, Vec<u16>)> = view.curves().map(|(k, v)| (k, v.to_vec())).collect();
    assert_eq!(curves.len(), 1);
    assert_eq!(
        curves[0].0,
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE
    );
    let expected: Vec<u16> = (0..150).map(|j| fake_curve_value(0, j, 150)).collect();
    assert_eq!(curves[0].1, expected);
    assert_eq!(state.curve_width_seen.load(Ordering::Relaxed), 150);
    assert_eq!(observed_calls(&state), [true]);
    assert_eq!(renders(&state), 1);

    main.mini_curve(10, 150, now);
    main.mini_curve(11, 150, now);
    assert_eq!(renders(&state), 1, "static and unchanged");

    main.retire_unseen_mini_curve(12);
    assert!(observed_calls(&state).is_empty(), "drawn in pass 11");
    main.retire_unseen_mini_curve(13);
    assert_eq!(observed_calls(&state), [false], "not drawn in pass 12");
    main.retire_unseen_mini_curve(14);
    assert!(observed_calls(&state).is_empty(), "told once");

    main.mini_curve(20, 150, now);
    assert_eq!(observed_calls(&state), [true]);
    assert_eq!(
        renders(&state),
        2,
        "observing again invalidates the content"
    );
    assert_eq!(state.renders_while_unobserved.load(Ordering::Relaxed), 0);
}

/// The plugin's `changed` (a static curve) is an attention bit; once
/// serviced, the next draw renders again, once, however often the plugin
/// said so. A `changed` off the main thread is refused.
#[test]
fn changed_renders_again_once() {
    let state = Arc::new(FakeState::default());
    let (mut effect, readouts) = load(&state, 1);
    let main = main_half(&mut effect);
    let now = Instant::now();
    main.mini_curve(1, 150, now);
    assert_eq!(renders(&state), 1);

    state.curve_changed();
    state.curve_changed();
    let bits = readouts.take_attention();
    assert_eq!(bits, crate::plugin_readouts::ATTENTION_CURVE);
    main.service_attention(bits);
    main.mini_curve(2, 150, now);
    main.mini_curve(2, 150, now);
    main.mini_curve(3, 150, now);
    assert_eq!(renders(&state), 2, "one render for the change");

    let off_main = state.clone();
    std::thread::spawn(move || off_main.curve_changed())
        .join()
        .unwrap();
    assert_eq!(readouts.take_attention(), 0, "refused off the main thread");
}

/// A dynamic curve is re-rendered on a clock, at most 30 times a second,
/// even drawn at 240 frames a second, and never twice in one pass.
#[test]
fn a_dynamic_curve_is_rendered_at_most_30_times_a_second() {
    let state = Arc::new(FakeState::default());
    let (mut effect, _) = load(&state, 1);
    state.set_curve_dynamic(true);
    let main = main_half(&mut effect);
    let start = Instant::now();
    for frame in 0..240u64 {
        let now = start + Duration::from_secs_f64(frame as f64 / 240.0);
        let view = main.mini_curve(frame, 150, now).expect("a curve");
        assert!(view.dynamic());
        main.mini_curve(frame, 150, now);
    }
    let count = renders(&state);
    assert!((28..=31).contains(&count), "{count} renders in one second");

    state.set_curve_dynamic(false);
    let before = renders(&state);
    for frame in 240..480u64 {
        let now = start + Duration::from_secs_f64(frame as f64 / 240.0);
        main.mini_curve(frame, 150, now);
    }
    assert_eq!(renders(&state), before, "static again");
}

/// A plugin claiming `u32::MAX` curves and scribbling over the structs it
/// is handed (an unknown kind, a null `values`, a huge `values_count`, a
/// rendered count of `u32::MAX`) gets four buffers; the host draws four
/// curves of the strip's width, read from its own buffers, as unspecified.
/// A width beyond `MAX_VALUES` is clamped.
#[test]
fn what_the_plugin_writes_back_is_not_trusted() {
    let state = Arc::new(FakeState::default());
    let (mut effect, _) = load(&state, u32::MAX);
    state.curve_garbage.store(true, Ordering::Relaxed);
    let main = main_half(&mut effect);
    assert!(main.offers_mini_curve());
    let view = main.mini_curve(1, 64, Instant::now()).expect("a curve");
    let curves: Vec<(i32, Vec<u16>)> = view.curves().map(|(k, v)| (k, v.to_vec())).collect();
    assert_eq!(curves.len(), mini_curve::MAX_CURVES);
    for (i, (kind, values)) in curves.iter().enumerate() {
        assert_eq!(*kind, CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED);
        let expected: Vec<u16> = (0..64).map(|j| fake_curve_value(i, j, 64)).collect();
        assert_eq!(values, &expected, "curve {i} from our own buffer");
    }

    main.mini_curve(2, 1_000_000, Instant::now());
    assert_eq!(state.curve_width_seen.load(Ordering::Relaxed), 4096);
}

/// A plugin with the extension but no curve, and one without the
/// extension, offer nothing, so their slots stay as they are.
#[test]
fn no_curve_offers_nothing() {
    let state = Arc::new(FakeState::default());
    let (mut effect, _) = load(&state, 0);
    assert!(!main_half(&mut effect).offers_mini_curve());

    let state = Arc::new(FakeState::default());
    let core = FakeFactory::new(state.clone()).load("Fake").expect("loads");
    let (mut effect, _) = unsafe { effect::effect_from_core(core, 64) };
    let main = main_half(&mut effect);
    assert!(!main.offers_mini_curve());
    assert!(main.mini_curve(1, 150, Instant::now()).is_none());
}

/// `get_hints` answers this host's ranges for the kinds it has ranges
/// for (a gain response: 20 Hz to 20 kHz, ±18 dB) and refuses the rest.
#[test]
fn get_hints_answers_the_host_ranges_per_kind() {
    let state = Arc::new(FakeState::default());
    let (_effect, _) = load(&state, 1);
    let ext = state.host_mini_curve();
    let mut hints = ClapMiniCurveDisplayCurveHints::default();
    let ask = |kind: i32, hints: &mut ClapMiniCurveDisplayCurveHints| unsafe {
        (ext.get_hints)(state.host(), kind as u32, hints)
    };
    assert!(ask(
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
        &mut hints
    ));
    assert_eq!(
        hints,
        ClapMiniCurveDisplayCurveHints {
            x_min: 20.0,
            x_max: 20_000.0,
            y_min: -18.0,
            y_max: 18.0
        }
    );
    for kind in [
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE,
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE,
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION,
    ] {
        assert!(ask(kind, &mut hints), "kind {kind}");
    }
    assert!(ask(
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES,
        &mut hints
    ));
    assert_eq!(
        hints,
        ClapMiniCurveDisplayCurveHints {
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 1.0
        },
        "one window across, linear gain up"
    );
    for kind in [CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED, 77, -1] {
        assert!(!ask(kind, &mut hints), "kind {kind}");
    }
    assert!(!unsafe {
        (ext.get_hints)(
            state.host(),
            CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE as u32,
            std::ptr::null_mut(),
        )
    });
}
