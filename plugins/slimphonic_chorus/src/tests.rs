//! The Chorus through its C ABI (`clap_test_host`).

use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};
use xorshift::XorShift64Star;

const SR: f64 = 48_000.0;
/// "1/4" in `note_values::CHORUS`: one second at 60 BPM, two hertz at 120.
const QUARTER: f64 = 7.0;

pub(crate) fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn noise(seed: u64, frames: usize) -> Vec<f32> {
    let mut rng = XorShift64Star::new(seed);
    (0..frames)
        .map(|_| rng.next_bipolar() as f32 * 0.5)
        .collect()
}

/// Paul Kellet's three-pole pink filter over white noise, about 0.2 RMS.
pub(crate) fn pink(seed: u64, frames: usize) -> Vec<f32> {
    let (mut b0, mut b1, mut b2) = (0.0f32, 0.0f32, 0.0f32);
    noise(seed, frames)
        .into_iter()
        .map(|w| {
            b0 = 0.99765 * b0 + w * 0.099046;
            b1 = 0.963 * b1 + w * 0.2965164;
            b2 = 0.57 * b2 + w * 1.0526913;
            (b0 + b1 + b2 + w * 0.1848) * 0.3
        })
        .collect()
}

fn sine(hz: f64, amp: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| amp * (std::f64::consts::TAU * hz * i as f64 / SR).sin() as f32)
        .collect()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// The wet alone, the cuts open.
const WET: &[(u32, f64)] = &[
    (PARAM_MIX, 100.0),
    (PARAM_LOW_CUT, 20.0),
    (PARAM_HIGH_CUT, 20_000.0),
];

pub(crate) fn at_start(values: &[(u32, f64)]) -> Vec<TimedEvent> {
    values
        .iter()
        .map(|&(id, v)| TimedEvent::Param(0, id, v))
        .collect()
}

/// `input` through `p` in blocks cut at `cuts`; `events` carry absolute frames. `before` runs
/// ahead of each block with its first frame.
fn render_with(
    p: &TestPlugin,
    input: (&[f32], &[f32]),
    events: &[TimedEvent],
    cuts: &[usize],
    mut before: impl FnMut(&TestPlugin, usize),
) -> (Vec<f32>, Vec<f32>) {
    let frames = input.0.len();
    let mut bounds = vec![0];
    bounds.extend(cuts.iter().copied().filter(|&c| c > 0 && c < frames));
    bounds.push(frames);
    let (mut out_l, mut out_r) = (vec![0.0; frames], vec![0.0; frames]);
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mine: Vec<TimedEvent> = events
            .iter()
            .filter(|e| (a..b).contains(&(e.frame() as usize)))
            .map(|e| e.at(e.frame() - a as u32))
            .collect();
        before(p, a);
        p.process_events(
            Some((&input.0[a..b], &input.1[a..b])),
            &mut out_l[a..b],
            &mut out_r[a..b],
            &EventList::new(&mine),
        );
    }
    (out_l, out_r)
}

pub(crate) fn render(
    p: &TestPlugin,
    input: (&[f32], &[f32]),
    events: &[TimedEvent],
    cuts: &[usize],
) -> (Vec<f32>, Vec<f32>) {
    render_with(p, input, events, cuts, |_, _| {})
}

pub(crate) fn every(block: usize, frames: usize) -> Vec<usize> {
    (1..frames / block).map(|i| i * block).collect()
}

/// The song at `start_beat` + the beats `frames` cover at `tempo` BPM, plus `jump` once
/// `jump_at` frames are in.
fn song(start_beat: f64, tempo: f64, jump_at: usize, jump: f64) -> impl FnMut(&TestPlugin, usize) {
    move |p, frame| {
        let beats = start_beat + frame as f64 * tempo / (60.0 * SR);
        p.set_transport(
            beats + if frame >= jump_at { jump } else { 0.0 },
            tempo,
            0.0,
        );
    }
}

