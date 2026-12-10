//! The Browser's sample-audition voice (`PreviewPlayer`) and the
//! streamed preview it can play (`PreviewStream`).

use super::*;

/// A large file's preview, decoded and resampled to the device rate on a
/// streamer thread (`sample_preview.rs`) while the audio thread plays it
/// back: a single-producer single-consumer ring of interleaved stereo
/// samples plus two flags. `finished` means the producer pushed its last
/// sample (drain what's left, then stop); `cancelled` means stop *now*,
/// whatever is still in the ring -- the Browser cursor moved on. The
/// consumer side touches only atomics and its own `head`.
pub struct PreviewStream {
    pub(super) ring: rt_handoff::SpscRing,
    pub(super) finished: AtomicBool,
    pub(super) cancelled: AtomicBool,
}

impl PreviewStream {
    /// `capacity` in samples (frames x 2); one slot stays empty to tell
    /// full from empty.
    pub fn new(capacity: usize) -> Self {
        Self {
            ring: rt_handoff::SpscRing::new(capacity),
            finished: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Producer: appends as much of `samples` as fits and returns how many
    /// it took; the caller waits (checking `is_cancelled`) and retries
    /// with the rest.
    pub fn push(&self, samples: &[f32]) -> usize {
        self.ring.push(samples)
    }

    /// Consumer: moves up to `out.len()` samples into `out`, returning how
    /// many were available.
    pub(super) fn pop(&self, out: &mut [f32]) -> usize {
        self.ring.pop(out)
    }

    /// Samples queued but not yet played.
    pub fn queued(&self) -> usize {
        self.ring.queued()
    }

    /// Producer: no more samples are coming.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Release);
    }

    /// Either side: stop this preview at once (the cursor moved on).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

/// What the preview voice is playing: a whole decoded file, or a
/// `PreviewStream` being filled as it plays. Exactly one at a time --
/// starting either kind replaces the other, which is the whole
/// "never collide" rule between the cached and the streamed preview.
#[derive(Clone)]
pub(super) enum PreviewSource {
    /// `start..end` of `buffer`: the whole file at the Preview gain for the Browser, or one
    /// clip's played span for the Listen tool at its own per-channel `gain` (clip gain, fader
    /// and pan) alone, no Preview gain.
    Buffer {
        buffer: Arc<AudioBuffer>,
        start: usize,
        end: usize,
        gain: [f32; 2],
        by_preview_gain: bool,
    },
    Stream(Arc<PreviewStream>),
}

/// The Browser's one-shot sample-audition voice, independent of the
/// song's tracks and transport. The GUI publishes `source` and sets
/// `playing_generation`.
pub struct PreviewPlayer {
    /// The source, tagged with the generation it was published under.
    pub(super) source: Published<(u64, Option<PreviewSource>)>,
    /// The generation that should play (the latest published one), or
    /// `PREVIEW_STOPPED`. The audio thread plays its installed source only
    /// while this names it, so it plays nothing until it has installed
    /// the latest one, and it stops a finished source by compare-exchange
    /// from that source's generation: a newer source published meanwhile
    /// is never stopped by the old one finishing.
    pub(super) playing_generation: AtomicU64,
    /// Reset by the audio thread whenever it installs a new source.
    pub(super) position_frames: AtomicU64,
    /// The Preview gain (linear), written by the GUI; the audio thread ramps to it per block.
    pub(super) gain: AtomicF32,
    /// The gain the last block ended on: audio thread only.
    applied_gain: AtomicF32,
}

/// The Preview gain's range and default in dB: no boost, a preview sits under the song.
pub const PREVIEW_GAIN_MIN_DB: f32 = -24.0;
pub const PREVIEW_GAIN_MAX_DB: f32 = 0.0;
pub const PREVIEW_GAIN_DEFAULT_DB: f32 = -6.0;

/// `PreviewPlayer::playing_generation` with nothing to play; generations
/// count up from 1.
pub(super) const PREVIEW_STOPPED: u64 = 0;

impl PreviewPlayer {
    pub(super) fn new() -> Self {
        Self {
            source: Published::new((0, None)),
            playing_generation: AtomicU64::new(PREVIEW_STOPPED),
            position_frames: AtomicU64::new(0),
            gain: AtomicF32::new(decibel::db_to_gain(PREVIEW_GAIN_DEFAULT_DB)),
            applied_gain: AtomicF32::new(decibel::db_to_gain(PREVIEW_GAIN_DEFAULT_DB)),
        }
    }

    /// GUI: the Preview gain, clamped to its range.
    pub(super) fn set_gain_db(&self, db: f32) {
        let db = db.clamp(PREVIEW_GAIN_MIN_DB, PREVIEW_GAIN_MAX_DB);
        self.gain.set(decibel::db_to_gain(db));
    }

    /// GUI, once per frame: see `Published::collect_retired`.
    pub(super) fn collect_retired(&self) {
        self.source.collect_retired();
    }

    /// Starts `buffer` from the top, replacing any current preview
    /// (a running stream is cancelled so its producer stops too).
    pub(super) fn play(&self, buffer: Arc<AudioBuffer>) {
        let end = buffer.frames;
        self.replace_source(Some(PreviewSource::Buffer {
            buffer,
            start: 0,
            end,
            gain: [1.0; 2],
            by_preview_gain: true,
        }));
    }

    /// Plays frames `start..end` of `buffer` at the linear (left, right) `gain`, without the
    /// Preview gain, replacing any current preview.
    pub(super) fn play_span(
        &self,
        buffer: Arc<AudioBuffer>,
        start: usize,
        end: usize,
        gain: [f32; 2],
    ) {
        self.replace_source(Some(PreviewSource::Buffer {
            buffer,
            start,
            end,
            gain,
            by_preview_gain: false,
        }));
    }

    /// The span the installed source plays, while one does.
    #[cfg(test)]
    pub(super) fn playing_span(&self) -> Option<(usize, usize, [f32; 2])> {
        let guard = self.source.current()?;
        let (generation, source) = &**guard;
        if *generation != self.playing_generation.load(Ordering::Acquire) {
            return None;
        }
        match source {
            Some(PreviewSource::Buffer {
                start, end, gain, ..
            }) => Some((*start, *end, *gain)),
            _ => None,
        }
    }

    /// Plays `stream` as it fills, replacing any current preview.
    pub(super) fn play_stream(&self, stream: Arc<PreviewStream>) {
        self.replace_source(Some(PreviewSource::Stream(stream)));
    }

    pub(super) fn replace_source(&self, next: Option<PreviewSource>) {
        let playing = next.is_some();
        self.source.edit(|(generation, source)| {
            if let Some(PreviewSource::Stream(old)) = source.as_ref() {
                old.cancel();
            }
            *generation += 1;
            self.playing_generation.store(
                if playing {
                    *generation
                } else {
                    PREVIEW_STOPPED
                },
                Ordering::Release,
            );
            *source = next;
        });
    }

    /// Audio thread: stops the source published as `generation`, unless a
    /// newer one replaced it since.
    pub(super) fn finish(&self, generation: u64) {
        let _ = self.playing_generation.compare_exchange(
            generation,
            PREVIEW_STOPPED,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }

    /// Audio-thread side: adds the next block of the preview into `output` (it adds, never
    /// overwrites), at the Preview gain ramped across the block, and stops once the source is
    /// exhausted. Extra channels beyond stereo get the L/R average.
    pub(super) fn process_into(&self, output: &mut [f32], channels: usize) {
        let target = self.gain.get();
        if self.source.refresh() {
            let start = self.source.current().and_then(|guard| match &guard.1 {
                Some(PreviewSource::Buffer { start, .. }) => Some(*start as u64),
                _ => None,
            });
            self.position_frames
                .store(start.unwrap_or(0), Ordering::Relaxed);
            // A new preview starts at the gain as it is, not ramping from the last one's.
            self.applied_gain.set(target);
        }
        if channels == 0 {
            return;
        }
        let Some(guard) = self.source.current() else {
            return;
        };
        let (generation, source) = &**guard;
        if *generation != self.playing_generation.load(Ordering::Acquire) {
            return;
        }
        let frame_count = output.len() / channels;
        let mut ramp = smoothing::LinearRamp::at_rest(self.applied_gain.get(), 0);
        ramp.set_target(target, frame_count as u32);
        let mut finished = false;
        match source.as_ref() {
            None => finished = true,
            Some(PreviewSource::Buffer {
                buffer,
                end,
                gain,
                by_preview_gain,
                ..
            }) => {
                let end = (*end).min(buffer.frames);
                let mut pos = self.position_frames.load(Ordering::Relaxed) as usize;
                for frame in 0..frame_count {
                    if pos >= end {
                        finished = true;
                        break;
                    }
                    let (l, r) = (buffer.samples[pos * 2], buffer.samples[pos * 2 + 1]);
                    let g = if *by_preview_gain { ramp.value() } else { 1.0 };
                    ramp.step();
                    mix_preview_frame(output, channels, frame, l * g * gain[0], r * g * gain[1]);
                    pos += 1;
                }
                self.position_frames.store(pos as u64, Ordering::Relaxed);
            }
            Some(PreviewSource::Stream(stream)) => {
                if stream.is_cancelled() {
                    finished = true;
                } else {
                    // Whatever the streamer has managed to push so far; a
                    // short read before `finish` is a momentary underrun,
                    // the rest of the block stays silent.
                    let mut pair = [0.0f32; 2];
                    let mut frames_read = 0;
                    for frame in 0..frame_count {
                        if stream.pop(&mut pair) < 2 {
                            break;
                        }
                        let g = ramp.value();
                        ramp.step();
                        mix_preview_frame(output, channels, frame, pair[0] * g, pair[1] * g);
                        frames_read += 1;
                    }
                    if frames_read < frame_count && stream.is_finished() && stream.queued() < 2 {
                        finished = true;
                    }
                    self.position_frames
                        .fetch_add(frames_read as u64, Ordering::Relaxed);
                }
            }
        }
        // Where the ramp got to: a stream that ran dry mid-block continues from there.
        self.applied_gain.set(ramp.value());
        if finished {
            self.finish(*generation);
        }
    }
}

/// Adds one preview frame into `output` at `frame`: L/R, and the L/R
/// average on every channel past the second.
#[inline]
pub(super) fn mix_preview_frame(output: &mut [f32], channels: usize, frame: usize, l: f32, r: f32) {
    let base = frame * channels;
    output[base] += l;
    if channels >= 2 {
        output[base + 1] += r;
    }
    for sample in output[base + 2.min(channels)..base + channels].iter_mut() {
        *sample += (l + r) * 0.5;
    }
}

#[cfg(test)]
mod preview_player_tests {
    use super::*;

    fn buffer(frames: usize, value: f32) -> Arc<AudioBuffer> {
        Arc::new(AudioBuffer {
            samples: vec![value; frames * 2],
            frames,
        })
    }

    /// At 0 dB, so a sample plays as it is.
    fn player() -> PreviewPlayer {
        let player = PreviewPlayer::new();
        player.set_gain_db(0.0);
        player
    }

    fn render(player: &PreviewPlayer) -> Vec<f32> {
        let mut out = vec![0.0f32; 64 * 2];
        player.process_into(&mut out, 2);
        out
    }

    /// The old source finishing after a new one was published (between
    /// the audio thread's generation check and its stop) leaves the new
    /// one playing.
    #[test]
    fn a_finishing_source_never_stops_its_replacement() {
        let player = player();
        player.play(buffer(64, 0.25));
        assert_eq!(render(&player)[0], 0.25);
        let (old_generation, _) = **player.source.current().unwrap();

        player.play(buffer(1_000, 0.5));
        player.finish(old_generation);
        assert_eq!(render(&player)[0], 0.5, "the new preview still plays");

        let (generation, _) = **player.source.current().unwrap();
        player.finish(generation);
        assert_eq!(render(&player)[0], 0.0, "its own finish stops it");
    }

    #[test]
    fn a_stream_that_runs_dry_mid_block_leaves_no_gain_step() {
        let player = player();
        let stream = Arc::new(PreviewStream::new(4096));
        player.play_stream(stream.clone());
        stream.push(&[0.5; 128]);
        render(&player);
        player.set_gain_db(-24.0);
        // 40 frames, then the ring is empty: the ramp stopped 40 steps into 64.
        stream.push(&[0.5; 80]);
        let mut out = vec![0.0f32; 64 * 2];
        player.process_into(&mut out, 2);
        let reached = out[2 * 39];
        stream.push(&[0.5; 128]);
        let mut next = vec![0.0f32; 64 * 2];
        player.process_into(&mut next, 2);
        let low = 0.5 * decibel::db_to_gain(-24.0);
        let step = (0.5 - low) / 64.0;
        assert!(
            (next[0] - reached).abs() <= step * 1.01,
            "{reached} then {}",
            next[0]
        );
    }

    #[test]
    fn a_preview_stops_once_played_through() {
        let player = player();
        player.play(buffer(100, 0.25));
        assert_eq!(render(&player)[127], 0.25);
        let second = render(&player);
        assert_eq!(second[2 * 35], 0.25);
        assert_eq!(second[2 * 36], 0.0, "past the end");
        assert!(render(&player).iter().all(|&s| s == 0.0), "stopped");
    }

    /// A span plays exactly its frames, each channel times the span's gain for it, and ends at
    /// its end, whatever the Preview gain is; the whole buffer at gain 1 is the buffer itself.
    #[test]
    fn a_span_plays_its_frames_at_its_gain_bit_exact_and_finishes_at_its_end() {
        let samples: Vec<f32> = (0..400).map(|i| (i + 1) as f32 / 1000.0).collect();
        let buffer = Arc::new(AudioBuffer {
            samples: samples.clone(),
            frames: 200,
        });
        for (start, end, gain) in [
            (0, 200, [1.0; 2]),
            (50, 120, [0.5, 0.25]),
            (199, 5_000, [2.0; 2]),
        ] {
            let player = player();
            player.set_gain_db(PREVIEW_GAIN_MIN_DB);
            player.play_span(buffer.clone(), start, end, gain);
            let mut played = Vec::new();
            for _ in 0..8 {
                played.extend(render(&player));
            }
            let end = end.min(200);
            let n = (end - start) * 2;
            let want: Vec<f32> = samples[start * 2..end * 2]
                .iter()
                .enumerate()
                .map(|(i, s)| s * gain[i % 2])
                .collect();
            assert_eq!(played[..n], want[..], "{start}..{end}");
            let last = n - 2;
            assert!(
                played[last + 2..].iter().all(|&s| s == 0.0),
                "ends at {end}"
            );
            assert_eq!(player.playing_span(), None, "finished");
        }
    }
}
