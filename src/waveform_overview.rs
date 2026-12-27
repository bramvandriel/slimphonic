//! A fixed-density, per-channel waveform overview computed once per
//! sample, off the GUI thread (`plans/20260919.WaveformLodAndInlineAutomation.md`
//! Part A). Replaces `SampleLibraryClip.waveform_peaks`'s old 200-point
//! mono-averaged overview, which combed apart past ~200px of clip width
//! and washed out out-of-phase stereo content.
//!
//! Shaped like `sample_preview.rs`'s `PreviewDecoder`: a small worker
//! thread, one request per sample id, cancel-then-replace on a duplicate
//! request, replies applied on the GUI thread only. It never touches app
//! state directly -- `app_samples.rs`'s `poll_waveform_overviews` is the
//! one place a reply is turned into a `SampleLibraryClip.overview` write.
//!
//! The fold itself (`fold_chunk`) is a pure function over
//! `AudioFileDecoder::next_chunk()`'s own already-stereo chunks, so it
//! never holds a whole decoded file in memory -- and it's also what
//! `take_writer.rs` runs live, block by block, as a Recording track's
//! take is written, so the finished take gets its overview with no
//! decode at all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eframe::egui;

use crate::audio;
use crate::one_shot::{catch_job, WorkerThread, WORKER_DIED};

/// Buckets per second of audio at the overview's nominal density -- about
/// 4ms per bucket, one bucket per 4px at a zoom where one second spans
/// 1000px.
pub(crate) const OVERVIEW_PAIRS_PER_SECOND: u32 = 256;
/// Coarsen `buckets_per_second` instead of growing past this many
/// buckets (16MB worst case at 16 bytes/bucket) -- a file longer than
/// `OVERVIEW_MAX_BUCKETS / OVERVIEW_PAIRS_PER_SECOND` seconds (~68
/// minutes) gets a coarser rate, not a bigger array.
pub(crate) const OVERVIEW_MAX_BUCKETS: usize = 1 << 20;

/// The overview resolves a column while it has at least this many buckets in it; closer,
/// a picture with the sound's frames in hand is drawn from those.
const OVERVIEW_BUCKETS_PER_COLUMN: f32 = 0.5;

/// Whether `columns` pixel columns over `secs` seconds are closer than an overview of
/// `buckets_per_second` resolves.
pub(crate) fn too_coarse(secs: f32, buckets_per_second: f32, columns: usize) -> bool {
    secs * buckets_per_second / (columns as f32) < OVERVIEW_BUCKETS_PER_COLUMN
}

/// Min/max per channel at a fixed rate, for the whole file.
#[derive(Clone)]
pub(crate) struct WaveformOverview {
    /// Source channel count, 1 or 2. The decoder (and the take writer)
    /// upmix mono to stereo before folding, so this is carried
    /// separately rather than read back out of the buckets.
    pub(crate) channels: u8,
    /// Buckets per second of audio (`OVERVIEW_PAIRS_PER_SECOND` unless
    /// the cap forced a coarser rate).
    pub(crate) buckets_per_second: f32,
    /// `[l_lo, l_hi, r_lo, r_hi]`; a mono file stores its one channel in
    /// both halves so readers never branch on `channels` for indexing.
    pub(crate) buckets: Vec<[f32; 4]>,
}

/// One bucket's running min/max accumulator; `touched` distinguishes a
/// genuinely-silent bucket (real zeros) from one that never saw a frame
/// (also reported as zero -- only possible right at a file's very end).
#[derive(Clone, Copy, Default)]
struct BucketAccum {
    l_lo: f32,
    l_hi: f32,
    r_lo: f32,
    r_hi: f32,
    touched: bool,
}

impl BucketAccum {
    fn update(&mut self, l: f32, r: f32) {
        if !self.touched {
            self.l_lo = l;
            self.l_hi = l;
            self.r_lo = r;
            self.r_hi = r;
            self.touched = true;
        } else {
            self.l_lo = self.l_lo.min(l);
            self.l_hi = self.l_hi.max(l);
            self.r_lo = self.r_lo.min(r);
            self.r_hi = self.r_hi.max(r);
        }
    }

