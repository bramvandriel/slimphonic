//! An SFZ instrument as Drum Kit pads: one pad per key the kit uses, each
//! region covering that key one layer (`clap_abi::ClapDrumkitLayer`), with
//! the controller modulations evaluated at their starting values. Pure: no
//! file is read, so the rules are tested without a plugin.

use clap_abi::*;
use sfz::{
    FilterType, LfoParam, ModTarget, OffMode, SfzInstrument, SfzRegion, StaticMods, Trigger,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One pad of an imported kit.
pub(crate) struct KitPad {
    pub(crate) key: u8,
    /// Its regions' header label (`group_label`), else a region label with
    /// a letter in it; `None` leaves the sample's name.
    pub(crate) label: Option<String>,
    /// Each layer's sample path (empty: silence) and rules.
    pub(crate) layers: Vec<(String, ClapDrumkitLayer)>,
}

/// What an import would load, and what it leaves out.
#[derive(Default)]
pub(crate) struct KitImport {
    /// In key order.
    pub(crate) pads: Vec<KitPad>,
    /// Regions with no sample, no key, a built-in generator other than
    /// `*silence`, or past a pad's layer limit, and controller ranges past
    /// a layer's four.
    pub(crate) regions_without_sample: usize,
    pub(crate) regions_without_key: usize,
    pub(crate) generator_regions: usize,
    pub(crate) layers_over_limit: usize,
    pub(crate) cc_ranges_over_limit: usize,
    /// Regions whose filter type no biquad builds (`apf_1p`, `comb`, ...),
    /// played without that filter.
    pub(crate) unbuilt_filters: usize,
    /// Opcodes the parser reads that a layer has no place for, with the
    /// regions using each.
    pub(crate) ignored: BTreeMap<&'static str, usize>,
}

/// `instrument`'s pads, each sample path the file `found` for it (`sfz::needs`), else the name
/// joined to `dir` (the `.sfz` file's folder). A region that is disabled or needs a keyswitch
/// other than the starting one plays nowhere.
pub(crate) fn kit_pads(
    instrument: &SfzInstrument,
    dir: &Path,
    found: &BTreeMap<String, PathBuf>,
) -> KitImport {
    let mut import = KitImport::default();
    let mut by_key: BTreeMap<u8, KitPad> = BTreeMap::new();
    for region in instrument.regions.iter().filter(|r| r.plays_at_start()) {
        let path = if region.sample.is_empty() {
            import.regions_without_sample += 1;
            continue;
        } else if region.sample == "*silence" {
            String::new()
        } else if region.sample.starts_with('*') {
            import.generator_regions += 1;
            continue;
        } else {
            let found = found.get(&region.sample).cloned();
            found
                .unwrap_or_else(|| dir.join(&region.sample))
                .display()
                .to_string()
        };
        let (Some(lo), Some(hi)) = (region.lokey.or(region.hikey), region.hikey.or(region.lokey))
        else {
            import.regions_without_key += 1;
            continue;
        };
        for name in ignored(region) {
            *import.ignored.entry(name).or_insert(0) += 1;
        }
        for key in lo.max(0)..=hi.min(127) {
            let key = key as u8;
            let pad = by_key.entry(key).or_insert_with(|| KitPad {
                key,
                label: None,
                layers: Vec::new(),
            });
            if pad.layers.len() >= CLAP_DRUMKIT_MAX_LAYERS as usize {
                import.layers_over_limit += 1;
                continue;
            }
            if cc_ranges(region).count() > CLAP_DRUMKIT_LAYER_CC_RANGES {
                import.cc_ranges_over_limit += 1;
            }
            pad.label = pad.label.take().or_else(|| pad_label(region));
            if region
                .filters
                .iter()
                .any(|f| f.cutoff.is_some() && f.kind == FilterType::Unsupported)
            {
                import.unbuilt_filters += 1;
            }
            pad.layers
                .push((path.clone(), layer_rules(instrument, region, key)));
        }
    }
    import.pads = by_key.into_values().collect();
    import
}

/// What `region` asks for that the kit does not play, by opcode.
fn ignored(region: &SfzRegion) -> impl Iterator<Item = &'static str> {
    let d = SfzRegion::default();
    let moved = |target: ModTarget| region.mods.iter().any(|m| m.target == target);
    let lfo = |i: usize| {
        region.lfos[i] != d.lfos[i] || moved(ModTarget::LfoDepth(i)) || moved(ModTarget::LfoFreq(i))
    };
    // An envelope or numbered LFO moves something only by a depth.
    let by_controller = |of: &dyn Fn(ModTarget) -> bool| {
        let deep = |m: &sfz::Modulation| m.amount.is_some_and(|a| a != 0.0) && of(m.target);
        region.mods.iter().any(deep)
    };
    let eg = |i: usize| {
        let eg = region.mod_egs[i];
        eg.depth != 0.0 || eg.vel2depth != 0.0 || by_controller(&|t| t == ModTarget::EgDepth(i))
    };
    let lfo_depth = |p| matches!(p, LfoParam::Depth(_) | LfoParam::Rate(_));
    let numbered_lfo = region
        .lfo_n
        .iter()
        .any(|l| l.depths.iter().any(|d| d.1 != 0.0))
        || by_controller(&|t| matches!(t, ModTarget::Lfo(_, p) if lfo_depth(p)));
    [
        ("amp_random", region.amp_random != d.amp_random),
        ("pitch_random", region.pitch_random != d.pitch_random),
        ("xfin/xfout", region.fades.iter().any(sfz::SfzFade::moves)),
        ("pitcheg", eg(0)),
        ("fileg", eg(1)),
        ("lfoN", numbered_lfo),
        ("on_loccN", !region.on_cc.is_empty()),
        ("sw_down", region.sw_down.is_some()),
        ("sw_previous", region.sw_previous.is_some()),
        ("amplfo", lfo(0)),
        ("pitchlfo", lfo(1)),
        ("fillfo", lfo(2)),
        ("rt_decay", region.rt_decay != d.rt_decay),
        ("sustain_sw", region.sustain_sw != d.sustain_sw),
        ("sustain_cc", region.sustain_cc != d.sustain_cc),
        ("sustain_lo", region.sustain_lo != d.sustain_lo),
        ("sostenuto_sw", region.sostenuto_sw != d.sostenuto_sw),
        ("amp_veltrack_onccN", moved(ModTarget::Veltrack)),
        ("trigger=first", region.trigger == Trigger::First),
        ("trigger=legato", region.trigger == Trigger::Legato),
    ]
    .into_iter()
    .filter_map(|(name, used)| used.then_some(name))
}

