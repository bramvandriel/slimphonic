//! Rendering the track graph on the pool's workers.
//!
//! `plan_routing` already ordered the tracks (Kahn over audio and sidechain
//! edges); this module turns that order into a `thread_pool::Dag`, decides
//! how many workers the block needs, and wraps `render_track` as the task
//! `ThreadPool::run_dag` runs. The output is bit-identical to the serial
//! loop: execution order changes, summation order never does (a Bus pulls
//! its sources in `order`, Master sums after the join).
//!
//! A task is a track's position in `order`, so a successor always has the
//! larger number. Tracks left in a routing cycle are not in the Dag: they
//! run on the caller after the join, in `order`.

use super::*;
use crate::thread_pool::{Dag, ThreadPool, MAX_DAG_TASKS};
use std::time::Instant;

/// One scratch per pool slot: the caller (0) and every worker.
const SLOTS: usize = 1 + crate::thread_pool::MAX_WORKERS;

/// Audio time in a row that wants fewer workers before one is given back:
/// long enough that a cost spike between calmer stretches still finds them awake.
const FALL_AFTER_NS: f64 = 1e9;

/// Late chunks in a row that give a worker back (plan decision 19).
const LATE_CHUNKS_TO_BACK_OFF: u32 = 3;

/// Calm audio time before the contention cap takes one worker back.
const CALM_BEFORE_RISING: std::time::Duration = std::time::Duration::from_secs(5);

/// A serial block with the graph enabled times its tracks every this many blocks.
const SERIAL_MEASURE_EVERY: u32 = 8;

/// The Dag of one block and the callback's per-slot scratch; owned by the
/// callback, every buffer sized up front.
pub(super) struct GraphScratch {
    /// Slot `s` is only ever locked by the thread that has that slot, so the
    /// locks are never contended; they just let the task closure be `Sync`.
    pub(super) slots: Vec<Mutex<TaskScratch>>,
    /// Indexed by task (position in `order`, the processed prefix only).
    in_degree: Vec<u32>,
    successors: Vec<Vec<usize>>,
    caller_only: Vec<bool>,
    /// Tasks with no predecessor, the longest remaining path first.
    seed_order: Vec<usize>,
    /// Last block's cost per task, ns; a track never measured counts as the
    /// mean of the measured ones.
    cost: Vec<u64>,
    /// The cost of the longest chain that starts at the task.
    remaining: Vec<u64>,
    tasks: usize,
    total_ns: u64,
    critical_path_ns: u64,
    workers: Hysteresis,
    contention: ContentionCap,
    /// The last graph run had a late worker; read by the next chunk's `plan`.
    last_run_late: bool,
    /// Dags built so far (tests: a light song must build none).
    #[cfg(test)]
    pub(super) builds: u64,
    serial_tick: u32,
}

impl GraphScratch {
    pub(super) fn new() -> Self {
        let tracks = ROUTING_TRACKS_RESERVED;
        Self {
            slots: (0..SLOTS).map(|_| Mutex::new(TaskScratch::new())).collect(),
            in_degree: Vec::with_capacity(tracks),
            successors: (0..tracks)
                .map(|_| Vec::with_capacity(2 * ROUTING_EDGES_RESERVED))
                .collect(),
            caller_only: Vec::with_capacity(tracks),
            seed_order: Vec::with_capacity(tracks),
            cost: Vec::with_capacity(tracks),
            remaining: Vec::with_capacity(tracks),
            tasks: 0,
            total_ns: 0,
            critical_path_ns: 0,
            workers: Hysteresis::default(),
            contention: ContentionCap::new(crate::thread_pool::MAX_WORKERS, Instant::now()),
            last_run_late: false,
            #[cfg(test)]
            builds: 0,
            serial_tick: 0,
        }
    }