    fn finalize(&self) -> [f32; 4] {
        if self.touched {
            [self.l_lo, self.l_hi, self.r_lo, self.r_hi]
        } else {
            [0.0, 0.0, 0.0, 0.0]
        }
    }
}

/// The running state `fold_chunk` folds interleaved-stereo chunks into.
/// Pure and streaming: peak memory is `buckets` plus whatever chunk is
/// currently being folded, never a whole decoded file.
pub(crate) struct OverviewFoldState {
    channels: u8,
    buckets_per_second: f32,
    max_buckets: usize,
    /// Frames per bucket at the current `buckets_per_second`; doubles
    /// every time `coarsen` halves the rate.
    frames_per_bucket: f64,
    /// Running count of frames folded, across every `fold_chunk` call --
    /// this (not a per-chunk-local count) is what makes a chunk boundary
    /// never split a bucket wrongly.
    frame_index: u64,
    /// Which bucket index `current` belongs to.
    current_bucket_index: u64,
    current: BucketAccum,
    buckets: Vec<[f32; 4]>,
}

impl OverviewFoldState {
    /// The real overview density/cap this app ships with.
    pub(crate) fn new(sample_rate: u32, channels: u8) -> Self {
        Self::with_caps(
            sample_rate,
            channels,
            OVERVIEW_PAIRS_PER_SECOND as f32,
            OVERVIEW_MAX_BUCKETS,
        )
    }

    /// The general constructor, so tests can exercise the cap-coarsening
    /// path without folding a file large enough to hit the real 1M-bucket
    /// cap.
    pub(crate) fn with_caps(
        sample_rate: u32,
        channels: u8,
        buckets_per_second: f32,
        max_buckets: usize,
    ) -> Self {
        let buckets_per_second = buckets_per_second.max(0.0001);
        Self {
            channels: if channels <= 1 { 1 } else { 2 },
            buckets_per_second,
            max_buckets: max_buckets.max(1),
            frames_per_bucket: sample_rate.max(1) as f64 / buckets_per_second as f64,
            frame_index: 0,
            current_bucket_index: 0,
            current: BucketAccum::default(),
            buckets: Vec::new(),
        }
    }

    pub(crate) fn buckets_per_second(&self) -> f32 {
        self.buckets_per_second
    }

    /// The buckets completed so far. A caller publishing these
    /// incrementally (the take writer) appends only what's new since its
    /// last look, and republishes everything when `buckets_per_second`
    /// changed, since `coarsen` rewrites the whole list.
    pub(crate) fn completed(&self) -> &[[f32; 4]] {
        &self.buckets
    }

    /// The still-filling current bucket, if any frame has reached it.
    pub(crate) fn partial(&self) -> Option<[f32; 4]> {
        self.current.touched.then(|| self.current.finalize())
    }

    /// Finalizes the last (possibly partial) bucket and returns the
    /// completed overview.
    pub(crate) fn finish(mut self) -> WaveformOverview {
        if self.current.touched {
            self.buckets.push(self.current.finalize());
        }
        WaveformOverview {
            channels: self.channels,
            buckets_per_second: self.buckets_per_second,
            buckets: self.buckets,
        }
    }

    /// Halves the resolution: pairwise-merges every existing bucket,
    /// halves `buckets_per_second` (doubles `frames_per_bucket`), and
    /// points `current_bucket_index` at the new index the in-progress
    /// `current` bucket now belongs to. Only ever called right after a
    /// bucket push takes `buckets.len()` to `max_buckets`, at which point
    /// `current` is always a freshly-reset, not-yet-touched accumulator
    /// for the very next bucket -- so the new `current_bucket_index` is
    /// simply the merged length (see the module's own design notes for
    /// why the frame-index math lines up exactly).
    fn coarsen(&mut self) {
        let mut merged = Vec::with_capacity(self.buckets.len().div_ceil(2));
        let mut iter = self.buckets.chunks(2);
        for pair in &mut iter {
            merged.push(if pair.len() == 2 {
                merge_pair(pair[0], pair[1])
            } else {
                pair[0]
            });
        }
        self.buckets = merged;
        self.buckets_per_second *= 0.5;
        self.frames_per_bucket *= 2.0;
        self.current_bucket_index = self.buckets.len() as u64;
    }
}

