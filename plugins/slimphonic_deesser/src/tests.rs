//! The De-esser through its C ABI (`clap_test_host`). The DSP is the crate's to test.

use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// Twenty-four tones from 5 to 10 kHz with scattered phases: an "s", about -15 dBFS.
fn an_s(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| {
            let t = n as f64 * std::f64::consts::TAU / 48_000.0;
            let sum: f64 = (0..24)
                .map(|i| (t * (5000.0 + i as f64 * 217.0) + (i * i) as f64).sin())
                .sum();
            (sum * 0.05) as f32
        })
        .collect()
}

/// `x` on both channels through `p` in blocks of 512, `values` set in every block; the left out.
fn render(p: &TestPlugin, x: &[f32], values: &[(u32, f64)]) -> Vec<f32> {
    let events: Vec<_> = values
        .iter()
        .map(|&(id, v)| TimedEvent::Param(0, id, v))
        .collect();
    let (mut out_l, mut out_r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for a in (0..x.len()).step_by(512) {
        let b = (a + 512).min(x.len());
        let (l, r) = (&mut out_l[a..b], &mut out_r[a..b]);
        p.process_events(Some((&x[a..b], &x[a..b])), l, r, &EventList::new(&events));
    }
    out_l
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

fn reduction_db(p: &TestPlugin) -> f32 {
    let meter = unsafe { p.extension::<ClapPluginDynamicsMeter>(CLAP_EXT_DYNAMICS_METER) }
        .expect("clap.dynamics.meter");
    let mut reading = ClapDynamicsMeter::default();
    assert!(unsafe { (meter.get)(p.ptr(), &mut reading) });
    assert_eq!(reading.input_level_db, f32::NEG_INFINITY, "not reported");
    reading.gain_reduction_db
}

mod shared_checks {
    use super::*;

    // Listen steps the output from the signal to what was removed: audible on noise.
    clap_test_host::standard_plugin_tests! {
        entry: &clap_entry, id: PLUGIN_ID, instrument: false,
        shared: Shared,
        step: (PARAM_LISTEN, 1.0),
    }
}

/// The ranges are pinned by the contract golden; here the defaults and the value texts.
#[test]
fn the_five_parameters_have_their_defaults_and_texts() {
    let p = plugin();
    // (id, value, its text, whether it is the default)
    let table = [
        (0, -20.0, "-20.0 dB", true),
        (1, 8.0, "8.0 dB", true),
        (2, 6000.0, "6000 Hz", true),
        (3, 0.0, "Split", true),
        (3, 1.0, "Wide", false),
        (4, 0.0, "Off", true),
        (4, 1.0, "On", false),
    ];
    for (id, value, text, default) in table {
        assert_eq!(Shared::value_to_text(id, value).unwrap(), text);
        assert!(
            !default || p.get_value(id) == Some(value),
            "default of {id}"
        );
    }
}

#[test]
fn an_s_is_turned_down_through_the_plugin() {
    let x = an_s(24_000);
    let out = render(&plugin(), &x, &[]);
    let (before, after) = (rms(&x[4800..]), rms(&out[4800..]));
    assert!(after < before * 0.708, "{before} -> {after}");
}

#[test]
fn the_meter_reports_the_deepest_reduction_as_a_negative() {
    let p = plugin();
    render(&p, &an_s(24_000), &[]);
    let reduced = reduction_db(&p);
    assert!((-8.5..-3.0).contains(&reduced), "{reduced}");
    render(&p, &[0.0; 24_000], &[]);
    assert_eq!(reduction_db(&p), 0.0);
}

/// Listen's output and the normal output add up to what Range 0 leaves: the crossover's sum.
#[test]
fn listen_outputs_what_was_removed() {
    let x = an_s(12_000);
    let heard = render(&plugin(), &x, &[(PARAM_LISTEN, 1.0)]);
    let rest = render(&plugin(), &x, &[]);
    let whole = render(&plugin(), &x, &[(PARAM_RANGE, 0.0)]);
    assert!(rms(&heard[4800..]) > 0.01, "something was removed");
    let worst = (0..x.len())
        .map(|i| (heard[i] + rest[i] - whole[i]).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-4, "{worst}");
}

#[test]
fn state_round_trips() {
    let saved = [(PARAM_THRESHOLD, -31.0), (PARAM_FREQUENCY, 9500.0)];
    let from = plugin();
    render(&from, &[0.0; 512], &saved);
    let to = plugin();
    assert!(to.load(&from.save().expect("a state")));
    for (id, value) in saved {
        assert_eq!(to.get_value(id), Some(value), "param {id}");
    }
}
