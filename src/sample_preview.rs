//! Off-thread decoding for the Samples tab's preview, so an arrow key
//! never waits on `symphonia` or the sinc resampler (see `plans/
//! 20260918.PreviewPrefetch.md`).
//!
//! Two mechanisms, chosen per file by its length (`is_long`):
//!
//! - **Cached** (short files): one normal-priority worker thread decodes
//!   whole files into `AudioBuffer`s the GUI keeps in a three-entry
//!   cache: the row above the cursor, the cursor, the row below. Moving
//!   the cursor one row usually finds the sample already decoded, and
//!   only the new neighbour in the direction of travel is decoded.
//! - **Streamed** (long files): a short-lived streamer thread per
//!   preview decodes and resamples into a `PreviewStream` ring while the
//!   audio thread already plays it. Never prefetched, never cached.
//!
//! They never collide: starting either kind goes through
//! `PreviewPlayer::replace_source`, which cancels a running stream, and
//! `set_window` cancels a stream whose file is no longer under the
//! cursor. A stale decode result is never played -- only the one
//! `pending_play` asked for.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;

use crate::audio::{self, AudioBuffer, PreviewStream};
use crate::one_shot::{catch_job, OneShot, WorkerThread, WORKER_DIED};

/// Files longer than this by their header stream, so a long sample starts at
/// once; shorter ones are decoded whole and cached.
const STREAM_MIN_SECONDS: f64 = 10.0;
/// Where the header gives no length (plain MP3 / OGG): compressed audio
/// longer than a few seconds exceeds this on disk, so larger files stream.
const STREAM_MIN_BYTES_UNKNOWN_LENGTH: u64 = 512 * 1024;

/// Above, cursor, below.
pub(crate) const WINDOW_SIZE: usize = 3;