fn merge_pair(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].min(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].max(b[3]),
    ]
}

/// Folds one interleaved-stereo chunk (as `AudioFileDecoder::next_chunk`
/// or `upmix_to_stereo` hands back -- always genuine L/R pairs, mono
/// already duplicated) into `state`. Pure: no I/O, no allocation beyond
/// what `Vec::push`/the coarsen merge need.
// `chunks_exact(2)` over a plain `&[f32]` reads clearer here than
// `as_chunks::<2>()` for a stride that's conceptually "one stereo frame,"
// not a fixed-size-array reinterpretation.
#[allow(clippy::chunks_exact_to_as_chunks)]
pub(crate) fn fold_chunk(state: &mut OverviewFoldState, chunk: &[f32]) {
    for frame in chunk.chunks_exact(2) {
        // Recomputed on every pass, not once per frame: a `coarsen` fired
        // mid-catch-up changes `frames_per_bucket`, and comparing against
        // a target computed under the old rate would never converge --
        // `current_bucket_index` keeps landing back below a target that
        // no longer means what it did when it was computed.
        loop {
            let bucket_idx = (state.frame_index as f64 / state.frames_per_bucket) as u64;
            if state.current_bucket_index >= bucket_idx {
                break;
            }
            state.buckets.push(state.current.finalize());
            state.current = BucketAccum::default();
            state.current_bucket_index += 1;
            if state.buckets.len() >= state.max_buckets {
                state.coarsen();
            }
        }
        state.current.update(frame[0], frame[1]);
        state.frame_index += 1;
    }
}

/// `samples`, `channels`-interleaved, reduced to genuine stereo the same
/// way `AudioFileDecoder::next_chunk` does: mono duplicated into both
/// channels, anything past the first two channels dropped. `fold_chunk`
/// always expects its input already in this shape -- the take writer's
/// raw capture (1 or 2 channels, per `InputChannels`) is the one caller
/// that needs this conversion; a file decode already gets it for free.
pub(crate) fn upmix_to_stereo(samples: &[f32], channels: u8) -> Vec<f32> {
    let channels = channels.max(1) as usize;
    if channels == 2 {
        return samples.to_vec();
    }
    let mut out = Vec::with_capacity(samples.len() / channels * 2);
    for frame in samples.chunks(channels) {
        let l = frame[0];
        let r = if channels >= 2 { frame[1] } else { l };
        out.push(l);
        out.push(r);
    }
    out
}

/// Reduces `buckets` into one `[l_lo, l_hi, r_lo, r_hi]` entry per pixel
/// column, column `i` spanning the seconds `edges[i]..edges[i + 1]` (the
/// edges need not be evenly spaced: a tempo change bends them): an exact min/max-merged reduction when there are more buckets
/// than columns (zoomed out -- no overdraw, no detail lost a column
/// could show), and each bucket repeated across every column its own
/// span covers when there are fewer (zoomed in past the overview's own
/// resolution -- the waveform visibly steps, nothing is interpolated to
/// fake detail). One formula handles both: a column's `[t0, t1)` second
/// range always maps to at least one bucket, and consecutive columns
/// naturally repeat the same bucket range once `columns` outgrows
/// `buckets`.
pub(crate) fn columns_for(
    buckets: &[[f32; 4]],
    buckets_per_second: f32,
    edges: &[f64],
) -> Vec<[f32; 4]> {
    if buckets.is_empty() || buckets_per_second <= 0.0 {
        return Vec::new();
    }
    column_ranges(buckets.len(), f64::from(buckets_per_second), edges)
        .map(|range| merge_range(&buckets[range]))
        .collect()
}

