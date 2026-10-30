//! A pad's layers: the samples it holds and which of them a hit plays
//! (velocity and controller ranges, round robin, random choice, release
//! triggers, exclusive groups), as an SFZ kit lays them out per key.
//! `PadVoice::build` decodes on the main thread; everything else runs on
//! the audio thread and neither allocates nor frees.

use crate::{db_to_linear, pan_gains, PadMode, PadParams, PAD_VOICE_CAPACITY, PAD_VOICE_NOTE};
use clap_abi::{ClapDrumkitLayer, CLAP_DRUMKIT_LAYER_CC_RANGES};
use resampling::{playback_ratio, AdsrParams, InterpolationQuality, VoicePool};
use sample_asset::SampleAsset;
use xorshift::XorShift64Star;

/// A layer's rules: a `ClapDrumkitLayer` whose `path` is always null (the
/// path is kept beside it), so it holds no pointer anyone reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayerRules(pub(crate) ClapDrumkitLayer);

// SAFETY: `path` is null in every `LayerRules` (`LayerRules::new`), so the
// only non-`Send` field is never dereferenced.
unsafe impl Send for LayerRules {}

impl LayerRules {
    pub(crate) fn new(mut layer: ClapDrumkitLayer) -> Self {
        layer.path = std::ptr::null();
        layer.path_len = 0;
        layer.cc_count = layer.cc_count.min(CLAP_DRUMKIT_LAYER_CC_RANGES as u8);
        layer.seq_length = layer.seq_length.max(1);
        layer.seq_position = layer.seq_position.max(1);
        Self(layer)
    }

    /// A whole sample on every hit: what `load_pad` loads.
    pub(crate) fn whole_sample() -> Self {
        Self::new(ClapDrumkitLayer::default())
    }

    /// The rules for state: every field after the path, little-endian.
    pub(crate) fn to_bytes(self) -> Vec<u8> {
        let l = &self.0;
        let mut out = vec![l.lovel, l.hivel, l.trigger_release, l.cc_count];
        for cc in &l.cc {
            out.extend_from_slice(&[cc.cc, cc.lo, cc.hi, 0]);
        }
        for v in [l.seq_length, l.seq_position] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [l.lorand, l.hirand, l.gain_db, l.pan, l.width, l.tune_cents] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in l.velocity_gain {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [l.offset, l.offset_random, l.end, l.group, l.off_by] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&l.off_fade_secs.to_le_bytes());
        for v in l.envelope {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&l.polyphony.to_le_bytes());
        for v in [
            l.start_delay_secs,
            l.start_delay_random_secs,
            l.envelope_delay_secs,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&l.region_polyphony.to_le_bytes());
        out.extend_from_slice(&l.envelope_shaped.to_le_bytes());
        for v in l.envelope_tensions {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    /// What `to_bytes` wrote, `None` for the wrong length.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != RULES_BYTES {
            return None;
        }
        let mut l = ClapDrumkitLayer::default();
        let mut at = 0;
        let mut u8_ = || {
            at += 1;
            bytes[at - 1]
        };
        l.lovel = u8_();
        l.hivel = u8_();
        l.trigger_release = u8_();
        l.cc_count = u8_();
        for cc in &mut l.cc {
            cc.cc = u8_();
            cc.lo = u8_();
            cc.hi = u8_();
            u8_();
        }
        let mut word = || {
            at += 4;
            <[u8; 4]>::try_from(&bytes[at - 4..at]).unwrap()
        };
        l.seq_length = u32::from_le_bytes(word());
        l.seq_position = u32::from_le_bytes(word());
        for v in [
            &mut l.lorand,
            &mut l.hirand,
            &mut l.gain_db,
            &mut l.pan,
            &mut l.width,
            &mut l.tune_cents,
        ] {
            *v = f32::from_le_bytes(word());
        }
        for v in &mut l.velocity_gain {
            *v = f32::from_le_bytes(word());
        }
        for v in [
            &mut l.offset,
            &mut l.offset_random,
            &mut l.end,
            &mut l.group,
            &mut l.off_by,
        ] {
            *v = u32::from_le_bytes(word());
        }
        l.off_fade_secs = f32::from_le_bytes(word());
        for v in &mut l.envelope {
            *v = f32::from_le_bytes(word());
        }
        l.polyphony = u32::from_le_bytes(word());
        for v in [
            &mut l.start_delay_secs,
            &mut l.start_delay_random_secs,
            &mut l.envelope_delay_secs,
        ] {
            *v = f32::from_le_bytes(word());
        }
        l.region_polyphony = u32::from_le_bytes(word());
        l.envelope_shaped = u32::from_le_bytes(word());
        for v in &mut l.envelope_tensions {
            *v = f32::from_le_bytes(word());
        }
        Some(Self::new(l))
    }

