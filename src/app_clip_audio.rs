//! The clip player's feed: decodes the library samples the Sample and Recording tracks
//! place (on a worker, at the device rate), and once a frame publishes each track's
//! `ClipSchedule` (`audio/clip_player.rs`) built from `clip_mix`.

use crate::audio::{AudioBuffer, ClipSchedule, ScheduledClip, Swap};
use crate::clip_mix::{correlation, ResolvedClip};
use crate::decoded_audio::{
    ClipAudioKey, ClipDecodeWorker, DecodeResult, Decoded, DecodedAudioCache, Quality, WantedKey,
};
use crate::SlimphonicApp;
use sample_asset::Measures;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// How long the wanted stretches must stay as they are before they are rendered: a drag
/// or a tempo knob in motion asks for nothing.
const RENDER_SETTLE_SECS: f64 = 0.15;

/// How long a clip's swap stays in its schedule: the player's 3 ms fade is long over.
const SWAP_HOLD_SECS: f64 = 0.05;

/// The longest Export, Freeze and Bake wait for the full renders of stretched clips.
const RENDER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The decoded clip samples, the decodes under way and the files that failed.
#[derive(Default)]
pub(crate) struct ClipAudio {
    /// Each prepared sound's buffer at the device rate.
    pub(crate) cache: DecodedAudioCache<ClipAudioKey>,
    /// The measures of each sample heard so far, by its id and whether Remove DC is on: the
    /// stretch and the other edits leave them as they are.
    measures: HashMap<(u64, bool), Measures>,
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
    /// What each clip instance published last: to see its buffer, direction or Normalize change,
    /// and what it goes on playing while an edit is prepared.
    published: HashMap<u64, BuiltClip>,
    /// Instances where one of those just changed, with the `ui_time` of the change.
    swaps: HashMap<u64, (Swap, f64)>,
    swap_serial: u32,
    /// Instances not playing their full render yet: the lane draws them dimmed.
    pub(crate) provisional: HashSet<u64>,
    /// A mouse button went up this frame: a drop asks for its renders at once.
    pub(crate) released: bool,
    /// Decodes asked of the worker so far (tests: a cached sample is not asked twice).
    pub(crate) requests: usize,
    /// Instances whose last publish deferred a measure to the drop (`layers_held`).
    deferred: HashSet<u64>,
    /// Measured overlaps, filled by whichever build asks first.
    correlations: RefCell<HashMap<OverlapKey, f32>>,
}

/// A sample's audio and whether it plays reversed.
type DirectedKey = (ClipAudioKey, bool);

/// Both samples, each one's source frame at the overlap's start, measured length, rate.
type OverlapKey = (DirectedKey, DirectedKey, i64, i64, i64, u32);

/// What a clip plays: its sound, whether that is the full render, and its Normalize factor.
type Source = (DirectedKey, Option<Arc<AudioBuffer>>, bool, f32);

/// One clip of a built schedule and what the publish records about it.
#[derive(Clone)]
struct BuiltClip {
    scheduled: ScheduledClip,
    instance_id: u64,
    /// What `scheduled.buffer` is a render of, and its rate.
    key: (ClipAudioKey, u32),
    /// The part of `scheduled.clip.gain` that Normalize gives.
    normalize: f32,
    /// Its buffer is not the full render and the file is not known to be unreadable.
    provisional: bool,
    /// A fade's measure waits for the drop.
    deferred: bool,
}

impl ClipAudio {
    /// The gain `inst`'s Normalize gives; 1 while its sample has not been measured.
    pub(crate) fn normalize_gain(&self, inst: &crate::SampleClipInstance) -> f32 {
        let measures = self.measures.get(&(inst.sample_id, inst.edits.remove_dc));
        let pair = inst.normalize.zip(measures);
        pair.map_or(1.0, |(mode, measures)| mode.gain(measures))
    }

