use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::audio_input::capture_core::{CaptureCore, MONITOR_MAX_BACKLOG_FRAMES};
use crate::audio_input::{InputChannels, InputLosses};
use crate::clock_drift::tests::Jitter;

const RATE: u32 = 48_000;
const IN_BLOCK: usize = 480;
const OUT_BLOCK: usize = 256;
/// How long a run settles before its level range, and an unsteered run's
/// losses, count.
const SETTLE_SECONDS: u64 = 30;

/// The monitor before rate control: the backlog cap, then a plain pop.
/// Like the steered reader it starts, and restarts after running dry,
/// only once the ring holds the block plus one capture block, so on a
/// locked input it never runs dry and only drift can make it lose audio.
fn unsteered_pop(
    core: &CaptureCore,
    out: &mut [f32],
    primed: &mut bool,
    losses: &mut InputLosses,
) -> usize {
    let wanted = out.len() / 2;
    let max_queued = MONITOR_MAX_BACKLOG_FRAMES * 2 + wanted * 2;
    let queued = core.monitor.queued();
    if queued > max_queued {
        core.monitor.discard(queued - max_queued);
        losses.monitor_overflows += 1;
    }
    if !*primed {
        if core.monitor.queued() / 2 < wanted + IN_BLOCK {
            return 0;
        }
        *primed = true;
    }
    let popped = core.monitor.pop(&mut out[..wanted * 2]) / 2;
    if popped < wanted {
        losses.monitor_starved += 1;
        *primed = false;
    }
    popped
}

struct Run {
    /// Steered: every loss. Unsteered: the losses after `SETTLE_SECONDS`.
    losses: InputLosses,
    /// The ring's lowest and highest level (frames) after `SETTLE_SECONDS`.
    level: (usize, usize),
    ratio: f64,
    /// Every monitored sample's left channel, in order.
    heard: Vec<f32>,
}

/// `seconds` of a capture device `ppm` fast, its blocks arriving up to
/// `jitter_ns` late, monitored by an output at the nominal rate; the
/// input's frame `k` reads `k % 4096`. `steered`: the monitor as built,
/// else without rate control.
fn run(ppm: f64, jitter_ns: u64, seconds: u64, steered: bool, keep_heard: bool) -> Run {
    let alive = Arc::new(AtomicBool::new(true));
    let core = CaptureCore::new(InputChannels::Mono(0), RATE, alive);
    let mut jitter = Jitter::new(ppm.to_bits() ^ jitter_ns, jitter_ns);
    let mut buf = Vec::with_capacity(IN_BLOCK * 2);
    let mut raw = Vec::with_capacity(IN_BLOCK);
    let mut out = vec![0.0f32; OUT_BLOCK * 2];
    let mut unsteered = InputLosses::default();
    let mut unsteered_primed = false;
    let (mut captured, mut next_arrival) = (0u64, 0.0f64);
    let mut level = (usize::MAX, 0);
    let mut heard = Vec::new();
    // Capture starts 5 ms before the output.
    let in_ns_per_frame = 1e9 / (RATE as f64 * (1.0 + ppm * 1e-6));
    let blocks = seconds * RATE as u64 / OUT_BLOCK as u64;
    let settled = SETTLE_SECONDS * RATE as u64 / OUT_BLOCK as u64;
    for block in 0..blocks {
        let now = block as f64 * OUT_BLOCK as f64 * 1e9 / RATE as f64 + 5e6;
        while next_arrival <= now {
            raw.clear();
            raw.extend((captured..captured + IN_BLOCK as u64).map(|k| (k % 4096) as f32));
            core.produce_monitor(&raw, 1, &mut buf);
            captured += IN_BLOCK as u64;
            next_arrival = captured as f64 * in_ns_per_frame + jitter.next_ns() as f64;
        }
        if block == settled {
            unsteered = InputLosses::default();
        }
        let popped = if steered {
            core.pop_monitor_stereo(&mut out)
        } else {
            unsteered_pop(&core, &mut out, &mut unsteered_primed, &mut unsteered)
        };
        if keep_heard {
            heard.extend(out[..popped * 2].iter().step_by(2));
        }
        if block >= settled {
            let queued = core.monitor.queued() / 2;
            level = (level.0.min(queued), level.1.max(queued));
        }
    }
    Run {
        losses: if steered { core.losses() } else { unsteered },
        level,
        ratio: if steered { core.monitor_ratio() } else { 1.0 },
        heard,
    }
}