/// The streamed preview's ring, in frames: three seconds at 48 kHz.
/// Decoding runs far faster than real time, so this is only how much a
/// stall in the streamer could be absorbed.
const STREAM_RING_FRAMES: usize = 3 * 48_000;
/// How many decoded frames the streamer gathers before resampling and
/// pushing them; also the cancel-check granularity.
const STREAM_CHUNK_FRAMES: usize = 4096;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct CacheKey {
    path: PathBuf,
    sample_rate: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RequestKind {
    Play,
    Prefetch,
}

struct Request {
    key: CacheKey,
    kind: RequestKind,
    /// `window_cancel` (a prefetch) or `play_cancel` (a play) at the time
    /// of the request, so a decode nobody wants any more stops early.
    cancel: Arc<AtomicBool>,
}

struct Reply {
    key: CacheKey,
    result: Result<Arc<AudioBuffer>, String>,
}

/// What `play` decided; the app turns it into a `PreviewPlayer` call.
pub(crate) enum PlayOutcome {
    /// Already decoded: play this now.
    Cached(Arc<AudioBuffer>),
    /// Decoding on the worker; `poll` delivers it.
    Pending,
    /// Too large to cache: play this ring as the streamer fills it.
    Stream(Arc<PreviewStream>),
    Error(String),
}

pub(crate) struct PreviewDecoder {
    /// Set once from `update()`; the worker needs it to wake the GUI.
    ctx: Option<egui::Context>,
    worker: Option<Worker>,
    cache: HashMap<CacheKey, Arc<AudioBuffer>>,
    in_flight: HashSet<CacheKey>,
    pending_play: Option<CacheKey>,
    /// A play that failed outside a reply (the worker died, or took no request); `poll`
    /// delivers it.
    undelivered_play: Option<Result<Arc<AudioBuffer>, String>>,
    /// The paths the cache is allowed to hold (`set_window`).
    window: Vec<PathBuf>,
    /// Cancels every prefetch requested for the previous window.
    window_cancel: Arc<AtomicBool>,
    /// Cancels the current `play` request's decode: flipped by the next
    /// `play`, or by a window move that leaves its file behind. Separate
    /// from `window_cancel` so the window catching up a frame after a
    /// click or arrow key doesn't cancel the very decode it's for.
    play_cancel: Arc<AtomicBool>,
    /// The stream currently playing (or filling), and its file.
    stream: Option<(PathBuf, Arc<PreviewStream>)>,
    /// When the pending preview was asked for and what it is (extension and
    /// length), until its first audio is handed to the player.
    start: Option<(Instant, String)>,
    /// The Preview gain in dB (this machine's setting, never in the song).
    pub(crate) gain_db: f32,
    /// A SoundFont asked for before the Browser's index read it: its row and the worker
    /// finding the sound to play.
    pub(crate) awaited: Option<(PathBuf, OneShot<Result<PathBuf, String>>)>,
}

type Worker = WorkerThread<Request, Reply>;

impl Default for PreviewDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewDecoder {
    pub(crate) fn new() -> Self {
        Self::with_gain_db(crate::audio::PREVIEW_GAIN_DEFAULT_DB)
    }

    pub(crate) fn with_gain_db(gain_db: f32) -> Self {
        Self {
            ctx: None,
            worker: None,
            cache: HashMap::new(),
            in_flight: HashSet::new(),
            pending_play: None,
            undelivered_play: None,
            window: Vec::new(),
            window_cancel: Arc::new(AtomicBool::new(false)),
            play_cancel: Arc::new(AtomicBool::new(false)),
            stream: None,
            start: None,
            gain_db,
            awaited: None,
        }
    }

    /// Called once per frame; the first call spawns nothing, the first
    /// request does.
    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
    }

    /// The user wants to hear `path` now.
    pub(crate) fn play(&mut self, path: &Path, sample_rate: u32) -> PlayOutcome {
        // Whatever was streaming is over: the cursor is on something else
        // (or on the same file again, which restarts from the top).
        self.cancel_stream();
        // Before this play is pending: it must not be failed with the dead worker's.
        self.reap_if_dead();
        let key = CacheKey {
            path: path.to_path_buf(),
            sample_rate,
        };
        if let Some(buffer) = self.cache.get(&key) {
            self.pending_play = None;
            return PlayOutcome::Cached(buffer.clone());
        }
        let probe = probe(path);
        self.start = Some((Instant::now(), probe.detail));
        if let Some(decoder) = probe.decoder {
            self.pending_play = None;
            return match self.start_stream(decoder, path, sample_rate) {
                Ok(stream) => PlayOutcome::Stream(stream),
                Err(e) => PlayOutcome::Error(e),
            };
        }
        self.pending_play = Some(key.clone());
        if !self.in_flight.contains(&key) {
            // A decode-ahead still running must not hold the click up.
            self.window_cancel.store(true, Ordering::Relaxed);
            self.window_cancel = Arc::new(AtomicBool::new(false));
            self.play_cancel.store(true, Ordering::Relaxed);
            self.play_cancel = Arc::new(AtomicBool::new(false));
            let cancel = self.play_cancel.clone();
            self.request(key, RequestKind::Play, cancel);
        }
        PlayOutcome::Pending
    }

    /// The Browser cursor's neighbourhood changed: `window` is the rows
    /// to keep decoded (`neighbour_window`), `sample_rate` the device
    /// rate. Evicts what fell out, prefetches what came in, and stops a
    /// stream whose file is no longer the cursor's.
    pub(crate) fn set_window(&mut self, window: [Option<PathBuf>; WINDOW_SIZE], sample_rate: u32) {
        let paths: Vec<PathBuf> = window.iter().flatten().cloned().collect();
        if paths == self.window {
            return;
        }
        // Everything requested for the old window may stop; a result that
        // still lands is kept only if its path survived the move.
        self.window_cancel.store(true, Ordering::Relaxed);
        self.window_cancel = Arc::new(AtomicBool::new(false));
        self.window = paths;
        let wanted: HashSet<&PathBuf> = self.window.iter().collect();
        self.cache.retain(|k, _| wanted.contains(&k.path));
        if self
            .pending_play
            .as_ref()
            .is_some_and(|k| !wanted.contains(&k.path))
        {
            self.play_cancel.store(true, Ordering::Relaxed);
        }
        if let Some((path, _)) = &self.stream {
            if window[1].as_deref() != Some(path.as_path()) {
                self.cancel_stream();
            }
        }
        for path in self.window.clone() {
            let key = CacheKey {
                path: path.clone(),
                sample_rate,
            };
            if self.cache.contains_key(&key)
                || self.in_flight.contains(&key)
                || probe(&path).decoder.is_some()
            {
                continue;
            }
            let cancel = self.window_cancel.clone();
            self.request(key, RequestKind::Prefetch, cancel);
        }
    }

    /// Drains the worker's replies into the cache; returns the outcome of
    /// the pending `play`, if it landed this frame.
    pub(crate) fn poll(&mut self) -> Option<Result<Arc<AudioBuffer>, String>> {
        self.reap_if_dead();
        let replies = self.worker.as_ref().map_or_else(Vec::new, Worker::replies);
        let landed = self.apply(replies).or_else(|| self.undelivered_play.take());
        let streaming = self
            .stream
            .as_ref()
            .is_some_and(|(_, s)| s.queued() > 0 || s.is_finished());
        if streaming || landed.as_ref().is_some_and(Result::is_ok) {
            if let Some(line) = self.start_report(Instant::now()) {
                crate::app_state::frame_trace_log(&line);
            }
        }
        landed
    }

    /// The slow-job line for the preview that has just begun to sound, if it took long.
    fn start_report(&mut self, now: Instant) -> Option<String> {
        let (asked, detail) = self.start.take()?;
        crate::app_state::slow_job_line("preview start", now - asked, &detail)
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
        let landed = self.apply(dead.replies());
        if self.pending_play.take().is_some() {
            self.undelivered_play = landed.or(Some(Err(WORKER_DIED.to_string())));
        }
        self.in_flight.clear();
    }

    fn apply(&mut self, replies: Vec<Reply>) -> Option<Result<Arc<AudioBuffer>, String>> {
        let mut landed = None;
        let mut retry = Vec::new();
        for reply in replies {
            self.in_flight.remove(&reply.key);
            let is_pending = self.pending_play.as_ref() == Some(&reply.key);
            match reply.result {
                Ok(buffer) => {
                    if self.window.contains(&reply.key.path) || is_pending {
                        self.cache.insert(reply.key.clone(), buffer.clone());
                    }
                    if is_pending {
                        self.pending_play = None;
                        landed = Some(Ok(buffer));
                    }
                }
                Err(e) => {
                    // A prefetch a click pre-empted is wanted again if its row is still near.
                    if !is_pending
                        && e == audio::DECODE_CANCELLED
                        && self.window.contains(&reply.key.path)
                    {
                        retry.push(reply.key.clone());
                    }
                    if is_pending {
                        self.pending_play = None;
                        if e != audio::DECODE_CANCELLED {
                            landed = Some(Err(e));
                        }
                    }
                }
            }
        }
        for key in retry {
            if !self.cache.contains_key(&key) && !self.in_flight.contains(&key) {
                let cancel = self.window_cancel.clone();
                self.request(key, RequestKind::Prefetch, cancel);
            }
        }
        landed
    }

    /// Nothing is to play: a decode still running for `play` does not start
    /// when it lands, and a stream stops.
    pub(crate) fn stop(&mut self) {
        self.awaited = None;
        self.pending_play = None;
        self.start = None;
        self.cancel_stream();
    }

    /// Forget every decoded buffer (a rename or delete changed the files).
    pub(crate) fn clear(&mut self) {
        self.cache.clear();
    }

    fn cancel_stream(&mut self) {
        if let Some((_, stream)) = self.stream.take() {
            stream.cancel();
        }
    }

    fn request(&mut self, key: CacheKey, kind: RequestKind, cancel: Arc<AtomicBool>) {
        self.reap_if_dead();
        let worker = self
            .worker
            .get_or_insert_with(|| spawn_worker(self.ctx.clone()));
        if worker.send(Request {
            key: key.clone(),
            kind,
            cancel,
        }) {
            self.in_flight.insert(key);
        } else if kind == RequestKind::Play {
            self.pending_play = None;
            self.undelivered_play = Some(Err(WORKER_DIED.to_string()));
        }
    }

    fn start_stream(
        &mut self,
        decoder: audio::AudioFileDecoder,
        path: &Path,
        sample_rate: u32,
    ) -> Result<Arc<PreviewStream>, String> {
        let stream = Arc::new(PreviewStream::new(STREAM_RING_FRAMES * 2));
        let producer = stream.clone();
        let display = path.display().to_string();
        // no settings on this thread: decodes the file it is given
        std::thread::Builder::new()
            .name("sample-preview-stream".into())
            .spawn(move || run_streamer(decoder, producer, sample_rate))
            .map_err(|e| format!("Failed to start streaming {display}: {e}"))?;
        self.stream = Some((path.to_path_buf(), stream.clone()));
        Ok(stream)
    }
}

