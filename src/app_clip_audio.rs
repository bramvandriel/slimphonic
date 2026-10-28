//! The clip player's feed: decodes the library samples the Sample and Recording tracks
//! place (on a worker, at the device rate), and once a frame publishes each track's
//! `ClipSchedule` (`audio/clip_player.rs`) built from `clip_mix`.

use crate::audio::{AudioBuffer, ClipSchedule, ScheduledClip};
use crate::decoded_audio::{ClipDecodeWorker, DecodedAudioCache};
use crate::SlimphonicApp;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// What the cache holds a buffer under: a library sample rendered at one stretch
/// (`clip_mix::ratio_q`; `RATIO_Q_ONE` is the file as it is).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ClipAudioKey {
    pub sample_id: u64,
    pub ratio_q: u32,
}

impl ClipAudioKey {
    fn of(sample_id: u64, ratio: f64) -> Self {
        Self {
            sample_id,
            ratio_q: crate::clip_mix::ratio_q(ratio),
        }
    }
}

/// The buffer for `key`, or the nearest stretch of the same sample the cache already has,
/// so a ratio change plays the old render until the new one lands.
fn nearest_buffer(
    cache: &DecodedAudioCache<ClipAudioKey>,
    key: ClipAudioKey,
    rate: u32,
) -> Option<&Arc<AudioBuffer>> {
    cache.get(&key, rate).or_else(|| {
        cache
            .keys()
            .filter(|k| k.sample_id == key.sample_id)
            .filter_map(|k| {
                cache
                    .get(k, rate)
                    .map(|b| (k.ratio_q.abs_diff(key.ratio_q), b))
            })
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, buffer)| buffer)
    })
}

/// The decoded clip samples, the decodes under way and the files that failed.
#[derive(Default)]
pub(crate) struct ClipAudio {
    /// Library sample id and stretch to its buffer at the device rate.
    pub(crate) cache: DecodedAudioCache<ClipAudioKey>,
    worker: ClipDecodeWorker,
    /// `(key, rate)` asked of the worker and not yet answered.
    pending: HashSet<(ClipAudioKey, u32)>,
    /// Samples whose file did not decode, with the path that failed: asked again only
    /// when the library entry points elsewhere.
    failed: HashMap<u64, PathBuf>,
    /// Decodes asked of the worker so far (tests: a cached sample is not asked twice).
    pub(crate) requests: usize,
}

impl ClipAudio {
    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        self.worker.set_context(ctx);
    }

    /// A project load or File > New: ids mean other samples now, and an answer to a
    /// request from before is ignored.
    pub(crate) fn clear(&mut self) {
        self.cache.clear();
        self.pending.clear();
        self.failed.clear();
    }
}