    /// Whether this serial block times its tracks: one in
    /// `SERIAL_MEASURE_EVERY`, so a light song pays two clock reads per
    /// track only now and then and a heavier block is still noticed.
    pub(super) fn measure_this_serial_block(&mut self) -> bool {
        let measure = self.serial_tick.is_multiple_of(SERIAL_MEASURE_EVERY);
        self.serial_tick = self.serial_tick.wrapping_add(1);
        measure
    }

    /// The callback thread's own scratch (slot 0).
    pub(super) fn caller(&mut self) -> &mut TaskScratch {
        self.slots[0]
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Builds the Dag over the Kahn-processed prefix of `routing.order`.
    fn build(&mut self, tracks: &[Arc<TrackHandle>], routing: &RoutingScratch) {
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let order = &routing.order;
        let m = order.iter().take_while(|&&i| routing.processed[i]).count();
        self.tasks = m;
        self.in_degree.clear();
        self.in_degree.resize(m, 0);
        if self.successors.len() < m {
            self.successors
                .resize_with(m, || Vec::with_capacity(2 * ROUTING_EDGES_RESERVED));
        }
        for list in self.successors.iter_mut() {
            list.clear();
        }
        self.caller_only.clear();
        self.cost.clear();
        for (p, &i) in order[..m].iter().enumerate() {
            for &j in &routing.combined_edges[i] {
                let q = routing.pos[j];
                if q < m {
                    self.successors[p].push(q);
                    self.in_degree[q] += 1;
                }
            }
            let track = &tracks[i];
            self.caller_only.push(track.process_on_caller());
            self.cost
                .push(u64::from(track.last_cost_ns.load(Ordering::Relaxed)));
        }
        let (sum, count) = self
            .cost
            .iter()
            .filter(|&&c| c > 0)
            .fold((0u64, 0u64), |(s, n), &c| (s + c, n + 1));
        let mean = sum.checked_div(count).unwrap_or(0);
        for c in self.cost.iter_mut().filter(|c| **c == 0) {
            *c = mean;
        }
        self.total_ns = self.cost.iter().sum();
        self.remaining.clear();
        self.remaining.resize(m, 0);
        for p in (0..m).rev() {
            let after = self.successors[p]
                .iter()
                .map(|&q| self.remaining[q])
                .max()
                .unwrap_or(0);
            self.remaining[p] = self.cost[p] + after;
        }
        self.critical_path_ns = self.remaining.iter().copied().max().unwrap_or(0);
        self.seed_order.clear();
        self.seed_order
            .extend((0..m).filter(|&p| self.in_degree[p] == 0));
        let remaining = &self.remaining;
        // Unstable: the stable sort allocates. The tie-break keeps it a pure
        // function of the costs.
        self.seed_order
            .sort_unstable_by(|&a, &b| remaining[b].cmp(&remaining[a]).then(a.cmp(&b)));
    }

    /// The worker count the hysteresis holds now.
    #[cfg(test)]
    pub(super) fn workers_now(&self) -> usize {
        self.workers.k
    }

    /// How many workers this chunk's tracks use, or `None` to render them
    /// serially on the callback thread. Builds the Dag when it says yes.
    pub(super) fn plan<'a>(
        &mut self,
        shared: &'a EngineShared,
        tracks: &[Arc<TrackHandle>],
        routing: &RoutingScratch,
        block: &BlockShape,
    ) -> Option<(&'a ThreadPool, usize)> {
        let cap = shared.graph_cap.load(Ordering::Relaxed) as usize;
        // A render (Export) is always serial: output is bit-identical either
        // way, so reconsider once live playback has proven itself.
        #[cfg(test)]
        let render_serial = block.rendering && !shared.graph_hooks.allow_render();
        #[cfg(not(test))]
        let render_serial = block.rendering;
        if cap == 0 || render_serial || block.out_channels > MAX_GRAPH_CHANNELS {
            self.workers.reset();
            return None;
        }
        let pool = pool(shared)?;
        self.contention.clamp_to(pool.worker_count());
        let late = std::mem::take(&mut self.last_run_late);
        let pressure = shared.take_cpu_pressure();
        let step = self.contention.update(Instant::now(), late, pressure);
        DropoutCounters::add(&shared.dropouts.graph_worker_late, u32::from(late));
        DropoutCounters::add(
            &shared.dropouts.graph_backoffs,
            u32::from(step == Step::Down),
        );
        let budget_ns = block.frames as f64 / block.sample_rate.max(1) as f64 * 1e9;
        #[cfg(test)]
        let forced = shared.graph_hooks.forced_k();
        #[cfg(not(test))]
        let forced: Option<usize> = None;
        // No worker is wanted while the last block's tracks fit the target:
        // skip the Dag. The costs are still measured by the serial path, so
        // a heavier block is noticed within `SERIAL_MEASURE_EVERY` blocks.
        if forced.is_none()
            && self.workers.k == 0
            && last_total_ns(tracks) as f64 <= budget_ns * crate::platform::GRAPH_TARGET_SHARE
        {
            return None;
        }
        self.build(tracks, routing);
        if self.tasks > MAX_DAG_TASKS {
            self.workers.reset();
            return None;
        }
        let cap = cap.min(pool.real_time_workers());
        // Tests force a count past the formula, the contention cap and the hysteresis.
        #[cfg(test)]
        if let Some(forced) = forced {
            let k = forced.min(cap);
            return (k > 0).then_some((pool, k));
        }
        let cap = cap.min(self.contention.cap());
        let wanted = workers_wanted(
            self.total_ns,
            self.critical_path_ns,
            budget_ns as u64,
            crate::platform::WAKE_P99_NS,
            self.seed_order.len(),
            cap,
        );
        let chunks_before_falling = (FALL_AFTER_NS / budget_ns).ceil().max(1.0) as u32;
        let k = self.workers.step(wanted, chunks_before_falling).min(cap);
        (k > 0).then_some((pool, k))
    }

