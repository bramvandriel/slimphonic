//! Decoded, device-rate audio kept in memory: the cache the frozen player and the clip
//! player share, and the worker that decodes a library sample off the GUI thread.

use crate::audio::{self, AudioBuffer};
use crate::clip_mix::{ClipEdits, RATIO_Q_ONE};
use sample_asset::{bake, with_mirror, BakeRequest, Measures, SampleAsset, SampleEdits};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use crate::one_shot::WorkerThread;

/// Buffers by key, each with the device rate it was resampled to: a lookup at another rate
/// misses, so a rate change decodes again.
pub(crate) struct DecodedAudioCache<K> {
    buffers: HashMap<K, (u32, Arc<AudioBuffer>)>,
}

impl<K: Hash + Eq + Copy> Default for DecodedAudioCache<K> {
    fn default() -> Self {
        Self {
            buffers: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Copy> DecodedAudioCache<K> {
    /// The buffer for `key` if it was decoded for `rate`.
    pub(crate) fn get(&self, key: &K, rate: u32) -> Option<&Arc<AudioBuffer>> {
        self.buffers
            .get(key)
            .filter(|(cached, _)| *cached == rate)
            .map(|(_, buffer)| buffer)
    }

    pub(crate) fn insert(&mut self, key: K, rate: u32, buffer: Arc<AudioBuffer>) {
        self.buffers.insert(key, (rate, buffer));
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &K> {
        self.buffers.keys()
    }

    /// The prune hook: drops every buffer whose key `keep` refuses.
    pub(crate) fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        self.buffers.retain(|key, _| keep(key));
    }

    pub(crate) fn clear(&mut self) {
        self.buffers.clear();
    }

    /// Bytes held for `keys` (any rate), each key counted once.
    pub(crate) fn bytes_of(&self, keys: impl IntoIterator<Item = K>) -> usize {
        let mut seen = std::collections::HashSet::new();
        keys.into_iter()
            .filter(|key| seen.insert(*key))
            .filter_map(|key| self.buffers.get(&key))
            .map(|(_, buffer)| buffer.samples.len() * std::mem::size_of::<f32>())
            .sum()
    }
}

/// What a clip's prepared sound depends on, and all of it: a library sample, its played ratio
/// (`clip_mix::ratio_q`) and its edits, those without effect at their default. Reverse and
/// Normalize are not in it: the one reads the buffer's mirror, the other is a gain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ClipAudioKey {
    pub sample_id: u64,
    pub ratio_q: u32,
    pub edits: ClipEdits,
}

impl ClipAudioKey {
    /// What `inst` plays at `ratio`, its `played_ratio`.
    pub(crate) fn of(inst: &crate::SampleClipInstance, ratio: f64) -> Self {
        let mut edits = inst.edits;
        let ratio_q = crate::clip_mix::ratio_q(ratio);
        // As on tape alone the bake still stretches, by a hair (the ratio is quantised), except at
        // whole octaves; the onsets are kept there whatever the switch says.
        edits.keep_onsets |= !edits.onsets_matter(ratio_q);
        // The ratio holds what it does to the sound.
        edits.keep_length = ClipEdits::PLAIN.keep_length;
        Self {
            sample_id: inst.sample_id,
            ratio_q,
            edits,
        }
    }

    /// The file as it is.
    pub(crate) fn plain(sample_id: u64) -> Self {
        Self {
            sample_id,
            ratio_q: RATIO_Q_ONE,
            edits: ClipEdits::default(),
        }
    }

    pub(crate) fn is_plain(&self) -> bool {
        *self == Self::plain(self.sample_id)
    }

    /// Neither stretched nor tuned, so a quick render would be the full one.
    fn renders_once(&self) -> bool {
        self.ratio_q == RATIO_Q_ONE && self.edits.tune_cents == 0
    }

    /// Whether both sounds are equally long, frame for frame the same moment of the sample, and
    /// at one pitch: a clip never plays on out of tune.
    pub(crate) fn same_length(&self, other: &Self) -> bool {
        let of = |key: &Self| (key.sample_id, key.ratio_q, key.edits.tune_cents);
        of(self) == of(other)
    }
}

/// One render the app wants.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WantedKey {
    pub key: ClipAudioKey,
    pub rate: u32,
    pub path: PathBuf,
}

/// What the app tells the worker.
enum Request {
    /// The whole set of renders still wanted: a queued job whose key is missing from it
    /// is dropped, a key the worker does not know yet gets its jobs.
    Wanted { keys: Vec<WantedKey> },
}

/// Which pass of a stretched key a reply is; an unstretched one has only `Full`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quality {
    Quick,
    Full,
}

