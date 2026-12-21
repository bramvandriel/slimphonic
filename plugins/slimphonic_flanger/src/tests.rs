//! The Flanger through its C ABI (`clap_test_host`).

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

/// Every parameter at its default, for a run that must not depend on what came before.
fn defaults() -> Vec<TimedEvent> {
    let all: Vec<_> = (0..PARAM_COUNT)
        .map(|id| (id, PARAM_SPECS[id as usize].default))
        .collect();
    at_start(&all)
}

/// `x` on both channels through `p` in blocks cut at `cuts`; `events` carry absolute frames.
/// `before` runs ahead of each block with its first frame. Returns the left channel.
fn render_with(
    p: &TestPlugin,
    x: &[f32],
    events: &[TimedEvent],
    cuts: &[usize],
    mut before: impl FnMut(&TestPlugin, usize),
) -> Vec<f32> {
    let mut bounds = vec![0];
    bounds.extend(cuts.iter().copied().filter(|&c| c > 0 && c < x.len()));
    bounds.push(x.len());
    let (mut out_l, mut out_r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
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

fn render(p: &TestPlugin, x: &[f32], events: &[TimedEvent], cuts: &[usize]) -> Vec<f32> {
    render_with(p, x, events, cuts, |_, _| {})
}

fn every(block: usize, frames: usize) -> Vec<usize> {
    (1..frames / block).map(|i| i * block).collect()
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
            (PARAM_DELAY, 9.0),
            (PARAM_FEEDBACK, -60.0),
            (PARAM_MIX, 50.0),
        ] {
            assert_param_step_lands_on_its_frame_in_noise(&clap_entry, PLUGIN_ID, id, value);
        }
    }
}

#[test]
fn the_descriptor_and_the_twelve_parameters_are_as_specified() {
    assert_eq!(PLUGIN_INFO.name, c"Slim Flanger");
    for feature in [c"audio-effect", c"flanger", c"stereo"] {
        assert!(PLUGIN_INFO.features.contains(&feature));
    }
    // The names, ranges and flags are pinned by the contract golden; here the default and its text.
    let table = [
        (2.0, "2.00 ms"),
        (60.0, "60%"),
        (0.25, "0.25 Hz"),
        (0.0, "Off"),
        (2.0, "1 bar"),
        (50.0, "+50%"),
        (100.0, "100 Hz"),
        (50.0, "50%"),
        (100.0, "100%"),
        (0.0, "+0%"),
        (250.0, "250 ms"),
        (0.0, "Clean"),
    ];
    assert_eq!(table.len(), PARAM_COUNT as usize);
    for (id, (default, text)) in table.into_iter().enumerate() {
        assert_eq!(PARAM_SPECS[id].default, default);
        assert_eq!(
            Shared::value_to_text(id as u32, default).as_deref(),
            Some(text),
            "{}",
            PARAM_SPECS[id].name
        );
    }
    let low_cut = |v| Shared::value_to_text(PARAM_LOW_CUT, v).unwrap();
    assert_eq!(
        (low_cut(19.0).as_str(), low_cut(19.9).as_str()),
        ("Off", "Off")
    );
    assert_eq!(Shared::text_to_value(PARAM_LOW_CUT, "off"), Some(19.0));
}

/// Every parameter, set away from its default, comes back from `clap.state` in a fresh instance.
#[test]
fn state_round_trips_through_clap_state() {
    let p = plugin();
    let values: Vec<(u32, f64)> = (0..PARAM_COUNT)
        .map(|id| {
            let spec = &PARAM_SPECS[id as usize];
            let v = spec.min + 0.37 * (spec.max - spec.min);
            (id, if spec.is_stepped() { v.round() } else { v })
        })
        .collect();
    p.flush_values(&values);
    let bytes = p.save().expect("state");
    let fresh = plugin();
    assert!(fresh.load(&bytes));
    for (id, v) in values {
        assert_eq!(fresh.get_value(id), Some(v as f32 as f64), "param {id}");
    }
}

#[test]
fn reset_returns_to_the_start_up_state() {
    let x = noise(1, 20_000);
    let fresh = render(&plugin(), &x, &defaults(), &[]);
    let p = plugin();
    // Something else first: another sound, gliding parameters, a sweep far from its start.
    let other = at_start(&[
        (PARAM_DELAY, 9.0),
        (PARAM_FEEDBACK, -90.0),
        (PARAM_MIX, 100.0),
    ]);
    render(&p, &noise(2, 30_000), &other, &[]);
    p.reset();
    assert_eq!(render(&p, &x, &defaults(), &[]), fresh);
}