/// Which of `bucket_count` buckets (at least one), `rate` per unit of `edges`, each column shows.
pub(crate) fn column_ranges(
    bucket_count: usize,
    rate: f64,
    edges: &[f64],
) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    edges.windows(2).map(move |pair| {
        // Half-open on both sides: the bucket straddling the right edge belongs to
        // the next column, so adjacent columns never share a bucket and a
        // one-bucket spike lands in exactly one column.
        let b0 = ((pair[0] * rate).floor().max(0.0) as usize).min(bucket_count - 1);
        let b1 = ((pair[1] * rate).floor().max(0.0) as usize).clamp(b0 + 1, bucket_count);
        b0..b1
    })
}

/// One column per pixel straight from interleaved stereo `samples`, column `i` spanning the
/// frames `edges[i]..edges[i + 1]`, for a zoom the overview is too coarse for: each column's
/// min/max over the frames inside it and the values interpolated at its two edges, so where
/// a frame is wider than a pixel neighbouring columns join into one continuous trace.
pub(crate) fn columns_from_frames(samples: &[f32], edges: &[f64]) -> Vec<[f32; 4]> {
    let frames = samples.len() / 2;
    if frames == 0 {
        return Vec::new();
    }
    let at = |frame: f64, ch: usize| {
        let frame = frame.clamp(0.0, (frames - 1) as f64);
        let i = frame.floor() as usize;
        let j = (i + 1).min(frames - 1);
        let t = (frame - i as f64) as f32;
        samples[i * 2 + ch] + (samples[j * 2 + ch] - samples[i * 2 + ch]) * t
    };
    edges
        .windows(2)
        .map(|pair| {
            let (t0, t1) = (pair[0], pair[1]);
            let inside = (t0.ceil().max(0.0) as usize).min(frames)
                ..(t1.ceil().max(0.0) as usize).min(frames);
            let mut out = [0.0f32; 4];
            for ch in 0..2 {
                let (a, b) = (at(t0, ch), at(t1, ch));
                let (mut lo, mut hi) = (a.min(b), a.max(b));
                for i in inside.clone() {
                    lo = lo.min(samples[i * 2 + ch]);
                    hi = hi.max(samples[i * 2 + ch]);
                }
                out[ch * 2] = lo;
                out[ch * 2 + 1] = hi;
            }
            out
        })
        .collect()
}

fn merge_range(range: &[[f32; 4]]) -> [f32; 4] {
    let mut acc = range[0];
    for b in &range[1..] {
        acc = merge_pair(acc, *b);
    }
    acc
}

// --- The background worker -------------------------------------------

struct Request {
    sample_id: u64,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
}

struct Reply {
    sample_id: u64,
    /// The same token `Request::cancel` carried; `poll` only applies a
    /// reply whose token still matches `in_flight`'s entry for this id --
    /// otherwise it's an answer to a request a later `request()` call
    /// already superseded (see `poll`'s own comment).
    cancel: Arc<AtomicBool>,
    result: Result<WaveformOverview, String>,
}

type Worker = WorkerThread<Request, Reply>;
type Landed = (u64, Result<WaveformOverview, String>);
/// Decodes and folds one file; a seam so a test can make it panic.
type FoldFn = fn(&Path, &Arc<AtomicBool>) -> Result<WaveformOverview, String>;

/// One request per sample, ever, plus a re-request cancel-then-replaces
/// whatever was in flight for that id (`request`'s own doc comment).
pub(crate) struct WaveformOverviewWorker {
    ctx: Option<egui::Context>,
    worker: Option<Worker>,
    in_flight: HashMap<u64, Arc<AtomicBool>>,
    fold: FoldFn,
    /// Answers `request` and a dead worker produced before the next `poll`.
    backlog: Vec<Landed>,
}

impl Default for WaveformOverviewWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl WaveformOverviewWorker {
    pub(crate) fn new() -> Self {
        Self {
            ctx: None,
            worker: None,
            in_flight: HashMap::new(),
            fold: fold_file,
            backlog: Vec::new(),
        }
    }

