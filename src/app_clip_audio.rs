//! The clip player's feed: decodes the library samples the Sample and Recording tracks
//! place (on a worker, at the device rate), and once a frame publishes each track's
//! `ClipSchedule` (`audio/clip_player.rs`) built from `clip_mix`.

use crate::audio::{AudioBuffer, ClipSchedule, ScheduledClip};
use crate::decoded_audio::{
    ClipDecodeWorker, DecodeResult, Decoded, DecodedAudioCache, Quality, WantedKey,
};
use crate::SlimphonicApp;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// How long the wanted stretches must stay as they are before they are rendered: a drag
/// or a tempo knob in motion asks for nothing.
const RENDER_SETTLE_SECS: f64 = 0.15;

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
    /// `(key, rate)` asked of the worker and not yet fully answered: a quick render may
    /// be cached already, the full one (or a `Superseded`) is still to come.
    pending: HashSet<(ClipAudioKey, u32)>,
    /// The incomplete keys as of the last frame, and the `ui_time` they last changed:
    /// stretched renders are asked once they have not changed for `RENDER_SETTLE_SECS`.
    last_wanted: Vec<ClipAudioKey>,
    wanted_since: f64,
    /// What the last request named.
    sent: HashSet<(ClipAudioKey, u32)>,
    /// Wanted sets sent to the worker so far (tests: a drag sends none).
    pub(crate) wanted_sends: usize,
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
        self.sent.clear();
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
        self.ask_for_clip_renders(rate);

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
                // The same rule as the lane's; a file that cannot be read covers nothing.
                |clip, ratio| (!failed.contains_key(&clip.id)).then(|| clip.source_secs(ratio)),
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
                    // The length above is the rule's; the buffer is the nearest render for
                    // now, so a clip whose new render has not landed plays its old buffer
                    // within its new length. U3b-2 changes what plays meanwhile.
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

    /// Tells the worker which renders are wanted. A plain decode is asked at once; the
    /// stretched ones once the wanted set has been calm for `RENDER_SETTLE_SECS`, and then
    /// the worker is also told what is no longer wanted.
    fn ask_for_clip_renders(&mut self, rate: u32) {
        let now = self.ui_time;
        let mut wanted: Vec<WantedKey> = Vec::new();
        for key in self.wanted_clip_keys() {
            let Some(entry) = self.sample_library.iter().find(|c| c.id == key.sample_id) else {
                continue;
            };
            let audio = &self.clip_audio;
            let failed_here = audio.failed.get(&key.sample_id) == Some(&entry.path);
            let complete =
                audio.cache.get(&key, rate).is_some() && !audio.pending.contains(&(key, rate));
            if failed_here || complete {
                continue;
            }
            wanted.push(WantedKey {
                sample_id: key.sample_id,
                ratio_q: key.ratio_q,
                rate,
                path: entry.path.clone(),
            });
        }
        let audio = &mut self.clip_audio;
        let ids = |w: &WantedKey| ClipAudioKey {
            sample_id: w.sample_id,
            ratio_q: w.ratio_q,
        };
        let current: Vec<ClipAudioKey> = wanted.iter().map(ids).collect();
        if current != audio.last_wanted {
            audio.last_wanted = current;
            audio.wanted_since = now;
        }
        let settled = now - audio.wanted_since >= RENDER_SETTLE_SECS;
        let is_new = |w: &WantedKey, pending: &HashSet<(ClipAudioKey, u32)>| {
            !pending.contains(&(ids(w), rate))
        };
        let plain_new = wanted
            .iter()
            .any(|w| w.ratio_q == crate::clip_mix::RATIO_Q_ONE && is_new(w, &audio.pending));
        let any_new = wanted.iter().any(|w| is_new(w, &audio.pending));
        let stale = audio.sent.iter().any(|&(key, r)| {
            audio.pending.contains(&(key, r)) && !wanted.iter().any(|w| ids(w) == key)
        });
        if !settled && (any_new || stale) {
            // An idle GUI draws no frame on its own: wake it when the settle has passed, or
            // a drag that ends without a pointer move would never ask for its render.
            let left = RENDER_SETTLE_SECS - (now - audio.wanted_since);
            audio.worker.wake_after(left.max(0.0));
        }
        let send = if settled { any_new || stale } else { plain_new };
        if !send {
            return;
        }
        let mut keys: Vec<WantedKey> = Vec::new();
        if !settled {
            // Still dragging: what is rendering stays wanted, only the plain decodes join.
            for &(key, r) in &audio.pending {
                if let Some(entry) = self.sample_library.iter().find(|c| c.id == key.sample_id) {
                    keys.push(WantedKey {
                        sample_id: key.sample_id,
                        ratio_q: key.ratio_q,
                        rate: r,
                        path: entry.path.clone(),
                    });
                }
            }
            wanted.retain(|w| w.ratio_q == crate::clip_mix::RATIO_Q_ONE);
        }
        for w in wanted {
            if !keys.contains(&w) {
                keys.push(w);
            }
        }
        audio.sent.clear();
        for w in &keys {
            audio.sent.insert((ids(w), w.rate));
            if audio.pending.insert((ids(w), w.rate)) {
                audio.requests += 1;
            }
        }
        audio.wanted_sends += 1;
        audio.worker.want(keys);
    }

    /// Files the worker's answers: a buffer into the cache, a failure as one Status line.
    fn land_clip_decodes(&mut self) {
        let mut landed = false;
        for decoded in self.clip_audio.worker.poll() {
            landed |= self.land_decoded(decoded);
        }
        if landed {
            self.prune_clip_cache(None);
        }
    }

    /// One answer. A quick render is cached and its key stays pending until the full one
    /// (or a `Superseded`) comes; only a full render's or a plain decode's failure marks
    /// the sample failed. True when a buffer entered the cache.
    fn land_decoded(&mut self, decoded: Decoded) -> bool {
        let audio = &mut self.clip_audio;
        let key = ClipAudioKey {
            sample_id: decoded.sample_id,
            ratio_q: decoded.ratio_q,
        };
        let full = decoded.quality == Quality::Full;
        if matches!(decoded.result, DecodeResult::Superseded) {
            audio.pending.remove(&(key, decoded.rate));
            return false;
        }
        if full {
            audio.pending.remove(&(key, decoded.rate));
        }
        let Some(entry) = self
            .sample_library
            .iter_mut()
            .find(|c| c.id == decoded.sample_id && c.path == decoded.path)
        else {
            return false; // asked before a project load
        };
        if decoded.original_frames > 0 && matches!(decoded.result, DecodeResult::Ok(_)) {
            entry.original_frames = Some((decoded.rate, decoded.original_frames));
        }
        match decoded.result {
            DecodeResult::Ok(buffer) => {
                let complete = audio.cache.get(&key, decoded.rate).is_some()
                    && !audio.pending.contains(&(key, decoded.rate));
                if !full && complete {
                    return false; // a late quick render never replaces a full one
                }
                if full {
                    audio.failed.remove(&decoded.sample_id);
                }
                audio.cache.insert(key, decoded.rate, buffer);
                true
            }
            DecodeResult::Err(e) => {
                if full {
                    self.status_message =
                        Some(format!("Could not read {}: {e}", decoded.path.display()));
                    audio.failed.insert(decoded.sample_id, decoded.path);
                }
                false
            }
            DecodeResult::Superseded => false,
        }
    }
}