/// Export's render mode changes nothing: nothing is oversampled.
#[test]
fn offline_render_equals_realtime() {
    let x = noise(7, 12_000);
    let events = at_start(&[(PARAM_FEEDBACK, -70.0), (PARAM_DEPTH, 100.0)]);
    let realtime = render(&plugin(), &x, &events, &[500]);

    let p = plugin();
    let render_ext =
        unsafe { p.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
    assert!(unsafe { (render_ext.set)(p.ptr(), CLAP_RENDER_OFFLINE) });
    assert_eq!(p.restart_requests(), 0, "nothing to rebuild");
    unsafe {
        let ptr = p.ptr();
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, 48_000.0, 1, 8192));
        assert!(((*ptr).start_processing)(ptr));
    }
    assert!(render(&p, &x, &events, &[500]) == realtime);
    // Style Tape is automatable and changes neither the reported latency (D0, 96 at 48 kHz) nor
    // asks for a restart, and it sounds unlike the two comb styles.
    render(&p, &x, &at_start(&[(PARAM_STYLE, 2.0)]), &[]);
    let style = |s| render(&plugin(), &x, &at_start(&[(PARAM_STYLE, s)]), &[]);
    let tape_out = style(2.0);
    assert!(tape_out != style(0.0) && tape_out != style(1.0));
    assert_eq!(p.latency(), Some(96));
    assert_eq!(p.restart_requests(), 0);
}