/// `seconds` of a device drifting either way, its blocks up to 3 ms late:
/// the monitor never runs dry or overflows, its level stays within a few
/// milliseconds, and its read rate has found the input's.
fn drifting_input_monitors_without_a_gap(seconds: u64) {
    for ppm in [200.0, 100.0, -80.0, -200.0] {
        let steered = run(ppm, 3_000_000, seconds, true, false);
        assert_eq!(steered.losses, InputLosses::default(), "{ppm} ppm");
        let (low, high) = steered.level;
        let measured = (steered.ratio - 1.0) * 1e6;
        println!("{ppm:+} ppm: level {low}..{high} frames, read at {measured:+.1} ppm");
        assert!(high - low < 1200, "{ppm} ppm: level {low}..{high}");
        assert!(
            (measured - ppm).abs() < 10.0,
            "{ppm} ppm read at {measured}"
        );
    }
}

/// Two minutes is over seven of the controller's integral time constants.
#[test]
fn a_drifting_input_monitors_without_a_gap() {
    drifting_input_monitors_without_a_gap(120);
}

#[test]
#[ignore = "ten minutes of simulated audio; the two-minute run above is the regular check"]
fn a_drifting_input_monitors_without_a_gap_for_ten_minutes() {
    drifting_input_monitors_without_a_gap(600);
}

/// The control for the test above: without rate control a locked input
/// loses nothing after settling, so the simulation itself is sound, and a
/// 500 ppm drift either way does lose audio, so drift is what the steered
/// monitor is fixing.
#[test]
fn without_steering_only_a_drifting_input_loses_audio() {
    let locked = run(0.0, 3_000_000, 120, false, false);
    assert_eq!(locked.losses, InputLosses::default(), "locked");
    let fast = run(500.0, 3_000_000, 120, false, false);
    println!("+500 ppm unsteered: {:?}", fast.losses);
    assert!(fast.losses.monitor_overflows > 0, "{:?}", fast.losses);
    let slow = run(-500.0, 3_000_000, 120, false, false);
    println!("-500 ppm unsteered: {:?}", slow.losses);
    assert!(slow.losses.monitor_starved > 0, "{:?}", slow.losses);
}

/// A device on the output's clock, however late its blocks arrive, is
/// never steered: every sample is monitored as captured, in order.
#[test]
fn a_locked_input_monitors_bit_for_bit() {
    let run = run(0.0, 3_000_000, 40, true, true);
    assert_eq!(run.losses, InputLosses::default());
    assert_eq!(run.ratio, 1.0);
    let first = run.heard[0] as usize;
    assert!(run
        .heard
        .iter()
        .enumerate()
        .all(|(k, &s)| s == ((first + k) % 4096) as f32));
}

/// The steered read allocates and frees nothing on the audio thread.
#[test]
fn a_steered_pop_never_allocates() {
    let core = CaptureCore::new(
        InputChannels::Mono(0),
        RATE,
        Arc::new(AtomicBool::new(true)),
    );
    let mut buf = Vec::with_capacity(IN_BLOCK * 2);
    let raw = vec![0.25f32; IN_BLOCK];
    let mut out = vec![0.0f32; OUT_BLOCK * 2];
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    // An input on the output's clock that jumps a block ahead once
    // the level has settled, so the reader steers (and interpolates) to
    // work the excess off. A steadily fast input would hit the backlog
    // cap instead, which restarts the reader before it ever steers.
    let mut produced = 0;
    for block in 0..2_000 {
        let jump = if block >= 500 { IN_BLOCK } else { 0 };
        while produced < (block + 1) * OUT_BLOCK + IN_BLOCK + jump {
            core.produce_monitor(&raw, 1, &mut buf);
            produced += IN_BLOCK;
        }
        assert_eq!(core.pop_monitor_stereo(&mut out), OUT_BLOCK);
    }
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        before
    );
    assert!(core.monitor_ratio() > 1.0, "it steered");
}