    /// The correlation of clip `k`'s frames `from..to` with the highest clip below crossing them:
    /// the lowest of the channels both sound in (a left-only clip has no right), in steps of 1/64
    /// (a reload and a freeze agree to the bit). 0 until both are full renders, `None` when
    /// `held` defers it. Accepted: one value per overlap, so audio turning from identical to
    /// different midway gets one between.
    fn fade_correlation(
        &self,
        resolved: &[ResolvedClip],
        sources: &[Source],
        (k, from, to): (usize, i64, i64),
        (rate, held): (u32, bool),
    ) -> Option<f32> {
        let crossed = |i: &usize| {
            let c = &resolved[*i];
            c.above.contains(&k) && c.start_frame < to && c.start_frame + c.len_frames > from
        };
        let Some(i) = (0..k).rev().find(crossed) else {
            return Some(0.0);
        };
        let (top, below) = (&resolved[k], &resolved[i]);
        let ((key_a, Some(a), true, _), (key_b, Some(b), true, _)) = (&sources[k], &sources[i])
        else {
            return Some(0.0);
        };
        let rate = i64::from(rate);
        let start = top.start_frame.max(below.start_frame).max(from);
        let end = (top.start_frame + top.len_frames).min(below.start_frame + below.len_frames);
        let (from_a, from_b) = (
            top.source_offset_frames + start - top.start_frame,
            below.source_offset_frames + start - below.start_frame,
        );
        let frames = (end - start)
            .min(3 * rate) // at most 3 s are read
            .min(a.frames as i64 - from_a)
            .min(b.frames as i64 - from_b);
        if frames <= 0 || from_a < 0 || from_b < 0 {
            return Some(0.0);
        }
        let key = (*key_a, *key_b, from_a, from_b, frames, rate as u32);
        let mut cache = self.correlations.borrow_mut();
        if let Some(&r) = cache.get(&key) {
            return Some(r);
        }
        if held {
            return None;
        }
        fn ch(s: &[f32], from: i64, c: usize, n: i64) -> impl Iterator<Item = f32> + '_ {
            s[from as usize * 2 + c..]
                .iter()
                .step_by(2)
                .take(n as usize)
                .copied()
        }
        let (sa, sb) = (a.played(key_a.1), b.played(key_b.1));
        let r = (0..2)
            .filter_map(|c| correlation(ch(sa, from_a, c, frames), ch(sb, from_b, c, frames)))
            .reduce(f32::min)
            .unwrap_or(0.0);
        let r = (r * 64.0).round() / 64.0;
        // Room for a comped track: past the cap every edit would measure every crossfade again.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, r);
        Some(r)
    }

    /// The scheduled clips for `instances` (swap-free), changing nothing: the one place a
    /// clip meets its buffer, for the per-frame publish and the join.
    fn build_clips(
        &self,
        instances: &[crate::SampleClipInstance],
        library: &[crate::SampleLibraryClip],
        map: &crate::tempo_map::TempoMap,
        (rate, declick, held): (u32, bool, bool),
    ) -> Vec<BuiltClip> {
        let resolved = crate::clip_mix::resolve_track_with(
            instances,
            library,
            map,
            rate,
            declick,
            // The same rule as the lane's; a file that cannot be read covers nothing.
            |clip, ratio| (!self.failed.contains_key(&clip.id)).then(|| clip.source_secs(ratio)),
        );
        let sources: Vec<Source> = resolved
            .iter()
            .map(|clip| {
                let inst = &instances[clip.input_index];
                let ratio = library
                    .iter()
                    .find(|c| c.id == inst.sample_id)
                    .map_or(1.0, |c| inst.played_ratio(c.tempo_bpm, map));
                let key = ClipAudioKey::of(inst, ratio);
                let buffer = self.cache.get(&key, rate).cloned();
                let full = buffer.is_some() && !self.pending.contains(&(key, rate));
                // An edit that keeps the length: the sound of before plays, at its own level,
                // until the new one is there.
                let last = self.published.get(&inst.id).filter(|last| {
                    buffer.is_none() && last.key.1 == rate && last.key.0.same_length(&key)
                });
                if let Some(last) = last {
                    let buffer = last.scheduled.buffer.clone();
                    return ((last.key.0, inst.reversed), buffer, false, last.normalize);
                }
                (
                    (key, inst.reversed),
                    buffer,
                    full,
                    self.normalize_gain(inst),
                )
            })
            .collect();
        let correlations: Vec<_> = (0..resolved.len())
            .map(|k| {
                let c = &resolved[k];
                let end = c.start_frame + c.len_frames;
                let at = |from, to| {
                    self.fade_correlation(&resolved, &sources, (k, from, to), (rate, held))
                };
                (
                    at(c.start_frame, c.start_frame + c.fade_in_frames),
                    at(end - c.fade_out_frames, end),
                )
            })
            .collect();
        resolved
            .into_iter()
            .zip(sources)
            .zip(correlations)
            .map(
                |((mut clip, ((key, reversed), buffer, full, normalize)), (r_in, r_out))| {
                    let inst = &instances[clip.input_index];
                    clip.gain *= normalize;
                    // The UI draws from `above`; the engine does not read it.
                    clip.above = Vec::new();
                    let deferred = r_in.is_none() || r_out.is_none();
                    (clip.r_in, clip.r_out) = (r_in.unwrap_or(0.0), r_out.unwrap_or(0.0));
                    BuiltClip {
                        provisional: !full && !self.failed.contains_key(&key.sample_id),
                        instance_id: inst.id,
                        key: (key, rate),
                        normalize,
                        deferred,
                        scheduled: ScheduledClip {
                            clip,
                            buffer,
                            reversed,
                            swap: None,
                        },
                    }
                },
            )
            .collect()
    }

    /// A schedule for `instances` with no swap held (a join renders the full source only),
    /// touching no state. `None` while any clip is not at its full render.
    pub(crate) fn schedule_for(
        &self,
        instances: &[crate::SampleClipInstance],
        library: &[crate::SampleLibraryClip],
        map: &crate::tempo_map::TempoMap,
        (rate, map_generation, declick): (u32, u64, bool),
    ) -> Option<ClipSchedule> {
        let built = self.build_clips(instances, library, map, (rate, declick, false));
        if built.iter().any(|b| b.provisional) {
            return None;
        }
        Some(ClipSchedule {
            rate,
            map_generation,
            clips: built.into_iter().map(|b| b.scheduled).collect(),
        })
    }

    pub(crate) fn set_context(&mut self, ctx: &egui::Context) {
        self.worker.set_context(ctx);
    }

    /// A project load or File > New: ids mean other samples now, and an answer to a
    /// request from before is ignored.
    pub(crate) fn clear(&mut self) {
        self.cache.clear();
        self.measures.clear();
        self.pending.clear();
        self.sent.clear();
        self.failed.clear();
        self.published.clear();
        self.swaps.clear();
        self.provisional.clear();
        self.deferred.clear();
        self.correlations.borrow_mut().clear();
    }
}