/// Where the host cuts its blocks changes no bit, through steps of every kind of parameter, free
/// and synced to a moving song (its tempo on the host's 2^-15 beat per frame grid).
#[test]
fn whole_and_split_bits_equal() {
    let x = noise(3, 24_000);
    let events: Vec<_> = at_start(&[(PARAM_SYNC, 0.0), (PARAM_MIX, 100.0)])
        .into_iter()
        .chain([
            TimedEvent::Param(3000, PARAM_DELAY, 9.0),
            TimedEvent::Param(5001, PARAM_FEEDBACK, -80.0),
            TimedEvent::Param(7000, PARAM_LOW_CUT, 0.0),
            TimedEvent::Param(9000, PARAM_DEPTH, 100.0),
            TimedEvent::Param(11_000, PARAM_WIDTH, 100.0),
            TimedEvent::Param(13_000, PARAM_MIX, 0.0),
            TimedEvent::Param(15_000, PARAM_MIX, 80.0),
            TimedEvent::Param(17_000, PARAM_SYNC, 1.0),
        ])
        .collect();
    let tempo = 60.0 * SR / 32_768.0;
    let song = |p: &TestPlugin, frame: usize| {
        p.set_transport(frame as f64 * tempo / (60.0 * SR), tempo, 0.0)
    };
    let whole = render_with(&plugin(), &x, &events, &[], song);
    for cuts in [
        every(1, 24_000),
        every(17, 24_000),
        every(512, 24_000),
        vec![16_999, 17_001],
    ] {
        let split = render_with(&plugin(), &x, &events, &cuts, song);
        assert!(whole
            .iter()
            .zip(&split)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

/// Synced, the sweep's phase is the song's: one cycle of the same envelope takes twice as long at
/// half the tempo. A sine's level through the comb (Feedback 0, dry and wet equal) is a function
/// of the delay, so each run's level per twentieth of its cycle is the other's, and a start half
/// a bar in shifts it by half.
#[test]
fn sync_follows_the_host_tempo() {
    let envelope = |tempo: f64, start_beat: f64| {
        let cycle = (SR * 4.0 * 60.0 / tempo) as usize;
        let x: Vec<f32> = (0..cycle)
            .map(|i| 0.5 * (std::f64::consts::TAU * 1000.0 * i as f64 / SR).sin() as f32)
            .collect();
        let events = at_start(&[
            (PARAM_SYNC, 1.0),
            (PARAM_FEEDBACK, 0.0),
            (PARAM_LOW_CUT, 0.0),
            (PARAM_DEPTH, 100.0),
        ]);
        let song = |p: &TestPlugin, frame: usize| {
            p.set_transport(start_beat + frame as f64 * tempo / (60.0 * SR), tempo, 0.0)
        };
        let out = render_with(&plugin(), &x, &events, &every(512, cycle), song);
        out.chunks(cycle / 20)
            .map(|w| (w.iter().map(|s| s * s).sum::<f32>() / w.len() as f32).sqrt())
            .collect::<Vec<_>>()
    };
    let (fast, slow) = (envelope(120.0, 0.0), envelope(60.0, 0.0));
    let spread =
        fast.iter().cloned().fold(0.0, f32::max) - fast.iter().cloned().fold(1.0, f32::min);
    assert!(spread > 0.2, "the sweep is heard: {spread}");
    assert!(max_diff(&fast, &slow) < 0.05, "{fast:?} {slow:?}");
    // Starting two beats (half a bar) into the song shifts the sweep half a cycle.
    let mut shifted = envelope(120.0, 2.0);
    shifted.rotate_left(10);
    assert!(max_diff(&fast, &shifted) < 0.05, "{fast:?} {shifted:?}");
}

/// Synced with no song playing, the sweep free-runs at the division's rate at the last tempo
/// seen, 120 BPM before any: 1 bar is 0.5 Hz there, 0.375 Hz after a 90.
#[test]
fn sync_without_a_song_free_runs_at_the_last_tempo() {
    let x = noise(5, 30_000);
    for (seen, rate) in [(None, 0.5), (Some(90.0), 0.375)] {
        let p = plugin();
        let synced = render_with(
            &p,
            &x,
            &at_start(&[(PARAM_SYNC, 1.0)]),
            &[15_000],
            |p, frame| p.set_transport_tempo(if frame == 0 { seen } else { None }),
        );
        let free = render(&plugin(), &x, &at_start(&[(PARAM_RATE, rate)]), &[15_000]);
        assert!(synced == free, "{seen:?}");
    }
}

/// A synced flanger at 1/16T and 200 BPM sweeps at 20 Hz, above the Rate knob's 10: the song
/// stopping halfway leaves the sweep running at that rate from where it was, so the wet stays
/// what the locked clock would have given.
#[test]
fn stopped_sync_above_10_hz_keeps_the_division_rate() {
    let (frames, stop) = (48_000, 24_000);
    let x = noise(5, frames);
    let events = at_start(&[
        (PARAM_SYNC, 1.0),
        (PARAM_DIVISION, (CHORUS.len() - 1) as f64),
        (PARAM_MIX, 100.0),
    ]);
    let run = |stops: bool| {
        render_with(&plugin(), &x, &events, &every(500, frames), |p, frame| {
            if stops && frame >= stop {
                p.set_transport_tempo(Some(200.0));
            } else {
                p.set_transport(frame as f64 * 200.0 / (60.0 * SR), 200.0, 0.0);
            }
        })
    };
    let (locked, stopped) = (run(false), run(true));
    assert_eq!(locked[..stop], stopped[..stop]);
    let worst = max_diff(&locked[stop..], &stopped[stop..]);
    assert!(
        worst < 2e-3,
        "stopped wet strays {worst} from the locked clock's"
    );
}

/// After an impulse nothing is heard above -120 dBFS once the reported tail has passed, and at
/// 95 % Feedback with the longest sweep the tail is the formula's figure.
#[test]
fn the_reported_tail_covers_the_ring_out() {
    let p = plugin();
    let frames = 10 * SR as usize;
    let mut x = vec![0.0f32; frames];
    x[0] = 1.0;
    let values = [
        (PARAM_FEEDBACK, 95.0),
        (PARAM_DELAY, 15.0),
        (PARAM_DEPTH, 100.0),
        (PARAM_MIX, 100.0),
    ];
    let out = render(&p, &x, &at_start(&values), &every(512, frames));
    let tail = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    let last = out
        .iter()
        .rposition(|s| s.abs() > clap_plugin_support::QUIET_PEAK)
        .expect("something is heard");
    assert!(last < tail as usize, "heard to {last}, tail {tail}");
    // 364 passes for 130 dB plus the 32 dB build-up at 95 %, one more for the first, each 20 ms;
    // D0 (96 samples at 48 kHz), the Low cut's 3.4 / 100 Hz and the 0.1 s margin.
    let expected = (365.0 * 0.02 + 96.0 / SR + 3.4 / 100.0 + 0.1) * SR;
    assert!(
        (tail as f64 - expected).abs() <= 1.0,
        "{tail} against {expected}"
    );
}

/// Bucket's 1 ms floor lifts a short Delay, so its ring-out outlasts the Clean figure; and an
/// activation reports the loaded values' tail, not the defaults'.
#[test]
fn the_tail_covers_a_floored_bucket_and_follows_the_values_at_activation() {
    let p = plugin();
    let frames = 10 * SR as usize;
    let mut x = vec![0.0f32; frames];
    x[0] = 1.0;
    let values = [
        (PARAM_STYLE, 1.0),
        (PARAM_FEEDBACK, 95.0),
        (PARAM_DELAY, 0.3),
        (PARAM_DEPTH, 100.0),
        (PARAM_MIX, 100.0),
    ];
    let out = render(&p, &x, &at_start(&values), &every(512, frames));
    let tail = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    let last = out
        .iter()
        .rposition(|s| s.abs() > clap_plugin_support::QUIET_PEAK)
        .expect("something is heard");
    assert!(last < tail as usize, "heard to {last}, tail {tail}");
    let ptr = p.ptr();
    unsafe {
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, SR, 1, 8192));
    }
    let again = unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) };
    assert_eq!(again, tail, "activation reports the loaded values' tail");
}