    fn plays_velocity(&self, velocity: u8) -> bool {
        (self.0.lovel..=self.0.hivel).contains(&velocity)
    }

    fn plays_controllers(&self, cc: &[u8; 128]) -> bool {
        self.0.cc[..self.0.cc_count as usize]
            .iter()
            .all(|r| (r.lo..=r.hi).contains(&cc[(r.cc & 127) as usize]))
    }

    fn plays_random(&self, random: f32) -> bool {
        let (lo, hi) = (self.0.lorand, self.0.hirand);
        random >= lo && (random < hi || hi >= 1.0)
    }

    /// The gain of a hit at `velocity` (`0..=1`).
    fn velocity_gain(&self, velocity: f32) -> f32 {
        let table = &self.0.velocity_gain;
        if table[0] < 0.0 {
            velocity
        } else {
            table[velocity_index(velocity) as usize]
        }
    }

    /// The layer's own envelope, if it has one.
    fn envelope(&self) -> Option<AdsrParams> {
        let e = &self.0.envelope;
        // SFZ 1's curves (sfizz, ARIA): an exponential fall; with shapes
        // every stage is a bent line.
        let (fall, tension) = if self.0.envelope_shaped != 0 {
            (resampling::Fall::Linear, self.0.envelope_tensions)
        } else {
            (resampling::Fall::Exponential, [0.0; 3])
        };
        (e[0] >= 0.0).then(|| AdsrParams {
            delay_secs: self.0.envelope_delay_secs.max(0.0),
            fall,
            attack_secs: e[0],
            attack_tension: tension[0],
            hold_secs: e[1].max(0.0),
            decay_secs: e[2].max(0.0),
            decay_tension: tension[1],
            sustain_level: e[3].clamp(0.0, 1.0),
            release_secs: e[4].max(0.0),
            release_tension: tension[2],
        })
    }
}

/// `LayerRules::to_bytes`' length.
pub(crate) const RULES_BYTES: usize = 4
    + 4 * CLAP_DRUMKIT_LAYER_CC_RANGES
    + 2 * 4
    + 6 * 4
    + 128 * 4
    + 5 * 4
    + 4
    + 5 * 4
    + 4
    + 3 * 4
    + 4
    + 4
    + 3 * 4;

/// A note's velocity (`0..=1`) as MIDI's `0..=127`.
fn velocity_index(velocity: f32) -> u8 {
    (velocity.clamp(0.0, 1.0) * 127.0).round() as u8
}

/// One layer as the main thread keeps it, for state and for the host.
#[derive(Clone, Debug)]
pub(crate) struct LayerSpec {
    /// Empty for a silent layer.
    pub(crate) path: String,
    pub(crate) rules: LayerRules,
}

/// One layer on the audio thread.
struct Layer {
    rules: LayerRules,
    /// Its sample in `PadVoice::samples` (and pool in `pools`); `None` is
    /// a silent layer.
    sample: Option<usize>,
    /// Hits its other conditions allowed, for its round robin.
    hits: u32,
    /// Picked by the current hit (`PadVoice::pick`).
    picked: bool,
}

/// A pad's playing state; audio thread only once built.
pub(crate) struct PadVoice {
    /// Decoded once per file and end.
    samples: Vec<SampleAsset>,
    /// One per sample, its hits' voices.
    pools: Vec<VoicePool>,
    /// Each pool's stereo width (`ClapDrumkitLayer::width`), its first
    /// layer's.
    widths: Vec<f32>,
    layers: Vec<Layer>,
    /// The pools the newest attack started, for its note expressions;
    /// capacity `layers.len()`, never grown.
    last_hit: Vec<usize>,
    /// The note-on's velocity, for a release layer.
    last_velocity: f32,
    /// Whether any layer has an `off_by` (most kits have none).
    has_off_by: bool,
    /// Counts the hits, so a voice's id (`hit_id`) says which hit and
    /// layer started it and a voice limit can fade the oldest hits.
    hits: u64,
}