/// Long by its header (or, with no length there, by its size on disk).
fn is_long(frames: Option<u64>, rate: Option<u32>, bytes: u64) -> bool {
    match (frames, rate) {
        (Some(frames), Some(rate)) if rate > 0 => frames as f64 / rate as f64 > STREAM_MIN_SECONDS,
        _ => bytes > STREAM_MIN_BYTES_UNKNOWN_LENGTH,
    }
}

struct Probe {
    /// The opened file, kept only when it streams.
    decoder: Option<audio::AudioFileDecoder>,
    /// Extension and length, for the slow-start log line.
    detail: String,
}

/// Reads only the header (`AudioFileDecoder::open` decodes no audio), on the GUI thread like
/// the streamed route's open always was. An unreadable file is not long: the worker reports it.
fn probe(path: &Path) -> Probe {
    let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("?");
    let Ok(decoder) = audio::AudioFileDecoder::open(path) else {
        return Probe {
            decoder: None,
            detail: ext.to_string(),
        };
    };
    let (frames, rate) = (decoder.frame_count(), decoder.sample_rate());
    let detail = match (frames, rate) {
        (Some(f), Some(r)) if r > 0 => format!("{ext}, {:.0} s", f as f64 / r as f64),
        _ => format!("{ext}, {} KB", bytes / 1024),
    };
    Probe {
        decoder: is_long(frames, rate, bytes).then_some(decoder),
        detail,
    }
}