/// Env moves the sweep's centre up to two octaves, whichever way it points, so Manual 2 ms at
/// Env +-100 reports the tail of Manual 8 ms at Env 0.
#[test]
fn the_tail_counts_the_env_reach_as_manual_two_octaves_longer() {
    let tail_at = |manual: f64, env: f64| {
        let p = plugin();
        let values = [
            (PARAM_FEEDBACK, 95.0),
            (PARAM_DELAY, manual),
            (PARAM_DEPTH, 0.0),
            (PARAM_ENV, env),
        ];
        render(&p, &[0.0; 512], &at_start(&values), &[]);
        unsafe { (p.extension::<ClapPluginTail>(CLAP_EXT_TAIL).unwrap().get)(p.ptr()) }
    };
    let longer = tail_at(8.0, 0.0);
    assert_eq!(tail_at(2.0, 100.0), longer);
    assert_eq!(tail_at(2.0, -100.0), longer);
}

/// What a host's sleep skips (a silent stretch past the tail) leaves the same sound as never
/// sleeping: the sweep's phase moves on in one step, the lines hold silence either way.
#[test]
fn output_after_a_slept_gap_equals_the_never_slept_render() {
    let (burst, gap) = (2000, 250_000);
    let (x, y) = (noise(13, burst), noise(14, burst));
    let steady = |offset: usize| {
        move |p: &TestPlugin, frame: usize| p.set_steady_time((offset + frame) as i64)
    };
    let events = at_start(&[(PARAM_RATE, 2.0)]);
    let whole = [x.clone(), vec![0.0; gap], y.clone()].concat();
    let never = render_with(
        &plugin(),
        &whole,
        &events,
        &every(512, whole.len()),
        steady(0),
    );

    let p = plugin();
    render_with(&p, &x, &events, &every(512, burst), steady(0));
    let slept = render_with(&p, &y, &[], &every(512, burst), steady(burst + gap));
    let diff = max_diff(&slept, &never[burst + gap..]);
    assert!(diff < 1e-5, "{diff}");
    assert!(slept.iter().any(|s| s.abs() > 0.01));
}

/// `com.slimphonic.sweep` serves the left delay after a block: inside the sweep's range, and
/// moving over time at Depth above 0.
#[test]
fn the_sweep_extension_serves_the_live_delay() {
    let p = plugin();
    let ext = unsafe { p.extension::<ClapPluginSweep>(CLAP_EXT_SWEEP) }.expect("offered");
    let read = || unsafe { (ext.get)(p.ptr()) };
    let events = at_start(&[(PARAM_DELAY, 4.0), (PARAM_DEPTH, 100.0), (PARAM_RATE, 2.0)]);
    let x = noise(21, 24_000);
    let mut seen = Vec::new();
    render_with(&p, &x, &events, &every(2400, x.len()), |_, _| {
        seen.push(read())
    });
    seen.push(read());
    // Manual 4 ms, Depth 100 %: k = 4, so 1 ms to 16 ms.
    assert!(
        seen.iter().skip(1).all(|ms| (0.9..=16.1).contains(ms)),
        "{seen:?}"
    );
    let (min, max) = seen
        .iter()
        .skip(2)
        .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    assert!(max - min > 1.0, "the delay moves: {seen:?}");
}