    /// Runs the Dag over the caller and `k` workers, then the tracks left in
    /// a routing cycle on the caller. `Err` if a task panicked.
    pub(super) fn run(
        &mut self,
        pool: &ThreadPool,
        k: usize,
        ctx: &GraphCtx,
        order: &[usize],
    ) -> Result<(), crate::thread_pool::Panicked> {
        let frames = ctx.clock.frame_count * ctx.out_channels;
        // `&mut self`: no task is running, so no lock is taken here. Every
        // slot, not `..=k`: a task runs in its worker's slot, and the invited
        // workers are whichever are real-time, not the first `k`. Within the
        // reserved capacity, so nothing is allocated.
        for slot in &mut self.slots {
            let scratch = slot.get_mut().unwrap_or_else(|p| p.into_inner());
            if scratch.track.len() != frames {
                scratch.track.resize(frames, 0.0);
            }
        }
        let dag = Dag {
            in_degree: &self.in_degree,
            successors: &self.successors[..self.tasks],
            caller_only: &self.caller_only,
            seed_order: &self.seed_order,
        };
        let slots = &self.slots;
        let budget_ns =
            ctx.clock.frame_count as u64 * 1_000_000_000 / ctx.sample_rate.max(1) as u64;
        pool.set_late_after_ns(crate::platform::WAKE_P99_NS + budget_ns / 4);
        let result = pool.run_dag(k, &dag, &|task, slot| {
            run_task(order[task], slot, ctx, slots);
        });
        self.last_run_late = pool.last_run_was_late();
        result?;
        for &i in &order[self.tasks..] {
            render_measured(i, ctx, self.caller());
        }
        Ok(())
    }
}

/// The summed cost of every track's last measured block, ns: the cheap
/// stand-in for `build`'s total when deciding whether to build at all.
fn last_total_ns(tracks: &[Arc<TrackHandle>]) -> u64 {
    tracks
        .iter()
        .map(|t| u64::from(t.last_cost_ns.load(Ordering::Relaxed)))
        .sum()
}

