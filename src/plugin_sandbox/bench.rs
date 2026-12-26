//! The U0 benchmark: what the pipeline costs on this machine, before anything is built on it.
//! `cargo test --release bench_sandbox -- --ignored --nocapture --test-threads=1`, run alone.
//! Each row prints one `[sandbox-bench]` line; the pass rules are in the plan's "U0 gate and
//! report". A host child here is an echo that spins a tenth of the period, standing in for a
//! plugin. `smoke_song` is the row with real plugins: `bench_smoke_song_sandboxed`.

use super::child::spin_for;
use super::wire::{Replay, CHANNELS};
use super::Host;
use crate::platform::clock::now_ns;
use crate::platform::doorbell::{Doorbell, Sleeper, Wait};
use crate::platform::sleep::until_monotonic_ns;
use clap_abi::ClapPlugin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: u64 = 48_000;
/// How long each misses and loaded row runs.
const ROW_NS: u64 = 1_500_000_000;
/// The share of a period each child spends in its "plugin".
const CHILD_SPIN_PERCENT: u64 = 10;
const LANES: usize = 16;

fn ramp(frames: usize) -> Vec<f32> {
    (0..frames * CHANNELS).map(|i| i as f32).collect()
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Median and p99 of `samples`, sorted in place.
fn median_p99(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    (percentile(samples, 0.5), percentile(samples, 0.99))
}

/// `rounds` posts and rings from one thread against one sleeper running the child's loop; the
/// number of waits that timed out (a ring the sleeper missed). With `yields`, both sides yield
/// at random in the windows that matter: between the post and its ring, and between reading
/// the ring count and looking for work.
pub(super) fn doorbell_rounds(rounds: u64, yields: bool) -> u64 {
    struct Shared {
        bell: Doorbell,
        sleeper: Sleeper,
        posted: AtomicU64,
    }
    fn maybe_yield(yields: bool, rng: &mut u64) {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        if yields && *rng & 3 == 0 {
            std::thread::yield_now();
        }
    }
    let shared = Arc::new(Shared {
        bell: Doorbell::new(),
        sleeper: Sleeper::new().unwrap(),
        posted: AtomicU64::new(0),
    });
    let sleeper = {
        let shared = shared.clone();
        std::thread::spawn(move || {
            let (mut rng, mut done, mut lost) = (0x9E37_79B9_7F4A_7C15u64, 0, 0);
            let (bell, limit) = (&shared.bell, Duration::from_secs(1));
            while done < rounds {
                let seen = shared.bell.value();
                maybe_yield(yields, &mut rng);
                while done < shared.posted.load(Ordering::Acquire) {
                    done += 1;
                }
                if done < rounds && bell.wait(seen, limit, &shared.sleeper) == Wait::TimedOut {
                    lost += 1;
                }
            }
            lost
        })
    };
    let mut rng = 0xD1B5_4A32_D192_ED03u64;
    for round in 1..=rounds {
        shared.posted.store(round, Ordering::Release);
        maybe_yield(yields, &mut rng);
        shared.bell.ring(&shared.sleeper);
    }
    sleeper.join().unwrap()
}

/// One host child and the app's side of its pipeline: `w` counts the frames called so far.
struct Lane {
    host: Host,
    w: u64,
    last_seq: u64,
}

impl Lane {
    fn start() -> Self {
        Self {
            host: Host::start().expect("a host child starts"),
            w: 0,
            last_seq: 0,
        }
    }

    /// One audio call of `input.len() / CHANNELS` frames with the output delayed by `delay`
    /// frames. Returns the frames of the output that were not there yet. A refused post is a
    /// skipped job: the read then finds the frames missing and counts them.
    fn call(&mut self, delay: u64, input: &[f32], out: &mut [f32], spin_ns: u32) -> u64 {
        let wire = &*self.host.wire;
        let frames = (input.len() / CHANNELS) as u64;
        if let Some(seq) = wire.post(self.w, input, spin_ns, &Replay::default()) {
            self.last_seq = seq;
        }
        let mut late = 0;
        if self.w >= delay {
            let (from, end) = (self.w - delay, self.w - delay + frames);
            let ready = wire.done_end().clamp(from, end);
            if ready == end {
                wire.read_output(from, out);
            }
            late = end - ready;
        }
        self.w += frames;
        late
    }

    /// Waits until the child has finished everything posted.
    fn drain(&self) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.host.wire.done_seq() < self.last_seq {
            assert!(Instant::now() < until, "a host child stopped answering");
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

fn read_line(path: &str) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn header() {
    let power =
        crate::web_catalog::tools::run_raw(crate::web_catalog::tools::Invocation::for_program(
            "/usr/bin/powerprofilesctl".into(),
            ["get"],
        ))
        .map(|out| out.stdout.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    println!(
        "[sandbox-bench] power={power} cpus={} kernel={}",
        std::thread::available_parallelism().map_or(0, usize::from),
        read_line("/proc/sys/kernel/osrelease"),
    );
}

fn parent_call() {
    for frames in [64usize, 256, 1024] {
        let mut lane = Lane::start();
        let (input, mut out, mut copy) = (ramp(frames), ramp(frames), ramp(frames));
        let (mut calls, mut inproc) = (Vec::new(), Vec::new());
        let mut deadline = now_ns();
        for i in 0..3100 {
            deadline += 1_000_000;
            until_monotonic_ns(deadline);
            let started = Instant::now();
            lane.call(frames as u64, &input, &mut out, 0);
            let call = started.elapsed();
            let started = Instant::now();
            copy.copy_from_slice(std::hint::black_box(&input));
            std::hint::black_box(&copy);
            if i >= 100 {
                calls.push(call.as_secs_f64() * 1e6);
                inproc.push(started.elapsed().as_secs_f64() * 1e6);
            }
        }
        let (median, p99) = median_p99(&mut calls);
        let (inproc_median, _) = median_p99(&mut inproc);
        println!(
            "[sandbox-bench] parent_call frames={frames} median_us={median:.2} p99_us={p99:.2} \
             inproc_median_us={inproc_median:.2}"
        );
    }
}

/// A job with no work, posted to a sleeping child and spun on: wake, copy, publish. Meanwhile
/// `hogs` threads keep the cores busy.
fn child_overhead(hogs: usize) {
    let end = now_ns() + 5_000_000_000;
    let busy: Vec<_> = (0..hogs)
        .map(|_| std::thread::spawn(move || while now_ns() < end {}))
        .collect();
    let mut lane = Lane::start();
    let input = ramp(64);
    let mut samples = Vec::new();
    let mut deadline = now_ns();
    for i in 0..3100 {
        deadline += 1_000_000;
        until_monotonic_ns(deadline);
        let started = now_ns();
        let seq = lane
            .host
            .wire
            .post(lane.w, &input, 0, &Replay::default())
            .unwrap();
        lane.w += 64;
        let until = Instant::now() + Duration::from_secs(5);
        while lane.host.wire.done_seq() < seq {
            assert!(Instant::now() < until, "the child never finished");
            std::hint::spin_loop();
        }
        if i >= 100 {
            samples.push((now_ns() - started) as f64 / 1e3);
        }
    }
    let (median, p99) = median_p99(&mut samples);
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let worst = percentile(&samples, 1.0);
    println!(
        "[sandbox-bench] child_overhead hogs={hogs} median_us={median:.2} p99_us={p99:.2} \
         mean_us={mean:.2} worst_us={worst:.2}"
    );
    busy.into_iter().for_each(|hog| hog.join().unwrap());
}

fn spawn_cost() {
    let (mut times, mut rss_kib) = (Vec::new(), 0);
    for _ in 0..20 {
        let started = Instant::now();
        let mut lane = Lane::start();
        times.push(started.elapsed().as_secs_f64() * 1e3);
        // One job first: the pages a real call touches belong to the resident set.
        lane.call(0, &ramp(256), &mut ramp(256), 0);
        lane.drain();
        let status = read_line(&format!("/proc/{}/status", lane.host.id()));
        rss_kib = status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap_or(0);
    }
    let (median, p99) = median_p99(&mut times);
    println!("[sandbox-bench] spawn median_ms={median:.1} p99_ms={p99:.1} rss_kib={rss_kib}");
}

fn period_ns(frames: usize) -> u64 {
    frames as u64 * 1_000_000_000 / RATE
}

/// Calls `lanes` once per period for a row's length, `before` first in each period (the
/// loaded rows run the workers' share there). Returns (late frames, calls).
fn run_row(lanes: &mut [Lane], frames: usize, mut before: impl FnMut()) -> (u64, u64) {
    for lane in lanes.iter() {
        lane.drain();
    }
    let period = period_ns(frames);
    let spin_ns = (period * CHILD_SPIN_PERCENT / 100) as u32;
    let (input, mut out) = (ramp(frames), ramp(frames));
    let (mut late, mut calls) = (0, 0);
    let start = now_ns();
    let mut deadline = start;
    while now_ns() < start + ROW_NS {
        deadline += period;
        before();
        for lane in lanes.iter_mut() {
            late += lane.call(frames as u64, &input, &mut out, spin_ns);
            calls += 1;
        }
        until_monotonic_ns(deadline);
    }
    (late, calls)
}

fn misses(lanes: &mut [Lane], load: &str) {
    for children in [1usize, 8, 16] {
        for frames in [64usize, 128, 256, 1024] {
            let (late, calls) = run_row(&mut lanes[..children], frames, || {});
            println!(
                "[sandbox-bench] misses children={children} frames={frames} load={load} \
                 late_frames={late} calls={calls}"
            );
        }
    }
}

static TASK_SPIN_NS: AtomicU32 = AtomicU32::new(0);

/// A pool task standing in for a share of the period's mixing.
unsafe extern "C" fn spin_task(_plugin: *const ClapPlugin, _task: u32) {
    spin_for(TASK_SPIN_NS.load(Ordering::Relaxed));
}

/// The callback at `SCHED_FIFO` with the pool's workers joined to it, each spinning
/// `worker_load` percent of every period, then eight children called, as in a loaded session.
fn loaded(lanes: &mut [Lane]) {
    use crate::audio_backend::worker_context::{next_generation, WorkerContext, WorkerContextKind};
    use crate::rt_priority::{
        allow_realtime_in_this_test_run, raise_current_thread_priority, RtRole,
    };
    use crate::thread_pool::{pool_size_for, ThreadPool};

    allow_realtime_in_this_test_run();
    let rt = raise_current_thread_priority(RtRole::AudioCallback, None);
    eprintln!("sandbox bench: callback thread: {:?}", rt.outcome());
    child_overhead(std::thread::available_parallelism().map_or(1, usize::from));
    let workers = pool_size_for(crate::platform::cpu::performance_cores());
    let pool = ThreadPool::with_workers(workers);
    pool.set_worker_context(WorkerContext::new(
        next_generation(),
        WorkerContextKind::realtime(),
    ));
    let until = Instant::now() + Duration::from_secs(15);
    while pool.real_time_workers() < workers && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
        "sandbox bench: {} of {workers} pool workers are real-time",
        pool.real_time_workers()
    );
    let tasks = pool.real_time_workers() as u32 + 1;
    for frames in [64usize, 128, 256] {
        for worker_load in [50u64, 75] {
            TASK_SPIN_NS.store(
                (period_ns(frames) * worker_load / 100) as u32,
                Ordering::Relaxed,
            );
            let (late, calls) = run_row(&mut lanes[..8], frames, || {
                pool.execute(std::ptr::null(), spin_task, tasks);
            });
            println!(
                "[sandbox-bench] loaded children=8 frames={frames} worker_load={worker_load} \
                 late_frames={late} calls={calls}"
            );
        }
    }
}

pub(super) fn run() {
    header();
    parent_call();
    child_overhead(0);
    println!(
        "[sandbox-bench] doorbell rounds=10000000 lost={}",
        doorbell_rounds(10_000_000, false)
    );
    spawn_cost();
    let mut lanes: Vec<Lane> = (0..LANES).map(|_| Lane::start()).collect();
    misses(&mut lanes, "idle");
    let stress = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("stress"))
        .find(|p| crate::platform::fs::is_executable(p));
    match stress {
        Some(program) => {
            let _hogs = crate::web_catalog::tools::spawn_long_lived(&program, &["-c", "8"], &[])
                .expect("stress starts");
            misses(&mut lanes, "stress");
        }
        None => eprintln!("sandbox bench: stress is not installed; the stress rows are skipped"),
    }
    // On its own thread: the raise to real time belongs to that thread, not the test's.
    std::thread::scope(|scope| {
        scope.spawn(|| loaded(&mut lanes));
    });
}

/// The bundled effects the smoke row sandboxes, in turn.
const BUNDLED_EFFECTS: [(&str, &str, &str); 12] = [
    (
        "slimphonic_parametric_eq",
        "parametric_eq.clap",
        crate::BUNDLED_PARAMETRIC_EQ_ID,
    ),
    ("slimphonic_delay", "delay.clap", crate::BUNDLED_DELAY_ID),
    ("slimphonic_reverb", "reverb.clap", crate::BUNDLED_REVERB_ID),
    ("slimphonic_gate", "gate.clap", crate::BUNDLED_GATE_ID),
    (
        "slimphonic_compressor",
        "compressor.clap",
        crate::BUNDLED_COMPRESSOR_ID,
    ),
    (
        "slimphonic_limiter",
        "limiter.clap",
        crate::BUNDLED_LIMITER_ID,
    ),
    (
        "slimphonic_wummsgeber",
        "wummsgeber.clap",
        crate::BUNDLED_WUMMSGEBER_ID,
    ),
    (
        "slimphonic_saturation",
        "saturation.clap",
        crate::BUNDLED_SATURATION_ID,
    ),
    (
        "slimphonic_transient_shaper",
        "transient_shaper.clap",
        crate::BUNDLED_TRANSIENT_SHAPER_ID,
    ),
    ("slimphonic_chorus", "chorus.clap", crate::BUNDLED_CHORUS_ID),
    (
        "slimphonic_stereo_imager",
        "stereo_imager.clap",
        crate::BUNDLED_STEREO_IMAGER_ID,
    ),
    ("slimphonic_zuiver", "zuiver.clap", crate::BUNDLED_ZUIVER_ID),
];

/// The smoke song (`app_smoke`) on the fake backend with 16 bundled effects sandboxed at
/// `SMOKE_FRAMES`, 8 behind the song's own two on its track and 8 on Master, played in blocks
/// paced at real time on this (normal-priority) thread for `SMOKE_SECS`: how many frames
/// came back from the children too late, and how many calls found a ring full.
pub(super) fn smoke_song() {
    const SMOKE_FRAMES: usize = 256;
    const SMOKE_EFFECTS: usize = 16;
    const SMOKE_SECS: u64 = 20;
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).expect("fake device");
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    app.build_smoke_song().expect("the smoke song builds");
    let track = app.tracks[0].track.clone();
    let master = app
        .audio
        .as_ref()
        .expect("an engine")
        .master_effects
        .clone();
    let chains = [&track.effects, &*master];
    let mut slots = Vec::new();
    for i in 0..SMOKE_EFFECTS {
        let (dir, file, id) = BUNDLED_EFFECTS[i % BUNDLED_EFFECTS.len()];
        let source = super::tests::bundled(dir, file, id);
        let loaded = super::instantiate_effect(
            &source,
            file,
            48_000,
            None,
            crate::effects::EffectRole::Audio,
            super::Hosting::Sandboxed,
            Some(SMOKE_FRAMES as u32),
        )
        .expect("a bundled effect loads in a host child");
        let slot = crate::effects::EffectSlot::from_parts(
            file.to_string(),
            source,
            loaded.controls,
            loaded.plugin,
            loaded.native_gui,
            loaded.facts,
            None,
        );
        chains[i % 2].edit(|chain| chain.push(slot.clone()));
        slots.push(slot);
    }
    app.toggle_playback();
    app.publish_midi_notes(4.0);
    let period = period_ns(SMOKE_FRAMES);
    let blocks = SMOKE_SECS * RATE / SMOKE_FRAMES as u64;
    let start = now_ns();
    for block in 0..blocks {
        until_monotonic_ns(start + block * period);
        assert!(driver.pump(SMOKE_FRAMES), "the stream runs");
    }
    let (mut late, mut skipped) = (0, 0);
    for slot in &slots {
        let mut processor = slot.processor.lock_structural();
        let proxy = processor
            .as_any_mut()
            .downcast_mut::<super::proxy::SandboxedEffect>()
            .expect("a sandboxed effect");
        late += proxy.pipeline.late_frames();
        skipped += proxy.pipeline.skipped_calls();
    }
    println!(
        "[sandbox-bench] smoke effects={SMOKE_EFFECTS} frames={SMOKE_FRAMES} secs={SMOKE_SECS} \
         blocks={blocks} sandbox_late_frames={late} sandbox_skipped_calls={skipped}"
    );
}