#[cfg(test)]
impl SlimphonicApp {
    /// Tests: runs the frame step until every decode asked for has landed.
    pub(crate) fn settle_clip_audio(&mut self) {
        for _ in 0..2_000 {
            // A frame's worth of `ui_time`, so a stretched render's settle passes.
            self.ui_time += 0.01;
            self.publish_clip_schedules();
            let audio = &self.clip_audio;
            if audio.pending.is_empty() && audio.last_wanted.is_empty() {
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
        assert_eq!(
            clip.clip.len_frames,
            4 * RATE as i64,
            "within its new length"
        );
        app.settle_clip_audio();
        let clip = &schedule_of(&app).clips[0];
        assert_eq!(
            clip.clip.len_frames,
            4 * RATE as i64,
            "the stretched render landed"
        );
        std::fs::remove_file(path).ok();
    }

    /// Sets the first clip's stretch ratio.
    fn stretch_to(app: &mut SlimphonicApp, ratio: f32) {
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Ratio(ratio);
    }

    /// The lane's resolve of `instances` and the engine's published clips agree on every
    /// placement and length.
    fn assert_lane_and_engine_agree(app: &SlimphonicApp, instances: &[crate::SampleClipInstance]) {
        let lane = crate::clip_mix::resolve_track(
            instances,
            &app.sample_library,
            app.tempo_bpm,
            RATE,
            app.declick_clip_edges,
        );
        let engine = schedule_of(app).clips;
        for lane_clip in &lane {
            let played = engine
                .iter()
                .find(|c| c.clip.id == lane_clip.id)
                .expect("the engine plays the clip");
            assert_eq!(played.clip.start_frame, lane_clip.start_frame);
            assert_eq!(played.clip.len_frames, lane_clip.len_frames);
            assert_eq!(played.clip.end_beat, lane_clip.end_beat);
        }
    }

    #[test]
    fn the_lane_and_the_engine_resolve_the_same_clips() {
        let (mut app, path) = app_with_clip("same_resolve");
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        app.create_sample_instance(idx, &path, 20.0);
        let all = |app: &SlimphonicApp| app.tracks[idx].sample_instances.clone();
        // Before any reply carries the frame count.
        stretch_to(&mut app, 0.7);
        app.publish_clip_schedules();
        assert_lane_and_engine_agree(&app, &all(&app));
        // After the plain decode and the stretched render land.
        app.settle_clip_audio();
        assert_lane_and_engine_agree(&app, &all(&app));
        // A new ratio whose render has not landed: the old buffer plays, the length is new.
        stretch_to(&mut app, 0.3337);
        app.publish_clip_schedules();
        assert_lane_and_engine_agree(&app, &all(&app));
        app.settle_clip_audio();
        assert_lane_and_engine_agree(&app, &all(&app));
        // A drag's filtered list: the dragged clip left out.
        let rest: Vec<_> = all(&app).into_iter().skip(1).collect();
        assert_lane_and_engine_agree(&app, &rest);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn the_rendered_length_is_the_promised_length() {
        let (mut app, path) = app_with_clip("promised");
        app.settle_clip_audio();
        for ratio in [0.25_f32, 0.3337, 1.2345, 2.0, 3.9] {
            stretch_to(&mut app, ratio);
            app.settle_clip_audio();
            let inst = app.tracks.iter().find_map(|t| t.sample_instances.first());
            let ratio = inst.unwrap().stretch.ratio(None, app.tempo_bpm);
            let lib = &app.sample_library[0];
            let promised = (lib.source_secs(ratio) * f64::from(RATE)).round() as usize;
            let key = ClipAudioKey::of(lib.id, ratio);
            let buffer = app.clip_audio.cache.get(&key, RATE).expect("rendered");
            assert_eq!(buffer.frames, promised, "ratio {ratio}");
            assert_eq!(buffer.samples.len() / 2, promised, "ratio {ratio}");
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_followed_clock_jitter_renders_nothing() {
        let (mut app, path) = app_with_clip("jitter");
        app.sample_library[0].tempo_bpm = Some(100.0);
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::ToTempo;
        app.settle_clip_audio();
        let keys = app.wanted_clip_keys();
        let sends = app.clip_audio.wanted_sends;
        let mut gate = crate::midi_sync::TempoGate::default();
        for step in 0..200 {
            // Under the gate's 0.01 BPM floor either side of the song tempo.
            let measured = app.tempo_bpm + if step % 2 == 0 { 0.008 } else { -0.008 };
            if let Some(tempo) = gate.update(app.tempo_bpm, measured, f64::from(step)) {
                app.tempo_bpm = tempo;
            }
            app.ui_time += 0.2;
            app.publish_clip_schedules();
        }
        assert_eq!(app.wanted_clip_keys(), keys);
        assert_eq!(app.clip_audio.wanted_sends, sends, "nothing was asked");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_superseded_render_leaves_the_clip_playable() {
        let (mut app, path) = app_with_clip("superseded");
        app.settle_clip_audio();
        let hook = app.clip_audio.worker.hook();
        let before = app.clip_audio.wanted_sends;
        hook.before_job.close();
        for ratio in [2.0, 3.0, 4.0] {
            stretch_to(&mut app, ratio);
            app.publish_clip_schedules();
            app.ui_time += 0.2;
            app.publish_clip_schedules();
        }
        assert_eq!(
            app.clip_audio.wanted_sends,
            before + 3,
            "three wanted sets, all held"
        );
        hook.before_job.open();
        app.settle_clip_audio();
        assert!(app.clip_audio.pending.is_empty());
        assert!(app.clip_audio.failed.is_empty());
        let clip = &schedule_of(&app).clips[0];
        assert!(clip.buffer.is_some(), "the clip plays");
        assert_eq!(clip.clip.len_frames, 8 * RATE as i64, "at the last ratio");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_drag_asks_for_one_render_after_it_settles() {
        let (mut app, path) = app_with_clip("drag");
        app.settle_clip_audio();
        let before = app.clip_audio.wanted_sends;
        for step in 0..30 {
            stretch_to(&mut app, 1.5 + step as f32 * 0.02);
            app.ui_time += 0.01;
            app.publish_clip_schedules();
        }
        assert_eq!(
            app.clip_audio.wanted_sends, before,
            "a drag in motion asks nothing"
        );
        app.ui_time += 0.2;
        app.publish_clip_schedules();
        app.ui_time += 0.01;
        app.publish_clip_schedules();
        assert_eq!(
            app.clip_audio.wanted_sends,
            before + 1,
            "one set after the settle"
        );
        app.settle_clip_audio();
        assert!(app.clip_audio.pending.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_failed_quick_render_does_not_mark_the_sample_failed() {
        let (mut app, path) = app_with_clip("quick_err");
        app.settle_clip_audio();
        let entry = app.sample_library[0].clone();
        let key = ClipAudioKey {
            sample_id: entry.id,
            ratio_q: crate::clip_mix::ratio_q(1.5),
        };
        let answer = |quality, result| Decoded {
            sample_id: entry.id,
            ratio_q: crate::clip_mix::ratio_q(1.5),
            rate: RATE,
            path: entry.path.clone(),
            quality,
            original_frames: 0,
            result,
        };
        app.clip_audio.pending.insert((key, RATE));
        app.land_decoded(answer(Quality::Quick, DecodeResult::Err("x".into())));
        assert!(app.clip_audio.failed.is_empty());
        assert!(
            app.clip_audio.pending.contains(&(key, RATE)),
            "the full one is still due"
        );
        app.land_decoded(answer(Quality::Full, DecodeResult::Superseded));
        assert!(app.clip_audio.failed.is_empty(), "superseded is no failure");
        app.clip_audio.pending.insert((key, RATE));
        app.land_decoded(answer(Quality::Full, DecodeResult::Err("x".into())));
        assert!(app.clip_audio.failed.contains_key(&entry.id));
        std::fs::remove_file(path).ok();
    }
}