/// A synced Classic chorus's wet over `frames` of white noise, the song starting at
/// `start_beat` (120 BPM, 1 bar = 2 s).
fn synced_wet(start_beat: f64, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let x = noise(3, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
    render_with(
        &plugin(),
        (&x, &x),
        &events,
        &every(512, frames),
        song(start_beat, 120.0, usize::MAX, 0.0),
    )
}

// The shared checks

mod shared_checks {
    use super::*;

    #[test]
    fn process_allocates_nothing_with_every_param_moving() {
        clap_test_host::assert_process_never_allocates_with_tempo(
            &clap_entry,
            PLUGIN_ID,
            false,
            Some(100.0),
        );
    }

    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &clap_entry,
            PLUGIN_ID,
            false,
            5000,
        );
    }

    #[test]
    fn every_parameter_text_round_trips() {
        clap_plugin_support::assert_param_text_round_trips::<Shared>();
    }

    #[test]
    fn process_while_loading_states() {
        clap_test_host::process_while_loading_states(
            &clap_entry,
            PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }

    /// A step at frame 700 lands there, not at frame 0 (Mix ramps from that frame on).
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        let input = noise(5, 1024);
        clap_test_host::assert_param_step_lands_on_its_frame(plugin, PARAM_MIX, 100.0, &input);
    }

    /// A synced chorus on a moving song allocates nothing either.
    #[test]
    fn a_synced_process_on_a_moving_song_allocates_nothing() {
        let p = plugin();
        p.flush_values(&[(PARAM_SYNC, 1.0), (PARAM_TYPE, 1.0)]);
        let x = noise(9, 256);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        let mut block = |n: usize| {
            p.set_transport(n as f64 * 0.01, 120.0, 0.0);
            p.process_params(Some((&x, &x)), &mut l, &mut r, &[]);
        };
        (0..16).for_each(&mut block);
        let (allocs, frees) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        (16..80).for_each(&mut block);
        assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
        assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    }
}

// Block cuts and sample accuracy

/// Unsynced, where the host cuts its blocks changes no bit, through steps of Mix (to 0, held
/// 30 ms, and back), Rate, Depth, Type, both cuts, Colour and Width.
#[test]
fn whole_and_split_bits_equal() {
    let frames = 9000;
    let (x, y) = (pink(1, frames), pink(2, frames));
    let mut events = at_start(&[(PARAM_COLOUR, 40.0), (PARAM_LOW_CUT, 60.0)]);
    for (frame, id, value) in [
        (300, PARAM_RATE, 3.0),
        (700, PARAM_DEPTH, 100.0),
        (900, PARAM_TYPE, 1.0),
        (1200, PARAM_MIX, 0.0),
        (2640, PARAM_MIX, 50.0),
        (3000, PARAM_TYPE, 2.0),
        (3200, PARAM_MIX, 0.0),
        (4640, PARAM_MIX, 100.0),
        (5000, PARAM_RATE, 0.2),
        (6000, PARAM_WIDTH, 30.0),
        (6500, PARAM_MIX, 0.0),
        (7000, PARAM_LOW_CUT, 400.0),
        (7100, PARAM_HIGH_CUT, 3000.0),
        (7200, PARAM_COLOUR, 90.0),
        (7300, PARAM_MIX, 100.0),
        (7900, PARAM_WIDTH, 0.0),
        (8200, PARAM_COLOUR, 0.0),
        (8500, PARAM_LOW_CUT, 30.0),
    ] {
        events.push(TimedEvent::Param(frame, id, value));
    }
    let whole = render(&plugin(), (&x, &y), &events, &[]);
    for cuts in [
        vec![1],
        vec![15],
        vec![16],
        vec![17],
        vec![64],
        vec![700],
        vec![1500],
        vec![1300, 1301, 2000, 4000],
        every(17, frames),
        every(256, frames),
    ] {
        let split = render(&plugin(), (&x, &y), &events, &cuts);
        assert!(whole == split, "cuts {:?}", &cuts[..cuts.len().min(4)]);
    }
}

/// A Type change crossfades: a 1 kHz sine's wet takes no step through it that the steady
/// Types do not have.
#[test]
fn a_type_change_has_no_step() {
    let frames = 24_000;
    let x = sine(1000.0, 0.5, frames);
    let run = |kinds: [f64; 2]| {
        let mut events = at_start(&[(PARAM_MIX, 100.0), (PARAM_TYPE, kinds[0])]);
        events.push(TimedEvent::Param(12_000, PARAM_TYPE, kinds[1]));
        let wet = render(&plugin(), (&x, &x), &events, &[]).0;
        max_step(&wet[4000..])
    };
    let steady = (0..3).map(|k| run([k as f64; 2])).fold(0.0, f32::max);
    for kinds in [[0.0, 1.0], [1.0, 2.0], [2.0, 0.0]] {
        let stepped = run(kinds);
        assert!(
            stepped < 1.5 * steady,
            "{kinds:?}: {stepped} against {steady}"
        );
    }
}

// Sync