/// `region`'s controller ranges a layer can name, in its whole steps.
fn cc_ranges(region: &SfzRegion) -> impl Iterator<Item = ClapDrumkitCcRange> + '_ {
    region.cc_ranges.iter().filter_map(|r| {
        Some(ClapDrumkitCcRange {
            cc: u8::try_from(r.cc).ok()?,
            lo: r.lo.round() as u8,
            hi: r.hi.round() as u8,
            _reserved: 0,
        })
    })
}

/// Whether the layer plays at the note's release.
fn on_release(trigger: Trigger) -> bool {
    matches!(trigger, Trigger::Release | Trigger::ReleaseKey)
}

/// A region's name for its pad: the header's label, else its own when it
/// is a word (DrumGizmo numbers its velocity layers).
fn pad_label(region: &SfzRegion) -> Option<String> {
    let wordy = |l: &&String| l.chars().any(char::is_alphabetic);
    region
        .group_label
        .as_ref()
        .filter(wordy)
        .or(region.region_label.as_ref().filter(wordy))
        .cloned()
}

/// An SFZ envelope shape as the envelope crate's tension. Both bend a stage
/// by a power: ARIA and sfizz use `x^(1 + s)` for a positive shape `s` and
/// `1 - (1 - x)^(1 - s)` for a negative one, the crate `t^k` and
/// `1 - (1 - t)^k` with `k = 2^(3 |tension|)`, so `k = 1 + |s|`. Shapes
/// past about ±21 bend no further (`envelope::MAX_TENSION`).
fn tension_for_shape(shape: f32) -> f32 {
    let tension = (1.0 + shape.abs()).log2() / 3.0;
    (tension * shape.signum()).clamp(-resampling::MAX_TENSION, resampling::MAX_TENSION)
}