// Tests: how many times this thread built a track's schedule (the cost a key skips).
#[cfg(test)]
thread_local! {
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Everything `track`'s schedule is built from, as one number (never 0): equal keys mean the
/// same clips, the same buffers and nothing to fade. A track with a swap under way gets 0
/// (the swap leaves the schedule by the clock alone). A new input the build reads joins here.
fn clip_schedule_key(
    instances: &[crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &crate::tempo_map::TempoMap,
    audio: &ClipAudio,
    (rate, map_generation, declick, held): (u32, u64, bool, bool),
) -> u64 {
    use std::hash::{Hash, Hasher};
    let deferred = |id| !held && audio.deferred.contains(id);
    if instances
        .iter()
        .any(|inst| audio.swaps.contains_key(&inst.id) || deferred(&inst.id))
    {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (
        rate,
        map_generation,
        declick,
        map.start_bpm.to_bits(),
        map.cache_key(),
    )
        .hash(&mut h);
    for inst in instances {
        (inst.id, inst.sample_id, inst.gain_db.to_bits()).hash(&mut h);
        (inst.plays, inst.reversed, inst.edits, inst.normalize).hash(&mut h);
        inst.placement.hash_into(&mut h);
        for fade in [inst.fade_in, inst.fade_out] {
            (
                fade.manual_secs.map(f32::to_bits),
                fade.tension.map(f32::to_bits),
            )
                .hash(&mut h);
        }
        match inst.stretch {
            crate::clip_mix::ClipStretch::Off => 0u8.hash(&mut h),
            crate::clip_mix::ClipStretch::ToTempo => 1u8.hash(&mut h),
            crate::clip_mix::ClipStretch::Ratio(r) => (2u8, r.to_bits()).hash(&mut h),
        }
        let Some(lib) = library.iter().find(|c| c.id == inst.sample_id) else {
            u8::MAX.hash(&mut h);
            continue;
        };
        (
            lib.natural_length_secs.to_bits(),
            lib.tempo_bpm.map(f32::to_bits),
            lib.original_frames,
        )
            .hash(&mut h);
        let clip_key = ClipAudioKey::of(inst, inst.played_ratio(lib.tempo_bpm, map));
        let buffer = audio.cache.get(&clip_key, rate);
        (
            buffer.map(|b| Arc::as_ptr(b) as usize),
            audio.pending.contains(&(clip_key, rate)),
            audio.failed.contains_key(&inst.sample_id),
        )
            .hash(&mut h);
    }
    h.finish() | 1
}

impl SlimphonicApp {
    /// The cache key of every clip on a Sample or Recording track, at the current tempo.
    pub(crate) fn wanted_clip_keys(&self) -> Vec<ClipAudioKey> {
        let mut keys = Vec::new();
        let map = self.played_map();
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind.supports_sample_clips())
        {
            for inst in &track.sample_instances {
                let lib = self.sample_library.iter().find(|c| c.id == inst.sample_id);
                if let Some(lib) = lib {
                    let ratio = inst.played_ratio(lib.tempo_bpm, &map);
                    let key = ClipAudioKey::of(inst, ratio);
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
        // What the tracks play, and the file as it is for every sample an undo step places.
        let mut keep: HashSet<ClipAudioKey> = self.wanted_clip_keys().into_iter().collect();
        let mut named: HashSet<u64> = HashSet::new();
        for snapshot in self
            .undo
            .undo_stack
            .iter()
            .chain(self.undo.redo_stack.iter())
            .chain(extra)
        {
            named.extend(snapshot.placed_sample_ids());
        }
        keep.extend(named.into_iter().map(ClipAudioKey::plain));
        self.clip_audio.cache.retain(|key| keep.contains(key));
        let library: HashSet<u64> = self.sample_library.iter().map(|c| c.id).collect();
        self.clip_audio.failed.retain(|id, _| library.contains(id));
    }

    /// Once a frame: takes what the worker decoded, asks for the samples the tracks place
    /// and have not got, and publishes every track's schedule if it changed. A clip is
    /// silent until its buffer arrives (it covers by the library's length meanwhile), plays
    /// the quick render of a stretch until the full one lands, and fades over each change;
    /// one whose file cannot be read stays silent and covers nothing.
    pub(crate) fn publish_clip_schedules(&mut self) {
        let Some(audio) = self.audio.as_ref() else {
            return;
        };
        // The schedules are resolved at this tempo, so the map carrying it goes out first
        // (a no-op when it already has) and the schedules say which publish they are from.
        audio.publish_map(self.played_map());
        let (rate, map_generation) = (audio.sample_rate, audio.map_generation());
        self.land_clip_decodes();
        self.ask_for_clip_renders(rate);

        let map = self.played_map();
        let now = self.ui_time;
        let library = &self.sample_library;
        let declick = self.declick_clip_edges;
        let audio = &mut self.clip_audio;
        let held = self.tracks_view.layers_held;
        let mut seen: HashSet<u64> = HashSet::new();
        for track in &self.tracks {
            if !track.kind.supports_sample_clips() {
                continue;
            }
            seen.extend(track.sample_instances.iter().map(|inst| inst.id));
            let instances = &track.sample_instances;
            let key = clip_schedule_key(
                instances,
                library,
                &map,
                audio,
                (rate, map_generation, declick, held),
            );
            track.track.publish_clip_schedule(key, || {
                #[cfg(test)]
                BUILDS.with(|b| b.set(b.get() + 1));
                for inst in instances.iter() {
                    audio.provisional.remove(&inst.id);
                }
                let built = audio.build_clips(instances, library, &map, (rate, declick, held));
                let clips = built
                    .into_iter()
                    .map(|b| {
                        let id = b.instance_id;
                        if b.provisional {
                            audio.provisional.insert(id);
                        }
                        if b.deferred {
                            audio.deferred.insert(id);
                        } else {
                            audio.deferred.remove(&id);
                        }
                        let changed = audio.published.get(&id).filter(|last| {
                            last.normalize != b.normalize
                                || !last.scheduled.same_source(&b.scheduled)
                        });
                        if let Some(BuiltClip {
                            scheduled: last, ..
                        }) = changed
                        {
                            audio.swap_serial += 1;
                            let offset = |s: &ScheduledClip| s.clip.source_offset_frames;
                            let flipped = last.reversed != b.scheduled.reversed;
                            let swap = Swap {
                                from: last.buffer.clone(),
                                from_reversed: last.reversed,
                                from_gain: last.clip.gain,
                                from_shift: if flipped {
                                    offset(last).saturating_sub(offset(&b.scheduled))
                                } else {
                                    0
                                },
                                serial: audio.swap_serial,
                            };
                            audio.swaps.insert(id, (swap, now));
                        } else if audio
                            .swaps
                            .get(&id)
                            .is_some_and(|(_, at)| now - at >= SWAP_HOLD_SECS)
                        {
                            audio.swaps.remove(&id);
                        }
                        audio.published.insert(id, b.clone());
                        ScheduledClip {
                            swap: audio.swaps.get(&id).map(|(swap, _)| swap.clone()),
                            ..b.scheduled
                        }
                    })
                    .collect();
                ClipSchedule {
                    rate,
                    map_generation,
                    clips,
                }
            });
        }
        audio.provisional.retain(|id| seen.contains(id));
        audio.published.retain(|id, _| seen.contains(id));
        audio.swaps.retain(|id, _| seen.contains(id));
        if !audio.swaps.is_empty() {
            // An idle GUI draws no frame on its own: the swap is dropped from the schedule
            // (and the old buffer released) a moment after the fade.
            audio.worker.wake_after(SWAP_HOLD_SECS * 1.2);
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
            let path = entry.path.clone();
            wanted.push(WantedKey { key, rate, path });
        }
        let audio = &mut self.clip_audio;
        let current: Vec<ClipAudioKey> = wanted.iter().map(|w| w.key).collect();
        if current != audio.last_wanted {
            audio.last_wanted = current;
            audio.wanted_since = now;
        }
        // A drop (the pointer went up this frame) is the end of a drag: no calm to wait for.
        let settled = audio.released || now - audio.wanted_since >= RENDER_SETTLE_SECS;
        let is_new = |w: &WantedKey, pending: &HashSet<(ClipAudioKey, u32)>| {
            !pending.contains(&(w.key, rate))
        };
        let plain_new = wanted
            .iter()
            .any(|w| w.key.is_plain() && is_new(w, &audio.pending));
        let any_new = wanted.iter().any(|w| is_new(w, &audio.pending));
        let stale = audio.sent.iter().any(|&(key, r)| {
            audio.pending.contains(&(key, r)) && !wanted.iter().any(|w| w.key == key)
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
            for &(key, rate) in &audio.pending {
                if let Some(entry) = self.sample_library.iter().find(|c| c.id == key.sample_id) {
                    let path = entry.path.clone();
                    keys.push(WantedKey { key, rate, path });
                }
            }
            wanted.retain(|w| w.key.is_plain());
        }
        for w in wanted {
            if !keys.contains(&w) {
                keys.push(w);
            }
        }
        audio.sent.clear();
        for w in &keys {
            audio.sent.insert((w.key, w.rate));
            if audio.pending.insert((w.key, w.rate)) {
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

    /// Export, Freeze and Bake: runs the frame step until no wanted stretch is still
    /// rendering, so the file holds the full renders. After `RENDER_WAIT` the render goes
    /// ahead and the note names the clips that were still rendering.
    pub(crate) fn finish_pending_clip_renders(&mut self) -> Option<String> {
        let rate = self.audio.as_ref().map(|a| a.sample_rate)?;
        let started = std::time::Instant::now();
        loop {
            // The wait is not a drag: let the settle pass, ask at once.
            self.clip_audio.released = true;
            self.publish_clip_schedules();
            let mut unfinished: Vec<String> = Vec::new();
            for key in self.wanted_clip_keys() {
                let audio = &self.clip_audio;
                if !audio.pending.contains(&(key, rate)) {
                    continue;
                }
                if let Some(lib) = self.sample_library.iter().find(|c| c.id == key.sample_id) {
                    if !unfinished.contains(&lib.name) {
                        unfinished.push(lib.name.clone());
                    }
                }
            }
            if unfinished.is_empty() {
                self.clip_audio.released = false;
                return None;
            }
            if started.elapsed() >= RENDER_WAIT {
                self.clip_audio.released = false;
                return Some(format!(
                    "{} did not finish rendering for the export.",
                    unfinished.join(", ")
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// One answer. A quick render is cached and its key stays pending until the full one
    /// (or a `Superseded`) comes; only a full render's or a plain decode's failure marks
    /// the sample failed. True when a buffer entered the cache.
    fn land_decoded(&mut self, decoded: Decoded) -> bool {
        let audio = &mut self.clip_audio;
        let key = decoded.key;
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
            .find(|c| c.id == key.sample_id && c.path == decoded.path)
        else {
            return false; // asked before a project load
        };
        if decoded.original_frames > 0 && matches!(decoded.result, DecodeResult::Ok(_)) {
            entry.original_frames = Some((decoded.rate, decoded.original_frames));
            self.unreverse_long_sample(key.sample_id);
        }
        let audio = &mut self.clip_audio;
        if decoded.invalid_samples > 0 {
            self.status.warn(crate::audio::invalid_samples_warning(
                &decoded.path,
                decoded.invalid_samples,
            ));
        }
        match decoded.result {
            DecodeResult::Ok((buffer, measures)) => {
                let of = (key.sample_id, key.edits.remove_dc);
                audio.measures.insert(of, measures);
                let complete = audio.cache.get(&key, decoded.rate).is_some()
                    && !audio.pending.contains(&(key, decoded.rate));
                if !full && complete {
                    return false; // a late quick render never replaces a full one
                }
                if full {
                    audio.failed.remove(&key.sample_id);
                }
                audio.cache.insert(key, decoded.rate, buffer);
                true
            }
            DecodeResult::Err(e) => {
                if full {
                    self.status
                        .error(format!("Could not read {}: {e}", decoded.path.display()));
                    audio.failed.insert(key.sample_id, decoded.path);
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
    /// Bounded by wall time, not by passes: under a loaded full test run the renders can
    /// take far longer than a quiet run's few hundred milliseconds.
    pub(crate) fn settle_clip_audio(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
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
    use crate::app_clips::SelectedClipInstance;
    use crate::audio::test_signal;
    use crate::audio_backend::fake::FakeBackend;
    use crate::clip_mix::ClipEdits;
    use crate::edit_history::GestureEdge;
    use crate::InstrumentKind;
    use sample_asset::NormalizeMode;

    const RATE: u32 = 48_000;

    /// An app on the fake backend with one Samples track holding a clip of a two-second
    /// wav at beat 4. The wav is the caller's to delete.
    fn app_with_clip(name: &str) -> (SlimphonicApp, PathBuf) {
        app_with_clip_of(name, &test_signal::stereo(2 * RATE as usize))
    }

    /// `app_with_clip` with a wav of the given interleaved stereo `samples`.
    fn app_with_clip_of(name: &str, samples: &[f32]) -> (SlimphonicApp, PathBuf) {
        let (backend, _driver) = FakeBackend::new((RATE, RATE));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = std::env::temp_dir().join(format!(
            "slimphonic_clip_audio_{name}_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&path, 2, RATE, samples).unwrap();
        app.create_sample_instance(idx, &path, 4.0);
        (app, path)
    }

    #[test]
    fn a_float_wav_with_nan_loads_with_those_samples_silenced_and_a_warning_names_the_file() {
        let mut samples = test_signal::stereo(RATE as usize);
        samples[10] = f32::NAN;
        samples[11] = f32::INFINITY;
        samples[200] = 1.0e30;
        let clean = samples.clone();
        let (mut app, path) = app_with_clip_of("nan", &samples);
        app.settle_clip_audio();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let said = app.status.text().unwrap_or_default();
        assert!(
            said.contains(&format!(
                "{name}: 3 invalid samples were replaced by silence."
            )),
            "{said}"
        );
        let id = app.sample_library[0].id;
        let buffer = app.clip_audio.cache.get(&one(id), RATE).unwrap().clone();
        assert!(buffer
            .samples
            .iter()
            .all(|s| s.is_finite() && s.abs() < 1.0e6));
        assert_eq!(&buffer.samples[10..12], [0.0, 0.0]);
        assert_eq!(buffer.samples[200], 0.0);
        // Everything else is the file's own.
        assert_eq!(buffer.samples[12..200], clean[12..200]);
        std::fs::remove_file(path).ok();
    }

    /// The file as it is.
    fn one(sample_id: u64) -> ClipAudioKey {
        ClipAudioKey::plain(sample_id)
    }

    fn schedule_of(app: &SlimphonicApp) -> ClipSchedule {
        let track = app.tracks.iter().find(|t| !t.sample_instances.is_empty());
        track.unwrap().track.published_clip_schedule()
    }

    fn builds() -> usize {
        BUILDS.with(|b| b.get())
    }

    /// Settles the clip, then runs `edit` and checks that the next frame rebuilt and
    /// published the schedule and the one after it built nothing.
    fn assert_edit_republishes(name: &str, edit: impl FnOnce(&mut SlimphonicApp)) {
        let (mut app, path) = app_with_clip(name);
        app.settle_clip_audio();
        // The swap the landing buffer made leaves the schedule after its hold.
        app.ui_time += 1.0;
        app.publish_clip_schedules();
        app.publish_clip_schedules();
        let (before, builds_before) = (schedule_of(&app), builds());
        app.publish_clip_schedules();
        assert_eq!(builds(), builds_before, "an unchanged frame builds nothing");
        edit(&mut app);
        app.publish_clip_schedules();
        assert!(builds() > builds_before, "{name}: the edit was not rebuilt");
        assert!(
            schedule_of(&app) != before,
            "{name}: the edit was not published"
        );
        let after = builds();
        app.publish_clip_schedules();
        assert_eq!(builds(), after, "{name}: the next frame builds nothing");
        std::fs::remove_file(path).ok();
    }

    fn instance(app: &mut SlimphonicApp) -> &mut crate::SampleClipInstance {
        let track = app
            .tracks
            .iter_mut()
            .find(|t| !t.sample_instances.is_empty());
        &mut track.unwrap().sample_instances[0]
    }

    #[test]
    fn a_join_schedule_holds_no_swap_and_renders_the_full_source() {
        let (mut app, path) = app_with_clip("join_schedule");
        app.settle_clip_audio();
        assert!(schedule_of(&app).clips[0].swap.is_some(), "a swap is held");
        let track = app.tracks.iter().find(|t| !t.sample_instances.is_empty());
        let instances = track.unwrap().sample_instances.clone();
        let map = app.played_map();
        let set = app
            .clip_audio
            .schedule_for(
                &instances,
                &app.sample_library,
                &map,
                (RATE, app.audio.as_ref().unwrap().map_generation(), true),
            )
            .unwrap();
        assert!(set.clips[0].swap.is_none());
        let clip = &set.clips[0];
        let (start, buffer) = (clip.clip.start_frame, clip.buffer.clone().unwrap());
        let got = crate::audio::render_clips(
            &set,
            &map,
            RATE,
            start + 1000,
            500,
            crate::audio::Start::Steady,
        );
        assert_eq!(got[..], buffer.samples[2000..3000]);
        std::fs::remove_file(path).ok();
    }

    fn track_of(app: &SlimphonicApp) -> usize {
        let has_clip = |t: &crate::Track| !t.sample_instances.is_empty();
        app.tracks.iter().position(has_clip).unwrap()
    }

    /// The clip's trim and length in beats, its edges not declicked.
    fn placed(app: &mut SlimphonicApp, trim: f32, length: f32) {
        app.declick_clip_edges = false;
        let placement = &mut instance(app).placement;
        placement.trim_start = trim;
        placement.length = crate::clip_placement::PlacementLength::Pinned(length);
    }

    fn flip(app: &mut SlimphonicApp) {
        let id = instance(app).id;
        app.toggle_sample_reversed(track_of(app), id);
    }

    #[test]
    fn a_reversed_clip_plays_the_same_part_backwards_through_cuts_and_flips() {
        // Trim and length in beats, flips, and the thousands of frames of the sample (96, 4
        // beats) each clip then plays; the last is cut half a beat in. The cut trims both sides
        // through `resize_placement_on_map`, as an edge drag does.
        type Case = (f32, f32, usize, &'static [(usize, usize)]);
        let cases: [Case; 3] = [
            (0.5, 2.0, 1, &[(12, 60)]),
            (1.0, 5.0, 2, &[(24, 96)]),
            (0.5, 2.0, 1, &[(48, 60), (12, 48)]),
        ];
        let (mut app, path) = app_with_clip("reversed_edits");
        let (track, whole) = (track_of(&app), instance(&mut app).clone());
        let map = app.played_map();
        for (case, (trim, length, flips, parts)) in cases.into_iter().enumerate() {
            app.tracks[track].sample_instances = vec![whole.clone()];
            placed(&mut app, trim, length);
            (0..flips).for_each(|_| flip(&mut app));
            if parts.len() == 2 {
                let kind = crate::ClipKind::Sample;
                let clip = SelectedClipInstance::on_track(app.tracks[track].id, kind, whole.id);
                assert!(app.cut_clips(&[(clip, vec![4.5])], false));
            }
            app.settle_clip_audio();
            let mut schedule = schedule_of(&app);
            schedule.clips.iter_mut().for_each(|c| c.swap = None);
            let spans = schedule.clips.iter().map(|c| &c.clip);
            let mut spans: Vec<_> = spans.map(|c| (c.start_frame, c.len_frames)).collect();
            spans.sort_unstable();
            assert_eq!(spans.len(), parts.len(), "case {case}");
            for (&(start, len), &(from, to)) in spans.iter().zip(parts) {
                let steady = crate::audio::Start::Steady;
                let len = len as usize;
                let got = crate::audio::render_clips(&schedule, &map, RATE, start, len, steady);
                let got: Vec<f32> = got.into_iter().step_by(2).collect();
                let mut want: Vec<f32> = (from * 1000..to * 1000).map(test_signal::frame).collect();
                if flips == 1 {
                    want.reverse();
                }
                assert!(got == want, "case {case}: {len} frames of {from}..{to}");
            }
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_flip_fades_from_the_old_direction_where_it_was() {
        let (mut app, path) = app_with_clip("flip_fades");
        settled_at_beat_half(&mut app);
        flip(&mut app);
        app.publish_clip_schedules();
        let old = |f| test_signal::frame(12_000 + f);
        assert_fades(&app, old, |f| test_signal::frame(60_000 - 1 - f));
        std::fs::remove_file(path).ok();
    }

    /// The clip from half a beat in, two beats long, its buffer landed and its swap over.
    fn settled_at_beat_half(app: &mut SlimphonicApp) {
        placed(app, 0.5, 2.0);
        app.settle_clip_audio();
        app.ui_time += 1.0;
        app.publish_clip_schedules();
        app.publish_clip_schedules();
    }

    /// The published swap goes from `old` to `new` (the left channel by frame of the clip) with
    /// no step, each at its own level.
    fn assert_fades(app: &SlimphonicApp, old: impl Fn(usize) -> f32, new: impl Fn(usize) -> f32) {
        const RAMP: usize = 144;
        let schedule = schedule_of(app);
        let at = 10_000;
        let got = crate::audio::render_clips(
            &schedule,
            &app.played_map(),
            RATE,
            schedule.clips[0].clip.start_frame + at as i64,
            RAMP,
            crate::audio::Start::Ramped,
        );
        for f in 0..RAMP {
            // The fresh player's own ramp has the fade's shape.
            let g = 0.5 - 0.5 * (std::f32::consts::PI * f as f32 / RAMP as f32).cos();
            let want = g * (g * new(at + f) + (1.0 - g) * old(at + f));
            assert!((got[f * 2] - want).abs() < 1e-6, "frame {f}");
        }
    }

    fn set_sound(app: &mut SlimphonicApp, edits: ClipEdits, normalize: Option<NormalizeMode>) {
        let id = instance(app).id;
        app.set_sample_sound(track_of(app), id, edits, normalize, GestureEdge::Instant);
    }

    const SWAP: ClipEdits = ClipEdits {
        swap_stereo: true,
        ..ClipEdits::PLAIN
    };
    const NO_DC: ClipEdits = ClipEdits {
        remove_dc: true,
        ..ClipEdits::PLAIN
    };

    fn tuned(tune_cents: i32, keep_length: bool, keep_onsets: bool) -> ClipEdits {
        ClipEdits {
            tune_cents,
            keep_length,
            keep_onsets,
            ..ClipEdits::PLAIN
        }
    }

    /// The gain that brings `samples` to Normalize's peak target.
    fn to_peak(samples: &[f32]) -> f32 {
        let peak = samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        decibel::db_to_gain(sample_asset::NORMALIZE_PEAK_DBFS) / peak
    }

    #[test]
    fn every_sound_setting_republishes_only_the_edits_render_again_and_normalize_fades() {
        let (mut app, path) = app_with_clip("sound_keys");
        settled_at_beat_half(&mut app);
        let keys = |app: &mut SlimphonicApp| {
            let map = app.played_map();
            let (clips, of) = (vec![instance(app).clone()], (RATE, 1, true, false));
            let (library, audio) = (&app.sample_library, &app.clip_audio);
            let schedule = clip_schedule_key(&clips, library, &map, audio, of);
            (app.wanted_clip_keys(), schedule)
        };
        let plain = keys(&mut app);
        let (off, peak) = (ClipEdits::default(), Some(NormalizeMode::Peak));
        let mut seen = vec![plain.clone()];
        for (edits, mode, renders) in [
            (SWAP, None, true),
            (NO_DC, None, true),
            (tuned(700, true, true), None, true),
            (tuned(700, true, false), None, true),
            (tuned(700, false, true), None, true),
            // Nothing is stretched or tuned: the switches have no effect.
            (tuned(0, false, true), None, false),
            (tuned(0, true, false), None, false),
            (off, peak, false),
        ] {
            set_sound(&mut app, edits, mode);
            let set = keys(&mut app);
            let new_sound = seen.iter().all(|s| s.0 != set.0);
            assert_eq!(new_sound, renders, "{edits:?} {mode:?}");
            assert!(seen.iter().all(|s| s.1 != set.1), "{edits:?} {mode:?}");
            seen.push(set);
            app.undo();
            assert!(keys(&mut app) == plain, "undo of {edits:?} {mode:?}");
        }
        // Shortened by the tape or by a stretch: one sound, one render.
        let [tape, kept] = [false, true].map(|keep_length| {
            let mut clip = instance(&mut app).clone();
            clip.edits = tuned(1200, keep_length, true);
            ClipAudioKey::of(&clip, 0.5)
        });
        assert_eq!(tape, kept);
        let sends = app.clip_audio.wanted_sends;
        set_sound(&mut app, off, peak);
        app.publish_clip_schedules();
        // The whole sample's peak, not that of the part the clip plays.
        let gain = to_peak(&test_signal::stereo(2 * RATE as usize));
        let sound = |f| test_signal::frame(12_000 + f);
        assert_fades(&app, sound, |f| gain * sound(f));
        app.settle_clip_audio();
        assert_eq!(app.clip_audio.wanted_sends, sends, "nothing is rendered");
        // Back past the drop of the sample and forward again: still at its level.
        app.undo();
        app.undo();
        assert!(app.sample_library.is_empty(), "the drop is undone");
        app.redo();
        app.redo();
        app.settle_clip_audio();
        let clip = instance(&mut app).clone();
        assert!((app.clip_audio.normalize_gain(&clip) - gain).abs() < 1e-6);
        // The song opened again during a full render: that render's answer comes alone.
        let hook = app.clip_audio.worker.hook();
        hook.in_full.close();
        stretch_to(&mut app, 2.0);
        app.publish_clip_schedules();
        frames_until(&mut app, "the quick render", |a| {
            schedule_of(a).clips[0].buffer.is_some()
        });
        app.clip_audio.clear();
        frames_until(&mut app, "asked again", |a| {
            !a.clip_audio.pending.is_empty()
        });
        hook.in_full.open();
        app.settle_clip_audio();
        assert!((app.clip_audio.normalize_gain(&clip) - gain).abs() < 1e-6);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn an_edit_plays_the_old_sound_at_its_level_until_the_new_one_lands_and_then_fades() {
        // The left channel off centre, the right one silent.
        let left = test_signal::stereo(RATE as usize);
        let left: Vec<f32> = left.iter().map(|s| s + 0.2).collect();
        let wav: Vec<f32> = left.iter().flat_map(|&l| [l, 0.0]).collect();
        let mean = left.iter().map(|&s| f64::from(s)).sum::<f64>() / left.len() as f64;
        let centred: Vec<f32> = left.iter().map(|s| s - mean as f32).collect();
        for (edits, new, new_gain) in [
            (SWAP, vec![0.0; left.len()], to_peak(&left)),
            (NO_DC, centred.clone(), to_peak(&centred)),
        ] {
            let (mut app, path) = app_with_clip_of("edit_stands_in", &wav);
            let peak = Some(NormalizeMode::Peak);
            set_sound(&mut app, ClipEdits::default(), peak);
            settled_at_beat_half(&mut app);
            let before = schedule_of(&app).clips[0].clone();
            set_sound(&mut app, edits, peak);
            app.publish_clip_schedules();
            assert!(schedule_of(&app).clips[0] == before, "{edits:?}");
            assert!(!app.clip_audio.provisional.is_empty(), "drawn dimmed");
            frames_until(&mut app, "the edited sound", |a| {
                !schedule_of(a).clips[0].same_source(&before)
            });
            let old = |f| to_peak(&left) * left[12_000 + f];
            assert_fades(&app, old, |f| new_gain * new[12_000 + f]);
            std::fs::remove_file(path).ok();
        }
    }

    #[test]
    fn keep_onsets_off_renders_anew_at_the_same_length_while_the_old_sound_plays() {
        let hit = |i: usize| test_signal::frame(i) * (-((i % 12_000) as f32) / 1_500.0).exp();
        let wav: Vec<f32> = (0..2 * RATE as usize).flat_map(|i| [hit(i); 2]).collect();
        let (mut app, path) = app_with_clip_of("keep_onsets", &wav);
        stretch_to(&mut app, 1.5);
        settled_at_beat_half(&mut app);
        let before = schedule_of(&app).clips[0].clone();
        set_sound(&mut app, tuned(0, true, false), None);
        app.publish_clip_schedules();
        assert!(schedule_of(&app).clips[0] == before);
        app.settle_clip_audio();
        let (old, new) = (before.buffer, schedule_of(&app).clips[0].buffer.clone());
        let (old, new) = (old.unwrap(), new.unwrap());
        assert_eq!(old.frames, new.frames);
        assert!(old.samples != new.samples);
        // A tune is never heard at the old pitch.
        set_sound(&mut app, tuned(100, true, false), None);
        app.publish_clip_schedules();
        assert!(schedule_of(&app).clips[0].buffer.is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_tuned_clip_plays_the_same_part_at_the_new_pitch_and_as_on_tape_at_the_new_length() {
        // An A3, only in the part of the sample the clip plays.
        let tone = |i: usize| 0.5 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin();
        let part = 12_000..60_000;
        let wav = (0..96_000).flat_map(|i| [if part.contains(&i) { tone(i) } else { 0.0 }; 2]);
        let (mut app, path) = app_with_clip_of("tuned", &wav.collect::<Vec<f32>>());
        // Stretch, cents, Keep length; then the clip's trim and length in beats, and its note.
        for (stretch, cents, keep_length, trim, length, note) in [
            (1.0, 1200, true, 0.5, 2.0, 69),
            (1.0, 1200, false, 0.25, 1.0, 69),
            (1.0, -1200, false, 1.0, 4.0, 45),
            (2.0, 1200, false, 0.5, 2.0, 69),
        ] {
            let case = format!("{stretch} {cents} {keep_length}");
            stretch_to(&mut app, stretch);
            placed(&mut app, 0.5 * stretch, 2.0 * stretch);
            let before = instance(&mut app).placement;
            set_sound(&mut app, tuned(cents, keep_length, true), None);
            app.settle_clip_audio();
            let clips = vec![instance(&mut app).clone()];
            assert_eq!(clips[0].placement.trim_start, trim, "{case}");
            assert_lane_and_engine_agree(&app, &clips);
            let mut schedule = schedule_of(&app);
            schedule.clips[0].swap = None;
            let clip = &schedule.clips[0].clip;
            let frames = (length * 24_000.0) as i64;
            assert_eq!((clip.start_frame, clip.len_frames), (96_000, frames));
            let (map, steady) = (app.played_map(), crate::audio::Start::Steady);
            let got =
                crate::audio::render_clips(&schedule, &map, RATE, 96_000, frames as usize, steady);
            let got: Vec<f32> = got.into_iter().step_by(2).collect();
            for (at, piece) in got.chunks(2_400).enumerate() {
                let peak = piece.iter().fold(0.0f32, |p, s| p.max(s.abs()));
                assert!(peak > 0.3, "{case}: {peak} at piece {at}");
            }
            let heard = pitch_detect::detect_root(&got, RATE).expect("a pitch");
            assert_eq!(heard.note, note, "{case}");
            assert!(heard.cents.abs() < 5.0, "{case}: {} cents", heard.cents);
            app.undo();
            assert!(instance(&mut app).placement == before, "{case}: undone");
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_reversed_clip_whose_sample_turns_out_long_goes_forward_with_its_trim_and_one_notice() {
        for by_overview in [false, true] {
            let (mut app, path) = app_with_clip("grown");
            // The file on disk was replaced by one of 70 s.
            let long = vec![0.0; 2 * 70 * RATE as usize];
            wav_writer::write_wav_f32(&path, 2, RATE, &long).unwrap();
            placed(&mut app, 1.0, 2.0);
            instance(&mut app).reversed = true;
            if by_overview {
                let id = app.sample_library[0].id;
                app.waveform_overview_worker.request(id, path.clone());
                let start = std::time::Instant::now();
                while instance(&mut app).reversed && start.elapsed().as_secs() < 60 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    app.poll_waveform_overviews();
                }
            } else {
                app.settle_clip_audio();
            }
            let clip = instance(&mut app);
            assert_eq!((clip.reversed, clip.placement.trim_start), (false, 1.0));
            let said = app.status.text().unwrap_or_default();
            let line = crate::app_samples::too_long_to_reverse(0, &app.sample_library[0].name);
            assert_eq!(said, line, "by overview: {by_overview}");
            std::fs::remove_file(path).ok();
        }
    }

    #[test]
    fn moving_a_clip_republishes_its_schedule() {
        assert_edit_republishes("move", |app| instance(app).placement.start_beat += 1.0);
    }

    #[test]
    fn trimming_a_clip_republishes_its_schedule() {
        assert_edit_republishes("trim", |app| instance(app).placement.trim_start += 0.5);
    }

    #[test]
    fn a_fade_change_republishes_the_schedule() {
        assert_edit_republishes("fade", |app| {
            instance(app).fade_in.manual_secs = Some(0.25);
        });
    }

    #[test]
    fn a_gain_change_republishes_the_schedule() {
        assert_edit_republishes("gain", |app| instance(app).gain_db = -6.0);
    }

    #[test]
    fn silencing_a_clip_republishes_the_schedule() {
        assert_edit_republishes("silence", |app| instance(app).plays = false);
    }

    #[test]
    fn a_tempo_change_republishes_the_schedule() {
        assert_edit_republishes("tempo", |app| app.tempo_bpm = 90.0);
    }

    #[test]
    fn a_sample_swap_republishes_the_schedule() {
        assert_edit_republishes("swap", |app| {
            let mut other = app.sample_library[0].clone();
            other.id += 100;
            other.natural_length_secs *= 2.0;
            other.original_frames = None;
            // Its decode is the same buffer, so no swap follows.
            let buffer = app
                .clip_audio
                .cache
                .get(&one(app.sample_library[0].id), RATE);
            let buffer = buffer.unwrap().clone();
            app.clip_audio.cache.insert(one(other.id), RATE, buffer);
            instance(app).sample_id = other.id;
            instance(app).placement.length = crate::clip_placement::PlacementLength::FollowsClip;
            app.sample_library.push(other);
        });
    }

    /// 400 clips on one track: a frame where nothing changed (the key matches) against a frame
    /// after an edit (everything rebuilt, as every frame did before the key), interleaved.
    /// `cargo test --release bench_clip_schedule -- --ignored --nocapture --test-threads=1`.
    #[test]
    #[ignore = "benchmark: run by hand in release"]
    fn bench_clip_schedule() {
        let (mut app, path) = app_with_clip("bench");
        app.settle_clip_audio();
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        let first = app.tracks[idx].sample_instances[0].clone();
        for i in 1..400u64 {
            let mut inst = first.clone();
            inst.id = first.id + i;
            inst.placement.start_beat = 4.0 + 8.0 * i as f32;
            app.tracks[idx].sample_instances.push(inst);
        }
        app.ui_time += 1.0;
        app.publish_clip_schedules();
        app.publish_clip_schedules();
        let (mut still, mut edited) = (Vec::new(), Vec::new());
        for i in 0..2000 {
            let t = std::time::Instant::now();
            app.publish_clip_schedules();
            still.push(t.elapsed().as_secs_f64() * 1e6);
            app.tracks[idx].sample_instances[0].gain_db = if i % 2 == 0 { -3.0 } else { 0.0 };
            let t = std::time::Instant::now();
            app.publish_clip_schedules();
            edited.push(t.elapsed().as_secs_f64() * 1e6);
        }
        let min = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
        println!(
            "bench_clip_schedule: unchanged frame min {:.1} us, edited frame min {:.1} us",
            min(&still),
            min(&edited)
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_drag_defers_the_measure_and_the_drop_gives_each_fade_its_own_correlation() {
        // A (S, beats 4..12) and D (S again, aligned with it, 7..12) overlap as a cut clip's
        // halves; B (N, 8.5..) overlaps D's fade-out and not A's end.
        let noise: Vec<f32> = (0..4 * RATE as usize)
            .flat_map(|i| [(i as f32 * 0.77).sin() * 0.3; 2])
            .collect();
        // S sounds on the left only: the silent right channel must not pull r down.
        let left_only: Vec<f32> = (0..4 * RATE as usize)
            .flat_map(|i| [test_signal::frame(i), 0.0])
            .collect();
        let (mut app, path) = app_with_clip_of("a_d_b", &left_only);
        let noise_path = path.with_extension("noise.wav");
        wav_writer::write_wav_f32(&noise_path, 2, RATE, &noise).unwrap();
        let idx = app
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        app.create_sample_instance(idx, &noise_path, 8.5);
        let mut d = app.tracks[idx].sample_instances[0].clone();
        d.id += 100;
        d.placement.start_beat = 7.0;
        d.placement.trim_start = 3.0;
        (d.fade_in.manual_secs, d.fade_out.manual_secs) = (Some(0.25), Some(0.25));
        app.tracks[idx].sample_instances.push(d);
        let fades = |app: &SlimphonicApp| {
            let set = schedule_of(app);
            let d = set.clips.iter().find(|c| c.clip.start_frame == 7 * 24_000);
            let d = &d.unwrap().clip;
            (d.r_in, d.r_out)
        };
        app.tracks_view.layers_held = true;
        app.settle_clip_audio();
        assert_eq!(fades(&app), (0.0, 0.0), "a drag measures nothing");
        app.tracks_view.layers_held = false;
        app.publish_clip_schedules();
        let (r_in, r_out) = fades(&app);
        assert_eq!(r_in, 1.0, "the copy of itself");
        assert!(r_out < 0.25, "the stranger: {r_out}");
        std::fs::remove_file(path).ok();
        std::fs::remove_file(noise_path).ok();
    }

    #[test]
    fn a_placed_clip_is_decoded_once_and_published_with_its_buffer() {
        let (mut app, path) = app_with_clip("published");
        app.settle_clip_audio();
        app.publish_clip_schedules();
        app.publish_clip_schedules();
        let schedule = schedule_of(&app);
        assert_eq!(schedule.rate, RATE);
        assert_eq!(
            schedule.map_generation,
            app.audio.as_ref().unwrap().map_generation()
        );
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
        app.status.clear();
        app.settle_clip_audio();
        let message = app.status.take().expect("one Status line").text;
        assert!(message.contains("Could not read"), "{message}");
        assert!(
            schedule_of(&app).clips.is_empty(),
            "silent, and nothing to cover"
        );
        app.settle_clip_audio();
        app.settle_clip_audio();
        assert!(app.status.text().is_none(), "said once");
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
        app.undo.undo_stack.clear();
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
        app.undo.undo_stack.clear();
        app.undo.redo_stack.clear();
        app.prune_decoded_caches(None);
        assert!(app.clip_audio.cache.get(&one(id), RATE).is_none());
        std::fs::remove_file(path).ok();
    }

    /// Runs frames (a little `ui_time` each, the worker given time) until `done`.
    fn frames_until(app: &mut SlimphonicApp, what: &str, done: impl Fn(&SlimphonicApp) -> bool) {
        for _ in 0..2_000 {
            app.ui_time += 0.01;
            app.publish_clip_schedules();
            if done(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn first_instance_id(app: &SlimphonicApp) -> u64 {
        app.tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0]
            .id
    }

    #[test]
    fn a_clip_is_silent_until_its_quick_render_lands() {
        let (mut app, path) = app_with_clip("silent_first");
        app.settle_clip_audio();
        let plain = schedule_of(&app).clips[0].buffer.clone().unwrap();
        let hook = app.clip_audio.worker.hook();
        hook.before_job.close();
        stretch_to(&mut app, 2.0);
        app.publish_clip_schedules();
        let clip = &schedule_of(&app).clips[0];
        assert!(clip.buffer.is_none(), "the old render does not stand in");
        assert_eq!(
            clip.clip.len_frames,
            4 * RATE as i64,
            "it covers its new length"
        );
        let swap = clip.swap.as_ref().expect("the old buffer went away");
        assert!(Arc::ptr_eq(swap.from.as_ref().unwrap(), &plain));
        app.ui_time += 0.2;
        app.publish_clip_schedules();
        assert!(
            schedule_of(&app).clips[0].swap.is_none(),
            "dropped after the fade"
        );
        hook.in_full.close();
        hook.before_job.open();
        frames_until(&mut app, "the quick render", |a| {
            schedule_of(a).clips[0].buffer.is_some()
        });
        hook.in_full.open();
        app.settle_clip_audio();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn the_quick_render_plays_until_the_full_one_lands() {
        let (mut app, path) = app_with_clip("quick_then_full");
        app.settle_clip_audio();
        let hook = app.clip_audio.worker.hook();
        hook.in_full.close();
        stretch_to(&mut app, 2.0);
        app.publish_clip_schedules();
        frames_until(&mut app, "the quick render", |a| {
            schedule_of(a).clips[0].buffer.is_some()
        });
        let quick = schedule_of(&app).clips[0].clone();
        assert!(quick.swap.as_ref().unwrap().from.is_none(), "from silence");
        let serial = quick.swap.as_ref().unwrap().serial;
        assert!(app
            .clip_audio
            .pending
            .iter()
            .any(|(k, _)| k.ratio_q != 65_536));
        hook.in_full.open();
        app.settle_clip_audio();
        let full = &schedule_of(&app).clips[0];
        assert!(!Arc::ptr_eq(
            full.buffer.as_ref().unwrap(),
            quick.buffer.as_ref().unwrap()
        ));
        let swap = full.swap.as_ref().expect("the full render fades in");
        assert!(swap.serial > serial);
        assert!(Arc::ptr_eq(
            swap.from.as_ref().unwrap(),
            quick.buffer.as_ref().unwrap()
        ));
        // Fifty milliseconds on, the swap leaves the schedule.
        app.ui_time += 0.1;
        app.publish_clip_schedules();
        assert!(schedule_of(&app).clips[0].swap.is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_clip_draws_dimmed_until_its_full_render_lands() {
        let (mut app, path) = app_with_clip("dimmed");
        app.settle_clip_audio();
        let id = first_instance_id(&app);
        assert!(app.clip_audio.provisional.is_empty(), "the file as it is");
        let hook = app.clip_audio.worker.hook();
        hook.in_full.close();
        stretch_to(&mut app, 2.0);
        app.publish_clip_schedules();
        assert!(
            app.clip_audio.provisional.contains(&id),
            "nothing rendered yet"
        );
        frames_until(&mut app, "the quick render", |a| {
            schedule_of(a).clips[0].buffer.is_some()
        });
        assert!(
            app.clip_audio.provisional.contains(&id),
            "quick is not full"
        );
        hook.in_full.open();
        app.settle_clip_audio();
        assert!(app.clip_audio.provisional.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_mouse_release_asks_for_the_render_at_once() {
        let (mut app, path) = app_with_clip("release");
        app.settle_clip_audio();
        let before = app.clip_audio.wanted_sends;
        stretch_to(&mut app, 1.7);
        app.ui_time += 0.01;
        app.publish_clip_schedules();
        assert_eq!(app.clip_audio.wanted_sends, before, "a held drag waits");
        app.clip_audio.released = true;
        app.publish_clip_schedules();
        app.clip_audio.released = false;
        assert_eq!(app.clip_audio.wanted_sends, before + 1, "the drop asks now");
        app.settle_clip_audio();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_tune_drag_asks_for_one_render_once_it_rests() {
        let (mut app, path) = app_with_clip("tune_drag");
        app.settle_clip_audio();
        let before = app.clip_audio.wanted_sends;
        let (track, id) = (track_of(&app), instance(&mut app).id);
        for (cents, edge) in [
            (100, GestureEdge::Begin),
            (200, GestureEdge::Continue),
            (300, GestureEdge::Continue),
        ] {
            app.set_sample_sound(track, id, tuned(cents, true, true), None, edge);
            // The whole drag is longer than the calm a render waits for.
            for _ in 0..2 {
                app.ui_time += 0.05;
                app.publish_clip_schedules();
            }
            assert_eq!(app.clip_audio.wanted_sends, before, "at {cents}");
        }
        app.settle_clip_audio();
        assert_eq!(app.clip_audio.wanted_sends, before + 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn an_export_during_a_pending_stretch_writes_the_full_render() {
        let (mut app, path) = app_with_clip("export_wait");
        app.settle_clip_audio();
        stretch_to(&mut app, 2.0);
        app.publish_clip_schedules();
        let note = app.finish_pending_clip_renders();
        assert_eq!(note, None);
        assert!(app.clip_audio.pending.is_empty());
        assert!(
            app.clip_audio.provisional.is_empty(),
            "the full render is published"
        );
        assert!(schedule_of(&app).clips[0].buffer.is_some());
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
            &app.played_map(),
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
        let stretches = [0.25_f32, 0.3337, 1.2345, 2.0, 3.9].map(|ratio| (ratio, 0));
        for (ratio, cents) in stretches.into_iter().chain([(1.0, 333), (1.2345, -333)]) {
            stretch_to(&mut app, ratio);
            set_sound(&mut app, tuned(cents, false, true), None);
            app.settle_clip_audio();
            let inst = app.tracks.iter().find_map(|t| t.sample_instances.first());
            let ratio = inst.unwrap().played_ratio(None, &app.played_map());
            let lib = &app.sample_library[0];
            let promised = (lib.source_secs(ratio) * f64::from(RATE)).round() as usize;
            let key = ClipAudioKey::of(inst.unwrap(), ratio);
            let buffer = app.clip_audio.cache.get(&key, RATE).expect("rendered");
            assert_eq!(buffer.frames, promised, "ratio {ratio}");
            assert_eq!(buffer.played(false).len() / 2, promised, "ratio {ratio}");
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
            ratio_q: crate::clip_mix::ratio_q(1.5),
            ..one(entry.id)
        };
        let answer = |quality, result| Decoded {
            key,
            rate: RATE,
            path: entry.path.clone(),
            quality,
            original_frames: 0,
            invalid_samples: 0,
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