/// A voice's id in its pool: the hit that started it and its layer.
fn hit_id(hit: u64, layer: usize) -> i64 {
    ((hit << 16) | layer as u64) as i64
}

/// `hit_id`'s parts.
fn hit_of(id: i64) -> (u64, usize) {
    ((id as u64) >> 16, (id as u64 & 0xFFFF) as usize)
}

/// How fast a voice limit's steal fades: SFZ's fast release.
const STEAL_FADE_SECS: f64 = 0.006;

/// Fades the oldest hits out of `pools` until fewer than `limit` earlier
/// hits sound, counting only voices whose layer `counts` accepts and never
/// the `current` hit's (its layers start together). No allocation: each
/// pass finds the next oldest hit.
fn limit_hits(
    pools: &mut [VoicePool],
    limit: u32,
    current: u64,
    counts: impl Fn(usize) -> bool,
    frames: usize,
) {
    let counted = |id: i64| {
        let (hit, layer) = hit_of(id);
        hit != current && counts(layer)
    };
    loop {
        // The oldest counted hit, and how many counted hits there are.
        let mut oldest: Option<u64> = None;
        let mut distinct = 0u32;
        let mut after: Option<u64> = None;
        loop {
            let next = pools
                .iter()
                .flat_map(|pool| pool.sounding_ids(PAD_VOICE_NOTE))
                .filter(|&id| counted(id))
                .map(|id| hit_of(id).0)
                .filter(|&h| after.is_none_or(|a| h > a))
                .min();
            let Some(next) = next else { break };
            oldest.get_or_insert(next);
            distinct += 1;
            if distinct >= limit {
                break;
            }
            after = Some(next);
        }
        let Some(oldest) = oldest.filter(|_| distinct >= limit) else {
            return;
        };
        for pool in pools.iter_mut() {
            pool.fade_out_ids(
                PAD_VOICE_NOTE,
                |id| counted(id) && hit_of(id).0 == oldest,
                frames,
            );
        }
    }
}

/// What `PadVoice::build` could not load: the first path that failed.
pub(crate) struct BuildReport {
    pub(crate) first_missing: Option<String>,
}

impl PadVoice {
    /// An empty pad.
    pub(crate) fn empty() -> Self {
        Self {
            samples: Vec::new(),
            pools: Vec::new(),
            widths: Vec::new(),
            layers: Vec::new(),
            last_hit: Vec::new(),
            last_velocity: 0.0,
            has_off_by: false,
            hits: 0,
        }
    }

    /// Decodes `specs`' samples (main thread) through `decode(path, end)`:
    /// one asset per distinct file and end, a voice pool for each. A layer
    /// whose file does not decode is left out; the report names the first.
    pub(crate) fn build(
        specs: &[LayerSpec],
        sample_rate: f32,
        decode: impl Fn(&str, u32) -> Result<SampleAsset, String>,
    ) -> (Self, BuildReport) {
        let mut pad = Self::empty();
        let mut report = BuildReport {
            first_missing: None,
        };
        let mut keys: Vec<(&str, u32)> = Vec::new();
        for spec in specs {
            let sample = if spec.path.is_empty() {
                None
            } else {
                let key = (spec.path.as_str(), spec.rules.0.end);
                match keys.iter().position(|k| *k == key) {
                    Some(index) => Some(index),
                    None => match decode(&spec.path, spec.rules.0.end) {
                        Ok(asset) => {
                            keys.push(key);
                            pad.samples.push(asset);
                            pad.pools
                                .push(VoicePool::new(PAD_VOICE_CAPACITY, sample_rate));
                            pad.widths.push(spec.rules.0.width.clamp(-1.0, 1.0));
                            Some(keys.len() - 1)
                        }
                        Err(_) => {
                            report
                                .first_missing
                                .get_or_insert_with(|| spec.path.clone());
                            continue;
                        }
                    },
                }
            };
            pad.has_off_by |= spec.rules.0.off_by != 0;
            pad.layers.push(Layer {
                rules: spec.rules,
                sample,
                hits: 0,
                picked: false,
            });
        }
        pad.last_hit = Vec::with_capacity(pad.layers.len());
        (pad, report)
    }