/// The filter types a layer builds, with their `ClapDrumkitFilter::kind`; any other type plays
/// without the filter.
const FILTER_KINDS: [(FilterType, u32); 13] = [
    (FilterType::LowPass1, CLAP_DRUMKIT_FILTER_LP1),
    (FilterType::HighPass1, CLAP_DRUMKIT_FILTER_HP1),
    (FilterType::LowPass2, CLAP_DRUMKIT_FILTER_LP2),
    (FilterType::HighPass2, CLAP_DRUMKIT_FILTER_HP2),
    (FilterType::BandPass2, CLAP_DRUMKIT_FILTER_BP2),
    (FilterType::BandReject2, CLAP_DRUMKIT_FILTER_BR2),
    (FilterType::LowPass4, CLAP_DRUMKIT_FILTER_LP4),
    (FilterType::HighPass4, CLAP_DRUMKIT_FILTER_HP4),
    (FilterType::LowPass6, CLAP_DRUMKIT_FILTER_LP6),
    (FilterType::HighPass6, CLAP_DRUMKIT_FILTER_HP6),
    (FilterType::Peaking, CLAP_DRUMKIT_FILTER_PEAK),
    (FilterType::LowShelf, CLAP_DRUMKIT_FILTER_LOW_SHELF),
    (FilterType::HighShelf, CLAP_DRUMKIT_FILTER_HIGH_SHELF),
];

/// The SFZ shape [`tension_for_shape`] maps to `tension`.
fn shape_for_tension(tension: f32) -> f32 {
    ((3.0 * tension.abs()).exp2() - 1.0) * tension.signum()
}

/// `region`'s filter `index` played on `key`: its cutoff moved by the key
/// tracking and the controllers' starting values, none without a cutoff.
fn filter_of(region: &SfzRegion, mods: &StaticMods, index: usize, key: u8) -> ClapDrumkitFilter {
    let f = &region.filters[index];
    let Some(cutoff) = f.cutoff else {
        return ClapDrumkitFilter::default();
    };
    let kind = FILTER_KINDS
        .iter()
        .find(|(t, _)| *t == f.kind)
        .map_or(CLAP_DRUMKIT_FILTER_NONE, |(_, k)| *k);
    let cents = f.keytrack * (key as i32 - f.keycenter) as f32 + mods.cutoff_cents[index];
    ClapDrumkitFilter {
        kind,
        cutoff_hz: cutoff * 2f32.powf(cents / 1200.0),
        resonance_db: f.resonance + mods.resonance_db[index],
        gain_db: f.gain,
        veltrack_cents: f.veltrack,
    }
}

/// `region`'s EQ band `index`, its controllers at their starting values.
fn eq_of(region: &SfzRegion, mods: &StaticMods, index: usize) -> ClapDrumkitEq {
    let e = &region.eq[index];
    ClapDrumkitEq {
        freq_hz: e.freq + mods.eq_freq_hz[index],
        bw_octaves: (e.bw + mods.eq_bw[index]).max(0.01),
        gain_db: e.gain + mods.eq_gain_db[index],
        vel2gain_db: e.vel2gain,
        vel2freq_hz: e.vel2freq,
    }
}

/// SFZ's `off_mode=fast`: sfizz fades over about 6 ms.
const FAST_OFF_SECS: f32 = 0.006;

/// How a region's `off_by` silences it, as `ClapDrumkitLayer::off_fade_secs`.
fn off_fade_secs(region: &SfzRegion) -> f32 {
    match region.off_mode {
        OffMode::Fast => FAST_OFF_SECS,
        OffMode::Normal => -1.0,
        OffMode::Time => region.off_time,
    }
}

/// The `off_mode` and `off_time` [`off_fade_secs`] reads `secs` from.
fn off_mode_of(secs: f32) -> (OffMode, f32) {
    match secs {
        s if s < 0.0 => (OffMode::Normal, SfzRegion::default().off_time),
        s if s == FAST_OFF_SECS => (OffMode::Fast, SfzRegion::default().off_time),
        s => (OffMode::Time, s),
    }
}

/// A frame count as the layer holds it (`u32::MAX` is an `end` that means the sample's end).
fn to_frames(v: f64) -> u32 {
    v.round().clamp(0.0, (u32::MAX - 1) as f64) as u32
}

