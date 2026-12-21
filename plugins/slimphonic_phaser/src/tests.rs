//! The Phaser through its C ABI (`clap_test_host`). The DSP is the crate's to test.

use super::*;
use clap_test_host::{
    assert_param_step_lands_on_its_frame_in_noise, EventList, TestPlugin, TimedEvent,
};
use xorshift::XorShift64Star;

const SR: f64 = 48_000.0;

fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn noise(seed: u64, frames: usize) -> Vec<f32> {
    let mut rng = XorShift64Star::new(seed);
    (0..frames)
        .map(|_| rng.next_bipolar() as f32 * 0.5)
        .collect()
}

fn at_start(values: &[(u32, f64)]) -> Vec<TimedEvent> {
    values
        .iter()
        .map(|&(id, v)| TimedEvent::Param(0, id, v))
        .collect()
}

/// `x` on both channels through `p` in blocks cut every `block` frames; `before` runs ahead of
/// each block with its first frame. Returns the left channel.
fn render_with(
    p: &TestPlugin,
    x: &[f32],
    events: &[TimedEvent],
    block: usize,
    mut before: impl FnMut(&TestPlugin, usize),
) -> Vec<f32> {
    let (mut out_l, mut out_r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for a in (0..x.len()).step_by(block) {
        let b = (a + block).min(x.len());
        let mine: Vec<TimedEvent> = events
            .iter()
            .filter(|e| (a..b).contains(&(e.frame() as usize)))
            .map(|e| e.at(e.frame() - a as u32))
            .collect();
        before(p, a);
        p.process_events(
            Some((&x[a..b], &x[a..b])),
            &mut out_l[a..b],
            &mut out_r[a..b],
            &EventList::new(&mine),
        );
    }
    out_l
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

mod shared_checks {
    use super::*;

    clap_test_host::standard_plugin_tests! {
        entry: &clap_entry, id: PLUGIN_ID, instrument: false,
        shared: Shared,
        tempo: 100.0,
    }

    /// A step of each of these lands on its own frame, audible on noise.
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        for (id, value) in [
            (PARAM_CENTRE, 3000.0),
            (PARAM_FEEDBACK, -60.0),
            (PARAM_MIX, 50.0),
        ] {
            assert_param_step_lands_on_its_frame_in_noise(&clap_entry, PLUGIN_ID, id, value);
        }
    }
}

/// Export's render mode changes nothing: nothing is oversampled.
#[test]
fn offline_render_equals_realtime() {
    let x = noise(7, 12_000);
    let events = at_start(&[(PARAM_FEEDBACK, -70.0), (PARAM_DEPTH, 100.0)]);
    let realtime = render_with(&plugin(), &x, &events, 500, |_, _| {});

    let p = plugin();
    let render = unsafe { p.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
    assert!(unsafe { (render.set)(p.ptr(), CLAP_RENDER_OFFLINE) });
    assert_eq!(p.restart_requests(), 0, "nothing to rebuild");
    let ptr = p.ptr();
    unsafe {
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, SR, 1, 8192));
        assert!(((*ptr).start_processing)(ptr));
    }
    assert!(render_with(&p, &x, &events, 500, |_, _| {}) == realtime);
    assert_eq!(p.latency(), None, "no latency extension");
}

/// Synced, the sweep's phase is the song's: one cycle of the same envelope takes twice as long at
/// half the tempo, and a start half a bar in shifts it by half. A sine's level through the
/// phaser is a function of the sweep's position, so each run's level per twentieth of its cycle
/// is the other's.
#[test]
fn sync_locks_to_the_song() {
    let envelope = |tempo: f64, start_beat: f64| {
        let cycle = (SR * 4.0 * 60.0 / tempo) as usize;
        let x: Vec<f32> = (0..cycle)
            .map(|i| 0.5 * (std::f64::consts::TAU * 1000.0 * i as f64 / SR).sin() as f32)
            .collect();
        let events = at_start(&[
            (PARAM_SYNC, 1.0),
            (PARAM_FEEDBACK, 0.0),
            (PARAM_DEPTH, 100.0),
        ]);
        let song = |p: &TestPlugin, frame: usize| {
            p.set_transport(start_beat + frame as f64 * tempo / (60.0 * SR), tempo, 0.0)
        };
        let out = render_with(&plugin(), &x, &events, 512, song);
        out.chunks(cycle / 20)
            .map(|w| (w.iter().map(|s| s * s).sum::<f32>() / w.len() as f32).sqrt())
            .collect::<Vec<_>>()
    };
    let (fast, slow) = (envelope(120.0, 0.0), envelope(60.0, 0.0));
    let spread =
        fast.iter().cloned().fold(0.0, f32::max) - fast.iter().cloned().fold(1.0, f32::min);
    assert!(spread > 0.1, "the sweep is heard: {spread}");
    assert!(max_diff(&fast, &slow) < 0.05, "{fast:?} {slow:?}");
    let mut shifted = envelope(120.0, 2.0);
    shifted.rotate_left(10);
    assert!(max_diff(&fast, &shifted) < 0.05, "{fast:?} {shifted:?}");
}