/// What `plan` needs of the block.
pub(super) struct BlockShape {
    pub(super) frames: usize,
    pub(super) out_channels: usize,
    pub(super) sample_rate: u32,
    pub(super) rendering: bool,
}

/// One track as a Dag task, on the thread that has `slot`.
fn run_task(i: usize, slot: usize, ctx: &GraphCtx, slots: &[Mutex<TaskScratch>]) {
    let track = &ctx.tracks[i];
    // The GUI raised the flag after the Dag was built: a plugin that wants
    // one thread must not render here. One lost block, as in a swap.
    if slot != 0 && track.process_on_caller() {
        DropoutCounters::add(&ctx.shared.dropouts.lost_instrument_lock, 1);
        return;
    }
    let Ok(mut scratch) = slots[slot].try_lock_ignore_poison() else {
        panic!("graph slot {slot} ran two tasks at once");
    };
    crate::lock::as_audio_thread(|| render_measured(i, ctx, &mut scratch));
}

/// `render_track`, then its wall time into `last_cost_ns`.
pub(super) fn render_measured(i: usize, ctx: &GraphCtx, scratch: &mut TaskScratch) {
    let start = Instant::now();
    render_track(i, ctx, scratch);
    ctx.tracks[i].last_cost_ns.store(
        start.elapsed().as_nanos().clamp(1, u32::MAX as u128) as u32,
        Ordering::Relaxed,
    );
}

/// The pool the mixer's graph runs on: the one the plugins share, which
/// only exists once something built it (the callback never builds it).
fn pool(shared: &EngineShared) -> Option<&ThreadPool> {
    #[cfg(test)]
    if let Some(pool) = shared.graph_hooks.pool.get() {
        return Some(pool);
    }
    let _ = shared;
    crate::clap_host::global_thread_pool_if_built()
}

/// Rises at once, falls one step after `chunks_before_falling` chunks in a
/// row that wanted fewer: a track that is briefly cheap does not put workers
/// to sleep only to wake them again.
#[derive(Default)]
struct Hysteresis {
    k: usize,
    below: u32,
}

impl Hysteresis {
    fn step(&mut self, wanted: usize, chunks_before_falling: u32) -> usize {
        if wanted >= self.k {
            self.k = wanted;
            self.below = 0;
        } else {
            self.below += 1;
            if self.below >= chunks_before_falling {
                self.k -= 1;
                self.below = 0;
            }
        }
        self.k
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// What one `ContentionCap::update` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Hold,
    Down,
    Up,
}

/// The most workers other programs leave room for (plan decision 19): down
/// one at once when workers wake late in `LATE_CHUNKS_TO_BACK_OFF` chunks in a
/// row or the OS reports CPU pressure above `PSI_BACKOFF_AVG10`, up one per
/// `CALM_BEFORE_RISING` without either.
struct ContentionCap {
    cap: usize,
    max: usize,
    late_in_a_row: u32,
    calm_since: Instant,
}

impl ContentionCap {
    fn new(max: usize, now: Instant) -> Self {
        Self {
            cap: max,
            max,
            late_in_a_row: 0,
            calm_since: now,
        }
    }

    fn cap(&self) -> usize {
        self.cap
    }

    /// The pool's size, once known; a smaller one lowers the cap with it.
    fn clamp_to(&mut self, max: usize) {
        if max != self.max {
            self.max = max;
            self.cap = self.cap.min(max);
        }
    }