/// Where the attacks Keep onsets kept sound in a full render, in its seconds, forward; `None`
/// when there were too many for the stretch and it kept none.
pub(crate) type KeptOnsets = Option<Vec<f32>>;

/// A finished buffer and, always (any one answer may come alone), the measures of the source after
/// Remove DC, before the stretch.
pub(crate) type Rendered = (Arc<AudioBuffer>, Measures, KeptOnsets);

pub(crate) enum DecodeResult {
    Ok(Rendered),
    /// The key is not wanted any more (or its job was not run): not a failure.
    Superseded,
    Err(String),
}

/// A finished job, applied by `poll`.
pub(crate) struct Decoded {
    pub key: ClipAudioKey,
    pub rate: u32,
    pub path: PathBuf,
    pub quality: Quality,
    /// Frames of the decoded original the render came from (`Ok` only).
    pub original_frames: usize,
    /// Invalid samples (NaN, infinite, absurdly large) this job's decode of the file replaced
    /// with silence; 0 when the job found the original already decoded, so a file is told
    /// once.
    pub invalid_samples: u64,
    pub result: DecodeResult,
}

struct Live {
    worker: WorkerThread<Request, Decoded>,
    /// Set after every send: a running full render looks at it to see whether to yield.
    new_request: Arc<AtomicBool>,
}

/// Decodes and renders library samples on one background thread (the waveform overview
/// worker's shape: one thread, started on the first request, ordinary priority). Every
/// stretched key is rendered twice, quick then full, and every quick job runs before any
/// full one. The caller keeps track of what it asked for.
#[derive(Default)]
pub(crate) struct ClipDecodeWorker {
    ctx: Option<egui::Context>,
    live: Option<Live>,
    /// Replies read off a thread that died, handed out by the next `poll`.
    backlog: Vec<Decoded>,
    hook: Arc<hook::Hook>,
}

impl ClipDecodeWorker {
    /// Asks the GUI for a frame `secs` from now (nothing before a context is set).
    pub(crate) fn wake_after(&self, secs: f64) {
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(secs));
        }
    }

    /// Called once per frame: the worker wakes the GUI when a decode lands.
    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
    }

    /// Tells the worker the whole set of renders still wanted.
    pub(crate) fn want(&mut self, keys: Vec<WantedKey>) {
        let ctx = self.ctx.clone();
        let hook = self.hook.clone();
        // The caller sends the whole wanted set each time, so a new thread loses nothing.
        if self.live.as_ref().is_some_and(|l| l.worker.is_dead()) {
            eprintln!("clip decode: the decode thread died, starting a new one");
            self.backlog.extend(
                self.live
                    .take()
                    .into_iter()
                    .flat_map(|l| l.worker.replies()),
            );
        }
        let live = self.live.get_or_insert_with(|| spawn(ctx, hook));
        live.worker.send(Request::Wanted { keys });
        live.new_request.store(true, Ordering::Release);
    }

    /// Every reply that arrived since the last call.
    pub(crate) fn poll(&mut self) -> Vec<Decoded> {
        let fresh = self.live.as_ref().map(|live| live.worker.replies());
        let mut got = std::mem::take(&mut self.backlog);
        got.extend(fresh.into_iter().flatten());
        got
    }
}

/// The file at `rate`, stretched to `ratio_q` from the decoded original (never from an
/// earlier render), its attacks kept by the onset detector.
#[cfg(test)]
pub(crate) fn render(
    path: &std::path::Path,
    rate: u32,
    ratio_q: u32,
) -> Result<Arc<AudioBuffer>, String> {
    let original = audio::load_audio_file_resampled(path, rate)?;
    let key = ClipAudioKey {
        ratio_q,
        ..ClipAudioKey::plain(0)
    };
    prepared(&original, rate, &key, Quality::Full, &|| false)
        .map(|(buffer, ..)| buffer)
        .ok_or_else(|| "the stretch was aborted".to_string())
}