/// The cursor's file plus the nearest file above and below it in
/// `order` (the Samples tab's flattened row order, folders included;
/// `key` names a row's path, `is_file` tells files from folders). `None`
/// slots at the ends of the list or when nothing is selected.
pub(crate) fn neighbour_window<T>(
    order: &[T],
    key: impl Fn(&T) -> &Path,
    selected: Option<&Path>,
    is_file: impl Fn(&T) -> bool,
) -> [Option<PathBuf>; WINDOW_SIZE] {
    let Some(selected) = selected else {
        return [None, None, None];
    };
    let Some(index) = order.iter().position(|r| key(r) == selected) else {
        return [None, None, None];
    };
    let path = |r: &T| key(r).to_path_buf();
    let above = order[..index].iter().rev().find(|r| is_file(r)).map(path);
    let below = order[index + 1..].iter().find(|r| is_file(r)).map(path);
    let current = is_file(&order[index]).then(|| path(&order[index]));
    [above, current, below]
}

/// One decode worker for the app's lifetime: takes `Play` requests
/// before `Prefetch`, skips anything whose window has moved on, and
/// wakes the GUI after each reply.
fn spawn_worker(ctx: Option<egui::Context>) -> Worker {
    Worker::spawn("sample-preview-decode", move |req_rx, reply_tx| {
        let mut queue: Vec<Request> = Vec::new();
        loop {
            if queue.is_empty() {
                match req_rx.recv() {
                    Ok(r) => queue.push(r),
                    Err(_) => return,
                }
            }
            queue.extend(req_rx.try_iter());
            let next = queue
                .iter()
                .position(|r| r.kind == RequestKind::Play)
                .unwrap_or(0);
            let request = queue.remove(next);
            if request.cancel.load(Ordering::Relaxed) {
                // Still answered, so the GUI's `in_flight` clears.
                let _ = reply_tx.send(Reply {
                    key: request.key,
                    result: Err(audio::DECODE_CANCELLED.to_string()),
                });
                continue;
            }
            let result = catch_job(|| {
                audio::load_audio_file_resampled_cancellable(
                    &request.key.path,
                    request.key.sample_rate,
                    Some(&request.cancel),
                )
            });
            if reply_tx
                .send(Reply {
                    key: request.key,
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

/// Decodes `decoder` chunk by chunk into `stream` at `sample_rate`,
/// waiting for ring space as the audio thread drains it; stops at the
/// end of the file or the moment the stream is cancelled.
fn run_streamer(
    mut decoder: audio::AudioFileDecoder,
    stream: Arc<PreviewStream>,
    sample_rate: u32,
) {
    let mut resampler: Option<audio::StreamingResampler> = None;
    let mut pending: Vec<f32> = Vec::new();
    let mut out: Vec<f32> = Vec::new();
    loop {
        if stream.is_cancelled() {
            return;
        }
        let chunk = match decoder.next_chunk() {
            Ok(Some(c)) => Some(c),
            Ok(None) => None,
            Err(_) => None,
        };
        let at_end = chunk.is_none();
        if let Some(c) = chunk {
            pending.extend_from_slice(&c);
        }
        if pending.len() < STREAM_CHUNK_FRAMES * 2 && !at_end {
            continue;
        }
        out.clear();
        match decoder.sample_rate() {
            Some(src_rate) => {
                let r = resampler
                    .get_or_insert_with(|| audio::StreamingResampler::new(src_rate, sample_rate));
                if r.is_identity() {
                    out.extend_from_slice(&pending);
                } else {
                    r.push(&pending, &mut out);
                    if at_end {
                        r.finish(&mut out);
                    }
                }
            }
            None => out.extend_from_slice(&pending),
        }
        pending.clear();
        if !push_all(&stream, &out) {
            return;
        }
        if at_end {
            stream.finish();
            return;
        }
    }
}

/// Pushes every sample, sleeping while the ring is full; `false` if the
/// stream was cancelled meanwhile.
fn push_all(stream: &PreviewStream, samples: &[f32]) -> bool {
    let mut offset = 0;
    while offset < samples.len() {
        if stream.is_cancelled() {
            return false;
        }
        offset += stream.push(&samples[offset..]);
        if offset < samples.len() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn window_skips_folders_and_stops_at_the_ends() {
        let order = vec![
            p("/a"),
            p("/a/x.wav"),
            p("/b"),
            p("/b/y.wav"),
            p("/b/z.wav"),
        ];
        let window = |selected: Option<&str>| {
            neighbour_window(
                &order,
                |p| p,
                selected.map(Path::new),
                |p| p.extension().is_some(),
            )
        };
        assert_eq!(
            window(Some("/b/y.wav")),
            [
                Some(p("/a/x.wav")),
                Some(p("/b/y.wav")),
                Some(p("/b/z.wav"))
            ]
        );
        assert_eq!(
            window(Some("/a/x.wav")),
            [None, Some(p("/a/x.wav")), Some(p("/b/y.wav"))]
        );
        assert_eq!(
            window(Some("/b/z.wav")),
            [Some(p("/b/y.wav")), Some(p("/b/z.wav")), None]
        );
        // A folder under the cursor still prefetches its neighbours.
        assert_eq!(
            window(Some("/b")),
            [Some(p("/a/x.wav")), None, Some(p("/b/y.wav"))]
        );
        assert_eq!(window(None), [None, None, None]);
    }

    fn silent_wav(name: &str, frames: usize) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_preview_{name}_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&path, 2, 44_100, &vec![0.0; frames * 2]).unwrap();
        path
    }

    fn wait_for(decoder: &mut PreviewDecoder) -> Option<Result<Arc<AudioBuffer>, String>> {
        for _ in 0..400 {
            if let Some(r) = decoder.poll() {
                return Some(r);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn a_dead_preview_worker_is_respawned_on_the_next_request() {
        let wav = silent_wav("respawn", 4410);
        let mut decoder = PreviewDecoder::new();
        decoder.worker = Some(Worker::spawn("preview_test_dead", |_, _| {}));
        while !decoder.worker.as_ref().unwrap().is_dead() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(matches!(decoder.play(&wav, 48_000), PlayOutcome::Pending));
        let buffer = wait_for(&mut decoder).expect("the respawned worker never answered");
        assert!(buffer.is_ok());
        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn a_play_the_dying_worker_held_fails_instead_of_waiting_forever() {
        let wav = silent_wav("held", 4410);
        let mut decoder = PreviewDecoder::new();
        // Takes the request and ends without answering.
        decoder.worker = Some(Worker::spawn("preview_test_dies", |rx, _| {
            let _ = rx.recv();
        }));
        assert!(matches!(decoder.play(&wav, 48_000), PlayOutcome::Pending));
        let outcome = wait_for(&mut decoder).expect("the play was never answered");
        assert_eq!(outcome.err().as_deref(), Some(WORKER_DIED));
        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn play_decodes_off_thread_and_then_hits_the_cache() {
        let wav = silent_wav("play", 4410);
        let mut decoder = PreviewDecoder::new();
        assert!(matches!(decoder.play(&wav, 48_000), PlayOutcome::Pending));
        let landed = wait_for(&mut decoder).expect("decode never landed");
        let buffer = landed.expect("decode failed");
        assert_eq!(buffer.frames, 4800, "resampled 44.1k -> 48k");
        assert!(matches!(decoder.play(&wav, 48_000), PlayOutcome::Cached(_)));
        let _ = std::fs::remove_file(wav);
    }

    /// A stopped preview whose decode was still running does not start when the
    /// decode lands (a drag out of the Browser stopped it).
    #[test]
    fn a_stopped_pending_play_does_not_start_when_its_decode_lands() {
        let wav = silent_wav("stopped", 4410);
        let mut decoder = PreviewDecoder::new();
        assert!(matches!(decoder.play(&wav, 48_000), PlayOutcome::Pending));
        decoder.stop();
        for _ in 0..400 {
            assert!(decoder.poll().is_none(), "nothing starts");
            if decoder.in_flight.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(decoder.in_flight.is_empty(), "the decode landed");
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn window_prefetches_neighbours_and_evicts_the_rest() {
        let a = silent_wav("wa", 441);
        let b = silent_wav("wb", 441);
        let c = silent_wav("wc", 441);
        let mut decoder = PreviewDecoder::new();
        decoder.set_window([Some(a.clone()), Some(b.clone()), Some(c.clone())], 48_000);
        for _ in 0..400 {
            decoder.poll();
            if decoder.cache.len() == 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(decoder.cache.len(), 3, "all three neighbours decoded");
        // The cursor moved down past `c`: `a` falls out of the window.
        decoder.set_window([Some(b.clone()), Some(c.clone()), None], 48_000);
        assert_eq!(decoder.cache.len(), 2);
        assert!(matches!(decoder.play(&c, 48_000), PlayOutcome::Cached(_)));
        for f in [a, b, c] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn a_stale_decode_is_never_reported_as_the_pending_play() {
        let a = silent_wav("stale_a", 441);
        let b = silent_wav("stale_b", 441);
        let mut decoder = PreviewDecoder::new();
        assert!(matches!(decoder.play(&a, 48_000), PlayOutcome::Pending));
        // Cursor moves on before `a` lands.
        assert!(matches!(decoder.play(&b, 48_000), PlayOutcome::Pending));
        let landed = wait_for(&mut decoder).expect("decode never landed");
        assert!(landed.is_ok());
        assert!(decoder.pending_play.is_none());
        assert!(decoder.cache.contains_key(&CacheKey {
            path: b.clone(),
            sample_rate: 48_000
        }));
        let _ = std::fs::remove_file(a);
        let _ = std::fs::remove_file(b);
    }

    #[test]
    fn streamer_fills_the_ring_and_stops_on_cancel() {
        let wav = silent_wav("stream", 48_000 * 2);
        let decoder = audio::AudioFileDecoder::open(&wav).unwrap();
        let stream = Arc::new(PreviewStream::new(4096));
        let producer = stream.clone();
        let handle = std::thread::spawn(move || run_streamer(decoder, producer, 48_000));
        for _ in 0..200 {
            if stream.queued() >= 4000 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            stream.queued() >= 4000,
            "ring filled to capacity while nobody drains it"
        );
        assert!(
            !stream.is_finished(),
            "two seconds can't fit in a 2048-frame ring"
        );
        stream.cancel();
        handle.join().unwrap();
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn a_long_file_streams_from_its_first_chunk_and_a_short_one_is_cached() {
        // 12 s of silence is a few hundred KB: far under the old 20 MB rule.
        let long = silent_wav("long", 44_100 * 12);
        let short = silent_wav("short", 44_100 * 3);
        let mut decoder = PreviewDecoder::new();
        let PlayOutcome::Stream(stream) = decoder.play(&long, 48_000) else {
            panic!("12 s should stream");
        };
        for _ in 0..400 {
            if stream.queued() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(stream.queued() > 0, "audio is in the ring");
        assert!(
            stream.queued() < 12 * 48_000 * 2,
            "it started before the file was decoded whole"
        );
        stream.cancel();
        assert!(matches!(decoder.play(&short, 48_000), PlayOutcome::Pending));
        assert!(wait_for(&mut decoder).expect("decode never landed").is_ok());
        assert!(matches!(
            decoder.play(&short, 48_000),
            PlayOutcome::Cached(_)
        ));
        for f in [long, short] {
            let _ = std::fs::remove_file(f);
        }
    }

    /// The header-less case is decided by `is_long` alone: a plain MP3 or OGG reports no
    /// frame count, and no encoder is available under test to build one.
    #[test]
    fn a_file_with_no_header_length_streams_only_past_the_size_fallback() {
        assert!(!is_long(
            None,
            Some(44_100),
            STREAM_MIN_BYTES_UNKNOWN_LENGTH
        ));
        assert!(is_long(
            None,
            Some(44_100),
            STREAM_MIN_BYTES_UNKNOWN_LENGTH + 1
        ));
        assert!(!is_long(Some(44_100 * 10), Some(44_100), 100_000_000));
        assert!(is_long(Some(44_100 * 10 + 1), Some(44_100), 1));
    }

    #[test]
    fn the_window_prefetches_short_neighbours_but_not_long_ones() {
        let short = silent_wav("wshort", 441);
        let long = silent_wav("wlong", 44_100 * 12);
        let mut decoder = PreviewDecoder::new();
        decoder.set_window([Some(short.clone()), None, Some(long.clone())], 48_000);
        assert_eq!(
            decoder.in_flight.len(),
            1,
            "only the short one is requested"
        );
        assert!(decoder.in_flight.iter().all(|k| k.path == short));
        for f in [short, long] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn a_play_cancels_the_decode_ahead_and_the_neighbour_is_asked_again() {
        let a = silent_wav("pre_a", 441);
        let b = silent_wav("pre_b", 441);
        let mut decoder = PreviewDecoder::new();
        decoder.set_window([Some(a.clone()), None, None], 48_000);
        let ahead = decoder.window_cancel.clone();
        assert!(matches!(decoder.play(&b, 48_000), PlayOutcome::Pending));
        assert!(ahead.load(Ordering::Relaxed), "the prefetch was cancelled");
        assert!(wait_for(&mut decoder)
            .expect("the play never started")
            .is_ok());
        for _ in 0..400 {
            decoder.poll();
            if decoder.cache.keys().any(|k| k.path == a) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            decoder.cache.keys().any(|k| k.path == a),
            "the neighbour is still wanted, so it is decoded after the play"
        );
        for f in [a, b] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn a_slow_preview_start_is_reported_with_its_extension_and_length() {
        let mut decoder = PreviewDecoder::new();
        let asked = Instant::now();
        decoder.start = Some((asked, "ogg, 95 s".to_string()));
        let line = decoder.start_report(asked + std::time::Duration::from_millis(500));
        assert_eq!(
            line.as_deref(),
            Some("slow job preview start 500 ms: ogg, 95 s")
        );
        decoder.start = Some((asked, "wav, 12 s".to_string()));
        assert!(decoder
            .start_report(asked + std::time::Duration::from_millis(50))
            .is_none());
    }
}