    /// Once a chunk: `late` if the last graph run had a late worker,
    /// `pressure` a new OS reading if one came since the last chunk.
    fn update(&mut self, now: Instant, late: bool, pressure: Option<f32>) -> Step {
        self.late_in_a_row = if late { self.late_in_a_row + 1 } else { 0 };
        let pressured = pressure.is_some_and(|p| p > crate::platform::PSI_BACKOFF_AVG10);
        if pressured || self.late_in_a_row >= LATE_CHUNKS_TO_BACK_OFF {
            self.late_in_a_row = 0;
            self.calm_since = now;
            if self.cap > 0 {
                self.cap -= 1;
                return Step::Down;
            }
            return Step::Hold;
        }
        if self.cap < self.max && now.duration_since(self.calm_since) >= CALM_BEFORE_RISING {
            self.cap += 1;
            self.calm_since = now;
            return Step::Up;
        }
        Step::Hold
    }
}

/// The workers the block needs plus one spare thread (plan decision 16).
/// `total_ns` is the last block's summed track cost, `critical_ns` its
/// longest chain, `ready_at_start` the tasks with no predecessor, `cap` the
/// most workers allowed. The caller counts as a thread but not as a worker,
/// so the spare is the count of threads itself: costs move from block to
/// block, and a greedy schedule over `p` threads only promises
/// `total / p + critical`, so a thread past `total / critical` still helps.
pub(super) fn workers_wanted(
    total_ns: u64,
    critical_ns: u64,
    budget_ns: u64,
    wake_ns: u64,
    ready_at_start: usize,
    cap: usize,
) -> usize {
    let target = budget_ns as f64 * crate::platform::GRAPH_TARGET_SHARE;
    // Every thread, the caller too, is charged one wake: conservative.
    let usable = target - wake_ns as f64;
    if usable <= 0.0 || total_ns as f64 <= target || ready_at_start < 2 || critical_ns == 0 {
        return 0;
    }
    let by_budget = (total_ns as f64 / usable).ceil() as usize;
    // One chain as long as the whole block gains nothing from a second thread.
    let by_chain = total_ns.div_ceil(critical_ns) as usize;
    if by_chain < 2 {
        return 0;
    }
    cap.min(by_budget).min(by_chain)
}

/// The most workers the mixer could use (plan decision 8) if all were
/// real-time (`backend_threads`: the threads the backend keeps busy per
/// block besides the callback, `AudioStream::backend_threads`): the number of pool workers worth asking RealtimeKit for.
pub(crate) fn graph_need(
    setting_on: bool,
    pool_size: usize,
    performance_cores: usize,
    live_captures: usize,
    backend_threads: usize,
) -> usize {
    if !setting_on {
        return 0;
    }
    // At least one core stays free of real-time work for the GUI, plugin
    // windows, the fd waker and MIDI.
    let free = performance_cores.saturating_sub(2 + live_captures + backend_threads);
    pool_size.min(free)
}

/// The most workers the mixer may use, recomputed by the GUI once a frame:
/// its need, held to the workers that are real-time. `setting_on` is the
/// user's Threads setting.
pub(crate) fn graph_cap(
    setting_on: bool,
    pool_size: usize,
    performance_cores: usize,
    live_captures: usize,
    backend_threads: usize,
    real_time_workers: usize,
) -> usize {
    graph_need(
        setting_on,
        pool_size,
        performance_cores,
        live_captures,
        backend_threads,
    )
    .min(real_time_workers)
}

/// Test switches for the graph: a private pool and a forced worker count.
#[cfg(test)]
pub(super) struct GraphHooks {
    pub(super) pool: std::sync::OnceLock<Arc<ThreadPool>>,
    /// Negative: let the formula decide.
    force_k: std::sync::atomic::AtomicI64,
    /// Lets a render (the fixture's stem taps) run on the graph.
    allow_render: AtomicBool,
}

#[cfg(test)]
impl GraphHooks {
    pub(super) fn new() -> Self {
        Self {
            pool: std::sync::OnceLock::new(),
            force_k: std::sync::atomic::AtomicI64::new(-1),
            allow_render: AtomicBool::new(false),
        }
    }