/// What a clip plays of `original` under `key`, always from the decoded original, never from
/// an earlier render, with the mirror a reversed clip reads unless the sample is too long to
/// reverse. `None` is an abort.
fn prepared(
    original: &Arc<AudioBuffer>,
    rate: u32,
    key: &ClipAudioKey,
    quality: Quality,
    abort: &dyn Fn() -> bool,
) -> Option<Rendered> {
    let source = original.played(false);
    let mirrored = sample_asset::reversible(source.len() / 2, rate);
    if key.is_plain() && !mirrored {
        let measures = sample_asset::measure(source, 2, false);
        return Some((original.clone(), measures, Some(Vec::new())));
    }
    let request = BakeRequest {
        edits: SampleEdits {
            swap_stereo: key.edits.swap_stereo,
            remove_dc_offset: key.edits.remove_dc,
            ..SampleEdits::default()
        },
        ratio: f64::from(key.ratio_q) / f64::from(RATIO_Q_ONE),
        // The ratio holds a tape-like tune's length already.
        tune_cents: key.edits.tune_cents,
        keep_onsets: key.edits.keep_onsets,
        quick: quality == Quality::Quick,
    };
    let mut source = SampleAsset::new(2, rate, source.to_vec());
    source.set_edits(request.edits);
    // Always, not only for a normalized clip: turning Normalize on renders nothing.
    let measures = source.measures();
    let baked = bake(source, &request, abort)?;
    // Through the map: between the kept attacks the stretch is not even.
    let played = |at| (baked.map.as_ref()).map_or(at, |map| map.map_frame(at));
    let secs = |at: usize| (played(at as f64) / f64::from(rate)) as f32;
    let onsets = baked.onsets.map(|at| at.into_iter().map(secs).collect());
    let mut asset = SampleAsset::new(2, rate, baked.samples);
    let frames = asset.frame_count();
    if mirrored {
        asset = with_mirror(&asset);
    }
    let samples = asset.into_raw_data();
    let buffer = Arc::new(AudioBuffer { samples, frames });
    Some((buffer, measures, onsets))
}

struct Job {
    key: WantedKey,
    quality: Quality,
}

/// The worker thread's bookkeeping.
struct State {
    wanted: HashSet<WantedKey>,
    /// Unstretched and quick renders.
    quick: VecDeque<Job>,
    full: VecDeque<Job>,
    running: Option<WantedKey>,
    /// The decoded original of every sample with a job queued or running, by (path, rate).
    originals: HashMap<(PathBuf, u32), Arc<AudioBuffer>>,
    reply_tx: Sender<Decoded>,
    ctx: Option<egui::Context>,
}

impl State {
    fn reply(
        &self,
        key: &WantedKey,
        quality: Quality,
        (frames, invalid_samples): (usize, u64),
        result: DecodeResult,
    ) {
        let reply = Decoded {
            key: key.key,
            rate: key.rate,
            path: key.path.clone(),
            quality,
            original_frames: frames,
            invalid_samples,
            result,
        };
        // A gone receiver means the app is closing; the loop ends at its next recv.
        let _ = self.reply_tx.send(reply);
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }

    /// Takes every request that arrived (and `first`, already received), in order: drops
    /// the queued jobs no longer wanted (one `Superseded` per key) and queues the jobs of
    /// new keys. True when that queued a quick job.
    fn absorb(&mut self, first: Option<Request>, rx: &Receiver<Request>) -> bool {
        let mut new_quick = false;
        for Request::Wanted { keys } in first.into_iter().chain(rx.try_iter()) {
            self.wanted = keys.iter().cloned().collect();
            let mut dropped: Vec<WantedKey> = Vec::new();
            for queue in [&mut self.quick, &mut self.full] {
                queue.retain(|job| {
                    let keep = self.wanted.contains(&job.key);
                    if !keep && !dropped.contains(&job.key) {
                        dropped.push(job.key.clone());
                    }
                    keep
                });
            }
            for key in dropped {
                // The running job answers for its key when it ends.
                if self.running.as_ref() != Some(&key) {
                    self.reply(&key, Quality::Full, (0, 0), DecodeResult::Superseded);
                }
            }
            let mut known: HashSet<WantedKey> = self
                .quick
                .iter()
                .chain(self.full.iter())
                .map(|job| job.key.clone())
                .collect();
            known.extend(self.running.clone());
            for key in keys {
                if !known.insert(key.clone()) {
                    continue;
                }
                new_quick = true;
                if key.key.renders_once() {
                    self.quick.push_back(Job {
                        key,
                        quality: Quality::Full,
                    });
                } else {
                    self.quick.push_back(Job {
                        key: key.clone(),
                        quality: Quality::Quick,
                    });
                    self.full.push_back(Job {
                        key,
                        quality: Quality::Full,
                    });
                }
            }
        }
        self.prune_originals();
        new_quick
    }

    fn prune_originals(&mut self) {
        let used: HashSet<(PathBuf, u32)> = self
            .quick
            .iter()
            .chain(self.full.iter())
            .map(|job| &job.key)
            .chain(self.running.as_ref())
            .map(|key| (key.path.clone(), key.rate))
            .collect();
        self.originals.retain(|k, _| used.contains(k));
    }
}

/// The decoded original of `key`, from the worker's keep or the file, with the count of
/// invalid samples that decode replaced (0 from the keep: it was told when decoded).
fn original_of(
    state: &RefCell<State>,
    key: &WantedKey,
    hook: &hook::Hook,
) -> Result<(Arc<AudioBuffer>, u64), String> {
    let at = (key.path.clone(), key.rate);
    if let Some(original) = state.borrow().originals.get(&at) {
        return Ok((original.clone(), 0));
    }
    hook.decoded();
    // A decoder that panics on a corrupt file is that file's failure only.
    let (original, invalid) =
        std::panic::catch_unwind(|| audio::load_resampled(&key.path, key.rate, None))
            .unwrap_or_else(|_| Err("the decoder failed".to_string()))?;
    state.borrow_mut().originals.insert(at, original.clone());
    Ok((original, invalid))
}

/// What a job came to.
enum Outcome {
    /// The result, the original's frames and the invalid samples its decode replaced.
    Done(Result<Rendered, String>, (usize, u64)),
    /// A full render stopped for a new quick job: queue it again.
    Yielded,
}

fn run_job(
    state: &RefCell<State>,
    new_request: &AtomicBool,
    req_rx: &Receiver<Request>,
    hook: &hook::Hook,
    job: &Job,
) -> Outcome {
    let (original, invalid) = match original_of(state, &job.key, hook) {
        Ok(original) => original,
        Err(e) => return Outcome::Done(Err(e), (0, 0)),
    };
    let original_frames = (original.frames, invalid);
    let stop = Cell::new(false);
    let in_render = Cell::new(false);
    // Only a full render yields: it stops for a new quick job, or when nobody wants it.
    let abort = || {
        if job.quality == Quality::Quick {
            return false;
        }
        if !in_render.replace(true) {
            hook.inside_full();
        }
        if new_request.swap(false, Ordering::Acquire) {
            let mut s = state.borrow_mut();
            if s.absorb(None, req_rx) || !s.wanted.contains(&job.key) {
                stop.set(true);
            }
        }
        stop.get()
    };
    let rendered = std::panic::catch_unwind(AssertUnwindSafe(|| {
        prepared(&original, job.key.rate, &job.key.key, job.quality, &abort)
    }));
    match rendered {
        Ok(Some(rendered)) => Outcome::Done(Ok(rendered), original_frames),
        Ok(None) if stop.get() => Outcome::Yielded,
        Ok(None) => Outcome::Done(Err("the stretch was aborted".to_string()), original_frames),
        Err(_) => Outcome::Done(Err("the decoder failed".to_string()), original_frames),
    }
}