/// `region`'s rules played on `key`.
fn layer_rules(instrument: &SfzInstrument, region: &SfzRegion, key: u8) -> ClapDrumkitLayer {
    let mods = instrument.static_mods(region);
    let mut cc = [ClapDrumkitCcRange::default(); CLAP_DRUMKIT_LAYER_CC_RANGES];
    for (slot, range) in cc.iter_mut().zip(cc_ranges(region)) {
        *slot = range;
    }
    let ampeg = instrument.envelope(region);
    let shapes = ampeg.and_then(|e| e.shapes);
    let envelope = match ampeg {
        Some(e) => {
            let sustain = e.sustain / 100.0;
            let tension = shapes.map_or(0.0, |s| tension_for_shape(s[1]));
            let decay = resampling::sfz_decay_to_stage_secs(e.decay, sustain, tension);
            [e.attack, e.hold, decay, sustain, e.release]
        }
        None => ClapDrumkitLayer::default().envelope,
    };
    ClapDrumkitLayer {
        lovel: region.lovel,
        hivel: region.hivel,
        trigger_release: on_release(region.trigger) as u8,
        cc_count: cc_ranges(region).count().min(CLAP_DRUMKIT_LAYER_CC_RANGES) as u8,
        cc,
        seq_length: region.seq_length,
        seq_position: region.seq_position,
        lorand: region.lorand,
        hirand: region.hirand,
        gain_db: region.gain_db() + mods.volume_db + sfz::amplitude_to_db(mods.amplitude),
        pan: ((region.pan + mods.pan) / 100.0).clamp(-1.0, 1.0),
        width: ((region.width + mods.width) / 100.0).clamp(-1.0, 1.0),
        tune_cents: region.cents_for_key(key as i32) + mods.tune_cents,
        velocity_gain: std::array::from_fn(|v| region.velocity_gain(v as u8)),
        offset: to_frames(region.offset as f64 + mods.offset as f64),
        offset_random: to_frames(region.offset_random as f64),
        end: region.end.map_or(u32::MAX, |e| to_frames(e as f64)),
        group: region.group,
        off_by: region.off_by,
        off_fade_secs: off_fade_secs(region),
        envelope,
        polyphony: region.note_polyphony.unwrap_or(0),
        region_polyphony: region.polyphony.unwrap_or(0),
        filters: [0, 1].map(|i| filter_of(region, &mods, i, key)),
        eq: [0, 1, 2].map(|i| eq_of(region, &mods, i)),
        envelope_shaped: shapes.is_some() as u32,
        envelope_tensions: shapes.map_or([0.0; 3], |s| s.map(tension_for_shape)),
        start_delay_secs: (region.delay + mods.delay).max(0.0),
        start_delay_random_secs: region.delay_random,
        envelope_delay_secs: instrument.envelope(region).map_or(0.0, |e| e.delay),
        ..ClapDrumkitLayer::default()
    }
}

/// The pads of a running kit as an SFZ instrument, the inverse of [`kit_pads`]: one region per
/// layer on its pad's key, each `sample` the layer's path as given (`*silence` for a silent
/// layer), the pad's name on every region as its `group_label`. [`kit_pads`] of the written
/// text gives the same pads back, but for floats that pass through a percent or a curve
/// (the decay and the envelope shapes). Lost: a layer's envelope delay and shapes while its
/// envelope is the pad's (`envelope[0] < 0`), a filter of kind none with values, and
/// controller defaults, which the plugin cannot report.
pub(crate) fn kit_instrument(pads: &[KitPad]) -> SfzInstrument {
    let regions = pads
        .iter()
        .flat_map(|pad| {
            pad.layers
                .iter()
                .map(|(path, layer)| layer_region(pad, path, layer))
        })
        .collect();
    SfzInstrument {
        regions,
        ..SfzInstrument::default()
    }
}