impl SlimphonicApp {
    /// The cache key of every clip on a Sample or Recording track, at the current tempo.
    pub(crate) fn wanted_clip_keys(&self) -> Vec<ClipAudioKey> {
        let mut keys = Vec::new();
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind.supports_sample_clips())
        {
            for inst in &track.sample_instances {
                let lib = self.sample_library.iter().find(|c| c.id == inst.sample_id);
                if let Some(lib) = lib {
                    let ratio = inst.stretch.ratio(lib.tempo_bpm, self.tempo_bpm);
                    let key = ClipAudioKey::of(inst.sample_id, ratio);
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }

    /// Drops the clip buffers no track and no undo or redo step (nor `extra`) places.
    pub(super) fn prune_clip_cache(&mut self, extra: Option<&crate::app_undo::AppSnapshot>) {
        // What the tracks play (the nearest render stands in for one still coming), and
        // the file as it is for every sample an undo step places.
        let mut keep: HashSet<ClipAudioKey> = HashSet::new();
        let cache = &self.clip_audio.cache;
        for key in self.wanted_clip_keys() {
            keep.insert(key);
            let stand_in = cache
                .keys()
                .filter(|k| k.sample_id == key.sample_id)
                .min_by_key(|k| k.ratio_q.abs_diff(key.ratio_q));
            keep.extend(stand_in.copied());
        }
        let mut named: HashSet<u64> = HashSet::new();
        for snapshot in self
            .app_undo_stack
            .iter()
            .chain(self.app_redo_stack.iter())
            .chain(extra)
        {
            named.extend(snapshot.placed_sample_ids());
        }
        keep.extend(named.into_iter().map(|sample_id| ClipAudioKey {
            sample_id,
            ratio_q: crate::clip_mix::RATIO_Q_ONE,
        }));
        self.clip_audio.cache.retain(|key| keep.contains(key));
        let library: HashSet<u64> = self.sample_library.iter().map(|c| c.id).collect();
        self.clip_audio.failed.retain(|id, _| library.contains(id));
    }

    /// Once a frame: takes what the worker decoded, asks for the samples the tracks place
    /// and have not got, and publishes every track's schedule if it changed. A clip is
    /// silent until its buffer arrives (it plays and covers by the library's length
    /// meanwhile); one whose file cannot be read stays silent and covers nothing.
    pub(crate) fn publish_clip_schedules(&mut self) {
        let Some(rate) = self.audio.as_ref().map(|a| a.sample_rate) else {
            return;
        };
        self.land_clip_decodes();
        for key in self.wanted_clip_keys() {
            let Some(entry) = self.sample_library.iter().find(|c| c.id == key.sample_id) else {
                continue;
            };
            let audio = &mut self.clip_audio;
            let failed_here = audio.failed.get(&key.sample_id) == Some(&entry.path);
            if failed_here
                || audio.cache.get(&key, rate).is_some()
                || !audio.pending.insert((key, rate))
            {
                continue;
            }
            audio.requests += 1;
            audio
                .worker
                .request(key.sample_id, key.ratio_q, rate, entry.path.clone());
        }

        let tempo = self.tempo_bpm;
        let library = &self.sample_library;
        let cache = &self.clip_audio.cache;
        let failed = &self.clip_audio.failed;
        for track in &self.tracks {
            if !track.kind.supports_sample_clips() {
                continue;
            }
            let resolved = crate::clip_mix::resolve_track_with(
                &track.sample_instances,
                library,
                tempo,
                rate,
                self.declick_clip_edges,
                |clip, ratio| match nearest_buffer(cache, ClipAudioKey::of(clip.id, ratio), rate) {
                    Some(buffer) => {
                        let frames = buffer.frames.min(buffer.samples.len() / 2);
                        Some(frames as f64 / f64::from(rate))
                    }
                    None if failed.contains_key(&clip.id) => None,
                    None => Some(f64::from(clip.natural_length_secs) * ratio),
                },
            );
            let clips = resolved
                .into_iter()
                .map(|mut clip| {
                    let inst = &track.sample_instances[clip.input_index];
                    let ratio = library
                        .iter()
                        .find(|c| c.id == inst.sample_id)
                        .map_or(1.0, |c| inst.stretch.ratio(c.tempo_bpm, tempo));
                    let key = ClipAudioKey::of(inst.sample_id, ratio);
                    // The UI draws from `above`; the engine does not read it.
                    clip.above = Vec::new();
                    clip.covered_beats = Vec::new();
                    ScheduledClip {
                        buffer: nearest_buffer(cache, key, rate).cloned(),
                        clip,
                    }
                })
                .collect();
            track.track.set_clip_schedule(ClipSchedule {
                rate,
                tempo_bpm: f64::from(tempo),
                clips,
            });
        }
    }

    /// Files the worker's answers: a buffer into the cache, a failure as one Status line.
    fn land_clip_decodes(&mut self) {
        let mut landed = false;
        for decoded in self.clip_audio.worker.poll() {
            let audio = &mut self.clip_audio;
            let key = ClipAudioKey {
                sample_id: decoded.sample_id,
                ratio_q: decoded.ratio_q,
            };
            if !audio.pending.remove(&(key, decoded.rate)) {
                continue; // asked before a project load
            }
            let still_there = self
                .sample_library
                .iter()
                .any(|c| c.id == decoded.sample_id && c.path == decoded.path);
            if !still_there {
                continue;
            }
            match decoded.result {
                Ok(buffer) => {
                    audio.failed.remove(&decoded.sample_id);
                    audio.cache.insert(key, decoded.rate, buffer);
                    landed = true;
                }
                Err(e) => {
                    self.status_message =
                        Some(format!("Could not read {}: {e}", decoded.path.display()));
                    audio.failed.insert(decoded.sample_id, decoded.path);
                }
            }
        }
        if landed {
            self.prune_clip_cache(None);
        }
    }
}

#[cfg(test)]
impl SlimphonicApp {
    /// Tests: runs the frame step until every decode asked for has landed.
    pub(crate) fn settle_clip_audio(&mut self) {
        for _ in 0..2_000 {
            self.publish_clip_schedules();
            if self.clip_audio.pending.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.publish_clip_schedules();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::test_signal;
    use crate::audio_backend::fake::FakeBackend;
    use crate::InstrumentKind;

    const RATE: u32 = 48_000;

    /// An app on the fake backend with one Samples track holding a clip of a two-second
    /// wav at beat 4. The wav is the caller's to delete.
    fn app_with_clip(name: &str) -> (SlimphonicApp, PathBuf) {
        let (backend, _driver) = FakeBackend::new((RATE, RATE), 0);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = std::env::temp_dir().join(format!(
            "slimphonic_clip_audio_{name}_{}.wav",
            std::process::id()
        ));
        let samples = test_signal::stereo(2 * RATE as usize);
        wav_writer::write_wav_f32(&path, 2, RATE, &samples).unwrap();
        app.create_sample_instance(idx, &path, 4.0);
        (app, path)
    }

    /// The file as it is.
    fn one(sample_id: u64) -> ClipAudioKey {
        ClipAudioKey {
            sample_id,
            ratio_q: crate::clip_mix::RATIO_Q_ONE,
        }
    }

    fn schedule_of(app: &SlimphonicApp) -> ClipSchedule {
        let track = app.tracks.iter().find(|t| !t.sample_instances.is_empty());
        track.unwrap().track.published_clip_schedule()
    }

    #[test]
    fn a_placed_clip_is_decoded_once_and_published_with_its_buffer() {
        let (mut app, path) = app_with_clip("published");
        app.settle_clip_audio();
        app.publish_clip_schedules();
        app.publish_clip_schedules();
        let schedule = schedule_of(&app);
        assert_eq!(schedule.rate, RATE);
        assert_eq!(schedule.tempo_bpm, 120.0);
        assert_eq!(schedule.clips.len(), 1);
        let clip = &schedule.clips[0];
        assert!(clip.buffer.is_some(), "the decode landed");
        assert_eq!(clip.clip.len_frames, 2 * RATE as i64, "the decoded length");
        assert_eq!(clip.clip.start_frame, 4 * 24_000);
        assert_eq!(app.clip_audio.requests, 1, "later frames ask for nothing");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_buffer_decoded_for_another_rate_is_decoded_again() {
        let (mut app, path) = app_with_clip("rate");
        app.settle_clip_audio();
        let id = app.sample_library[0].id;
        let stale = app.clip_audio.cache.get(&one(id), RATE).unwrap().clone();
        app.clip_audio.cache.clear();
        app.clip_audio.cache.insert(one(id), 44_100, stale);
        app.settle_clip_audio();
        assert_eq!(app.clip_audio.requests, 2);
        assert!(app.clip_audio.cache.get(&one(id), RATE).is_some());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_missing_file_is_silent_covers_nothing_warns_once_and_leaves_the_clip_alone() {
        let (mut app, path) = app_with_clip("missing");
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty());
        let before = app.tracks[idx.unwrap()].sample_instances.clone();
        std::fs::remove_file(&path).unwrap();
        app.status_message = None;
        app.settle_clip_audio();
        let message = app.status_message.take().expect("one Status line");
        assert!(message.contains("Could not read"), "{message}");
        assert!(
            schedule_of(&app).clips.is_empty(),
            "silent, and nothing to cover"
        );
        app.settle_clip_audio();
        app.settle_clip_audio();
        assert!(app.status_message.is_none(), "said once");
        assert_eq!(app.clip_audio.requests, 1, "and not asked again");
        let after = &app.tracks[idx.unwrap()].sample_instances;
        assert_eq!(before.len(), after.len());
        assert_eq!(
            before[0].placement.start_beat,
            after[0].placement.start_beat
        );
        assert_eq!(before[0].sample_id, after[0].sample_id);
        assert_eq!(before[0].fade_in, after[0].fade_in);
        assert_eq!(before[0].gain_db, after[0].gain_db);
    }

    #[test]
    fn pruning_keeps_what_a_track_or_an_undo_step_places() {
        let (mut app, path) = app_with_clip("prune");
        app.settle_clip_audio();
        let id = app.sample_library[0].id;
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        let instance = app.tracks[idx].sample_instances[0].id;
        app.app_undo_stack.clear();
        app.remove_sample_instance(idx, instance);
        app.prune_decoded_caches(None);
        assert!(
            app.clip_audio.cache.get(&one(id), RATE).is_some(),
            "undo still names it"
        );
        let requests = app.clip_audio.requests;
        app.undo();
        app.settle_clip_audio();
        assert_eq!(app.clip_audio.requests, requests, "undo needs no decode");
        assert_eq!(schedule_of(&app).clips.len(), 1);
        // Remove it again and forget the history: nothing names the sample now.
        app.remove_sample_instance(idx, instance);
        app.app_undo_stack.clear();
        app.app_redo_stack.clear();
        app.prune_decoded_caches(None);
        assert!(app.clip_audio.cache.get(&one(id), RATE).is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_ratio_change_keeps_the_old_buffer_until_the_new_one_lands() {
        let (mut app, path) = app_with_clip("ratio_change");
        app.settle_clip_audio();
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Ratio(2.0);
        app.publish_clip_schedules();
        let clip = &schedule_of(&app).clips[0];
        assert!(clip.buffer.is_some(), "the old render still plays");
        assert_eq!(clip.clip.len_frames, 2 * RATE as i64, "with its own length");
        app.settle_clip_audio();
        let clip = &schedule_of(&app).clips[0];
        assert_eq!(
            clip.clip.len_frames,
            4 * RATE as i64,
            "the stretched render landed"
        );
        std::fs::remove_file(path).ok();
    }
}