    fn allow_render(&self) -> bool {
        self.allow_render.load(Ordering::Relaxed)
    }

    pub(super) fn set_allow_render(&self, allow: bool) {
        self.allow_render.store(allow, Ordering::Relaxed);
    }

    fn forced_k(&self) -> Option<usize> {
        usize::try_from(self.force_k.load(Ordering::Relaxed)).ok()
    }

    pub(super) fn force_k(&self, k: Option<usize>) {
        self.force_k
            .store(k.map_or(-1, |k| k as i64), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_count_rises_at_once_and_falls_one_step_after_eight_calmer_chunks() {
        let mut workers = Hysteresis::default();
        assert_eq!(workers.step(0, 8), 0, "a stream starts with none");
        assert_eq!(workers.step(3, 8), 3, "up at once");
        for chunk in 1..8 {
            assert_eq!(workers.step(1, 8), 3, "calmer chunk {chunk}");
        }
        assert_eq!(workers.step(1, 8), 2, "the eighth gives one back");
        for _ in 1..8 {
            assert_eq!(workers.step(1, 8), 2);
        }
        assert_eq!(workers.step(1, 8), 1);
        assert_eq!(workers.step(1, 8), 1, "it stops at what is wanted");
    }

    #[test]
    fn the_contention_cap_falls_after_three_late_chunks_and_rises_after_five_calm_seconds() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut cap = ContentionCap::new(6, t0);
        cap.clamp_to(4);
        assert_eq!(cap.cap(), 4, "the pool's size");
        assert_eq!(
            cap.update(at(1), true, None),
            Step::Hold,
            "one late chunk moves nothing"
        );
        assert_eq!(cap.update(at(2), true, None), Step::Hold);
        assert_eq!(
            cap.update(at(3), false, None),
            Step::Hold,
            "an on-time chunk restarts"
        );
        assert_eq!(cap.update(at(4), true, None), Step::Hold);
        assert_eq!(cap.update(at(5), true, None), Step::Hold);
        assert_eq!(cap.update(at(6), true, None), Step::Down, "three in a row");
        assert_eq!(cap.cap(), 3);
        assert_eq!(
            cap.update(at(4_999), false, None),
            Step::Hold,
            "not yet 5 s calm"
        );
        assert_eq!(cap.update(at(5_006), false, None), Step::Up);
        assert_eq!(cap.cap(), 4);
        assert_eq!(
            cap.update(at(20_000), false, None),
            Step::Hold,
            "never above the pool"
        );
    }

    #[test]
    fn cpu_pressure_above_the_limit_lowers_the_cap_at_once_and_stops_at_zero() {
        let t0 = Instant::now();
        let mut cap = ContentionCap::new(2, t0);
        let limit = crate::platform::PSI_BACKOFF_AVG10;
        assert_eq!(
            cap.update(t0, false, Some(limit)),
            Step::Hold,
            "at the limit"
        );
        assert_eq!(cap.update(t0, false, Some(limit + 1.0)), Step::Down);
        assert_eq!(cap.update(t0, false, Some(limit + 1.0)), Step::Down);
        assert_eq!(
            cap.update(t0, false, Some(90.0)),
            Step::Hold,
            "already zero"
        );
        assert_eq!(cap.cap(), 0);
        let later = t0 + CALM_BEFORE_RISING;
        assert_eq!(
            cap.update(later, false, Some(1.0)),
            Step::Up,
            "calm since the last one"
        );
    }

    #[test]
    fn a_busy_chunk_in_between_restarts_the_count_of_calmer_ones() {
        let mut workers = Hysteresis::default();
        workers.step(2, 8);
        for _ in 0..7 {
            workers.step(0, 8);
        }
        assert_eq!(workers.step(2, 8), 2);
        for _ in 0..7 {
            assert_eq!(workers.step(0, 8), 2);
        }
        assert_eq!(workers.step(0, 8), 1);
    }
}