/// Two renders started half a division apart in the song are half an LFO cycle apart: the
/// Classic Type's right side is its left half a cycle on, so one's left is the other's right.
#[test]
fn sync_follows_the_song_position() {
    let frames = 24_000;
    let a = synced_wet(0.0, frames);
    let b = synced_wet(2.0, frames);
    let diff = |p: &[f32], q: &[f32]| {
        p.iter()
            .zip(q)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    assert!(diff(&b.0, &a.1) < 1e-4, "{}", diff(&b.0, &a.1));
    assert!(diff(&b.1, &a.0) < 1e-4, "{}", diff(&b.1, &a.0));
    assert!(diff(&b.0, &a.0) > 0.05, "a clock ignored would match");
}

/// A sine through a synced Classic chorus, the song jumping by `jump` beats a second in; the
/// largest sample step after the start against the same run without the jump, the host's
/// blocks `block` frames long.
fn steps_across_a_jump(jump: f64, block: usize) -> (f32, f32, bool) {
    let frames = 96_000;
    let x = sine(1000.0, 0.5, frames);
    let run = |jump: f64| {
        let mut events = at_start(WET);
        events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
        let p = plugin();
        render_with(
            &p,
            (&x, &x),
            &events,
            &every(block, frames),
            song(8.0, 120.0, 48_000, jump),
        )
        .0
    };
    let (steady, jumped) = (run(0.0), run(jump));
    (
        max_step(&steady[2048..]),
        max_step(&jumped[2048..]),
        steady != jumped,
    )
}

/// The song wrapping back to a loop's start (a 3-beat loop, seen at the next block) is
/// followed by chasing, not by a step in the delay.
#[test]
fn a_loop_wrap_does_not_step_the_delay() {
    let (steady, jumped, differs) = steps_across_a_jump(-3.0, 512);
    assert!(differs, "the wrap is heard");
    assert!(jumped < 1.5 * steady, "{jumped} against {steady}");
}

#[test]
fn a_seek_does_not_step_the_delay() {
    let (steady, jumped, differs) = steps_across_a_jump(1.5, 512);
    assert!(differs, "the seek is heard");
    assert!(jumped < 1.5 * steady, "{jumped} against {steady}");
}

/// No song position, or a stopped one: the LFO runs free at the division's rate at the last
/// tempo (120 before any): bit for bit the free Rate at that frequency.
#[test]
fn stopped_sync_free_runs_at_the_division_rate() {
    let frames = 30_000;
    let x = noise(4, frames);
    let wet = |values: &[(u32, f64)], tempo: Option<f64>| {
        let p = plugin();
        p.set_transport_tempo(tempo);
        render(&p, (&x, &x), &at_start(&[WET, values].concat()), &[1000]).0
    };
    let synced = [(PARAM_SYNC, 1.0), (PARAM_DIVISION, QUARTER)];
    assert!(
        wet(&synced, None) == wet(&[(PARAM_RATE, 2.0)], None),
        "120 BPM, 2 Hz"
    );
    assert!(
        wet(&synced, Some(90.0)) == wet(&[(PARAM_RATE, 1.5)], None),
        "90 BPM, 1.5 Hz"
    );
    assert!(
        wet(&synced, Some(90.0)) != wet(&[(PARAM_RATE, 2.0)], None),
        "the tempo counts"
    );
}

/// A synced Classic chorus at 1/16T and 200 BPM sweeps at 20 Hz, above the Rate knob's 10: the
/// song stopping halfway leaves the sweep running at that rate from where it was, so the wet
/// stays what the locked clock would have given.
#[test]
fn stopped_sync_above_10_hz_keeps_the_division_rate() {
    let (frames, stop) = (48_000, 24_000);
    let x = noise(5, frames);
    let mut events = at_start(WET);
    events.extend(at_start(&[
        (PARAM_SYNC, 1.0),
        (PARAM_DIVISION, (CHORUS.len() - 1) as f64),
    ]));
    let run = |stops: bool| {
        let mut playing = song(0.0, 200.0, usize::MAX, 0.0);
        render_with(
            &plugin(),
            (&x, &x),
            &events,
            &every(500, frames),
            |p, frame| {
                if stops && frame >= stop {
                    p.set_transport_tempo(Some(200.0));
                } else {
                    playing(p, frame);
                }
            },
        )
        .0
    };
    let (locked, stopped) = (run(false), run(true));
    assert_eq!(locked[..stop], stopped[..stop]);
    let worst = (stop..frames)
        .map(|n| (locked[n] - stopped[n]).abs())
        .fold(0.0, f32::max);
    assert!(
        worst < 2e-3,
        "stopped wet strays {worst} from the locked clock's"
    );
}

/// The song at `start_beat` whose tempo starts at `tempo` and ramps by `inc` BPM per frame:
/// each block carries the beat and tempo its first frame has.
fn ramping_song(start_beat: f64, tempo: f64, inc: f64) -> impl FnMut(&TestPlugin, usize) {
    move |p, frame| {
        let f = frame as f64;
        let beats = start_beat + (tempo * f + inc * f * (f - 1.0).max(0.0) * 0.5) / (60.0 * SR);
        p.set_transport(beats, tempo + inc * f, inc);
    }
}

/// A tempo whose beat per frame is 2^-15, and a ramp whose beat sum stays on 2^-31 beats, the
/// grid the host's song position is sent on: every block's position is then exact, so the cuts
/// move no phase by even a rounding. (A phase off by 1e-11 cycles flips one f32 delay by an
/// ulp, and the wet chain's f32 filters carry that as -70 dB of drift.)
const DYADIC_BPM: f64 = 60.0 * SR / 32_768.0;
const RAMP_BPM_PER_FRAME: f64 = 60.0 * SR / 2_147_483_648.0;

/// Synced, where the host cuts its blocks leaves the wet the same to -100 dB, at a constant
/// tempo and down a tempo ramp of 64 BPM a second alike. The ramp bends the song's line, and the
/// clock is read at the sweep's own cell starts, so no cut moves a sample of it.
#[test]
fn synced_whole_and_split_agree_within_minus_100_db() {
    let frames = 48_000;
    let x = noise(21, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
    for (inc, bound) in [(0.0, -100.0), (RAMP_BPM_PER_FRAME, -100.0)] {
        let run = |cuts: &[usize]| {
            let song = ramping_song(8.5, DYADIC_BPM, inc);
            render_with(&plugin(), (&x, &x), &events, cuts, song)
        };
        let whole = run(&[]);
        for cuts in hostile_cuts(frames) {
            let level = error_db(&whole.0, &run(&cuts).0);
            assert!(
                level < bound,
                "ramp {inc}, cuts {:?}: {level:.1} dB",
                &cuts[..cuts.len().min(3)]
            );
        }
    }
}

/// Whole-vs-split at an ordinary 120 BPM (constant, and +30 BPM over the run, the host's own
/// 2^-31 beat rounding) and on the dyadic song (cuts then move no phase), for the Low cut at 20 Hz
/// (the default of `WET`), 200 Hz and 1000 Hz (its top; the parameter has no bypass): every
/// hostile cut stays within -100 dB. The Low cut's f64 sections measure -114 dB at worst (the
/// ramp), -121 dB at constant tempo (with f32 sections the 20 Hz row was -69 and -72 dB).
#[test]
fn at_every_low_cut_an_ordinary_tempo_renders_the_same_whole_or_split_within_100_db() {
    let frames = 48_000;
    let x = noise(22, frames);
    for low_cut in [20.0, 200.0, 1000.0] {
        let mut events = at_start(WET);
        events.push(TimedEvent::Param(0, PARAM_LOW_CUT, low_cut));
        events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
        let cases: [(&str, f64, f64); 3] = [
            ("120 BPM constant", 120.0, 0.0),
            ("120 BPM +30 ramp", 120.0, 30.0 / frames as f64),
            ("dyadic constant", DYADIC_BPM, 0.0),
        ];
        for (label, tempo, inc) in cases {
            let run = |cuts: &[usize]| {
                let song = ramping_song(8.5, tempo, inc);
                render_with(&plugin(), (&x, &x), &events, cuts, song)
            };
            let whole = run(&[]);
            let mut worst = f64::NEG_INFINITY;
            let mut line = String::new();
            for cuts in hostile_cuts(frames) {
                let level = error_db(&whole.0, &run(&cuts).0);
                worst = worst.max(level);
                if let [c] = cuts.as_slice() {
                    if [1, 17, 53, 700].contains(c) {
                        line += &format!(" {c}: {level:.1}");
                    }
                }
            }
            println!("low cut {low_cut:>6} Hz, {label:<17}: worst {worst:.1} dB;{line}");
            assert!(
                worst <= -100.0,
                "low cut {low_cut} Hz, {label}: worst {worst:.1} dB"
            );
        }
    }
}

/// The cuts a host might make: single cuts around a cell edge, every 1, 15, 17, 53 or 512
/// frames, and a block size that changes mid-run.
fn hostile_cuts(frames: usize) -> Vec<Vec<usize>> {
    vec![
        vec![1],
        vec![15],
        vec![16],
        vec![17],
        vec![64],
        vec![53],
        vec![700],
        every(1, frames),
        every(15, frames),
        every(17, frames),
        every(53, frames),
        every(512, frames),
        [
            (17, 0, 10_000),
            (1, 10_000, 10_500),
            (53, 10_500, 20_000),
            (16, 20_000, 30_000),
            (700, 30_000, frames),
        ]
        .iter()
        .flat_map(|&(block, from, to)| (from..to).step_by(block).skip(1))
        .collect(),
    ]
}

/// The error of `split` against `whole` relative to `whole`, in dB.
fn error_db(whole: &[f32], split: &[f32]) -> f64 {
    let (mut err, mut sig) = (0.0f64, 0.0f64);
    for (w, s) in whole.iter().zip(split) {
        err += ((w - s) as f64).powi(2);
        sig += (*w as f64).powi(2);
    }
    db((err / sig).sqrt())
}

/// Blocks of 53 frames: the first block at or after the jump starts at frame 48 018, 2 frames
/// into a 16-frame cell, so the jump is met mid-cell. The largest sample step stays what the
/// same passage has without the jump.
#[test]
fn a_seek_that_lands_mid_cell_makes_no_step() {
    assert_ne!(48_018 % 16, 0);
    let (steady, jumped, differs) = steps_across_a_jump(1.5, 53);
    println!("seek mid-cell: largest step {jumped} against {steady} without the jump");
    assert!(differs, "the seek is heard");
    assert!(jumped < 1.5 * steady, "{jumped} against {steady}");
}

/// The song wraps back 3 beats at frame 24 007 (7 frames into a cell), where the host starts a
/// block (the tempo on the 2^-31 grid, as in the ramp case above, so no cut moves a position by
/// a rounding). Cut the same run any other way around that block and the wet agrees to -100 dB.
#[test]
fn a_loop_wrap_inside_a_block_agrees_with_the_same_wrap_at_a_block_start() {
    let (frames, wrap) = (48_000, 24_007);
    let x = noise(23, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
    let run = |cuts: &[usize]| {
        let mut cuts = cuts.to_vec();
        cuts.push(wrap);
        cuts.sort_unstable();
        let song = song(8.5, DYADIC_BPM, wrap, -3.0);
        render_with(&plugin(), (&x, &x), &events, &cuts, song)
    };
    let reference = run(&[]);
    for cuts in hostile_cuts(frames) {
        let level = error_db(&reference.0, &run(&cuts).0);
        println!(
            "wrap mid-cell, cuts {:?}: {level:.1} dB",
            &cuts[..cuts.len().min(3)]
        );
        assert!(
            level < -100.0,
            "cuts {:?}: {level:.1} dB",
            &cuts[..cuts.len().min(3)]
        );
    }
}

/// Sync switched on by an event at frame 24 007 (7 frames into a cell) while the song plays.
#[test]
fn sync_switched_on_mid_cell_agrees_whole_and_split() {
    let frames = 48_000;
    let x = noise(24, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(24_007, PARAM_SYNC, 1.0));
    let run = |cuts: &[usize]| {
        let song = song(8.5, 120.0, usize::MAX, 0.0);
        render_with(&plugin(), (&x, &x), &events, cuts, song)
    };
    let whole = run(&[]);
    for cuts in hostile_cuts(frames) {
        let level = error_db(&whole.0, &run(&cuts).0);
        println!(
            "sync on mid-cell, cuts {:?}: {level:.1} dB",
            &cuts[..cuts.len().min(3)]
        );
        assert!(
            level < -100.0,
            "cuts {:?}: {level:.1} dB",
            &cuts[..cuts.len().min(3)]
        );
    }
}

/// Sync switched on while the song plays: the sweep chases the song's line instead of stepping.
#[test]
fn sync_toggled_while_playing_does_not_step() {
    let frames = 48_000;
    let x = sine(1000.0, 0.5, frames);
    let wet = |toggle: Option<f64>| {
        let mut events = at_start(WET);
        if let Some(on) = toggle {
            events.push(TimedEvent::Param(24_000, PARAM_SYNC, on));
        }
        // Half a bar off the free sweep's phase, so the line differs from where it runs.
        let wet = render_with(
            &plugin(),
            (&x, &x),
            &events,
            &every(500, frames),
            song(1.0, 120.0, usize::MAX, 0.0),
        )
        .0;
        max_step(&wet[2048..])
    };
    let steady = wet(None);
    assert!(
        wet(Some(1.0)) < 1.5 * steady,
        "{} against {steady}",
        wet(Some(1.0))
    );
}

/// The song playing and then stopping (a transport without a position): the sweep goes on at
/// the division's rate from where it was.
#[test]
fn play_then_stop_does_not_step() {
    let frames = 48_000;
    let x = sine(1000.0, 0.5, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
    let run = |stops: bool| {
        let mut playing = song(1.0, 120.0, usize::MAX, 0.0);
        let wet = render_with(
            &plugin(),
            (&x, &x),
            &events,
            &every(500, frames),
            |p, frame| {
                if stops && frame >= 24_000 {
                    p.set_transport_tempo(Some(120.0));
                } else {
                    playing(p, frame);
                }
            },
        )
        .0;
        max_step(&wet[2048..])
    };
    let steady = run(false);
    assert!(run(true) < 1.5 * steady, "{} against {steady}", run(true));
}

/// 4/4 for one bar, then 3/4: a "1 bar" LFO starts each bar at phase 0, so the wet from the
/// start of bar 1 (beat 4) and of bar 2 (beat 7) is the same; counting quarters from the
/// song's start would put them a quarter of a cycle apart.
#[test]
fn a_bar_division_restarts_on_the_bar_line_after_a_meter_change() {
    let frames = 24_000;
    let x = noise(22, frames);
    let mut events = at_start(WET);
    events.push(TimedEvent::Param(0, PARAM_SYNC, 1.0));
    let from = |start_beat: f64, bar_number: i32, bars: bool| {
        render_with(
            &plugin(),
            (&x, &x),
            &events,
            &every(512, frames),
            |p, frame| {
                song(start_beat, 120.0, usize::MAX, 0.0)(p, frame);
                p.set_transport_bar(start_beat, bar_number, if bars { 3 } else { 0 }, 4);
            },
        )
        .0
    };
    let (bar1, bar2) = (from(4.0, 1, true), from(7.0, 2, true));
    let diff = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    assert!(diff(&bar1, &bar2) < 1e-5, "{}", diff(&bar1, &bar2));
    assert!(
        diff(&from(4.0, 1, false), &from(7.0, 2, false)) > 0.01,
        "without bar data the two bars differ"
    );
}

// The wet chain

#[test]
fn the_cuts_never_cross() {
    let x = noise(6, 20_000);
    let render_cuts = |high: f64| {
        let values = [
            (PARAM_LOW_CUT, 1000.0),
            (PARAM_HIGH_CUT, high),
            (PARAM_MIX, 100.0),
        ];
        render(&plugin(), (&x, &x), &at_start(&values), &[]).0
    };
    let crossed = render_cuts(1000.0);
    assert!(crossed.iter().all(|s| s.is_finite() && s.abs() < 2.0));
    assert!(
        crossed == render_cuts(1010.0),
        "the High cut is held 10 Hz over the Low cut"
    );
}

#[test]
fn the_low_cut_keeps_the_bass_dry() {
    let frames = 48_000;
    let level = |hz| {
        let x = sine(hz, 0.5, frames);
        let values = [(PARAM_LOW_CUT, 150.0), (PARAM_MIX, 100.0)];
        let wet = render(&plugin(), (&x, &x), &at_start(&values), &[]).0;
        rms(&wet[frames / 2..])
    };
    let drop = db(level(1000.0) / level(50.0));
    assert!(
        drop >= 12.0,
        "the 50 Hz wet is only {drop:.1} dB under the 1 kHz"
    );
}

/// Colour coming in from 0 ramps in: no step beyond what the steady sound has.
#[test]
fn colour_leaving_zero_has_no_step() {
    let frames = 24_000;
    let x = sine(1000.0, 0.5, frames);
    let wet = |colour_at_start: f64| {
        let mut events = at_start(&[(PARAM_MIX, 100.0), (PARAM_COLOUR, colour_at_start)]);
        events.push(TimedEvent::Param(12_000, PARAM_COLOUR, 60.0));
        render(&plugin(), (&x, &x), &events, &[]).0
    };
    let steady = |colour: f64| {
        let events = at_start(&[(PARAM_MIX, 100.0), (PARAM_COLOUR, colour)]);
        max_step(&render(&plugin(), (&x, &x), &events, &[]).0[4000..])
    };
    let limit = 1.5 * steady(0.0).max(steady(60.0));
    let out = wet(0.0);
    assert!(
        max_step(&out[4000..]) < limit,
        "{} against {limit}",
        max_step(&out[4000..])
    );
    assert!(out[12_000..] != wet(60.0)[12_000..], "it is heard");
}

/// Export's render mode changes nothing: Colour is not oversampled (that would delay the wet
/// against the dry).
#[test]
fn offline_render_equals_realtime() {
    let x = noise(7, 12_000);
    let events = at_start(&[(PARAM_COLOUR, 60.0), (PARAM_TYPE, 1.0), (PARAM_MIX, 50.0)]);
    let realtime = render(&plugin(), (&x, &x), &events, &[500]);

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
    assert!(render(&p, (&x, &x), &events, &[500]) == realtime);
    assert_eq!(p.latency(), None, "no latency to report");
}

/// Width 0 sums the wet to mono, once the 10 ms glide has run; Width 100 is stereo.
#[test]
fn width_zero_is_mono_wet() {
    let (x, y) = (noise(8, 30_000), noise(9, 30_000));
    let spread = |width: f64| {
        let values = [
            (PARAM_WIDTH, width),
            (PARAM_MIX, 100.0),
            (PARAM_COLOUR, 30.0),
        ];
        let (l, r) = render(&plugin(), (&x, &y), &at_start(&values), &[]);
        l.iter()
            .zip(&r)
            .skip(20_000)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    assert!(spread(0.0) < 1e-6, "{}", spread(0.0));
    assert!(spread(100.0) > 0.05);
}

/// The Types' loudness at Width 0 on pink noise (a mono sum: Ensemble's taps cancel
/// differently there than in stereo), through the default cuts. Measured 0.14 dB; Wide keeps
/// half its wet in the mono sum by design, so it is not compared here.
#[test]
fn classic_and_ensemble_at_width_zero_are_within_1_5_db() {
    let frames = 96_000;
    let (x, y) = (pink(11, frames), pink(12, frames));
    let level = |kind: f64| {
        let values = [(PARAM_TYPE, kind), (PARAM_WIDTH, 0.0), (PARAM_MIX, 100.0)];
        let (l, _) = render(&plugin(), (&x, &y), &at_start(&values), &[]);
        rms(&l[frames / 2..])
    };
    let diff = db(level(1.0) / level(0.0));
    assert!(diff.abs() < 1.5, "Ensemble is {diff:.2} dB from Classic");
}

// Tail, sleep, state

/// After an impulse nothing is heard above -120 dBFS once the reported tail has passed, in
/// every Type, at the deepest Depth, at the slowest and the highest Low cut, with Colour on
/// (its DC blocker rings on after the cuts) and with the impulse half a second in, when the
/// amounts have settled.
#[test]
fn the_reported_tail_covers_the_line_and_the_low_cut() {
    for (low_cut, colour, fire) in [
        (20.0, 0.0, 0),
        (20.0, 100.0, 0),
        (1000.0, 0.0, 0),
        (1000.0, 100.0, 24_000),
    ] {
        for kind in 0..3 {
            let p = plugin();
            let values = [
                (PARAM_TYPE, kind as f64),
                (PARAM_DEPTH, 100.0),
                (PARAM_LOW_CUT, low_cut),
                (PARAM_COLOUR, colour),
            ];
            let frames = 60_000;
            let mut x = vec![0.0f32; frames];
            x[fire] = 1.0;
            let (l, r) = render(&p, (&x, &x), &at_start(&values), &[]);
            let tail = unsafe {
                let ext = p
                    .extension::<ClapPluginTail>(CLAP_EXT_TAIL)
                    .expect("clap.tail");
                (ext.get)(p.ptr()) as usize
            };
            let loud = |s: &f32| s.abs() > clap_plugin_support::QUIET_PEAK;
            let last = (fire..frames)
                .filter(|&i| loud(&l[i]) || loud(&r[i]))
                .max()
                .map(|i| i - fire)
                .expect("something is heard");
            assert!(
                last < tail,
                "low cut {low_cut}, colour {colour}, type {kind}: heard to {last}, tail {tail}"
            );
        }
    }
}

/// What a host's sleep skips (60000 frames of silence) leaves the same sound: the LFO's
/// phase moves on in one f64 step instead of 60000 ticks, a difference of rounding.
#[test]
fn output_after_a_slept_gap_equals_the_never_slept_render() {
    let (burst, gap) = (2000, 60_000);
    let (x, y) = (noise(13, burst), noise(14, burst));
    let (zeros, steady) = (vec![0.0f32; gap], |offset: usize| {
        move |p: &TestPlugin, frame: usize| p.set_steady_time((offset + frame) as i64)
    });
    let events = at_start(&[(PARAM_RATE, 2.0), (PARAM_TYPE, 1.0)]);

    let whole_in = [x.clone(), zeros.clone(), y.clone()].concat();
    let never = render_with(
        &plugin(),
        (&whole_in, &whole_in),
        &events,
        &every(512, burst + gap + burst),
        steady(0),
    );

    let p = plugin();
    render_with(&p, (&x, &x), &events, &every(512, burst), steady(0));
    let slept = render_with(&p, (&y, &y), &[], &every(512, burst), steady(burst + gap));

    let diff = slept
        .0
        .iter()
        .zip(&never.0[burst + gap..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(diff < 1e-5, "{diff}");
    assert!(slept.0.iter().any(|s| s.abs() > 0.01));
}

/// The host sleeping the plugin while a Mix fade-out is still running (the fade's last frames
/// land after the gap): the same sound as never sleeping, where the lines held only silence.
#[test]
fn a_sleep_during_the_mix_fade_out_matches_never_sleeping() {
    let (burst, gap, tail) = (1200, 60_000, 2000);
    let (x, y) = (noise(15, burst), noise(16, tail));
    let zeros = vec![0.0f32; gap];
    let steady = |offset: usize| {
        move |p: &TestPlugin, frame: usize| p.set_steady_time((offset + frame) as i64)
    };
    // Mix to 0 at frame 1000: the 10 ms ramp ends at 1480, after the burst's last block.
    let events = at_start(&[(PARAM_MIX, 100.0), (PARAM_TYPE, 1.0), (PARAM_COLOUR, 50.0)])
        .into_iter()
        .chain([TimedEvent::Param(1000, PARAM_MIX, 0.0)])
        .collect::<Vec<_>>();

    let whole_in = [x.clone(), zeros, y.clone()].concat();
    let never = render_with(
        &plugin(),
        (&whole_in, &whole_in),
        &events,
        &[burst],
        steady(0),
    );

    let p = plugin();
    render_with(&p, (&x, &x), &events, &[], steady(0));
    let slept = render_with(&p, (&y, &y), &[], &[], steady(burst + gap));
    let diff = slept
        .0
        .iter()
        .zip(&never.0[burst + gap..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(diff < 1e-5, "{diff}");
}

/// Every parameter, set away from its default, comes back from `clap.state` in a fresh
/// instance.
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
fn sync_text_reads_back() {
    let text = |v| <Shared as PluginParams>::value_to_text(PARAM_SYNC, v).unwrap();
    let value = |t| <Shared as PluginParams>::text_to_value(PARAM_SYNC, t);
    assert_eq!((text(0.0).as_str(), text(1.0).as_str()), ("Off", "On"));
    assert_eq!((value("On"), value("off")), (Some(1.0), Some(0.0)));
    assert_eq!(value(&text(1.0)), Some(1.0));
}

#[test]
fn stepped_values_loaded_out_of_range_are_rounded_and_clamped() {
    let p = plugin();
    p.flush_values(&[
        (PARAM_TYPE, 7.4),
        (PARAM_DIVISION, -3.0),
        (PARAM_SYNC, 0.6),
        (PARAM_MIX, 900.0),
    ]);
    assert_eq!(p.get_value(PARAM_TYPE), Some(2.0));
    assert_eq!(p.get_value(PARAM_DIVISION), Some(0.0));
    assert_eq!(p.get_value(PARAM_SYNC), Some(1.0));
    assert_eq!(p.get_value(PARAM_MIX), Some(100.0));
    p.flush_values(&[(PARAM_TYPE, 1.4)]);
    assert_eq!(p.get_value(PARAM_TYPE), Some(1.0));
}

#[test]
fn the_value_texts_name_the_choices_and_read_back() {
    let text = |id, v| <Shared as PluginParams>::value_to_text(id, v).unwrap();
    assert_eq!(text(PARAM_TYPE, 1.0), "Ensemble");
    assert_eq!(text(PARAM_DIVISION, 2.0), "1 bar");
    assert_eq!(text(PARAM_HIGH_CUT, 10_000.0), "10.0 kHz");
    assert_eq!(text(PARAM_LOW_CUT, 150.0), "150 Hz");
    let value = |id, t| <Shared as PluginParams>::text_to_value(id, t);
    assert_eq!(value(PARAM_HIGH_CUT, "12.5 kHz"), Some(12_500.0));
    assert_eq!(value(PARAM_TYPE, "wide"), Some(2.0));
    assert_eq!(value(PARAM_DIVISION, "1/4"), Some(QUARTER));
}