    /// Called once per frame; see `PreviewDecoder::set_context`.
    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
    }

    /// Requests `sample_id`'s overview. A request already in flight for
    /// the same id is cancelled first (its eventual reply is then stale
    /// and `poll` drops it), so a duplicate request never applies two
    /// answers.
    pub(crate) fn request(&mut self, sample_id: u64, path: PathBuf) {
        if let Some(prev_cancel) = self.in_flight.remove(&sample_id) {
            prev_cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.in_flight.insert(sample_id, cancel.clone());
        self.reap_if_dead();
        let worker = self
            .worker
            .get_or_insert_with(|| spawn_worker(self.ctx.clone(), self.fold));
        if !worker.send(Request {
            sample_id,
            path,
            cancel,
        }) {
            self.in_flight.remove(&sample_id);
            self.backlog.push((sample_id, Err(WORKER_DIED.to_string())));
        }
    }

    /// Cancels `sample_id`'s in-flight request, if any, without starting
    /// a new one -- used when the caller has already obtained the
    /// overview some other way (a finished take folded it live) and the
    /// worker's own decode of the same file would just be wasted work.
    pub(crate) fn cancel(&mut self, sample_id: u64) {
        if let Some(cancel) = self.in_flight.remove(&sample_id) {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Drains every reply that landed this frame. Errors are real decode
    /// failures only -- a cancelled request's `Err` never reaches here
    /// (see `Reply::cancel`'s own doc comment).
    pub(crate) fn poll(&mut self) -> Vec<Landed> {
        self.reap_if_dead();
        let replies = self.worker.as_ref().map_or_else(Vec::new, Worker::replies);
        let mut landed = std::mem::take(&mut self.backlog);
        landed.extend(self.apply(replies));
        landed
    }

    /// A worker thread that is gone answers what it held with an error and is dropped; the
    /// next request starts a new one.
    fn reap_if_dead(&mut self) {
        if !self.worker.as_ref().is_some_and(Worker::is_dead) {
            return;
        }
        let Some(dead) = self.worker.take() else {
            return;
        };
        let mut landed = self.apply(dead.replies());
        landed.extend(
            self.in_flight
                .drain()
                .map(|(id, _)| (id, Err(WORKER_DIED.to_string()))),
        );
        self.backlog.extend(landed);
    }

    fn apply(&mut self, replies: Vec<Reply>) -> Vec<Landed> {
        let mut landed = Vec::new();
        for reply in replies {
            let is_current = self
                .in_flight
                .get(&reply.sample_id)
                .is_some_and(|c| Arc::ptr_eq(c, &reply.cancel));
            if !is_current {
                continue;
            }
            self.in_flight.remove(&reply.sample_id);
            landed.push((reply.sample_id, reply.result));
        }
        landed
    }
}

fn spawn_worker(ctx: Option<egui::Context>, fold: FoldFn) -> Worker {
    Worker::spawn("waveform-overview", move |req_rx, reply_tx| {
        // Ordinary priority: no deadline, must never compete with
        // the audio callback or a capture thread for CPU.
        while let Ok(request) = req_rx.recv() {
            if request.cancel.load(Ordering::Relaxed) {
                let _ = reply_tx.send(Reply {
                    sample_id: request.sample_id,
                    cancel: request.cancel,
                    result: Err(audio::DECODE_CANCELLED.to_string()),
                });
                continue;
            }
            let result = catch_job(|| fold(&request.path, &request.cancel));
            if reply_tx
                .send(Reply {
                    sample_id: request.sample_id,
                    cancel: request.cancel,
                    result,
                })
                .is_err()
            {
                return;
            }
            if let Some(ctx) = &ctx {
                ctx.request_repaint();
            }
        }
    })
}

/// Streams `path` chunk by chunk into a fold, never holding the whole
/// file (`AudioFileDecoder::next_chunk` one packet at a time). Checked
/// for cancellation between chunks, same granularity as
/// `decode_audio_file_cancellable`.
fn fold_file(path: &Path, cancel: &Arc<AtomicBool>) -> Result<WaveformOverview, String> {
    let mut decoder = audio::AudioFileDecoder::open(path)?;
    let mut state: Option<OverviewFoldState> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(audio::DECODE_CANCELLED.to_string());
        }
        match decoder.next_chunk()? {
            Some(chunk) => {
                let state = state.get_or_insert_with(|| {
                    let sample_rate = decoder.sample_rate().unwrap_or(44_100);
                    let channels = decoder.channels().unwrap_or(2).min(2) as u8;
                    OverviewFoldState::new(sample_rate, channels)
                });
                fold_chunk(state, &chunk);
            }
            None => break,
        }
    }
    Ok(match state {
        Some(state) => state.finish(),
        // An empty file: nothing to fold, but still a valid (empty)
        // overview rather than an error.
        None => WaveformOverview {
            channels: decoder.channels().unwrap_or(2).min(2) as u8,
            buckets_per_second: OVERVIEW_PAIRS_PER_SECOND as f32,
            buckets: Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        concat!(env!("CARGO_MANIFEST_DIR"), "/test_fixtures/").to_string() + name
    }

    // --- fold_chunk ----------------------------------------------------

    #[test]
    fn fold_across_uneven_chunk_boundaries_equals_one_whole_buffer_fold() {
        // A ramp: frame i is (i, -i) so l/r stay distinguishable.
        let frames = 1000;
        let whole: Vec<f32> = (0..frames)
            .flat_map(|i| [i as f32 * 0.001, -(i as f32) * 0.001])
            .collect();

        let mut one_shot = OverviewFoldState::with_caps(8_000, 2, 16.0, 1024);
        fold_chunk(&mut one_shot, &whole);
        let one_shot = one_shot.finish();

        // Same data, split at awkward, non-bucket-aligned offsets -- but
        // always on a frame boundary (an even sample count): a real
        // decoder chunk is always whole frames, never half of one.
        let mut chunked = OverviewFoldState::with_caps(8_000, 2, 16.0, 1024);
        for piece in [&whole[0..6], &whole[6..2000], &whole[2000..]] {
            fold_chunk(&mut chunked, piece);
        }
        let chunked = chunked.finish();

        assert_eq!(one_shot.buckets.len(), chunked.buckets.len());
        for (a, b) in one_shot.buckets.iter().zip(chunked.buckets.iter()) {
            for i in 0..4 {
                assert!((a[i] - b[i]).abs() < 1e-6, "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn a_mono_source_fills_both_halves() {
        // `upmix_to_stereo` is what actually duplicates mono -- fold_chunk
        // itself just trusts its input is already stereo, so exercise the
        // pair together the way the take writer really uses them.
        let mono = [0.1_f32, -0.2, 0.3, -0.4];
        let stereo = upmix_to_stereo(&mono, 1);
        assert_eq!(stereo, vec![0.1, 0.1, -0.2, -0.2, 0.3, 0.3, -0.4, -0.4]);

        let mut state = OverviewFoldState::with_caps(4, 1, 4.0, 64);
        fold_chunk(&mut state, &stereo);
        let overview = state.finish();
        assert_eq!(overview.channels, 1);
        for bucket in &overview.buckets {
            assert_eq!(bucket[0], bucket[2], "l_lo == r_lo for a mono source");
            assert_eq!(bucket[1], bucket[3], "l_hi == r_hi for a mono source");
        }
    }

    #[test]
    fn the_cap_coarsens_the_rate_instead_of_growing_past_it() {
        // sample_rate=100, buckets_per_second=100 -> one bucket/frame;
        // max_buckets=4 forces a coarsen well before any real file would.
        let mut state = OverviewFoldState::with_caps(100, 2, 100.0, 4);
        let chunk: Vec<f32> = (0..40).map(|i| (i as f32 * 0.01, -(i as f32) * 0.01)).fold(
            Vec::new(),
            |mut acc, (l, r)| {
                acc.push(l);
                acc.push(r);
                acc
            },
        );
        fold_chunk(&mut state, &chunk);
        assert!(
            state.buckets_per_second() < 100.0,
            "buckets_per_second should have halved at least once, was {}",
            state.buckets_per_second()
        );
        let overview = state.finish();
        assert!(
            overview.buckets.len() <= 8,
            "coarsening should keep the bucket count small, got {}",
            overview.buckets.len()
        );
    }

    // --- columns_for -----------------------------------------------------

    /// The `columns + 1` edges of equal columns over `first..last`.
    fn evenly(first: f64, last: f64, columns: usize) -> Vec<f64> {
        (0..=columns)
            .map(|i| first + (last - first) * i as f64 / columns as f64)
            .collect()
    }

    #[test]
    fn more_buckets_than_columns_merges_min_max_exactly() {
        // A single spike in one bucket must survive into its column.
        let buckets = vec![
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
            [-0.9, 0.9, -0.9, 0.9], // the spike
            [0.0, 0.0, 0.0, 0.0],
        ];
        // 4 buckets/second, asking for 2 columns over the whole second:
        // each column covers 2 buckets.
        let cols = columns_for(&buckets, 4.0, &evenly(0.0, 1.0, 2));
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0], [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(cols[1], [-0.9, 0.9, -0.9, 0.9]);
    }

    #[test]
    fn fewer_buckets_than_columns_repeats_each_bucket_with_no_interpolation() {
        let buckets = vec![[-0.2, 0.2, -0.2, 0.2], [-0.8, 0.8, -0.8, 0.8]];
        // 2 buckets/second, 8 columns over the same second: each bucket
        // should repeat across exactly 4 columns, unblended.
        let cols = columns_for(&buckets, 2.0, &evenly(0.0, 1.0, 8));
        assert_eq!(cols.len(), 8);
        for c in &cols[0..4] {
            assert_eq!(*c, buckets[0]);
        }
        for c in &cols[4..8] {
            assert_eq!(*c, buckets[1]);
        }
    }

    #[test]
    fn a_trim_window_maps_to_the_right_bucket_range() {
        let buckets: Vec<[f32; 4]> = (0..10)
            .map(|i| {
                let v = i as f32 * 0.1;
                [-v, v, -v, v]
            })
            .collect();
        // 10 buckets/second; asking only for the second half of the
        // second (buckets 5..10) should never see bucket 0's near-zero
        // values merged in.
        let cols = columns_for(&buckets, 10.0, &evenly(0.5, 1.0, 5));
        assert_eq!(cols.len(), 5);
        assert!(cols[0][1] >= 0.5 - 1e-4, "cols[0] was {:?}", cols[0]);
    }

    // --- the worker ------------------------------------------------------

    fn silent_wav(name: &str, frames: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_overview_{name}_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&path, 2, 44_100, &vec![0.25; frames * 2]).unwrap();
        path
    }

    fn wait_for_reply(
        worker: &mut WaveformOverviewWorker,
        sample_id: u64,
    ) -> Option<Result<WaveformOverview, String>> {
        for _ in 0..400 {
            for (id, result) in worker.poll() {
                if id == sample_id {
                    return Some(result);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn a_waveform_job_that_panics_answers_with_an_error_and_the_next_file_still_gets_its_overview()
    {
        let wav = fixture("tone.wav");
        let mut worker = WaveformOverviewWorker::new();
        worker.fold = |path, cancel| {
            assert!(!path.ends_with("broken.wav"), "a decoder bug");
            fold_file(path, cancel)
        };
        worker.request(1, PathBuf::from("broken.wav"));
        let reply = wait_for_reply(&mut worker, 1).expect("the panic was never answered");
        assert_eq!(reply.err().as_deref(), Some(crate::one_shot::JOB_PANICKED));
        worker.request(2, PathBuf::from(&wav));
        assert!(wait_for_reply(&mut worker, 2).unwrap().is_ok());
    }

    #[test]
    fn a_request_the_dead_worker_held_fails_and_the_next_request_respawns_it() {
        let wav = fixture("tone.wav");
        let mut worker = WaveformOverviewWorker::new();
        worker.worker = Some(Worker::spawn("overview_test_dies", |rx, _| {
            let _ = rx.recv();
        }));
        worker.request(1, PathBuf::from(&wav));
        let reply = wait_for_reply(&mut worker, 1).expect("the request was never answered");
        assert_eq!(reply.err().as_deref(), Some(WORKER_DIED));
        worker.request(2, PathBuf::from(&wav));
        assert!(wait_for_reply(&mut worker, 2).unwrap().is_ok());
    }

    #[test]
    fn request_poll_lands_with_the_right_shape() {
        let wav = silent_wav("basic", 44_100); // 1 second
        let mut worker = WaveformOverviewWorker::new();
        worker.request(1, wav.clone());
        let overview = wait_for_reply(&mut worker, 1)
            .expect("overview never landed")
            .expect("overview failed");
        assert_eq!(overview.channels, 2);
        // ~1 second at the nominal density.
        let expected = OVERVIEW_PAIRS_PER_SECOND as usize;
        assert!(
            overview.buckets.len().abs_diff(expected) <= 2,
            "expected ~{expected} buckets, got {}",
            overview.buckets.len()
        );
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn re_requesting_the_same_id_applies_only_the_newer_reply() {
        let wav = silent_wav("rerequest", 4_410);
        let mut worker = WaveformOverviewWorker::new();
        worker.request(7, wav.clone());
        worker.request(7, wav.clone()); // cancels the first
        let mut landed = 0;
        for _ in 0..400 {
            landed += worker.poll().len();
            if landed >= 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(landed, 1, "only the superseding request's reply applies");
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn a_cancelled_request_produces_no_applied_reply() {
        let wav = silent_wav("cancel", 4_410);
        let mut worker = WaveformOverviewWorker::new();
        worker.request(9, wav.clone());
        worker.cancel(9);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            worker.poll().is_empty(),
            "a cancelled request's own reply (if it even arrives) must never be applied"
        );
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn a_real_file_decodes_through_the_fold_worker() {
        let mut worker = WaveformOverviewWorker::new();
        worker.request(1, fixture("tone.wav").into());
        let overview = wait_for_reply(&mut worker, 1)
            .expect("overview never landed")
            .expect("overview failed");
        assert!(!overview.buckets.is_empty());
        let has_energy = overview
            .buckets
            .iter()
            .any(|b| b[1] > 0.01 || b[3] > 0.01 || b[0] < -0.01 || b[2] < -0.01);
        assert!(has_energy, "a real tone should show up as non-silence");
    }

    /// Many frames to a column: each column is the min/max of exactly its own frames.
    #[test]
    fn frame_columns_hold_each_columns_own_extremes() {
        // Frames 0..8, left = frame index, right = minus it.
        let samples: Vec<f32> = (0..8).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let cols = columns_from_frames(&samples, &evenly(0.0, 8.0, 2));
        assert_eq!(
            cols[0],
            [0.0, 4.0, -4.0, 0.0],
            "frames 0..4 and the edge at 4"
        );
        assert_eq!(
            cols[1],
            [4.0, 7.0, -7.0, -4.0],
            "the edge past the end holds the last"
        );
    }

    /// A frame wider than a column: the columns interpolate, so they join into one trace
    /// instead of repeating a frame as a flat step.
    #[test]
    fn frame_columns_interpolate_between_frames_when_zoomed_past_them() {
        let samples = [0.0, 0.0, 1.0, -1.0];
        let cols = columns_from_frames(&samples, &evenly(0.0, 1.0, 4));
        assert_eq!(cols[0], [0.0, 0.25, -0.25, 0.0]);
        assert_eq!(cols[3], [0.75, 1.0, -1.0, -0.75]);
        for pair in cols.windows(2) {
            assert_eq!(
                pair[0][1], pair[1][0],
                "each column starts where the last ended"
            );
        }
    }
}
