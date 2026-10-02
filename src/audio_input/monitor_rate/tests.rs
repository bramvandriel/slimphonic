use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::audio_input::capture_core::{CaptureCore, MONITOR_MAX_BACKLOG_FRAMES};
use crate::audio_input::{InputChannels, InputLosses};
use crate::clock_drift::tests::Jitter;

const RATE: u32 = 48_000;
const IN_BLOCK: usize = 480;
const OUT_BLOCK: usize = 256;

/// The monitor before rate control: the backlog cap, then a plain pop.
fn unsteered_pop(core: &CaptureCore, out: &mut [f32], losses: &mut InputLosses) -> usize {
    let wanted = out.len() / 2;
    let max_queued = MONITOR_MAX_BACKLOG_FRAMES * 2 + wanted * 2;
    let queued = core.monitor.queued();
    if queued > max_queued {
        core.monitor.discard(queued - max_queued);
        losses.monitor_overflows += 1;
    }
    let popped = core.monitor.pop(&mut out[..wanted * 2]) / 2;
    if popped < wanted {
        losses.monitor_starved += 1;
    }
    popped
}

struct Run {
    losses: InputLosses,
    /// The ring's lowest and highest level (frames) after the first 30 s.
    level: (usize, usize),
    ratio: f64,
    /// Every monitored sample's left channel, in order.
    heard: Vec<f32>,
}

/// `seconds` of a capture device `ppm` fast, its blocks arriving up to
/// `jitter_ns` late, monitored by an output at the nominal rate; the
/// input's frame `k` reads `k % 4096`. `steered`: the monitor as built,
/// else as it was before.
fn run(ppm: f64, jitter_ns: u64, seconds: u64, steered: bool, keep_heard: bool) -> Run {
    let alive = Arc::new(AtomicBool::new(true));
    let core = CaptureCore::new(InputChannels::Mono(0), RATE, alive);
    let mut jitter = Jitter::new(ppm.to_bits() ^ jitter_ns, jitter_ns);
    let mut buf = Vec::with_capacity(IN_BLOCK * 2);
    let mut out = vec![0.0f32; OUT_BLOCK * 2];
    let mut unsteered = InputLosses::default();
    let (mut captured, mut next_arrival) = (0u64, 0.0f64);
    let mut level = (usize::MAX, 0);
    let mut heard = Vec::new();
    // Capture starts 5 ms before the output.
    let in_ns_per_frame = 1e9 / (RATE as f64 * (1.0 + ppm * 1e-6));
    let blocks = seconds * RATE as u64 / OUT_BLOCK as u64;
    for block in 0..blocks {
        let now = block as f64 * OUT_BLOCK as f64 * 1e9 / RATE as f64 + 5e6;
        while next_arrival <= now {
            let raw: Vec<f32> = (captured..captured + IN_BLOCK as u64)
                .map(|k| (k % 4096) as f32)
                .collect();
            core.produce_monitor(&raw, 1, &mut buf);
            captured += IN_BLOCK as u64;
            next_arrival = captured as f64 * in_ns_per_frame + jitter.next_ns() as f64;
        }
        let popped = if steered {
            core.pop_monitor_stereo(&mut out)
        } else {
            unsteered_pop(&core, &mut out, &mut unsteered)
        };
        if keep_heard {
            heard.extend(out[..popped * 2].iter().step_by(2));
        }
        if block as f64 * OUT_BLOCK as f64 >= 30.0 * RATE as f64 {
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

/// Ten minutes of a device drifting either way, its blocks up to 3 ms
/// late: the monitor never runs dry or overflows, its level stays within
/// a few milliseconds, and its read rate has found the input's. Without
/// steering the same ten minutes lose audio.
#[test]
fn a_drifting_input_monitors_without_a_gap() {
    for ppm in [200.0, 100.0, -80.0, -200.0] {
        let steered = run(ppm, 3_000_000, 600, true, false);
        assert_eq!(steered.losses, InputLosses::default(), "{ppm} ppm");
        let (low, high) = steered.level;
        assert!(high - low < 1200, "{ppm} ppm: level {low}..{high}");
        let measured = (steered.ratio - 1.0) * 1e6;
        println!("{ppm:+} ppm: level {low}..{high} frames, read at {measured:+.1} ppm");
        assert!(
            (measured - ppm).abs() < 10.0,
            "{ppm} ppm read at {measured}"
        );
        let unsteered = run(ppm, 3_000_000, 600, false, false);
        assert_ne!(
            unsteered.losses,
            InputLosses::default(),
            "{ppm} ppm unsteered"
        );
    }
}

/// A device on the output's clock, however late its blocks arrive, is
/// never steered: every sample is monitored as captured, in order.
#[test]
fn a_locked_input_monitors_bit_for_bit() {
    let run = run(0.0, 3_000_000, 120, true, true);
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
    // A fast input (more blocks than pops need), so the reader steers.
    for block in 0..20_000 {
        if block % 2 == 0 || block % 7 == 0 {
            core.produce_monitor(&raw, 1, &mut buf);
        }
        core.pop_monitor_stereo(&mut out);
    }
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        before
    );
}