    /// The first layer's decoded sample, for tests.
    #[cfg(test)]
    pub(crate) fn first_sample(&self) -> Option<&SampleAsset> {
        self.samples.first()
    }

    pub(crate) fn set_sample_rate(&mut self, sample_rate: f32) {
        for pool in &mut self.pools {
            pool.set_sample_rate(sample_rate);
        }
    }

    /// Rebuilds the voice pools at `sample_rate` (activate, never the
    /// callback), keeping each one's limit.
    pub(crate) fn rebuild_pools(&mut self, sample_rate: f32) {
        for pool in &mut self.pools {
            let limit = pool.active_limit();
            *pool = VoicePool::new(PAD_VOICE_CAPACITY, sample_rate);
            pool.set_active_limit(limit);
        }
    }

    pub(crate) fn active_voice_count(&self) -> usize {
        self.pools.iter().map(VoicePool::active_voice_count).sum()
    }

    /// Back to the start: no voice, every round robin at its first hit.
    pub(crate) fn reset(&mut self) {
        self.choke();
        self.hits = 0;
        for layer in &mut self.layers {
            layer.hits = 0;
        }
    }

    /// Marks the layers a hit plays (`release`: the note-off's), advancing
    /// each one's round robin; returns whether any was picked.
    pub(crate) fn pick(
        &mut self,
        velocity: f32,
        release: bool,
        cc: &[u8; 128],
        rng: &mut XorShift64Star,
    ) -> bool {
        let velocity = if release {
            self.last_velocity
        } else {
            self.last_velocity = velocity;
            velocity
        };
        let index = velocity_index(velocity);
        let random = rng.next_f32();
        let mut any = false;
        for layer in &mut self.layers {
            layer.picked = false;
            let rules = &layer.rules;
            if (rules.0.trigger_release != 0) != release
                || !rules.plays_velocity(index)
                || !rules.plays_controllers(cc)
                || !rules.plays_random(random)
            {
                continue;
            }
            let position = layer.hits % rules.0.seq_length + 1;
            layer.hits = layer.hits.wrapping_add(1);
            layer.picked = position == rules.0.seq_position;
            any |= layer.picked;
        }
        any
    }

    /// The exclusive group of picked layer `index`, 0 when it has none or
    /// is not picked (`index` past the layers reads as none).
    pub(crate) fn picked_group(&self, index: usize) -> u32 {
        self.layers
            .get(index)
            .filter(|l| l.picked)
            .map_or(0, |l| l.rules.0.group)
    }

    pub(crate) fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// Silences every layer whose `off_by` is `group`: through its
    /// envelope's release (`off_mode=normal`), over its fade, or at once.
    pub(crate) fn silence_group(&mut self, group: u32, sample_rate: f64) {
        if !self.has_off_by {
            return;
        }
        for layer in &self.layers {
            let (Some(sample), true) = (layer.sample, layer.rules.0.off_by == group) else {
                continue;
            };
            let fade = layer.rules.0.off_fade_secs;
            if fade < 0.0 {
                self.pools[sample].note_off(PAD_VOICE_NOTE, true);
            } else if fade > 0.0 {
                let frames = (fade as f64 * sample_rate).round() as usize;
                self.pools[sample].fade_out(PAD_VOICE_NOTE, frames);
            } else {
                self.pools[sample].choke(PAD_VOICE_NOTE);
            }
        }
    }

