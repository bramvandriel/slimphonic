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
    rate: u32,
    path: PathBuf,
}

/// A finished decode, applied by `poll`.
pub(crate) struct Decoded {
    pub sample_id: u64,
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

    pub(crate) fn request(&mut self, sample_id: u64, rate: u32, path: PathBuf) {
        let ctx = self.ctx.clone();
        let (tx, _) = self.channels.get_or_insert_with(|| spawn(ctx));
        let _ = tx.send(Request {
            sample_id,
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

fn spawn(ctx: Option<egui::Context>) -> (Sender<Request>, Receiver<Decoded>) {
    let (req_tx, req_rx) = std::sync::mpsc::channel::<Request>();
    let (reply_tx, reply_rx) = std::sync::mpsc::channel::<Decoded>();
    let spawned = std::thread::Builder::new()
        .name("clip-decode".into())
        .spawn(move || {
            while let Ok(request) = req_rx.recv() {
                // A decoder that panics on a corrupt file is that file's failure only.
                let result = std::panic::catch_unwind(|| {
                    audio::load_audio_file_resampled(&request.path, request.rate)
                })
                .unwrap_or_else(|_| Err("the decoder failed".to_string()));
                let reply = Decoded {
                    sample_id: request.sample_id,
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
}