fn worker_loop(
    req_rx: Receiver<Request>,
    reply_tx: Sender<Decoded>,
    ctx: Option<egui::Context>,
    new_request: Arc<AtomicBool>,
    hook: Arc<hook::Hook>,
) {
    let state = RefCell::new(State {
        wanted: HashSet::new(),
        quick: VecDeque::new(),
        full: VecDeque::new(),
        running: None,
        originals: HashMap::new(),
        reply_tx,
        ctx,
    });
    loop {
        new_request.swap(false, Ordering::Acquire);
        let idle = {
            let s = state.borrow();
            s.quick.is_empty() && s.full.is_empty()
        };
        let first = if idle {
            match req_rx.recv() {
                Ok(request) => Some(request),
                Err(_) => return,
            }
        } else {
            None
        };
        hook.before_job();
        let job = {
            let mut s = state.borrow_mut();
            s.absorb(first, &req_rx);
            let job = s.quick.pop_front().or_else(|| s.full.pop_front());
            s.running = job.as_ref().map(|j| j.key.clone());
            job
        };
        let Some(job) = job else { continue };
        let outcome = run_job(&state, &new_request, &req_rx, &hook, &job);
        let mut s = state.borrow_mut();
        s.absorb(None, &req_rx);
        s.running = None;
        if !s.wanted.contains(&job.key) {
            s.reply(&job.key, job.quality, (0, 0), DecodeResult::Superseded);
        } else {
            match outcome {
                Outcome::Yielded => s.full.push_back(job),
                Outcome::Done(result, counts) => {
                    let result = match result {
                        Ok(rendered) => DecodeResult::Ok(rendered),
                        Err(e) => DecodeResult::Err(e),
                    };
                    s.reply(&job.key, job.quality, counts, result);
                }
            }
        }
        s.prune_originals();
    }
}

fn spawn(ctx: Option<egui::Context>, hook: Arc<hook::Hook>) -> Live {
    let new_request = Arc::new(AtomicBool::new(false));
    let flag = new_request.clone();
    let worker = WorkerThread::spawn("clip-decode", move |req_rx, reply_tx| {
        worker_loop(req_rx, reply_tx, ctx, flag, hook)
    });
    Live {
        worker,
        new_request,
    }
}

/// Test hooks into the worker: a count of file decodes and gates that hold it. Empty in
/// a release build.
#[cfg(not(test))]
mod hook {
    #[derive(Default)]
    pub(super) struct Hook;

    impl Hook {
        pub(super) fn before_job(&self) {}
        pub(super) fn inside_full(&self) {}
        pub(super) fn decoded(&self) {}
    }
}

