//! A pad's layers: the samples it holds and which of them a hit plays
//! (velocity and controller ranges, round robin, random choice, release
//! triggers, exclusive groups), as an SFZ kit lays them out per key.
//! `PadVoice::build` decodes on the main thread; everything else runs on
//! the audio thread and neither allocates nor frees.

use crate::{PadMode, PadParams, PAD_VOICE_CAPACITY, PAD_VOICE_NOTE};
use biquad::{FilterKind, FilterParams};
use clap_abi::*;
use resampling::{
    playback_ratio, AdsrParams, FilterSection, InterpolationQuality, VoiceFilter, VoicePool,
    VOICE_FILTER_SECTIONS,
};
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
        sanitize_floats(&mut layer);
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
        for f in &l.filters {
            out.extend_from_slice(&f.kind.to_le_bytes());
            for v in [f.cutoff_hz, f.resonance_db, f.gain_db, f.veltrack_cents] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for e in &l.eq {
            for v in [
                e.freq_hz,
                e.bw_octaves,
                e.gain_db,
                e.vel2gain_db,
                e.vel2freq_hz,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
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
        for f in &mut l.filters {
            f.kind = u32::from_le_bytes(word());
            for v in [
                &mut f.cutoff_hz,
                &mut f.resonance_db,
                &mut f.gain_db,
                &mut f.veltrack_cents,
            ] {
                *v = f32::from_le_bytes(word());
            }
        }
        for e in &mut l.eq {
            for v in [
                &mut e.freq_hz,
                &mut e.bw_octaves,
                &mut e.gain_db,
                &mut e.vel2gain_db,
                &mut e.vel2freq_hz,
            ] {
                *v = f32::from_le_bytes(word());
            }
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

    /// Whether the layer has a filter or an EQ band that can do anything,
    /// so a layer without one never builds a `VoiceFilter`.
    fn has_filter(&self) -> bool {
        self.0
            .filters
            .iter()
            .any(|f| f.kind != CLAP_DRUMKIT_FILTER_NONE)
            || self
                .0
                .eq
                .iter()
                .any(|e| e.gain_db != 0.0 || e.vel2gain_db != 0.0)
    }

    /// The layer's filters and EQ for a hit at `velocity` (`0..=1`):
    /// the cutoffs and EQ moved by velocity, every section's coefficients
    /// worked out here (the hit's note-on, no allocation).
    fn voice_filter(&self, velocity: f32, sample_rate: f64) -> VoiceFilter {
        let rate = sample_rate.max(1.0) as f32;
        let nyquist_ish = 0.45 * rate;
        let mut sections = [FilterSection::default(); VOICE_FILTER_SECTIONS];
        let mut count = 0;
        let mut push = |section: FilterSection| {
            if count < sections.len() {
                sections[count] = section;
                count += 1;
            }
        };
        for f in &self.0.filters {
            if f.kind == CLAP_DRUMKIT_FILTER_NONE {
                continue;
            }
            let hz = (f.cutoff_hz * 2f32.powf(f.veltrack_cents * velocity / 1200.0))
                .clamp(10.0, nyquist_ish);
            // SFZ's resonance is the peak's dB at the cutoff, which is the
            // cookbook Q of a two-pole low- or high-pass.
            let q = decibel::db_to_gain(f.resonance_db).max(0.1);
            let section = |kind, q| {
                FilterSection::from_params(
                    &FilterParams {
                        kind,
                        freq_hz: hz,
                        gain_db: f.gain_db,
                        q,
                    },
                    rate,
                )
            };
            let butterworth = biquad::BUTTERWORTH_Q;
            match f.kind {
                CLAP_DRUMKIT_FILTER_LP1 => push(FilterSection::first_order(false, hz, rate)),
                CLAP_DRUMKIT_FILTER_HP1 => push(FilterSection::first_order(true, hz, rate)),
                CLAP_DRUMKIT_FILTER_LP2 => push(section(FilterKind::LowPass, q)),
                CLAP_DRUMKIT_FILTER_HP2 => push(section(FilterKind::HighPass, q)),
                CLAP_DRUMKIT_FILTER_BP2 => push(section(FilterKind::BandPass, q)),
                CLAP_DRUMKIT_FILTER_BR2 => push(section(FilterKind::Notch, q)),
                // The resonance on the first section, the rest flat.
                CLAP_DRUMKIT_FILTER_LP4 | CLAP_DRUMKIT_FILTER_LP6 => {
                    push(section(FilterKind::LowPass, q));
                    push(section(FilterKind::LowPass, butterworth));
                    if f.kind == CLAP_DRUMKIT_FILTER_LP6 {
                        push(section(FilterKind::LowPass, butterworth));
                    }
                }
                CLAP_DRUMKIT_FILTER_HP4 | CLAP_DRUMKIT_FILTER_HP6 => {
                    push(section(FilterKind::HighPass, q));
                    push(section(FilterKind::HighPass, butterworth));
                    if f.kind == CLAP_DRUMKIT_FILTER_HP6 {
                        push(section(FilterKind::HighPass, butterworth));
                    }
                }
                CLAP_DRUMKIT_FILTER_PEAK => push(section(FilterKind::Peaking, q)),
                CLAP_DRUMKIT_FILTER_LOW_SHELF => push(section(FilterKind::LowShelf, butterworth)),
                CLAP_DRUMKIT_FILTER_HIGH_SHELF => push(section(FilterKind::HighShelf, butterworth)),
                _ => {}
            }
        }
        for e in &self.0.eq {
            let gain = e.gain_db + e.vel2gain_db * velocity;
            if gain == 0.0 {
                continue;
            }
            let freq = (e.freq_hz + e.vel2freq_hz * velocity).clamp(10.0, nyquist_ish);
            // The cookbook's Q for a bandwidth in octaves.
            let half = std::f32::consts::LN_2 / 2.0 * e.bw_octaves.max(0.01);
            let q = 1.0 / (2.0 * half.sinh());
            push(FilterSection::from_params(
                &FilterParams {
                    kind: FilterKind::Peaking,
                    freq_hz: freq,
                    gain_db: gain,
                    q,
                },
                rate,
            ));
        }
        VoiceFilter::new(&sections[..count])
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
            ..Default::default()
        })
    }
}

/// The largest gain a layer may add or take, in dB: far past any real kit,
/// far below what overflows a sample.
const LAYER_GAIN_LIMIT_DB: f32 = 96.0;
/// The largest tuning a layer may add, in cents: the Tune knob's reach.
const LAYER_TUNE_LIMIT_CENTS: f32 = 2400.0;

/// Makes every float of `layer` usable: a NaN or infinite one (a corrupt
/// state, a careless host) takes the default, and the gain, pan, width and
/// tuning stay in the range their consumers assume.
fn sanitize_floats(layer: &mut ClapDrumkitLayer) {
    let default = ClapDrumkitLayer::default();
    let fix = |value: &mut f32, default: f32| {
        if !value.is_finite() {
            *value = default;
        }
    };
    for (value, default) in [
        (&mut layer.lorand, default.lorand),
        (&mut layer.hirand, default.hirand),
        (&mut layer.gain_db, default.gain_db),
        (&mut layer.pan, default.pan),
        (&mut layer.width, default.width),
        (&mut layer.tune_cents, default.tune_cents),
        (&mut layer.off_fade_secs, default.off_fade_secs),
        (&mut layer.start_delay_secs, default.start_delay_secs),
        (
            &mut layer.start_delay_random_secs,
            default.start_delay_random_secs,
        ),
        (&mut layer.envelope_delay_secs, default.envelope_delay_secs),
    ] {
        fix(value, default);
    }
    layer.gain_db = layer
        .gain_db
        .clamp(-LAYER_GAIN_LIMIT_DB, LAYER_GAIN_LIMIT_DB);
    layer.pan = layer.pan.clamp(-1.0, 1.0);
    layer.width = layer.width.clamp(-1.0, 1.0);
    layer.tune_cents = layer
        .tune_cents
        .clamp(-LAYER_TUNE_LIMIT_CENTS, LAYER_TUNE_LIMIT_CENTS);
    for (value, default) in layer.velocity_gain.iter_mut().zip(default.velocity_gain) {
        fix(value, default);
    }
    for (value, default) in layer.envelope.iter_mut().zip(default.envelope) {
        fix(value, default);
    }
    for value in &mut layer.envelope_tensions {
        fix(value, 0.0);
    }
    for f in &mut layer.filters {
        for value in [
            &mut f.cutoff_hz,
            &mut f.resonance_db,
            &mut f.gain_db,
            &mut f.veltrack_cents,
        ] {
            fix(value, 0.0);
        }
    }
    for e in &mut layer.eq {
        for value in [
            &mut e.freq_hz,
            &mut e.bw_octaves,
            &mut e.gain_db,
            &mut e.vel2gain_db,
            &mut e.vel2freq_hz,
        ] {
            fix(value, 0.0);
        }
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
    + 3 * 4
    + 2 * 5 * 4
    + 3 * 5 * 4;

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
    /// `LayerRules::has_filter`, once at build.
    filtered: bool,
}

/// A pad's playing state; audio thread only once built.
pub(crate) struct PadVoice {
    /// Decoded once per file and end.
    samples: Vec<SampleAsset>,
    /// One per sample, its hits' voices.
    pools: Vec<VoicePool>,
    layers: Vec<Layer>,
    /// The newest attack's hit number, whose voices (ids from `hit_id`) the note's
    /// expressions reach.
    attack_hit: u64,
    /// The note-off's release layers' hit number (0 before one), reached by expressions too.
    release_hit: u64,
    /// The values the note's expressions last took, for a release layer starting later.
    expressed: [(resampling::ExpressionKind, Option<f64>); 4],
    /// The note-on's velocity, for a release layer.
    last_velocity: f32,
    /// Whether any layer has an `off_by` (most kits have none).
    has_off_by: bool,
    /// Counts the hits, so a voice's id (`hit_id`) says which hit and
    /// layer started it and a voice limit can fade the oldest hits.
    hits: u64,
    /// Whether a voice may still sound: set by a hit, cleared once a
    /// render finds every pool empty, so a quiet pad costs one check a
    /// segment however many samples it holds.
    sounding: bool,
}

/// The four note expressions.
const EXPRESSIONS: [resampling::ExpressionKind; 4] = [
    resampling::ExpressionKind::Pan,
    resampling::ExpressionKind::Tuning,
    resampling::ExpressionKind::Pressure,
    resampling::ExpressionKind::Brightness,
];

/// A voice's id in its pool: the hit that started it and its layer.
fn hit_id(hit: u64, layer: usize) -> i64 {
    ((hit << 16) | layer as u64) as i64
}

/// `hit_id`'s parts.
fn hit_of(id: i64) -> (u64, usize) {
    ((id as u64) >> 16, (id as u64 & 0xFFFF) as usize)
}

/// How fast an SFZ voice limit's steal fades: SFZ's fast release. A pool's own steal at its
/// capacity fades over `resampling::STEAL_FADE_SECS`.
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

/// `asset` with a layer's own placement baked in, in SFZ's order: the pan's balance, then the
/// width on mid and side. A note's own Pan comes after, on the voice. An unplaced layer (a
/// mono sample's width is moot) keeps its asset untouched.
fn placed(asset: &SampleAsset, pan: f32, width: f32) -> SampleAsset {
    if pan == 0.0 && (width == 1.0 || asset.channels < 2) {
        return asset.clone();
    }
    let (gain_l, gain_r) = note_expression::balance_gains(pan);
    let channel = |c: usize| c.min(asset.channels as usize - 1);
    let mut data = Vec::with_capacity(asset.frame_count() * 2);
    for frame in 0..asset.frame_count() as i64 {
        let l = asset.read_edited(channel(0), frame) * gain_l;
        let r = asset.read_edited(channel(1), frame) * gain_r;
        let (mid, side) = (0.5 * (l + r), 0.5 * (l - r) * width);
        data.extend([mid + side, mid - side]);
    }
    SampleAsset::new(2, asset.sample_rate, data)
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
            layers: Vec::new(),
            attack_hit: 0,
            release_hit: 0,
            expressed: EXPRESSIONS.map(|kind| (kind, None)),
            last_velocity: 0.0,
            has_off_by: false,
            hits: 0,
            sounding: false,
        }
    }

    /// Decodes `specs`' samples (main thread) through `decode(path, end)`:
    /// one asset per distinct file, end and placement (a layer's pan and width are baked into
    /// its asset), a voice pool for each. A layer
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
        let mut keys: Vec<(&str, u32, f32, f32)> = Vec::new();
        // The decoded files, dropped when `build` returns; each pool keeps only its baked copy.
        let mut sources: Vec<((&str, u32), SampleAsset)> = Vec::new();
        for spec in specs {
            let sample = if spec.path.is_empty() {
                None
            } else {
                let (pan, width) = (spec.rules.0.pan, spec.rules.0.width);
                let key = (spec.path.as_str(), spec.rules.0.end, pan, width);
                match keys.iter().position(|k| *k == key) {
                    Some(index) => Some(index),
                    None => {
                        let file = (spec.path.as_str(), spec.rules.0.end);
                        // One decode per file and end, however many placements bake from it.
                        let source = match sources.iter().position(|s| s.0 == file) {
                            Some(at) => Ok(&sources[at].1),
                            None => decode(file.0, file.1).map(|asset| {
                                sources.push((file, asset));
                                &sources[sources.len() - 1].1
                            }),
                        };
                        match source {
                            Ok(asset) => {
                                keys.push(key);
                                pad.samples.push(placed(asset, pan, width));
                                pad.pools
                                    .push(VoicePool::new(PAD_VOICE_CAPACITY, sample_rate));
                                Some(keys.len() - 1)
                            }
                            Err(_) => {
                                report
                                    .first_missing
                                    .get_or_insert_with(|| spec.path.clone());
                                continue;
                            }
                        }
                    }
                }
            };
            pad.has_off_by |= spec.rules.0.off_by != 0;
            pad.layers.push(Layer {
                filtered: spec.rules.has_filter(),
                rules: spec.rules,
                sample,
                hits: 0,
                picked: false,
            });
        }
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

    /// See `sounding`.
    pub(crate) fn sounding(&self) -> bool {
        self.sounding
    }

    /// Back to the start: no voice, every round robin at its first hit.
    pub(crate) fn reset(&mut self) {
        self.choke();
        self.hits = 0;
        for layer in &mut self.layers {
            layer.hits = 0;
        }
    }

    /// Takes the hit's number (an attack's resets the note's expressions and drops the
    /// release hit, even when no layer is picked, so its expressions never reach the previous
    /// hit still ringing), then marks the layers a hit plays (`release`: the note-off's),
    /// advancing each one's round robin; returns whether any was picked.
    pub(crate) fn pick(
        &mut self,
        velocity: f32,
        release: bool,
        cc: &[u8; 128],
        rng: &mut XorShift64Star,
    ) -> bool {
        self.hits = self.hits.wrapping_add(1);
        let velocity = if release {
            self.release_hit = self.hits;
            self.last_velocity
        } else {
            self.attack_hit = self.hits;
            self.release_hit = 0;
            self.expressed = EXPRESSIONS.map(|kind| (kind, None));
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
        let tune = params.tune_semitones.get().round();
        let mode = params.mode();
        let hit = if release {
            self.release_hit
        } else {
            self.attack_hit
        };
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
            let gain = layer.rules.velocity_gain(velocity) * decibel::db_to_gain(rules.gain_db);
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
            if release {
                // The note's own values, as its attack has them now.
                for &(kind, value) in &self.expressed {
                    if let Some(value) = value {
                        pool.express_newest(PAD_VOICE_NOTE, kind, value);
                    }
                }
            }
            if layer.filtered {
                let filter = layer.rules.voice_filter(velocity, sample_rate);
                pool.filter_newest(PAD_VOICE_NOTE, filter);
            }
            let mut delay = rules.start_delay_secs.max(0.0);
            if rules.start_delay_random_secs > 0.0 {
                delay += rng.next_f32() * rules.start_delay_random_secs;
            }
            if delay > 0.0 {
                let frames = (delay as f64 * sample_rate).round() as usize;
                pool.delay_newest(PAD_VOICE_NOTE, frames);
            }
            self.sounding = true;
        }
    }

    pub(crate) fn choke(&mut self) {
        for pool in &mut self.pools {
            pool.choke(PAD_VOICE_NOTE);
        }
        self.sounding = false;
    }

    /// A note's own pan, tuning, pressure or brightness, on the hit its note-on just
    /// started and the release hit its note-off started (every layer of them, even two on one sample). They come on top of the pad's own Tune and Pan (applied per pad, outside the
    /// voices); a note's Pan places the voice after its layer's own pan and width (baked into
    /// the sample), as SFZ's `position`.
    pub(crate) fn express(&mut self, kind: resampling::ExpressionKind, value: f64) {
        if let Some(slot) = self.expressed.iter_mut().find(|(k, _)| *k == kind) {
            slot.1 = Some(value);
        }
        let (attack, release) = (self.attack_hit, self.release_hit);
        for pool in &mut self.pools {
            pool.express_where(
                |_, id| {
                    let hit = hit_of(id).0;
                    hit == attack || hit == release
                },
                kind,
                value,
            );
        }
    }

    /// A note-off in Gate and Envelope: every hit enters its Release.
    pub(crate) fn release_all(&mut self) {
        for pool in &mut self.pools {
            pool.note_off(PAD_VOICE_NOTE, true);
        }
    }

    /// Adds every sounding hit into `out_l`/`out_r` (not cleared).
    pub(crate) fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        if !self.sounding {
            return;
        }
        let mut any = false;
        for (pool, sample) in self.pools.iter_mut().zip(&self.samples) {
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
            pool.render_stereo(&left, &right, InterpolationQuality::Cubic, out_l, out_r);
            any |= pool.active_voice_count() > 0;
        }
        self.sounding = any;
    }
}