/// After an impulse nothing is heard above -120 dBFS once the reported tail has passed, and at
/// 12 stages, +90 % and the lowest sweep the tail is the crate's figure and the padding.
#[test]
fn the_reported_tail_covers_the_ring_out() {
    let p = plugin();
    let mut x = vec![0.0f32; 4 * SR as usize];
    x[0] = 1.0;
    let values = [
        (PARAM_CENTRE, 50.0),
        (PARAM_DEPTH, 100.0),
        (PARAM_STAGES, 5.0),
        (PARAM_FEEDBACK, 90.0),
        (PARAM_MIX, 100.0),
    ];
    let out = render_with(&p, &x, &at_start(&values), 512, |_, _| {});
    let tail = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    let last = out
        .iter()
        .rposition(|s| s.abs() > clap_plugin_support::QUIET_PEAK)
        .expect("something is heard");
    assert!(last < tail as usize, "heard to {last}, tail {tail}");
    // Centre 50 Hz at Depth 100 sweeps down to the 30 Hz floor.
    let expected = (phaser::tail_seconds(12, 0.9, 30.0) as f64 + TAIL_MARGIN_S) * SR;
    assert!(
        (tail as f64 - expected).abs() <= 2.0,
        "{tail} against {expected}"
    );
    let ptr = p.ptr();
    unsafe {
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, SR, 1, 8192));
    }
    let again = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    assert_eq!(again, tail, "activation reports the loaded values' tail");
}

/// At -90 % Feedback with 12 stages parked at 50 Hz one pass takes about 12 / (pi 50 Hz) =
/// 76 ms, ten times the old figure: the ring-out stays inside the reported tail.
#[test]
fn the_tail_covers_a_slow_negative_loop() {
    let p = plugin();
    let mut x = vec![0.0f32; 14 * SR as usize];
    x[0] = 1.0;
    let values = [
        (PARAM_CENTRE, 50.0),
        (PARAM_DEPTH, 0.0),
        (PARAM_STAGES, 5.0),
        (PARAM_FEEDBACK, -90.0),
        (PARAM_MIX, 100.0),
    ];
    let out = render_with(&p, &x, &at_start(&values), 512, |_, _| {});
    let tail = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    let last = out
        .iter()
        .rposition(|s| s.abs() > clap_plugin_support::QUIET_PEAK)
        .expect("something is heard");
    assert!(last < tail as usize, "heard to {last}, tail {tail}");
}

/// Env moves the sweep's centre by up to two octaves, whichever way it points, so the lowest
/// frequency counted is the Centre two octaves down: Centre 400 Hz at Env +-100 reports the tail
/// of Centre 100 Hz at Env 0.
#[test]
fn the_tail_counts_the_env_reach_as_a_centre_two_octaves_lower() {
    let tail_at = |centre: f64, env: f64| {
        let p = plugin();
        let values = [
            (PARAM_CENTRE, centre),
            (PARAM_DEPTH, 0.0),
            (PARAM_STAGES, 5.0),
            (PARAM_FEEDBACK, 90.0),
            (PARAM_ENV, env),
        ];
        render_with(&p, &[0.0; 512], &at_start(&values), 512, |_, _| {});
        unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) }
    };
    let lower = tail_at(100.0, 0.0);
    assert_eq!(tail_at(400.0, 100.0), lower);
    assert_eq!(tail_at(400.0, -100.0), lower);
}

/// What a host's sleep skips (a silent stretch past the tail) leaves the same sound as never
/// sleeping: the sweep's phase moves on in one step, the states hold silence either way.
#[test]
fn output_after_a_slept_gap_equals_the_never_slept_render() {
    let (burst, gap) = (2000, 250_000);
    let (x, y) = (noise(13, burst), noise(14, burst));
    let steady = |offset: usize| {
        move |p: &TestPlugin, frame: usize| p.set_steady_time((offset + frame) as i64)
    };
    let events = at_start(&[(PARAM_RATE, 2.0)]);
    let whole = [x.clone(), vec![0.0; gap], y.clone()].concat();
    let never = render_with(&plugin(), &whole, &events, 512, steady(0));

    let p = plugin();
    render_with(&p, &x, &events, 512, steady(0));
    let slept = render_with(&p, &y, &[], 512, steady(burst + gap));
    let diff = max_diff(&slept, &never[burst + gap..]);
    assert!(diff < 1e-5, "{diff}");
    assert!(slept.iter().any(|s| s.abs() > 0.01));
}

/// `com.slimphonic.sweep` serves the left centre in Hz: with Depth 0 it is Centre.
#[test]
fn the_sweep_readout_is_the_left_centre_in_hz() {
    let p = plugin();
    let ext = unsafe { p.extension::<ClapPluginSweep>(CLAP_EXT_SWEEP) }.expect("offered");
    let events = at_start(&[(PARAM_CENTRE, 1000.0), (PARAM_DEPTH, 0.0)]);
    render_with(&p, &noise(21, 4800), &events, 512, |_, _| {});
    let hz = unsafe { (ext.get)(p.ptr()) };
    assert!((hz - 1000.0).abs() < 1.0, "{hz}");
}