#[cfg(test)]
pub(crate) mod hook {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};

    /// Blocks `wait` while closed.
    pub(crate) struct Gate {
        open: Mutex<bool>,
        changed: Condvar,
    }

    impl Default for Gate {
        fn default() -> Self {
            Self {
                open: Mutex::new(true),
                changed: Condvar::new(),
            }
        }
    }

    impl Gate {
        pub(crate) fn close(&self) {
            *self.open.lock().unwrap() = false;
        }

        pub(crate) fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }

        fn wait(&self) {
            let guard = self.open.lock().unwrap();
            let (_guard, timeout) = self
                .changed
                .wait_timeout_while(guard, std::time::Duration::from_secs(30), |open| !*open)
                .unwrap();
            assert!(!timeout.timed_out(), "a test left the worker held");
        }
    }

    #[derive(Default)]
    pub(crate) struct Hook {
        /// Closed: the worker waits after receiving a request, before reading the rest.
        pub(crate) before_job: Gate,
        /// Closed: a full render waits at its first abort check.
        pub(crate) in_full: Gate,
        /// Files decoded so far.
        pub(crate) decodes: AtomicUsize,
        /// Full renders that reached their first abort check.
        pub(crate) full_renders: AtomicUsize,
    }

    impl Hook {
        pub(super) fn before_job(&self) {
            self.before_job.wait();
        }

        pub(super) fn inside_full(&self) {
            self.full_renders.fetch_add(1, Ordering::SeqCst);
            self.in_full.wait();
        }

        pub(super) fn decoded(&self) {
            self.decodes.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
impl ClipDecodeWorker {
    pub(crate) fn hook(&self) -> Arc<hook::Hook> {
        self.hook.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(frames: usize) -> Arc<AudioBuffer> {
        Arc::new(AudioBuffer {
            samples: vec![0.0; frames * 2],
            frames,
        })
    }

    #[test]
    fn a_buffer_is_served_only_at_the_rate_it_was_decoded_for() {
        let mut cache = DecodedAudioCache::default();
        cache.insert(7u64, 48_000, buffer(10));
        assert!(cache.get(&7, 48_000).is_some());
        assert!(
            cache.get(&7, 44_100).is_none(),
            "another rate decodes again"
        );
        assert!(cache.get(&8, 48_000).is_none());
    }

    #[test]
    fn retain_drops_the_keys_the_prune_hook_refuses() {
        let mut cache = DecodedAudioCache::default();
        for key in 1u64..=4 {
            cache.insert(key, 48_000, buffer(10));
        }
        cache.retain(|key| key % 2 == 0);
        let mut left: Vec<u64> = cache.keys().copied().collect();
        left.sort_unstable();
        assert_eq!(left, [2, 4]);
    }

    #[test]
    fn bytes_count_each_named_key_once() {
        let mut cache = DecodedAudioCache::default();
        cache.insert(1u64, 48_000, buffer(100));
        cache.insert(2u64, 48_000, buffer(50));
        assert_eq!(cache.bytes_of([1, 1, 2, 3]), 150 * 2 * 4);
    }

    /// A temp stereo wav of `frames` at 48 kHz, removed on drop.
    struct TempWav(PathBuf);

    impl TempWav {
        fn new(name: &str, frames: usize) -> Self {
            let path = std::env::temp_dir().join(format!(
                "slimphonic_decoded_{name}_{}.wav",
                std::process::id()
            ));
            let samples = crate::audio::test_signal::stereo(frames);
            wav_writer::write_wav_f32(&path, 2, 48_000, &samples).unwrap();
            Self(path)
        }
    }

    impl Drop for TempWav {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }

    fn wanted(sample_id: u64, ratio_q: u32, wav: &TempWav) -> WantedKey {
        WantedKey {
            key: ClipAudioKey {
                ratio_q,
                ..ClipAudioKey::plain(sample_id)
            },
            rate: 48_000,
            path: wav.0.clone(),
        }
    }

    /// The next `count` replies, in arrival order.
    fn replies(worker: &mut ClipDecodeWorker, count: usize) -> Vec<Decoded> {
        let mut got = Vec::new();
        for _ in 0..4_000 {
            got.extend(worker.poll());
            if got.len() >= count {
                return got;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the worker answered {} of {count}", got.len());
    }

    fn waited_for(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..4_000 {
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never happened: {what}");
    }

    fn buffer_of(decoded: Decoded) -> Arc<AudioBuffer> {
        match decoded.result {
            DecodeResult::Ok((buffer, ..)) => buffer,
            DecodeResult::Superseded => panic!("superseded"),
            DecodeResult::Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn a_decode_worker_that_died_is_restarted_on_the_next_request() {
        let wav = TempWav::new("died", 4_800);
        let mut worker = ClipDecodeWorker::default();
        let dead = WorkerThread::spawn("decode_test_dead", |_, _| {});
        while !dead.is_dead() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        worker.live = Some(Live {
            worker: dead,
            new_request: Arc::new(AtomicBool::new(false)),
        });
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        assert_eq!(replies(&mut worker, 2).len(), 2);
    }

    #[test]
    fn the_worker_answers_a_stretched_key_with_round_n_times_ratio_frames() {
        let wav = TempWav::new("frames", 24_000);
        let mut worker = ClipDecodeWorker::default();
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        let mut both = replies(&mut worker, 2);
        assert_eq!(both[0].quality, Quality::Quick);
        assert_eq!(both[1].quality, Quality::Full);
        assert_eq!(both[1].key.ratio_q, crate::clip_mix::ratio_q(1.5));
        assert_eq!(both[1].original_frames, 24_000);
        for decoded in both.drain(..) {
            let buffer = buffer_of(decoded);
            assert_eq!(buffer.frames, 36_000);
            assert_eq!(buffer.played(false).len(), 72_000);
        }
    }

    #[test]
    fn a_full_render_says_where_its_kept_attacks_sound_or_that_it_kept_none() {
        // Close hits, then far ones: a plain ratio would put the later ones elsewhere.
        let apart = [12_000, 18_000, 24_000, 30_000, 60_000];
        let dense: Vec<usize> = (1..24).map(|k| k * 4_000).collect();
        for (hits, kept) in [(&apart[..], true), (&dense[..], false)] {
            let hit = |i: usize| {
                let since = hits.iter().filter(|&&at| at <= i).max().map(|at| i - at);
                let level = since.map_or(0.0, |s| (-(s as f32) / 600.0).exp());
                level * (i as f32 * 1.7).sin()
            };
            let samples: Vec<f32> = (0..96_000).flat_map(|i| [hit(i); 2]).collect();
            let original = Arc::new(AudioBuffer {
                frames: 96_000,
                samples,
            });
            let key = ClipAudioKey {
                ratio_q: crate::clip_mix::ratio_q(1.5),
                ..ClipAudioKey::plain(0)
            };
            let full = prepared(&original, 48_000, &key, Quality::Full, &|| false);
            let (buffer, _, onsets) = full.unwrap();
            assert_eq!(onsets.is_some(), kept);
            let Some(onsets) = onsets else { continue };
            assert_eq!(onsets.len(), hits.len(), "{onsets:?}");
            for at in onsets {
                let at = (at * 48_000.0) as usize;
                let loudest = |from: usize, to: usize| {
                    let part = &buffer.samples[2 * from..2 * to];
                    part.iter().fold(0.0f32, |m, s| m.max(s.abs()))
                };
                assert!(loudest(at, at + 200) > 0.8 && loudest(at - 300, at - 50) < 0.1);
            }
        }
    }

    #[test]
    fn a_sample_under_a_minute_gets_its_mirror_and_one_of_a_minute_does_not() {
        let dir = test_tmp::TestDir::new("mirror_limit");
        let path = dir.join("a.wav");
        for (secs, halves) in [(59, 2), (60, 1)] {
            let frames = secs * 8_000;
            let samples = crate::audio::test_signal::stereo(frames);
            wav_writer::write_wav_f32(&path, 2, 8_000, &samples).unwrap();
            let buffer = render(&path, 8_000, crate::clip_mix::RATIO_Q_ONE).unwrap();
            assert_eq!(buffer.frames, frames);
            assert_eq!(buffer.samples.len(), frames * 2 * halves, "{secs} s");
        }
    }

    #[test]
    fn every_render_starts_from_the_file() {
        let wav = TempWav::new("fresh", 24_000);
        let mut worker = ClipDecodeWorker::default();
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        let _ = replies(&mut worker, 2);
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(0.75), &wav)]);
        let second = buffer_of(replies(&mut worker, 2).pop().unwrap());
        let direct = render(&wav.0, 48_000, crate::clip_mix::ratio_q(0.75)).unwrap();
        assert_eq!(
            second.samples, direct.samples,
            "B is not a render of A's buffer"
        );
        assert_eq!(second.frames, 18_000);
    }

    #[test]
    fn two_ratios_of_one_sample_both_render() {
        let wav = TempWav::new("two", 24_000);
        let mut worker = ClipDecodeWorker::default();
        worker.want(vec![
            wanted(1, crate::clip_mix::ratio_q(1.5), &wav),
            wanted(1, crate::clip_mix::ratio_q(0.75), &wav),
        ]);
        let got = replies(&mut worker, 4);
        for (ratio_q, frames) in [
            (crate::clip_mix::ratio_q(1.5), 36_000),
            (crate::clip_mix::ratio_q(0.75), 18_000),
        ] {
            for quality in [Quality::Quick, Quality::Full] {
                let decoded = got
                    .iter()
                    .find(|d| d.key.ratio_q == ratio_q && d.quality == quality)
                    .expect("both passes of both ratios answer");
                match &decoded.result {
                    DecodeResult::Ok((buffer, ..)) => assert_eq!(buffer.frames, frames),
                    _ => panic!("rendered"),
                }
            }
        }
    }

    #[test]
    fn both_passes_decode_the_file_once() {
        let wav = TempWav::new("once", 24_000);
        let mut worker = ClipDecodeWorker::default();
        let hook = worker.hook();
        worker.want(vec![
            wanted(1, crate::clip_mix::ratio_q(1.5), &wav),
            wanted(1, crate::clip_mix::ratio_q(0.75), &wav),
        ]);
        let _ = replies(&mut worker, 4);
        assert_eq!(hook.decodes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn every_quick_job_runs_before_any_full_job() {
        let wav = TempWav::new("order", 24_000);
        let mut worker = ClipDecodeWorker::default();
        let hook = worker.hook();
        hook.before_job.close();
        // Not stretched: one full job, edited or not.
        let mut edited = wanted(2, crate::clip_mix::RATIO_Q_ONE, &wav);
        edited.key.edits.swap_stereo = true;
        let mut tuned = wanted(1, crate::clip_mix::RATIO_Q_ONE, &wav);
        tuned.key.edits.tune_cents = 700;
        let stretched = wanted(1, crate::clip_mix::ratio_q(1.5), &wav);
        worker.want(vec![stretched, tuned, edited]);
        hook.before_job.open();
        let got = replies(&mut worker, 5);
        let order: Vec<(u32, Quality)> = got.iter().map(|d| (d.key.ratio_q, d.quality)).collect();
        let one = crate::clip_mix::RATIO_Q_ONE;
        assert_eq!(
            order,
            [
                (crate::clip_mix::ratio_q(1.5), Quality::Quick),
                (one, Quality::Quick),
                (one, Quality::Full),
                (crate::clip_mix::ratio_q(1.5), Quality::Full),
                (one, Quality::Full),
            ]
        );
    }

    #[test]
    fn a_new_quick_job_makes_a_running_full_render_yield_and_requeue() {
        let wav = TempWav::new("yield", 24_000);
        let mut worker = ClipDecodeWorker::default();
        let hook = worker.hook();
        hook.in_full.close();
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        waited_for("the full render starts", || {
            hook.full_renders.load(Ordering::SeqCst) == 1
        });
        worker.want(vec![
            wanted(1, crate::clip_mix::ratio_q(1.5), &wav),
            wanted(1, crate::clip_mix::ratio_q(0.75), &wav),
        ]);
        hook.in_full.open();
        let got = replies(&mut worker, 4);
        let order: Vec<(u32, Quality)> = got.iter().map(|d| (d.key.ratio_q, d.quality)).collect();
        assert_eq!(
            order,
            [
                (crate::clip_mix::ratio_q(1.5), Quality::Quick),
                (crate::clip_mix::ratio_q(0.75), Quality::Quick),
                (crate::clip_mix::ratio_q(0.75), Quality::Full),
                (crate::clip_mix::ratio_q(1.5), Quality::Full),
            ],
            "the stopped render went to the end of the full queue"
        );
        assert_eq!(hook.full_renders.load(Ordering::SeqCst), 3);
        assert!(got.iter().all(|d| matches!(d.result, DecodeResult::Ok(_))));
    }

    #[test]
    fn a_request_with_no_new_quick_job_does_not_interrupt_a_full_render() {
        let wav = TempWav::new("steady", 24_000);
        let mut worker = ClipDecodeWorker::default();
        let hook = worker.hook();
        hook.in_full.close();
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        waited_for("the full render starts", || {
            hook.full_renders.load(Ordering::SeqCst) == 1
        });
        worker.want(vec![wanted(1, crate::clip_mix::ratio_q(1.5), &wav)]);
        hook.in_full.open();
        let got = replies(&mut worker, 2);
        assert_eq!(got[1].quality, Quality::Full);
        assert!(matches!(got[1].result, DecodeResult::Ok(_)));
        assert_eq!(
            hook.full_renders.load(Ordering::SeqCst),
            1,
            "never restarted"
        );
    }
}