    /// Starts the layers `pick` marked, at `velocity` (the note-on's for
    /// a release hit).
    pub(crate) fn start_picked(
        &mut self,
        params: &PadParams,
        sample_rate: f64,
        rng: &mut XorShift64Star,
        release: bool,
    ) {
        let velocity = self.last_velocity;
        if !release {
            self.last_hit.clear();
        }
        let tune = params.tune_semitones.get().round();
        let mode = params.mode();
        self.hits = self.hits.wrapping_add(1);
        let hit = self.hits;
        let steal_frames = (STEAL_FADE_SECS * sample_rate).round() as usize;
        for index in 0..self.layers.len() {
            let layer = &self.layers[index];
            if !layer.picked {
                continue;
            }
            let (key_limit, region_limit) =
                (layer.rules.0.polyphony, layer.rules.0.region_polyphony);
            let group = layer.rules.0.group;
            if key_limit > 0 {
                limit_hits(&mut self.pools, key_limit, hit, |_| true, steal_frames);
            }
            if region_limit > 0 {
                let layers = &self.layers;
                let counts = |other: usize| {
                    other == index
                        || group != 0 && layers.get(other).is_some_and(|l| l.rules.0.group == group)
                };
                limit_hits(&mut self.pools, region_limit, hit, counts, steal_frames);
            }
        }
        for (index, layer) in self.layers.iter().enumerate() {
            let (true, Some(sample)) = (layer.picked, layer.sample) else {
                continue;
            };
            let rules = &layer.rules.0;
            let asset = &self.samples[sample];
            let tuning_ratio = playback_ratio(0, 0, false, tune, rules.tune_cents);
            let sample_rate_ratio = asset.sample_rate as f32 / sample_rate.max(1.0) as f32;
            let envelope = match (mode, layer.rules.envelope()) {
                (PadMode::Run, Some(own)) => own,
                _ => params.envelope_params(),
            };
            let gain = layer.rules.velocity_gain(velocity) * db_to_linear(rules.gain_db);
            let start = if rules.offset_random > 0 {
                rules.offset as f64 + (rng.next_f32() * rules.offset_random as f32) as f64
            } else {
                rules.offset as f64
            };
            let pool = &mut self.pools[sample];
            pool.note_on_at(
                PAD_VOICE_NOTE,
                hit_id(hit, index),
                tuning_ratio * sample_rate_ratio,
                envelope,
                start,
                gain,
            );
            if rules.pan != 0.0 {
                pool.pan_newest(PAD_VOICE_NOTE, pan_gains(rules.pan));
            }
            let mut delay = rules.start_delay_secs.max(0.0);
            if rules.start_delay_random_secs > 0.0 {
                delay += rng.next_f32() * rules.start_delay_random_secs;
            }
            if delay > 0.0 {
                let frames = (delay as f64 * sample_rate).round() as usize;
                pool.delay_newest(PAD_VOICE_NOTE, frames);
            }
            if !release && self.last_hit.len() < self.last_hit.capacity() {
                self.last_hit.push(sample);
            }
        }
    }

    pub(crate) fn choke(&mut self) {
        for pool in &mut self.pools {
            pool.choke(PAD_VOICE_NOTE);
        }
    }

    /// A note's own tuning factor or pan gains, on the hits its note-on
    /// just started.
    pub(crate) fn express(&mut self, tune: Option<f32>, pan: Option<(f32, f32)>) {
        for &sample in &self.last_hit {
            let pool = &mut self.pools[sample];
            if let Some(factor) = tune {
                pool.tune_newest(PAD_VOICE_NOTE, factor);
            }
            if let Some(gains) = pan {
                pool.pan_newest(PAD_VOICE_NOTE, gains);
            }
        }
    }

    /// A note-off in Gate and Envelope: every hit enters its Release.
    pub(crate) fn release_all(&mut self) {
        for pool in &mut self.pools {
            pool.note_off(PAD_VOICE_NOTE, true);
        }
    }

    /// Adds every sounding hit into `out_l`/`out_r` (not cleared); a pool
    /// with a width of its own renders through `temp_l`/`temp_r` (as long).
    pub(crate) fn render(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        temp_l: &mut [f32],
        temp_r: &mut [f32],
    ) {
        let pools = self.pools.iter_mut().zip(&self.samples).zip(&self.widths);
        for ((pool, sample), &width) in pools {
            if pool.active_voice_count() == 0 {
                continue;
            }
            let right_channel = if sample.channels >= 2 { 1 } else { 0 };
            let left = sample_asset::SampleAssetChannel {
                asset: sample,
                channel: 0,
            };
            let right = sample_asset::SampleAssetChannel {
                asset: sample,
                channel: right_channel,
            };
            if width == 1.0 {
                pool.render_stereo(&left, &right, InterpolationQuality::Cubic, out_l, out_r);
                continue;
            }
            temp_l.fill(0.0);
            temp_r.fill(0.0);
            pool.render_stereo(&left, &right, InterpolationQuality::Cubic, temp_l, temp_r);
            // Mid and side, the side scaled by the width.
            for i in 0..out_l.len() {
                let mid = 0.5 * (temp_l[i] + temp_r[i]);
                let side = 0.5 * (temp_l[i] - temp_r[i]) * width;
                out_l[i] += mid + side;
                out_r[i] += mid - side;
            }
        }
    }
}
