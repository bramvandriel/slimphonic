//! Decoded, device-rate audio kept in memory: the cache the frozen player and the clip
//! player share, and the worker that decodes a library sample off the GUI thread.

use crate::audio::{self, AudioBuffer};
use std::collections::HashMap;
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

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

struct Request {
    sample_id: u64,
    /// The stretch to render (`clip_mix::ratio_q`); `RATIO_Q_ONE` is the file as it is.
    ratio_q: u32,
    rate: u32,
    path: PathBuf,
}

/// A finished decode, applied by `poll`.
pub(crate) struct Decoded {
    pub sample_id: u64,
    pub ratio_q: u32,
    pub rate: u32,
    pub path: PathBuf,
    pub result: Result<Arc<AudioBuffer>, String>,
}

/// Decodes and resamples library samples on one background thread (the waveform overview
/// worker's shape: one thread, started on the first request, ordinary priority). The
/// caller keeps track of what it asked for.
#[derive(Default)]
pub(crate) struct ClipDecodeWorker {
    ctx: Option<egui::Context>,
    channels: Option<(Sender<Request>, Receiver<Decoded>)>,
}

impl ClipDecodeWorker {
    /// Called once per frame: the worker wakes the GUI when a decode lands.
    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
    }

    pub(crate) fn request(&mut self, sample_id: u64, ratio_q: u32, rate: u32, path: PathBuf) {
        let ctx = self.ctx.clone();
        let (tx, _) = self.channels.get_or_insert_with(|| spawn(ctx));
        let _ = tx.send(Request {
            sample_id,
            ratio_q,
            rate,
            path,
        });
    }

    /// Every decode that finished since the last call.
    pub(crate) fn poll(&mut self) -> Vec<Decoded> {
        self.channels
            .as_ref()
            .map_or_else(Vec::new, |(_, rx)| rx.try_iter().collect())
    }
}

/// The file at `rate`, stretched to `ratio_q` from the decoded original (never from an
/// earlier render), its attacks kept by the onset detector.
fn render(path: &std::path::Path, rate: u32, ratio_q: u32) -> Result<Arc<AudioBuffer>, String> {
    let original = audio::load_audio_file_resampled(path, rate)?;
    if ratio_q == crate::clip_mix::RATIO_Q_ONE {
        return Ok(original);
    }
    let ratio = f64::from(ratio_q) / f64::from(crate::clip_mix::RATIO_Q_ONE);
    let samples = stretch_from_original(&original, rate, ratio)?;
    let frames = samples.len() / 2;
    Ok(Arc::new(AudioBuffer { samples, frames }))
}

/// `original` stretched by `ratio` with its onsets' attacks kept: always from the
/// decoded original, never from an earlier render.
fn stretch_from_original(
    original: &AudioBuffer,
    rate: u32,
    ratio: f64,
) -> Result<Vec<f32>, String> {
    let frames = original.frames.min(original.samples.len() / 2);
    let input = stretch::StretchInput {
        interleaved: &original.samples[..frames * 2],
        channels: 2,
        sample_rate: rate,
    };
    let onsets = onsets::detect(
        &onsets::mono_of(input.interleaved, input.channels),
        rate,
        &onsets::Config::DEFAULT,
    );
    stretch::stretch_offline(&input, ratio, &onsets, &|| false)
        .map(|stretched| stretched.samples)
        .ok_or_else(|| "the stretch was aborted".to_string())
}

fn spawn(ctx: Option<egui::Context>) -> (Sender<Request>, Receiver<Decoded>) {
    let (req_tx, req_rx) = std::sync::mpsc::channel::<Request>();
    let (reply_tx, reply_rx) = std::sync::mpsc::channel::<Decoded>();
    let spawned = std::thread::Builder::new()
        .name("clip-decode".into())
        .spawn(move || {
            while let Ok(request) = req_rx.recv() {
                // A decoder that panics on a corrupt file is that file's failure only.
                let result = std::panic::catch_unwind(|| {
                    render(&request.path, request.rate, request.ratio_q)
                })
                .unwrap_or_else(|_| Err("the decoder failed".to_string()));
                let reply = Decoded {
                    sample_id: request.sample_id,
                    ratio_q: request.ratio_q,
                    rate: request.rate,
                    path: request.path,
                    result,
                };
                if reply_tx.send(reply).is_err() {
                    return;
                }
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            }
        });
    if spawned.is_err() {
        eprintln!("clip decode: failed to spawn the decode thread");
    }
    (req_tx, reply_rx)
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

    fn answer(worker: &mut ClipDecodeWorker) -> Decoded {
        for _ in 0..4_000 {
            if let Some(decoded) = worker.poll().pop() {
                return decoded;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the worker never answered");
    }

    #[test]
    fn the_worker_answers_a_stretched_key_with_round_n_times_ratio_frames() {
        let wav = TempWav::new("frames", 24_000);
        let mut worker = ClipDecodeWorker::default();
        worker.request(1, 1_536, 48_000, wav.0.clone());
        let decoded = answer(&mut worker);
        assert_eq!(decoded.ratio_q, 1_536);
        let buffer = decoded.result.unwrap();
        assert_eq!(buffer.frames, 36_000);
        assert_eq!(buffer.samples.len(), 72_000);
    }

    #[test]
    fn every_render_starts_from_the_file() {
        let wav = TempWav::new("fresh", 24_000);
        let mut worker = ClipDecodeWorker::default();
        worker.request(1, 1_536, 48_000, wav.0.clone());
        let _ = answer(&mut worker);
        worker.request(1, 768, 48_000, wav.0.clone());
        let second = answer(&mut worker).result.unwrap();
        let direct = render(&wav.0, 48_000, 768).unwrap();
        assert_eq!(
            second.samples, direct.samples,
            "B is not a render of A's buffer"
        );
        assert_eq!(second.frames, 18_000);
    }
}