/// The region [`layer_rules`] turns back into `layer` on `pad`'s key.
fn layer_region(pad: &KitPad, path: &str, layer: &ClapDrumkitLayer) -> SfzRegion {
    let key = i32::from(pad.key);
    let defaults = SfzRegion::default();
    let (off_mode, off_time) = off_mode_of(layer.off_fade_secs);
    // The default squared curve needs no 128 points; a layer that plays at the note's own
    // velocity (a negative first entry, what `load_pad` loads) is SFZ's linear curve.
    let squared: [f32; 128] = std::array::from_fn(|v| defaults.velocity_gain(v as u8));
    let amp_velcurve = if layer.velocity_gain == squared {
        Vec::new()
    } else if layer.velocity_gain[0] < 0.0 {
        vec![(0, 0.0), (127, 1.0)]
    } else {
        (0..=127u8).zip(layer.velocity_gain).collect()
    };
    let own_envelope = layer.envelope[0] >= 0.0;
    let [attack, hold, decay_stage, sustain, release] = layer.envelope;
    let shaped = own_envelope && layer.envelope_shaped != 0;
    let decay_tension = if shaped {
        layer.envelope_tensions[1]
    } else {
        0.0
    };
    let mut ampeg = [None; 6];
    if own_envelope {
        ampeg = [
            layer.envelope_delay_secs,
            attack,
            hold,
            resampling::stage_secs_to_sfz_decay(decay_stage, sustain, decay_tension),
            sustain * 100.0,
            release,
        ]
        .map(Some);
    }
    let mut filters = defaults.filters;
    for (filter, back) in filters.iter_mut().zip(&layer.filters) {
        if let Some((kind, _)) = FILTER_KINDS.iter().find(|(_, k)| *k == back.kind) {
            *filter = sfz::SfzFilter {
                kind: *kind,
                cutoff: Some(back.cutoff_hz),
                resonance: back.resonance_db,
                gain: back.gain_db,
                veltrack: back.veltrack_cents,
                ..*filter
            };
        }
    }
    let mut eq = defaults.eq;
    for (band, back) in eq.iter_mut().zip(&layer.eq) {
        *band = sfz::SfzEq {
            freq: back.freq_hz,
            bw: back.bw_octaves,
            gain: back.gain_db,
            vel2gain: back.vel2gain_db,
            vel2freq: back.vel2freq_hz,
        };
    }
    SfzRegion {
        sample: if path.is_empty() {
            "*silence".to_string()
        } else {
            path.to_string()
        },
        lokey: Some(key),
        hikey: Some(key),
        // The layer's tune is already for this key.
        pitch_keycenter: Some(key),
        lovel: layer.lovel,
        hivel: layer.hivel,
        lorand: layer.lorand,
        hirand: layer.hirand,
        seq_length: layer.seq_length,
        seq_position: layer.seq_position,
        trigger: if layer.trigger_release != 0 {
            Trigger::Release
        } else {
            Trigger::Attack
        },
        cc_ranges: layer.cc[..usize::from(layer.cc_count).min(layer.cc.len())]
            .iter()
            .map(|r| sfz::CcRange {
                cc: r.cc.into(),
                lo: r.lo.into(),
                hi: r.hi.into(),
            })
            .collect(),
        group: layer.group,
        off_by: layer.off_by,
        off_mode,
        off_time,
        note_polyphony: (layer.polyphony != 0).then_some(layer.polyphony),
        polyphony: (layer.region_polyphony != 0).then_some(layer.region_polyphony),
        tune: layer.tune_cents,
        volume_db: layer.gain_db,
        pan: layer.pan * 100.0,
        width: layer.width * 100.0,
        amp_velcurve,
        delay: layer.start_delay_secs,
        delay_random: layer.start_delay_random_secs,
        offset: u64::from(layer.offset),
        offset_random: u64::from(layer.offset_random),
        end: (layer.end != u32::MAX).then_some(u64::from(layer.end)),
        group_label: pad.label.clone(),
        ampeg,
        ampeg_shape: if shaped {
            layer.envelope_tensions.map(|t| Some(shape_for_tension(t)))
        } else {
            [None; 3]
        },
        filters,
        eq,
        ..defaults
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(text: &str) -> KitImport {
        kit_pads(
            &sfz::parse(text).unwrap(),
            Path::new("/kit"),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn one_pad_per_key_and_one_layer_per_region() {
        let kit = import(
            "<group> group_label=Snare key=38
             <region> sample=s1.wav hivel=63 seq_length=2 seq_position=1
             <region> sample=s2.wav hivel=63 seq_length=2 seq_position=2
             <region> sample=s3.wav lovel=64
             <group> group_label=Kick
             <region> sample=k.wav key=36",
        );
        let keys: Vec<u8> = kit.pads.iter().map(|p| p.key).collect();
        assert_eq!(keys, [36, 38]);
        assert_eq!(kit.pads[1].label.as_deref(), Some("Snare"));
        assert_eq!(kit.pads[1].layers.len(), 3);
        let (path, rules) = &kit.pads[1].layers[1];
        assert_eq!(
            std::path::Path::new(path),
            std::path::Path::new("/kit/s2.wav")
        );
        assert_eq!(
            (rules.hivel, rules.seq_length, rules.seq_position),
            (63, 2, 2)
        );
        assert_eq!(kit.pads[1].layers[2].1.lovel, 64);
    }

    #[test]
    fn a_key_range_spreads_over_its_keys_with_their_pitch() {
        let kit = import("<region> sample=tom.wav lokey=45 hikey=47 pitch_keycenter=45");
        assert_eq!(kit.pads.len(), 3);
        assert_eq!(kit.pads[2].layers[0].1.tune_cents, 200.0);
    }

    #[test]
    fn silence_generators_and_skipped_regions() {
        let kit = import(
            "<region> sample=*silence key=44 group=1
             <region> sample=*sine key=45
             <region> sample=a.wav
             <region> key=46
             <region> sample=b.wav key=47 end=-1
             <region> sample=c.wav key=48 sw_last=24 sw_default=25",
        );
        assert_eq!(kit.pads.len(), 1);
        assert_eq!(kit.pads[0].layers[0].0, "", "a silent layer");
        assert_eq!(kit.pads[0].layers[0].1.group, 1);
        assert_eq!(
            (
                kit.generator_regions,
                kit.regions_without_key,
                kit.regions_without_sample
            ),
            (1, 1, 1)
        );
    }

    #[test]
    fn the_rules_carry_every_opcode_the_pad_plays() {
        let kit = import(
            "<control> set_cc30=0
             <region> sample=a.wav key=42 locc4=0 hicc4=20 trigger=release lorand=0.5
               volume=-6 amplitude_cc30=100 pan=50 width=0 tune=10 offset=10 offset_random=5
               end=1000 group=2 off_by=3 off_mode=normal ampeg_release=0.2 note_polyphony=1 polyphony=3
               amp_veltrack=0 delay=0.01 delay_random=0.002 ampeg_delay=0.003",
        );
        let rules = &kit.pads[0].layers[0].1;
        assert_eq!(rules.cc_count, 1);
        assert_eq!((rules.cc[0].cc, rules.cc[0].lo, rules.cc[0].hi), (4, 0, 20));
        assert_eq!((rules.trigger_release, rules.lorand), (1, 0.5));
        assert!(
            rules.gain_db < -100.0,
            "a mic fader at 0: {}",
            rules.gain_db
        );
        assert_eq!((rules.pan, rules.width, rules.tune_cents), (0.5, 0.0, 10.0));
        assert_eq!(
            (rules.offset, rules.offset_random, rules.end),
            (10, 5, 1000)
        );
        assert_eq!(
            (rules.group, rules.off_by, rules.off_fade_secs),
            (2, 3, -1.0)
        );
        assert_eq!((rules.envelope[0], rules.envelope[4]), (0.0, 0.2));
        assert_eq!((rules.polyphony, rules.region_polyphony), (1, 3));
        assert_eq!(
            (
                rules.start_delay_secs,
                rules.start_delay_random_secs,
                rules.envelope_delay_secs
            ),
            (0.01, 0.002, 0.003)
        );
        assert_eq!(rules.velocity_gain[1], 1.0, "amp_veltrack=0");
    }

    #[test]
    fn sfz_shapes_map_onto_the_same_power_curve() {
        for shape in [-10.3616f32, -3.0, 0.0, 2.5, 7.0] {
            let tension = tension_for_shape(shape);
            for i in 1..10 {
                let x = i as f32 / 10.0;
                let aria = if shape >= 0.0 {
                    x.powf(1.0 + shape)
                } else {
                    1.0 - (1.0 - x).powf(1.0 - shape)
                };
                let ours = resampling::envelope_curve(x, tension);
                assert!((aria - ours).abs() < 1e-4, "{shape} {x}: {aria} {ours}");
            }
        }
        let kit = import("<region> sample=a.wav key=36 ampeg_decay=0.3 ampeg_release_shape=2");
        let rules = &kit.pads[0].layers[0].1;
        assert_eq!(rules.envelope_shaped, 1);
        assert_eq!(rules.envelope_tensions[0], 0.0);
        assert!((rules.envelope_tensions[2] - 3f32.log2() / 3.0).abs() < 1e-6);
    }

    #[test]
    fn an_imported_sfz_decay_keeps_its_time_to_sustain() {
        // Sustain 50 %: ln(2) / 9 of the 0.9 s to the floor, 69.3 ms.
        let kit = import("<region> sample=a.wav key=36 ampeg_decay=0.9 ampeg_sustain=50");
        let rules = &kit.pads[0].layers[0].1;
        assert!((rules.envelope[2] - 0.9 * 2f32.ln() / 9.0).abs() < 1e-5);
        assert_eq!(rules.envelope[3], 0.5);
        let kit = import("<region> sample=a.wav key=36 ampeg_decay=0.9 ampeg_sustain=0");
        assert_eq!(kit.pads[0].layers[0].1.envelope[2], 0.9);
    }

    #[test]
    fn filters_follow_the_key_and_the_controllers_and_eq_bands_carry_over() {
        let kit = import(
            "<control> set_cc20=127
             <region> sample=a.wav lokey=48 hikey=60 fil_type=lpf_4p cutoff=1000 fil_keytrack=100
               fil_keycenter=48 cutoff_cc20=1200 resonance=6 eq2_gain=-3 eq2_freq=800
             <region> sample=b.wav key=40 fil_type=comb cutoff=300",
        );
        let at = |key: u8| {
            let pad = kit.pads.iter().find(|p| p.key == key).unwrap();
            pad.layers[0].1
        };
        let low = at(48);
        assert_eq!(low.filters[0].kind, CLAP_DRUMKIT_FILTER_LP4);
        assert!(
            (low.filters[0].cutoff_hz - 2_000.0).abs() < 0.5,
            "an octave up by CC"
        );
        assert!(
            (at(60).filters[0].cutoff_hz - 4_000.0).abs() < 1.0,
            "and one by the key"
        );
        assert_eq!(low.filters[0].resonance_db, 6.0);
        assert_eq!(low.filters[1].kind, CLAP_DRUMKIT_FILTER_NONE);
        assert_eq!((low.eq[1].freq_hz, low.eq[1].gain_db), (800.0, -3.0));
        assert_eq!(low.eq[0].gain_db, 0.0, "an untouched band stays off");
        assert_eq!(at(40).filters[0].kind, CLAP_DRUMKIT_FILTER_NONE);
        assert_eq!(kit.unbuilt_filters, 1);
    }

    #[test]
    fn what_the_kit_does_not_play_is_named_with_its_regions() {
        let kit = import(
            "<group> key=36 rt_decay=3 amp_veltrack_oncc1=5 loop_mode=loop_continuous bend_up=1
             <region> sample=a.wav trigger=first on_locc64=1 sw_down=20 sw_previous=21
             <region> sample=b.wav trigger=legato amplfo_freq=5 pitchlfo_depth_oncc1=3 fillfo_freq=1
             <region> sample=c.wav sustain_sw=off sustain_cc=80 sustain_lo=9 sostenuto_sw=off",
        );
        let named: Vec<_> = kit.ignored.into_iter().collect();
        assert_eq!(
            named,
            [
                ("amp_veltrack_onccN", 3),
                ("amplfo", 1),
                ("fillfo", 1),
                ("on_loccN", 1),
                ("pitchlfo", 1),
                ("rt_decay", 3),
                ("sostenuto_sw", 1),
                ("sustain_cc", 1),
                ("sustain_lo", 1),
                ("sustain_sw", 1),
                ("sw_down", 1),
                ("sw_previous", 1),
                ("trigger=first", 1),
                ("trigger=legato", 1),
            ]
        );
    }

    #[test]
    fn a_key_switch_range_plays_only_with_its_key_held_at_start() {
        let kit = import(
            "<global> sw_default=24 key=36
             <region> sample=a.wav sw_lolast=23 sw_hilast=25
             <region> sample=b.wav sw_lolast=26 sw_hilast=27",
        );
        assert_eq!(kit.pads[0].layers.len(), 1);
    }

    #[test]
    fn a_layer_without_an_envelope_keeps_the_pads() {
        let kit = import("<region> sample=a.wav key=36");
        let rules = &kit.pads[0].layers[0].1;
        assert!(rules.envelope[0] < 0.0);
        assert_eq!(rules.off_fade_secs, FAST_OFF_SECS);
        assert!((rules.velocity_gain[64] - (64.0f32 / 127.0).powi(2)).abs() < 1e-6);
    }

    /// A layer with every field off its default, on values that survive the SFZ text exactly.
    fn busy_layer(seed: f32) -> ClapDrumkitLayer {
        let mut cc = [ClapDrumkitCcRange::default(); CLAP_DRUMKIT_LAYER_CC_RANGES];
        for (i, slot) in cc.iter_mut().enumerate() {
            *slot = ClapDrumkitCcRange {
                cc: 20 + i as u8,
                lo: 10,
                hi: 100 + i as u8,
                _reserved: 0,
            };
        }
        ClapDrumkitLayer {
            lovel: 20,
            hivel: 110,
            trigger_release: 1,
            cc_count: 4,
            cc,
            seq_length: 4,
            seq_position: 3,
            lorand: 0.25,
            hirand: 0.75,
            gain_db: -6.5 + seed,
            pan: -0.25,
            width: 0.5,
            tune_cents: 37.5,
            velocity_gain: std::array::from_fn(|v| (v as f32 / 127.0).sqrt() * 0.5 + seed / 100.0),
            offset: 100,
            offset_random: 50,
            end: 9_000,
            group: 7,
            off_by: 8,
            off_fade_secs: 0.25,
            envelope: [0.01, 0.02, 0.3, 0.0, 0.4],
            polyphony: 2,
            start_delay_secs: 0.125,
            start_delay_random_secs: 0.0625,
            envelope_delay_secs: 0.03125,
            region_polyphony: 5,
            envelope_shaped: 1,
            envelope_tensions: [1.0 / 3.0, 2.0 / 3.0, -1.0 / 3.0],
            filters: [
                ClapDrumkitFilter {
                    kind: CLAP_DRUMKIT_FILTER_LP4,
                    cutoff_hz: 1_200.0,
                    resonance_db: 3.0,
                    gain_db: 1.5,
                    veltrack_cents: 600.0,
                },
                ClapDrumkitFilter {
                    kind: CLAP_DRUMKIT_FILTER_PEAK,
                    cutoff_hz: 300.0,
                    resonance_db: 1.0,
                    gain_db: -2.0,
                    veltrack_cents: -100.0,
                },
            ],
            eq: [1, 2, 3].map(|i| ClapDrumkitEq {
                freq_hz: 100.0 * i as f32,
                bw_octaves: 0.5 * i as f32,
                gain_db: i as f32,
                vel2gain_db: -(i as f32),
                vel2freq_hz: 10.0 * i as f32,
            }),
            ..ClapDrumkitLayer::default()
        }
    }

    #[test]
    fn a_kit_written_as_sfz_text_imports_as_the_same_pads() {
        let pad = |key, label: Option<&str>, layers: Vec<(&str, ClapDrumkitLayer)>| KitPad {
            key,
            label: label.map(String::from),
            layers: layers
                .into_iter()
                .map(|(p, l)| (p.to_string(), l))
                .collect(),
        };
        let pads = vec![
            pad(
                38,
                Some("Snare"),
                vec![
                    ("/kit/Snare hit.wav", busy_layer(0.0)),
                    ("", busy_layer(1.0)),
                    (
                        "/kit/rim.wav",
                        ClapDrumkitLayer {
                            trigger_release: 0,
                            lovel: 0,
                            ..busy_layer(3.0)
                        },
                    ),
                ],
            ),
            pad(43, None, vec![("/kit/tom.wav", busy_layer(2.0))]),
        ];
        let text = sfz::write(&kit_instrument(&pads));
        let back = import(&text).pads;
        assert_eq!(back.len(), 2);
        for (a, b) in back.iter().zip(&pads) {
            assert_eq!((a.key, &a.label, &a.layers), (b.key, &b.label, &b.layers));
        }
    }

    #[test]
    fn a_layer_at_the_notes_own_velocity_exports_as_the_linear_curve() {
        let pad = KitPad {
            key: 36,
            label: None,
            layers: vec![("/kit/a.wav".to_string(), ClapDrumkitLayer::default())],
        };
        let text = sfz::write(&kit_instrument(&[pad]));
        let back = import(&text).pads;
        let gain = back[0].layers[0].1.velocity_gain;
        for (v, g) in gain.iter().enumerate() {
            assert!((g - v as f32 / 127.0).abs() < 1e-6, "{v}: {g}");
        }
    }

    #[test]
    fn an_envelope_with_a_sustain_and_a_bent_decay_comes_back_within_rounding() {
        let layer = ClapDrumkitLayer {
            envelope: [0.01, 0.0, 0.2, 0.37, 0.5],
            envelope_shaped: 1,
            envelope_tensions: [0.1, -0.2, 0.3],
            ..ClapDrumkitLayer::default()
        };
        let pad = KitPad {
            key: 36,
            label: None,
            layers: vec![("/kit/a.wav".to_string(), layer)],
        };
        let text = sfz::write(&kit_instrument(&[pad]));
        let back = import(&text).pads;
        let got = &back[0].layers[0].1;
        for (a, b) in got.envelope.iter().zip(layer.envelope) {
            assert!(
                (a - b).abs() < 1e-5,
                "{:?} {:?}",
                got.envelope,
                layer.envelope
            );
        }
        for (a, b) in got.envelope_tensions.iter().zip(layer.envelope_tensions) {
            assert!((a - b).abs() < 1e-5, "{:?}", got.envelope_tensions);
        }
    }
}
