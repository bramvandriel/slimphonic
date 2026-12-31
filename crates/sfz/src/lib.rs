//! An SFZ (<https://sfzformat.com/>) parser: the header hierarchy
//! (`<control>`, `<global>`, `<master>`, `<group>`, `<region>`, each level
//! inheriting the ones above it and a region's own opcodes winning),
//! `#include` and `#define`, and the opcodes a sample player needs to pick
//! and shape a sample per hit: key and velocity ranges, round robin
//! (`seq_length`/`seq_position`), random layers (`lorand`/`hirand`),
//! controller ranges (`loccN`/`hiccN` with `set_ccN` defaults), key
//! switches, triggers, pedals, exclusive groups (`group`/`off_by`), loops,
//! bend, LFOs, pitch, gain, pan, the velocity curve, start offset and end.
//! Every other opcode is counted in [`SfzInstrument::unsupported`], so a
//! caller can say what a file asks for that it does not play. `parse` does
//! no file I/O; `parse_file` resolves includes first, [`needs`] says which
//! files an instrument takes, and [`regions`] makes the engine's regions.

use opcodes::canonicalize;
use region_engine::{MAX_REGIONS, MAX_REGIONS_PER_KEY};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use region_engine::Trigger;

/// Controller numbers end below this.
const CONTROLLERS: u32 = region_engine::CONTROLLERS as u32;

/// A `<region>` resolved against every header above it.
#[derive(Debug, Clone, PartialEq)]
pub struct SfzRegion {
    /// The sample path with `default_path` prepended and `\` turned into
    /// `/`, relative to the `.sfz` file's directory; empty when the region
    /// names none. A built-in generator keeps its `*` name (`*silence`).
    pub sample: String,
    /// The key range after `note_offset`/`octave_offset`; `None` when the
    /// region names no key at all (SFZ's default is every key).
    pub lokey: Option<i32>,
    pub hikey: Option<i32>,
    pub pitch_keycenter: Option<i32>,
    /// Inclusive, `0..=127`.
    pub lovel: u8,
    pub hivel: u8,
    /// A hit plays this region when the hit's random number in `0..1` is
    /// in `lorand..hirand` (`hirand` 1 included).
    pub lorand: f32,
    pub hirand: f32,
    /// Round robin: of every `seq_length` hits the region's other
    /// conditions allow, it plays the `seq_position`th (both from 1).
    pub seq_length: u32,
    pub seq_position: u32,
    pub trigger: Trigger,
    /// Every controller range the region needs, inclusive.
    pub cc_ranges: Vec<CcRange>,
    /// The exclusive group this region belongs to (0: none) and the group
    /// whose hits silence it (0: none).
    pub group: u32,
    pub off_by: u32,
    /// How an `off_by` silences the region: `Fast` at once, `Normal`
    /// through its envelope's release, `Time` over `off_time` seconds.
    pub off_mode: OffMode,
    pub off_time: f32,
    /// The keyswitch the region needs (`sw_last`) and the one held from
    /// the start (`sw_default`).
    pub sw_last: Option<i32>,
    pub sw_default: Option<i32>,
    /// The range form of `sw_last`, the key switches' own range, the key to
    /// hold, the note to come after, `sw_vel=previous` and the switch's name.
    pub sw_lolast: Option<i32>,
    pub sw_hilast: Option<i32>,
    pub sw_lokey: Option<i32>,
    pub sw_hikey: Option<i32>,
    pub sw_down: Option<i32>,
    pub sw_previous: Option<i32>,
    pub sw_vel_previous: bool,
    pub sw_label: Option<String>,
    /// `on_loccN`, `on_hiccN`: a controller entering one starts the region.
    pub on_cc: Vec<CcRange>,
    /// `lobend`, `hibend` (-8192..8191), `lochanaft`, `hichanaft` and `lopolyaft`,
    /// `hipolyaft`.
    pub lobend: Option<f32>,
    pub hibend: Option<f32>,
    pub lochanaft: Option<f32>,
    pub hichanaft: Option<f32>,
    pub lopolyaft: Option<f32>,
    pub hipolyaft: Option<f32>,
    pub loprog: u8,
    pub hiprog: u8,
    /// `sustain_sw`, `sustain_cc`, `sustain_lo` (0..127), `sostenuto_sw`.
    pub sustain_sw: bool,
    pub sustain_cc: u16,
    pub sustain_lo: f32,
    pub sostenuto_sw: bool,
    pub note_selfmask: bool,
    /// The shape of an `off_time` fade.
    pub off_shape: Option<f32>,
    pub ampeg_dynamic: bool,
    /// dB per second a key was held, off its release region.
    pub rt_decay: f32,
    /// `None` leaves it to the sound file's own loop points.
    pub loop_mode: Option<LoopMode>,
    /// Frames, the end included; `None` is the sound file's.
    pub loop_start: Option<u64>,
    pub loop_end: Option<u64>,
    /// Seconds.
    pub loop_crossfade: f32,
    /// Cents at the ends of the bend wheel, and `bend_smooth`.
    pub bend_up: f32,
    pub bend_down: f32,
    pub bend_smooth: f32,
    /// `amplfo_*` (dB), `pitchlfo_*` (cents) and `fillfo_*` (cents).
    pub lfos: [SfzLfo; 3],
    /// How many hits of this region's key may sound at once
    /// (`note_polyphony`).
    pub note_polyphony: Option<u32>,
    /// How many hits of this region (of its `group`, set on one) may sound
    /// at once (`polyphony`).
    pub polyphony: Option<u32>,
    /// `tune` in cents and `transpose` in semitones.
    pub tune: f32,
    pub transpose: f32,
    /// Cents per key away from `pitch_keycenter`.
    pub pitch_keytrack: f32,
    /// `volume` in dB.
    pub volume_db: f32,
    /// `amplitude` in percent.
    pub amplitude: f32,
    /// `-100..=100`.
    pub pan: f32,
    /// Stereo width in percent: 100 as recorded, 0 mono, -100 swapped.
    pub width: f32,
    /// Where a stereo sound stands, `-100..=100`.
    pub position: f32,
    /// Percent, `-100..=100`.
    pub amp_veltrack: f32,
    /// `amp_velcurve_N` points, `(velocity, gain 0..1)`, sorted.
    pub amp_velcurve: Vec<(u8, f32)>,
    /// Seconds before the region starts at all (`delay`), plus up to
    /// `delay_random` more.
    pub delay: f32,
    pub delay_random: f32,
    /// Start and end in sample frames; `end` is the last frame played.
    pub offset: u64,
    pub offset_random: u64,
    pub end: Option<u64>,
    /// `end=-1` (or any negative end): the region never plays.
    pub disabled: bool,
    /// `region_label`, and the nearest of `group_label`, `master_label`
    /// and `global_label`.
    pub region_label: Option<String>,
    pub group_label: Option<String>,
    /// `global_volume`, `master_volume`, `group_volume` (dB, added to
    /// `volume`) and the same levels' `*_amplitude` (percent, multiplied).
    pub header_volume_db: [f32; 3],
    pub header_amplitude: [f32; 3],
    /// The amplitude envelope's `ampeg_*` opcodes in SFZ units (seconds;
    /// sustain in percent), `None` where the file gives none.
    pub ampeg: [Option<f32>; 6],
    /// `ampeg_vel2*`: what velocity 127 adds to each stage, in the same units.
    pub ampeg_vel2: [f32; 6],
    /// The two filters (`fil_*`, `cutoff`, `resonance`; `fil2_*`,
    /// `cutoff2`, `resonance2`) and the three EQ bands (`eq1_*`..`eq3_*`).
    pub filters: [SfzFilter; 2],
    pub eq: [SfzEq; 3],
    /// `ampeg_attack_shape`, `ampeg_decay_shape`, `ampeg_release_shape`.
    pub ampeg_shape: [Option<f32>; 3],
    /// The modulations (`amplitude_onccN`, `pitch_onccN` and the rest), one
    /// per target and source. [`SfzInstrument::static_mods`] evaluates them
    /// at the controllers' starting values.
    pub mods: Vec<Modulation>,
    /// `amp_random` (dB) and `pitch_random` (cents): the most a voice draws.
    pub amp_random: f32,
    pub pitch_random: f32,
    /// `xfin_*` and `xfout_*`, and whether `xf_cccurve`, `xf_velcurve` and
    /// `xf_keycurve` ask for gain (linear) instead of power.
    pub fades: Vec<SfzFade>,
    pub fade_gain: [bool; 3],
    /// `pitcheg_*` and `fileg_*`.
    pub mod_egs: [SfzEg; 2],
    /// `lfoN_*`, in the order first named.
    pub lfo_n: Vec<SfzLfoN>,
}

/// One crossfade: from `lo` to `hi`, in MIDI's 0..127, of controller `cc`;
/// 131 is the velocity and 133 the key, as SFZ numbers them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SfzFade {
    pub cc: u16,
    /// `xfout`: falls instead of rising.
    pub out: bool,
    pub lo: f32,
    pub hi: f32,
}

impl SfzFade {
    /// Whether it fades at all: an `xfin` from 0 to 0 and an `xfout` without
    /// a span do not.
    pub fn moves(&self) -> bool {
        if self.out {
            self.hi > self.lo
        } else {
            self.lo > 0.0 || self.hi > 0.0
        }
    }
}

/// `loop_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    NoLoop,
    OneShot,
    Continuous,
    Sustain,
}

/// A simple LFO: seconds, Hz, and the depth in its target's unit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SfzLfo {
    pub delay: f32,
    pub fade: f32,
    pub freq: f32,
    pub depth: f32,
}

/// What a [`Modulation`] moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModTarget {
    /// Percent, multiplied: each modulation scales the amplitude by
    /// `amount / 100` times its curve's value.
    Amplitude,
    /// dB, added.
    Volume,
    /// `-100..=100`, added.
    Pan,
    /// Cents, added.
    Tune,
    /// Frames, added.
    Offset,
    /// Percent, added to `amp_veltrack`.
    Veltrack,
    /// The depth and the rate of an LFO, by its index in [`SfzRegion::lfos`].
    LfoDepth(usize),
    LfoFreq(usize),
    /// Percent, added.
    Width,
    Position,
    /// Seconds, added to `delay`.
    Delay,
    /// A filter's cutoff in cents, its resonance in dB.
    Cutoff(usize),
    Resonance(usize),
    /// An EQ band's gain (dB), frequency (Hz) and bandwidth (octaves).
    EqGain(usize),
    EqFreq(usize),
    EqBw(usize),
    /// An `ampeg` stage (seconds, sustain percent), added; the index into
    /// [`AMPEG_STAGES`].
    Ampeg(usize),
    /// The same of the pitch (0) or filter (1) envelope, and its depth.
    EgStage(usize, usize),
    EgDepth(usize),
    /// Of a numbered LFO.
    Lfo(u16, LfoParam),
}

/// The `ampeg_*` stages in [`SfzRegion::ampeg`]'s order.
pub const AMPEG_STAGES: [&str; 6] = ["delay", "attack", "hold", "decay", "sustain", "release"];

/// An amplitude envelope in SFZ's units: seconds, `sustain` in percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ampeg {
    pub delay: f32,
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    /// The attack, decay and release shapes when the region sets any:
    /// 0 linear, positive slow at first, negative fast at first (ARIA:
    /// `x^(1 + s)`, mirrored for a negative `s`), the unset ones at ARIA's
    /// defaults (attack 0, decay and release [`DEFAULT_FALL_SHAPE`]);
    /// `None` keeps SFZ 1's curves, a linear attack and decay and release
    /// falling linearly in dB.
    pub shapes: Option<[f32; 3]>,
}

/// ARIA's decay and release shape: the curve closest to SFZ 1's fall,
/// linear in dB.
pub const DEFAULT_FALL_SHAPE: f32 = -10.3616;

/// What drives a [`Modulation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A controller number.
    Cc(u16),
}

/// `amount` of `source` through curve `curve` onto `target`; `None` while
/// only the curve or the shaping is given, which moves nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Modulation {
    pub source: Source,
    pub target: ModTarget,
    pub amount: Option<f32>,
    pub curve: u32,
    /// `_smoothccN` and `_stepccN`: how a live change is shaped.
    pub smooth: Option<f32>,
    pub step: Option<f32>,
}

/// What a region's controller modulations add up to at a set of
/// controller values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticMods {
    /// A linear factor on the amplitude.
    pub amplitude: f32,
    pub volume_db: f32,
    pub pan: f32,
    pub tune_cents: f32,
    pub offset: f32,
    pub width: f32,
    pub delay: f32,
    pub cutoff_cents: [f32; 2],
    pub resonance_db: [f32; 2],
    pub eq_gain_db: [f32; 3],
    pub eq_freq_hz: [f32; 3],
    pub eq_bw: [f32; 3],
}

impl Default for SfzRegion {
    fn default() -> Self {
        Self {
            sample: String::new(),
            lokey: None,
            hikey: None,
            pitch_keycenter: None,
            lovel: 0,
            hivel: 127,
            lorand: 0.0,
            hirand: 1.0,
            seq_length: 1,
            seq_position: 1,
            trigger: Trigger::Attack,
            cc_ranges: Vec::new(),
            group: 0,
            off_by: 0,
            off_mode: OffMode::Fast,
            off_time: 0.006,
            sw_last: None,
            sw_default: None,
            sw_lolast: None,
            sw_hilast: None,
            sw_lokey: None,
            sw_hikey: None,
            sw_down: None,
            sw_previous: None,
            sw_vel_previous: false,
            sw_label: None,
            on_cc: Vec::new(),
            lobend: None,
            hibend: None,
            lochanaft: None,
            hichanaft: None,
            lopolyaft: None,
            hipolyaft: None,
            loprog: 0,
            hiprog: 127,
            sustain_sw: true,
            sustain_cc: 64,
            sustain_lo: 1.0,
            sostenuto_sw: true,
            note_selfmask: true,
            off_shape: None,
            ampeg_dynamic: false,
            rt_decay: 0.0,
            loop_mode: None,
            loop_start: None,
            loop_end: None,
            loop_crossfade: 0.0,
            bend_up: 200.0,
            bend_down: -200.0,
            bend_smooth: 0.0,
            lfos: [SfzLfo::default(); 3],
            note_polyphony: None,
            polyphony: None,
            tune: 0.0,
            transpose: 0.0,
            pitch_keytrack: 100.0,
            volume_db: 0.0,
            amplitude: 100.0,
            pan: 0.0,
            width: 100.0,
            position: 0.0,
            amp_veltrack: 100.0,
            amp_velcurve: Vec::new(),
            delay: 0.0,
            delay_random: 0.0,
            offset: 0,
            offset_random: 0,
            end: None,
            disabled: false,
            region_label: None,
            group_label: None,
            header_volume_db: [0.0; 3],
            header_amplitude: [100.0; 3],
            ampeg: [None; 6],
            ampeg_vel2: [0.0; 6],
            ampeg_shape: [None; 3],
            filters: [SfzFilter::default(); 2],
            eq: [SfzEq::new(50.0), SfzEq::new(500.0), SfzEq::new(5_000.0)],
            mods: Vec::new(),
            amp_random: 0.0,
            pitch_random: 0.0,
            fades: Vec::new(),
            fade_gain: [false; 3],
            mod_egs: [SfzEg::default(); 2],
            lfo_n: Vec::new(),
        }
    }
}

impl SfzRegion {
    /// Whether the region plays with only its starting keyswitch held.
    pub fn plays_at_start(&self) -> bool {
        !self.disabled
            && match (self.switch_range(), self.sw_default) {
                (Some(needed), Some(held)) => {
                    u8::try_from(held).is_ok_and(|held| needed.contains(&held))
                }
                _ => true,
            }
    }

    /// Whether `key` is in the region's key range.
    pub fn covers_key(&self, key: i32) -> bool {
        match (self.lokey, self.hikey) {
            (Some(lo), Some(hi)) => (lo..=hi).contains(&key),
            (Some(lo), None) => key >= lo,
            (None, Some(hi)) => key <= hi,
            (None, None) => false,
        }
    }

    /// The cents this region plays `key` away from its sample's own pitch:
    /// `tune`, `transpose` and the keytracked distance from the key centre.
    pub fn cents_for_key(&self, key: i32) -> f32 {
        // SFZ's default centre is 60 whatever the key range.
        let center = self.pitch_keycenter.unwrap_or(60);
        self.tune + self.transpose * 100.0 + key.saturating_sub(center) as f32 * self.pitch_keytrack
    }

    /// The region's volume and amplitude opcodes, every header level's
    /// included, as one gain in dB; controller modulations not included.
    pub fn gain_db(&self) -> f32 {
        let amplitude = self
            .header_amplitude
            .iter()
            .fold(self.amplitude / 100.0, |a, h| a * h / 100.0);
        self.volume_db + self.header_volume_db.iter().sum::<f32>() + amplitude_to_db(amplitude)
    }

    /// The gain a hit at `velocity` (`0..=127`) plays this region at,
    /// `0..=1`: the velocity curve (`amp_velcurve_N` points, linear between
    /// them, from 0 at 0 to 1 at 127 unless a point says otherwise; SFZ's
    /// squared curve without any), followed by `amp_veltrack` percent of it.
    pub fn velocity_gain(&self, velocity: u8) -> f32 {
        let v = velocity.min(127);
        let curve = if self.amp_velcurve.is_empty() {
            let x = v as f32 / 127.0;
            x * x
        } else {
            curve_at(&self.amp_velcurve, v)
        };
        region_engine::velocity_law((self.amp_veltrack / 100.0).clamp(-1.0, 1.0), curve)
    }
}

/// A linear amplitude in dB, -144 for silence (the dB sums in `gain_db` stay finite).
pub fn amplitude_to_db(amplitude: f32) -> f32 {
    decibel::gain_to_db_floored(amplitude, -144.0)
}

/// `points` (sorted) linearly interpolated at `v`, with 0 at 0 and 1 at
/// 127 where no point is given.
fn curve_at(points: &[(u8, f32)], v: u8) -> f32 {
    let mut lo = (0u8, 0.0f32);
    let mut hi = (127u8, 1.0f32);
    for &(pv, pg) in points {
        if pv <= v && pv >= lo.0 {
            lo = (pv, pg);
        }
        if pv >= v && pv <= hi.0 {
            hi = (pv, pg);
        }
    }
    if hi.0 == lo.0 {
        return lo.1;
    }
    let t = (v - lo.0) as f32 / (hi.0 - lo.0) as f32;
    lo.1 + (hi.1 - lo.1) * t
}

/// One of a region's filters: off while `kind` and `cutoff` are both
/// unset (SFZ plays no filter without a cutoff).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SfzFilter {
    pub kind: FilterType,
    pub cutoff: Option<f32>,
    /// dB of peak at the cutoff.
    pub resonance: f32,
    /// Cents per key from `keycenter`, and cents at full velocity.
    pub keytrack: f32,
    pub keycenter: i32,
    pub veltrack: f32,
    /// dB, for the peaking and shelving types.
    pub gain: f32,
}

impl Default for SfzFilter {
    fn default() -> Self {
        Self {
            kind: FilterType::LowPass2,
            cutoff: None,
            // sfizz's, also a peak's octave and a shelf's slope.
            resonance: 1.0,
            keytrack: 0.0,
            keycenter: 60,
            veltrack: 0.0,
            gain: 0.0,
        }
    }
}

/// `fil_type`'s values a player can build from biquads; the `_sv`
/// spellings are the same responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterType {
    LowPass1,
    HighPass1,
    LowPass2,
    HighPass2,
    BandPass2,
    BandReject2,
    LowPass4,
    HighPass4,
    LowPass6,
    HighPass6,
    Peaking,
    LowShelf,
    HighShelf,
    /// A type this crate can't build (`apf_1p`, `comb`, `pink`).
    Unsupported,
}

impl FilterType {
    /// The `fil_type` spelling a writer uses; `parse` reads it back.
    fn name(self) -> &'static str {
        match self {
            Self::LowPass1 => "lpf_1p",
            Self::HighPass1 => "hpf_1p",
            Self::LowPass2 => "lpf_2p",
            Self::HighPass2 => "hpf_2p",
            Self::BandPass2 => "bpf_2p",
            Self::BandReject2 => "brf_2p",
            Self::LowPass4 => "lpf_4p",
            Self::HighPass4 => "hpf_4p",
            Self::LowPass6 => "lpf_6p",
            Self::HighPass6 => "hpf_6p",
            Self::Peaking => "pkf_2p",
            Self::LowShelf => "lsh",
            Self::HighShelf => "hsh",
            Self::Unsupported => "comb",
        }
    }

    fn parse(v: &str) -> Self {
        match v.trim_end_matches("_sv") {
            "lpf_1p" => Self::LowPass1,
            "hpf_1p" => Self::HighPass1,
            "lpf_2p" => Self::LowPass2,
            "hpf_2p" => Self::HighPass2,
            "bpf_1p" | "bpf_2p" | "bpf_4p" | "bpf_6p" => Self::BandPass2,
            "brf_1p" | "brf_2p" => Self::BandReject2,
            "lpf_4p" => Self::LowPass4,
            "hpf_4p" => Self::HighPass4,
            "lpf_6p" => Self::LowPass6,
            "hpf_6p" => Self::HighPass6,
            "pkf_2p" | "peq" => Self::Peaking,
            "lsh" => Self::LowShelf,
            "hsh" => Self::HighShelf,
            _ => Self::Unsupported,
        }
    }
}

/// One EQ band: a peaking filter at `freq` Hz, `bw` octaves wide, `gain`
/// dB (0: off), plus `vel2gain` dB and `vel2freq` Hz at full velocity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SfzEq {
    pub freq: f32,
    pub bw: f32,
    pub gain: f32,
    pub vel2gain: f32,
    pub vel2freq: f32,
}

impl SfzEq {
    fn new(freq: f32) -> Self {
        Self {
            freq,
            bw: 1.0,
            gain: 0.0,
            vel2gain: 0.0,
            vel2freq: 0.0,
        }
    }
}

/// See [`SfzRegion::off_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffMode {
    Fast,
    Normal,
    Time,
}

/// `trigger`'s values.
const TRIGGERS: [(&str, Trigger); 5] = [
    ("attack", Trigger::Attack),
    ("first", Trigger::First),
    ("legato", Trigger::Legato),
    ("release", Trigger::Release),
    ("release_key", Trigger::ReleaseKey),
];

/// A controller range: CC `cc` in `lo..=hi`, in MIDI's 0..127 (an `hd`
/// value need not be a whole step).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CcRange {
    pub cc: u16,
    pub lo: f32,
    pub hi: f32,
}

/// A parsed file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SfzInstrument {
    pub regions: Vec<SfzRegion>,
    /// Starting controller values (`set_ccN`, `set_hdccN`, in 0..127) in
    /// file order; a controller with none starts at 0.
    pub cc_defaults: Vec<(u16, f32)>,
    /// Whether an opcode's name ends in `cc7` or `cc10`, a label's included:
    /// the file then owns volume or pan, as sfizz has it.
    pub owns_cc7: bool,
    pub owns_cc10: bool,
    /// `label_ccN` and `label_keyN`.
    pub cc_labels: BTreeMap<u16, String>,
    pub key_labels: BTreeMap<u8, String>,
    /// Opcodes the file uses that no field above holds, by their canonical
    /// name with each number written `N` (`ampeg_decay_vel2N`), and how many
    /// regions use them (a `<control>` opcode counts each time).
    pub unsupported: BTreeMap<String, usize>,
    /// The file's own `<curve>`s by `curve_index`, 128 values each.
    pub curves: BTreeMap<u32, Vec<f32>>,
}

impl SfzInstrument {
    /// Controller `cc`'s starting value, to the nearest MIDI step.
    pub fn cc_default(&self, cc: u16) -> u8 {
        self.cc_defaults
            .iter()
            .rev()
            .find(|(c, _)| *c == cc)
            .map_or(0, |(_, v)| v.round() as u8)
    }

    /// Curve `index` at controller value `value`: the file's own `<curve>`,
    /// else SFZ's built-in ones (0 linear, 1 bipolar, 2 inverted, 3 bipolar
    /// inverted, 4 squared, 5 square root, 6 square root inverted), else
    /// linear.
    pub fn curve(&self, index: u32, value: u8) -> f32 {
        let x = value.min(127) as f32 / 127.0;
        if let Some(points) = self.curves.get(&index) {
            return points[value.min(127) as usize];
        }
        match index {
            1 => 2.0 * x - 1.0,
            2 => 1.0 - x,
            3 => 1.0 - 2.0 * x,
            4 => x * x,
            5 => x.sqrt(),
            6 => (1.0 - x).sqrt(),
            _ => x,
        }
    }

    /// `region`'s controller modulations with every controller at its
    /// starting value (`set_ccN`).
    pub fn static_mods(&self, region: &SfzRegion) -> StaticMods {
        let mut mods = StaticMods {
            amplitude: 1.0,
            volume_db: 0.0,
            pan: 0.0,
            tune_cents: 0.0,
            offset: 0.0,
            width: 0.0,
            delay: 0.0,
            cutoff_cents: [0.0; 2],
            resonance_db: [0.0; 2],
            eq_gain_db: [0.0; 3],
            eq_freq_hz: [0.0; 3],
            eq_bw: [0.0; 3],
        };
        for m in &region.mods {
            let Some(amount) = m.amount else { continue };
            let Source::Cc(cc) = m.source;
            let value = self.cc_default(cc);
            let curved = self.curve(m.curve, value);
            match m.target {
                ModTarget::Amplitude => mods.amplitude *= amount / 100.0 * curved,
                ModTarget::Volume => mods.volume_db += amount * curved,
                ModTarget::Pan => mods.pan += amount * curved,
                ModTarget::Tune => mods.tune_cents += amount * curved,
                ModTarget::Offset => mods.offset += amount * value as f32 / 127.0,
                ModTarget::Width => mods.width += amount * curved,
                ModTarget::Delay => mods.delay += amount * curved,
                ModTarget::Cutoff(f) => mods.cutoff_cents[f] += amount * curved,
                ModTarget::Resonance(f) => mods.resonance_db[f] += amount * curved,
                ModTarget::EqGain(b) => mods.eq_gain_db[b] += amount * curved,
                ModTarget::EqFreq(b) => mods.eq_freq_hz[b] += amount * curved,
                ModTarget::EqBw(b) => mods.eq_bw[b] += amount * curved,
                ModTarget::Ampeg(_)
                | ModTarget::Veltrack
                | ModTarget::Position
                | ModTarget::LfoDepth(_)
                | ModTarget::LfoFreq(_)
                | ModTarget::EgStage(..)
                | ModTarget::EgDepth(_)
                | ModTarget::Lfo(..) => {}
            }
        }
        mods
    }

    /// `region`'s amplitude envelope with its controller modulations at
    /// the starting values, SFZ's defaults for the stages it leaves out
    /// (release 1 ms, sustain 100 %, the rest 0); `None` when the region
    /// has no `ampeg` opcode at all, so a player keeps its own.
    pub fn envelope(&self, region: &SfzRegion) -> Option<Ampeg> {
        let mut stages = region.ampeg;
        for m in &region.mods {
            let (ModTarget::Ampeg(stage), Some(amount)) = (m.target, m.amount) else {
                continue;
            };
            let Source::Cc(cc) = m.source;
            let moved = amount * self.curve(m.curve, self.cc_default(cc));
            let base = stages[stage].unwrap_or(AMPEG_DEFAULTS[stage]);
            stages[stage] = Some(base + moved);
        }
        if stages.iter().all(Option::is_none) && region.ampeg_shape.iter().all(Option::is_none) {
            return None;
        }
        let shapes = region.ampeg_shape.iter().any(Option::is_some).then(|| {
            [
                region.ampeg_shape[0].unwrap_or(0.0),
                region.ampeg_shape[1].unwrap_or(DEFAULT_FALL_SHAPE),
                region.ampeg_shape[2].unwrap_or(DEFAULT_FALL_SHAPE),
            ]
        });
        let stage = |i: usize| stages[i].unwrap_or(AMPEG_DEFAULTS[i]).max(0.0);
        Some(Ampeg {
            delay: stage(0),
            attack: stage(1),
            hold: stage(2),
            decay: stage(3),
            sustain: stage(4).min(100.0),
            release: stage(5),
            shapes,
        })
    }
}

/// SFZ's value for an `ampeg` stage the file leaves out.
const AMPEG_DEFAULTS: [f32; 6] = [0.0, 0.0, 0.0, 0.0, 100.0, 0.001];

/// A `<curve>`'s 128 values from its `vN` points, linear between them,
/// 0 at 0 and 1 at 127 where the file gives none.
fn curve_points(opcodes: &[(String, String)]) -> Option<(u32, Vec<f32>)> {
    // A `u8`: every curve takes 512 bytes, so their number needs a bound.
    let mut index: Option<u8> = None;
    let mut points: Vec<(u8, f32)> = Vec::new();
    for (k, v) in opcodes {
        if k == "curve_index" {
            index = whole(v);
        } else if let (Some(n), Some(value)) = (k.strip_prefix('v'), number(v)) {
            if let Ok(n) = n.parse::<u8>() {
                points.retain(|(p, _)| *p != n.min(127));
                points.push((n.min(127), value));
            }
        }
    }
    points.sort_by_key(|(p, _)| *p);
    let values = (0..=127u8).map(|v| curve_at(&points, v)).collect();
    Some((u32::from(index?), values))
}

/// The most text one kit may read and expand, in bytes: every file read,
/// every `#include` repeat and every `#define` substitution spends from
/// one [`Budget`], so no input (a device, a fan-out of includes, a macro
/// that doubles itself) can exhaust memory or hang the caller.
pub const MAX_SFZ_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of header opcodes and `default_path` a file's headers and
/// regions may copy between them (the largest real file takes 5.2 MB).
const MAX_INHERITED_BYTES: usize = 64 * 1024 * 1024;

/// What is left of [`MAX_SFZ_BYTES`] for one parse.
struct Budget(usize);

impl Default for Budget {
    fn default() -> Self {
        Self(MAX_SFZ_BYTES)
    }
}

impl Budget {
    fn spend(&mut self, bytes: usize) -> Result<(), String> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .ok_or_else(|| format!("the kit expands past {} MB", MAX_SFZ_BYTES / (1024 * 1024)))?;
        Ok(())
    }
}

/// Reads and parses the `.sfz` at `path`, resolving `#include` (recursive; a
/// name is looked for from the top file's folder first, then from the
/// including file's) and `#define` substitution first.
///
/// `Err` if `path` itself can't be read or is not a regular file, if the
/// kit's files and expansion pass [`MAX_SFZ_BYTES`], or if it has too many
/// regions. A nested
/// `#include` that is unreadable, not a regular file or too deep
/// contributes nothing rather than failing the whole parse, but the file
/// the user chose reading as empty would say "empty kit" where
/// "something's wrong" is meant.
pub fn parse_file(path: &Path) -> Result<SfzInstrument, String> {
    parse_expanded(&open(path)?.1.out)
}

/// `path` made absolute (so `..` has folders to leave), and its expansion.
fn open(path: &Path) -> Result<(PathBuf, Expansion), String> {
    let path = needs::absolute(path)?;
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    // Before any read: opening a FIFO would block, reading a device never ends.
    if !meta.is_file() {
        return Err("not a regular file".to_string());
    }
    let root = path.parent().ok_or("not a regular file")?.to_path_buf();
    let mut expansion = Expansion {
        root,
        ..Default::default()
    };
    expand(&path, 0, &mut expansion)?;
    Ok((path, expansion))
}

const MAX_INCLUDE_DEPTH: usize = 8;
/// What one `#include` line spends on top of the text it brings in, so a
/// loop of empty files ends too.
const INCLUDE_COST: usize = 1024;

/// A file's text with its includes and macros expanded, and what that took.
#[derive(Default)]
struct Expansion {
    /// The top `.sfz` file's folder.
    root: PathBuf,
    budget: Budget,
    disk: needs::Disk,
    macros: HashMap<String, String>,
    out: String,
    /// Every file included, each once, in the order first met.
    files: Vec<PathBuf>,
    seen: HashSet<PathBuf>,
}

impl Expansion {
    /// Appends one line, its `#define`s and `#include`s carried out where
    /// they stand, as sfizz reads them. A `#define` takes one word, for the
    /// text after it (the Tchimera kit redefines `$SAMPLE_DIR` per drum).
    /// Without `from`, the including file's folder, includes are dropped.
    fn line(&mut self, mut line: &str, from: Option<&Path>, depth: usize) -> Result<(), String> {
        while let Some((at, include)) = directive(line) {
            let (before, rest) = line.split_at(at);
            expand_into(&mut self.out, before, &self.macros, &mut self.budget)?;
            if include {
                // The name may come from a macro, its quotes with it.
                let tail = rest["#include".len()..].trim_start();
                let mut named = String::new();
                let (source, follows) = if tail.starts_with('$') {
                    let (name, follows) = word(tail);
                    expand_into(&mut named, name, &self.macros, &mut self.budget)?;
                    (named.as_str(), Some(follows.len()))
                } else {
                    (tail, None)
                };
                let Some((written, after)) = quoted(source) else {
                    line = rest;
                    break;
                };
                line = &tail[tail.len() - follows.unwrap_or(after.len())..];
                if let Some(from) = from {
                    self.out.push('\n');
                    self.include(written, from, depth)?;
                }
            } else {
                let (name, rest) = word(&rest["#define".len()..]);
                let (value, rest) = word(rest);
                line = rest;
                if !value.is_empty() {
                    let mut expanded = String::new();
                    expand_into(&mut expanded, value, &self.macros, &mut self.budget)?;
                    self.macros.insert(name.to_string(), expanded);
                }
            }
        }
        expand_into(&mut self.out, line, &self.macros, &mut self.budget)?;
        self.out.push('\n');
        Ok(())
    }

    /// Appends the file `written` names, looked for from the top file's
    /// folder first, then from `from`.
    fn include(&mut self, written: &str, from: &Path, depth: usize) -> Result<(), String> {
        self.budget.spend(INCLUDE_COST)?;
        let mut name = String::new();
        expand_into(&mut name, written, &self.macros, &mut self.budget)?;
        let found = self.disk.find(&self.root, &name);
        if let Some(inc) = found.or_else(|| self.disk.find(from, &name)) {
            if self.seen.insert(inc.clone()) {
                self.files.push(inc.clone());
            }
            expand(&inc, depth + 1, self)?;
        }
        Ok(())
    }
}

/// Where `line`'s first `#define` or `#include` starts, and whether it is
/// an include.
fn directive(line: &str) -> Option<(usize, bool)> {
    line.match_indices('#').find_map(|(at, _)| {
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| !(c.is_whitespace() || c == '>' || c == '"')) {
            return None;
        }
        [("#define", false), ("#include", true)]
            .into_iter()
            .find_map(|(name, include)| {
                let after = line[at..].strip_prefix(name)?;
                after
                    .starts_with(|c: char| c.is_whitespace() || c == '"' || c == '$')
                    .then_some((at, include))
            })
    })
}

/// The first word of `s`, and what follows it.
fn word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()))
}

/// The most bytes of a name after its `$` that are looked for.
const MAX_MACRO_NAME: usize = 64;

/// Appends `line` to `out` with each `$name` replaced: the longest defined
/// name that starts there, so `$v5` never eats the front of `$v51h`, and
/// `$ART_` reads `$ART` when only that is defined. Every piece is paid for
/// before it is appended: macros can grow a line without bound.
fn expand_into(
    out: &mut String,
    mut line: &str,
    macros: &HashMap<String, String>,
    budget: &mut Budget,
) -> Result<(), String> {
    let mut add = |piece: &str| {
        budget.spend(piece.len())?;
        out.push_str(piece);
        Ok::<_, String>(())
    };
    while let Some(at) = line.find('$') {
        let after = &line[at + 1..];
        // A name is one word, so a space or the next `$` ends the search.
        let reach = after
            .bytes()
            .take(MAX_MACRO_NAME)
            .take_while(|b| !b.is_ascii_whitespace() && *b != b'$')
            .count();
        let len = (1..=reach)
            .rev()
            .filter(|&n| after.is_char_boundary(n))
            .find(|&n| macros.contains_key(&line[at..at + 1 + n]))
            .unwrap_or(0);
        let name = &line[at..at + 1 + len];
        add(&line[..at])?;
        add(macros.get(name).map_or(name, String::as_str))?;
        line = &line[at + 1 + len..];
    }
    add(line)
}

/// `path`'s text, empty when it can't be read. The caller has checked that it
/// is a regular file.
fn read_text(path: &Path, budget: &mut Budget) -> Result<String, String> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return Ok(String::new());
    };
    let mut bytes = Vec::new();
    // One byte past the budget tells "fits exactly" from "too big" without reading on.
    if file
        .take(budget.0 as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(String::new());
    }
    budget.spend(bytes.len())?;
    // Kits written on Windows are often Latin-1; a stray byte must not
    // lose the file.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Appends `path`'s text to the expansion, without its comments and each
/// `#include` replaced by the included file's. An include path (its macros
/// expanded) is relative to the top `.sfz` file's directory, as sfizz and
/// Sforzando read it, else to the including file's own. A macro set in an
/// included file stays set after it.
fn expand(path: &Path, depth: usize, x: &mut Expansion) -> Result<(), String> {
    if depth > MAX_INCLUDE_DEPTH {
        return Ok(());
    }
    let text = read_text(path, &mut x.budget)?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    for line in strip_comments(&text).lines() {
        x.line(line, Some(base_dir), depth)?;
    }
    Ok(())
}

/// The contents of a `"quoted string"` at the start of `s`, and what follows.
fn quoted(s: &str) -> Option<(&str, &str)> {
    s.trim_start().strip_prefix('"')?.split_once('"')
}

/// What `<control>` sets for the regions after it.
#[derive(Default)]
struct Control {
    default_path: String,
    note_offset: i32,
    octave_offset: i32,
}

/// Parses `text` (after `#include`s are resolved), applying its
/// `#define`s. A malformed file just yields fewer regions; `Err` only when
/// the `#define` expansion passes [`MAX_SFZ_BYTES`], the headers repeat too
/// much over the regions, or there are too many regions, in all or on one
/// key.
pub fn parse(text: &str) -> Result<SfzInstrument, String> {
    let mut expansion = Expansion::default();
    for line in strip_comments(text).lines() {
        expansion.line(line, None, 0)?;
    }
    parse_expanded(&expansion.out)
}

/// A header's opcodes applied over those above it, once for all its regions.
#[derive(Clone, Default)]
struct Level {
    region: SfzRegion,
    /// The opcodes no field holds.
    missed: BTreeSet<String>,
    /// The bytes of opcodes it was made from, what a copy of it costs.
    bytes: usize,
}

impl Level {
    /// A copy with `opcodes` applied, paid for, `extra` bytes too, from
    /// what is left of [`MAX_INHERITED_BYTES`].
    fn under(
        &self,
        opcodes: &[(String, String)],
        extra: usize,
        left: &mut usize,
    ) -> Result<Level, String> {
        *left = left.checked_sub(self.bytes + extra).ok_or_else(|| {
            let mb = MAX_INHERITED_BYTES / (1024 * 1024);
            format!("its headers repeat more than {mb} MB over its regions")
        })?;
        let mut level = self.clone();
        for (k, v) in opcodes {
            level.bytes += k.len() + v.len() + 1;
            if !apply_opcode(&mut level.region, k, v) {
                level.missed.insert(normalized(k));
            }
        }
        Ok(level)
    }
}

fn parse_expanded(text: &str) -> Result<SfzInstrument, String> {
    let tags = find_tags(text);
    let mut instrument = SfzInstrument::default();
    let mut control = Control::default();
    let mut global = Level::default();
    let mut master: Option<Level> = None;
    let mut group: Option<Level> = None;
    let mut on_key = [0usize; 128];
    let mut left = MAX_INHERITED_BYTES;

    for (idx, tag) in tags.iter().enumerate() {
        let content_end = tags
            .get(idx + 1)
            .map(|t| t.header_start)
            .unwrap_or(text.len());
        let mut opcodes = tokenize_opcodes(&text[tag.header_end..content_end]);
        instrument.owns_cc7 |= opcodes.iter().any(|(k, _)| k.ends_with("cc7"));
        instrument.owns_cc10 |= opcodes.iter().any(|(k, _)| k.ends_with("cc10"));
        // Here, so that a header's names are rewritten once for all its regions.
        if matches!(tag.name.as_str(), "global" | "master" | "group" | "region") {
            opcodes.iter_mut().for_each(|(k, _)| canonicalize(k));
        }
        match tag.name.as_str() {
            "control" => {
                for (k, v) in &opcodes {
                    apply_control(&mut control, &mut instrument, k, v);
                }
            }
            "global" => {
                global = Level::default().under(&opcodes, 0, &mut left)?;
                master = None;
                group = None;
            }
            "master" => {
                master = Some(global.under(&opcodes, 0, &mut left)?);
                group = None;
            }
            "group" => {
                let above = master.as_ref().unwrap_or(&global);
                group = Some(above.under(&opcodes, 0, &mut left)?);
            }
            "region" => {
                let above = group.as_ref().or(master.as_ref()).unwrap_or(&global);
                let level = above.under(&opcodes, control.default_path.len(), &mut left)?;
                for name in level.missed {
                    *instrument.unsupported.entry(name).or_insert(0) += 1;
                }
                let mut region = level.region;
                finish_region(&mut region, &control);
                if instrument.regions.len() == MAX_REGIONS {
                    return Err(format!("it has more than {MAX_REGIONS} regions"));
                }
                let lo = region.lokey.unwrap_or(0).max(0);
                let hi = region.hikey.unwrap_or(127).min(127);
                for key in lo..=hi {
                    let count = &mut on_key[key as usize];
                    *count += 1;
                    if *count > MAX_REGIONS_PER_KEY {
                        return Err(format!(
                            "it has more than {MAX_REGIONS_PER_KEY} regions on one key"
                        ));
                    }
                }
                instrument.regions.push(region);
            }
            "curve" => {
                if let Some((index, values)) = curve_points(&opcodes) {
                    instrument.curves.insert(index, values);
                }
            }
            // `<effect>` is a bus effect, not a region's.
            "effect" => {}
            other => {
                *instrument
                    .unsupported
                    .entry(format!("<{other}>"))
                    .or_insert(0) += 1;
            }
        }
    }
    Ok(instrument)
}

fn apply_control(control: &mut Control, instrument: &mut SfzInstrument, k: &str, v: &str) {
    match k {
        "default_path" => control.default_path = v.replace('\\', "/"),
        "note_offset" => control.note_offset = whole(v).unwrap_or(0),
        "octave_offset" => control.octave_offset = whole(v).unwrap_or(0),
        _ => {
            // A `set_ccN` value is 0..127, a `set_hdccN` value 0..1.
            let hd = numbered(k, "set_hdcc").or_else(|| numbered(k, "set_realcc"));
            let set = numbered(k, "set_cc").map(|cc| (cc, 1.0));
            if let Some((cc, scale)) = set.or(hd.map(|cc| (cc, 127.0))) {
                if let (true, Some(value)) = (cc < CONTROLLERS, number(v)) {
                    let value = (value * scale).clamp(0.0, 127.0);
                    instrument.cc_defaults.push((cc as u16, value));
                }
            } else if let Some(cc) = numbered(k, "label_cc") {
                if cc < CONTROLLERS {
                    instrument.cc_labels.insert(cc as u16, v.to_string());
                }
            } else if let Some(key) = numbered(k, "label_key") {
                if key < 128 {
                    instrument.key_labels.insert(key as u8, v.to_string());
                }
            } else {
                *instrument.unsupported.entry(normalized(k)).or_insert(0) += 1;
            }
        }
    }
}

/// The number `k` ends in when it is `prefix` plus digits.
fn numbered(k: &str, prefix: &str) -> Option<u32> {
    let digits = k.strip_prefix(prefix)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The finite number `v` starts with: files carry `72offset=320` and
/// `-1.6.`, which sfizz reads this far.
fn leading(v: &str) -> Option<f64> {
    let v = v.trim_start();
    let bytes = v.as_bytes();
    let digits = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let signed = |at: usize| at + usize::from(matches!(bytes.get(at), Some(b'+' | b'-')));
    let mut end = digits(signed(0));
    if bytes.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let at = signed(end + 1);
        if digits(at) > at {
            end = digits(at);
        }
    }
    let n: f64 = v[..end].parse().ok()?;
    (n.abs() <= f64::from(f32::MAX)).then_some(n)
}

fn number(v: &str) -> Option<f32> {
    leading(v).map(|n| n as f32)
}

/// [`leading`] without its fraction, `None` outside `T`.
fn whole<T: TryFrom<i64>>(v: &str) -> Option<T> {
    T::try_from(leading(v)? as i64).ok()
}

/// `k` with every run of digits written `N`, so `amp_velcurve_64` and
/// `amp_velcurve_127` count as one opcode.
fn normalized(k: &str) -> String {
    let mut out = String::with_capacity(k.len());
    let mut in_digits = false;
    for c in k.chars() {
        if c.is_ascii_digit() {
            if !in_digits {
                out.push('N');
            }
            in_digits = true;
        } else {
            out.push(c);
            in_digits = false;
        }
    }
    out
}

/// Applies one opcode; `false` when the region has no field for it.
fn apply_opcode(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let f = || number(v);
    match k {
        "sample" => r.sample = v.replace('\\', "/"),
        "key" => {
            let key = parse_key(v);
            r.lokey = key;
            r.hikey = key;
            r.pitch_keycenter = key;
        }
        "lokey" => r.lokey = parse_key(v),
        "hikey" => r.hikey = parse_key(v),
        "pitch_keycenter" => r.pitch_keycenter = parse_key(v),
        "lovel" => r.lovel = parse_u7(v).unwrap_or(r.lovel),
        "hivel" => r.hivel = parse_u7(v).unwrap_or(r.hivel),
        "lorand" => r.lorand = f().unwrap_or(r.lorand),
        "hirand" => r.hirand = f().unwrap_or(r.hirand),
        "seq_length" => r.seq_length = whole::<u32>(v).unwrap_or(1).max(1),
        "seq_position" => r.seq_position = whole::<u32>(v).unwrap_or(1).max(1),
        "trigger" => {
            let found = TRIGGERS.iter().find(|(name, _)| *name == v);
            r.trigger = found.map_or(Trigger::Attack, |t| t.1);
        }
        "group" => r.group = whole(v).unwrap_or(0),
        "off_by" => r.off_by = whole(v).unwrap_or(0),
        "off_mode" => {
            r.off_mode = match v {
                "normal" => OffMode::Normal,
                "time" => OffMode::Time,
                _ => OffMode::Fast,
            }
        }
        "off_time" => r.off_time = f().unwrap_or(0.006).max(0.0),
        "sw_last" => r.sw_last = parse_key(v),
        // As sfizz, a note may always sound once.
        "note_polyphony" => r.note_polyphony = whole::<u32>(v).map(|n| n.max(1)),
        "polyphony" => r.polyphony = whole(v),
        "sw_default" => r.sw_default = parse_key(v),
        "pitch" => r.tune = f().unwrap_or(0.0),
        "transpose" => r.transpose = f().unwrap_or(0.0),
        "pitch_keytrack" => r.pitch_keytrack = f().unwrap_or(100.0),
        "volume" => r.volume_db = f().unwrap_or(0.0),
        "global_volume" => r.header_volume_db[0] = f().unwrap_or(0.0),
        "master_volume" => r.header_volume_db[1] = f().unwrap_or(0.0),
        "group_volume" => r.header_volume_db[2] = f().unwrap_or(0.0),
        "global_amplitude" => r.header_amplitude[0] = f().unwrap_or(100.0),
        "master_amplitude" => r.header_amplitude[1] = f().unwrap_or(100.0),
        "group_amplitude" => r.header_amplitude[2] = f().unwrap_or(100.0),
        "amplitude" => r.amplitude = f().unwrap_or(100.0),
        "pan" => r.pan = f().unwrap_or(0.0).clamp(-100.0, 100.0),
        "width" => r.width = f().unwrap_or(100.0).clamp(-100.0, 100.0),
        "position" => r.position = f().unwrap_or(0.0).clamp(-100.0, 100.0),
        "amp_veltrack" => r.amp_veltrack = f().unwrap_or(100.0),
        "offset" => r.offset = whole(v).unwrap_or(0),
        "delay" => r.delay = f().unwrap_or(0.0).max(0.0),
        "delay_random" => r.delay_random = f().unwrap_or(0.0).max(0.0),
        "offset_random" => r.offset_random = whole(v).unwrap_or(0),
        "amp_random" => r.amp_random = f().unwrap_or(0.0).clamp(-24.0, 24.0),
        "pitch_random" => r.pitch_random = f().unwrap_or(0.0).clamp(-12_000.0, 12_000.0),
        "end" => match whole::<i64>(v) {
            Some(end) if end < 0 => r.disabled = true,
            Some(end) => r.end = Some(end as u64),
            None => {}
        },
        "region_label" => r.region_label = Some(v.to_string()),
        _ if apply_filter_opcode(r, k, v) => {}
        "ampeg_attack_shape" => r.ampeg_shape[0] = f(),
        "ampeg_decay_shape" => r.ampeg_shape[1] = f(),
        "ampeg_release_shape" => r.ampeg_shape[2] = f(),
        _ if k.starts_with("ampeg_") && AMPEG_STAGES.contains(&&k[6..]) => {
            let stage = AMPEG_STAGES.iter().position(|s| *s == &k[6..]).unwrap();
            r.ampeg[stage] = f();
        }
        _ if k
            .strip_prefix("ampeg_vel2")
            .is_some_and(|stage| AMPEG_STAGES.contains(&stage)) =>
        {
            let stage = AMPEG_STAGES.iter().position(|s| *s == &k[10..]).unwrap();
            r.ampeg_vel2[stage] = f().unwrap_or(0.0);
        }
        // Applied global first, so the nearest header's label stays.
        "group_label" | "master_label" | "global_label" => r.group_label = Some(v.to_string()),
        _ => {
            return opcodes::apply(r, k, v) || modulators::apply(r, k, v) || apply_numbered(r, k, v)
        }
    }
    true
}

/// The filter and EQ opcodes; `false` for any other.
fn apply_filter_opcode(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let f = || number(v);
    // `fil_` is the first filter, `fil2_` the second; the cutoff and
    // resonance spell the index after the name.
    let (index, rest) = if let Some(rest) = k.strip_prefix("fil2_") {
        (1, rest)
    } else if let Some(rest) = k.strip_prefix("fil_") {
        (0, rest)
    } else {
        match k {
            "cutoff" => (0, "cutoff"),
            "cutoff2" => (1, "cutoff"),
            "resonance" => (0, "resonance"),
            "resonance2" => (1, "resonance"),
            _ => return apply_eq_opcode(r, k, v),
        }
    };
    let filter = &mut r.filters[index];
    match rest {
        "type" => {
            filter.kind = FilterType::parse(v);
            // `false` names it: `_sv` and other pole counts play as another.
            let unbuilt = filter.kind == FilterType::Unsupported;
            return unbuilt || v == filter.kind.name() || v == "peq";
        }
        "cutoff" => filter.cutoff = f(),
        "resonance" => filter.resonance = f().unwrap_or(1.0),
        "keytrack" => filter.keytrack = f().unwrap_or(0.0),
        "keycenter" => filter.keycenter = parse_key(v).unwrap_or(60),
        "veltrack" => filter.veltrack = f().unwrap_or(0.0),
        "gain" => filter.gain = f().unwrap_or(0.0),
        _ => return false,
    }
    true
}

fn apply_eq_opcode(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let Some(rest) = k.strip_prefix("eq") else {
        return false;
    };
    let (Some(band @ b'1'..=b'3'), Some(b'_')) =
        (rest.bytes().next(), rest.as_bytes().get(1).copied())
    else {
        return false;
    };
    let eq = &mut r.eq[(band - b'1') as usize];
    let value = number(v).unwrap_or(0.0);
    match &rest[2..] {
        "freq" => eq.freq = value,
        "bw" => eq.bw = value.max(0.001),
        "gain" => eq.gain = value,
        "vel2gain" => eq.vel2gain = value,
        "vel2freq" => eq.vel2freq = value,
        _ => return false,
    }
    true
}

fn apply_numbered(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    if let Some(vel) = numbered(k, "amp_velcurve_") {
        if let Some(gain) = number(v) {
            let vel = vel.min(127) as u8;
            r.amp_velcurve.retain(|(pv, _)| *pv != vel);
            r.amp_velcurve.push((vel, gain.clamp(0.0, 1.0)));
            r.amp_velcurve.sort_by_key(|(pv, _)| *pv);
        }
        return true;
    }
    apply_cc_mod(r, k, v)
}

/// Opcode name and target of every modulation `<name>_onccN` can move.
const CC_TARGETS: [(&str, ModTarget); 48] = [
    ("pitcheg_delay", ModTarget::EgStage(0, 0)),
    ("pitcheg_attack", ModTarget::EgStage(0, 1)),
    ("pitcheg_hold", ModTarget::EgStage(0, 2)),
    ("pitcheg_decay", ModTarget::EgStage(0, 3)),
    ("pitcheg_sustain", ModTarget::EgStage(0, 4)),
    ("pitcheg_release", ModTarget::EgStage(0, 5)),
    ("pitcheg_depth", ModTarget::EgDepth(0)),
    ("fileg_delay", ModTarget::EgStage(1, 0)),
    ("fileg_attack", ModTarget::EgStage(1, 1)),
    ("fileg_hold", ModTarget::EgStage(1, 2)),
    ("fileg_decay", ModTarget::EgStage(1, 3)),
    ("fileg_sustain", ModTarget::EgStage(1, 4)),
    ("fileg_release", ModTarget::EgStage(1, 5)),
    ("fileg_depth", ModTarget::EgDepth(1)),
    ("position", ModTarget::Position),
    ("cutoff2", ModTarget::Cutoff(1)),
    ("cutoff", ModTarget::Cutoff(0)),
    ("resonance2", ModTarget::Resonance(1)),
    ("resonance", ModTarget::Resonance(0)),
    ("eq1_gain", ModTarget::EqGain(0)),
    ("eq2_gain", ModTarget::EqGain(1)),
    ("eq3_gain", ModTarget::EqGain(2)),
    ("eq1_freq", ModTarget::EqFreq(0)),
    ("eq2_freq", ModTarget::EqFreq(1)),
    ("eq3_freq", ModTarget::EqFreq(2)),
    ("eq1_bw", ModTarget::EqBw(0)),
    ("eq2_bw", ModTarget::EqBw(1)),
    ("eq3_bw", ModTarget::EqBw(2)),
    ("width", ModTarget::Width),
    ("delay", ModTarget::Delay),
    ("ampeg_delay", ModTarget::Ampeg(0)),
    ("ampeg_attack", ModTarget::Ampeg(1)),
    ("ampeg_hold", ModTarget::Ampeg(2)),
    ("ampeg_decay", ModTarget::Ampeg(3)),
    ("ampeg_sustain", ModTarget::Ampeg(4)),
    ("ampeg_release", ModTarget::Ampeg(5)),
    ("amplitude", ModTarget::Amplitude),
    ("volume", ModTarget::Volume),
    ("pan", ModTarget::Pan),
    ("pitch", ModTarget::Tune),
    ("offset", ModTarget::Offset),
    ("amp_veltrack", ModTarget::Veltrack),
    ("amplfo_depth", ModTarget::LfoDepth(0)),
    ("pitchlfo_depth", ModTarget::LfoDepth(1)),
    ("fillfo_depth", ModTarget::LfoDepth(2)),
    ("amplfo_freq", ModTarget::LfoFreq(0)),
    ("pitchlfo_freq", ModTarget::LfoFreq(1)),
    ("fillfo_freq", ModTarget::LfoFreq(2)),
];

/// The modulation opcodes: `<target>_onccN` sets an amount,
/// `<target>_curveccN` its curve, `_smoothccN` and `_stepccN` its shaping.
fn apply_cc_mod(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let Some((name, target)) = CC_TARGETS
        .iter()
        .find(|(name, _)| k.starts_with(name) && k[name.len()..].starts_with('_'))
    else {
        return false;
    };
    let suffix = &k[name.len() + 1..];
    let Some((kind, cc)) = ["oncc", "curvecc", "smoothcc", "stepcc"]
        .iter()
        .find_map(|kind| Some((*kind, numbered(suffix, kind)?)))
    else {
        return false;
    };
    if cc >= CONTROLLERS {
        return true;
    }
    add_cc_mod(r, *target, kind, cc as u16, v);
    true
}

/// Puts one opcode of a controller's modulation of `target`, `kind` of it,
/// into [`SfzRegion::mods`].
fn add_cc_mod(r: &mut SfzRegion, target: ModTarget, kind: &str, cc: u16, v: &str) {
    let source = Source::Cc(cc);
    let index = r
        .mods
        .iter()
        .position(|m| m.target == target && m.source == source)
        .unwrap_or_else(|| {
            r.mods.push(Modulation {
                source,
                target,
                amount: None,
                curve: 0,
                smooth: None,
                step: None,
            });
            r.mods.len() - 1
        });
    let m = &mut r.mods[index];
    match kind {
        "oncc" => m.amount = Some(number(v).unwrap_or(0.0)),
        "curvecc" => m.curve = whole(v).unwrap_or(0),
        "smoothcc" => m.smooth = number(v),
        _ => m.step = number(v),
    }
}

/// A `0..=127` value, clamped.
fn parse_u7(v: &str) -> Option<u8> {
    Some(number(v)?.round().clamp(0.0, 127.0) as u8)
}

fn finish_region(r: &mut SfzRegion, control: &Control) {
    if !r.sample.is_empty() && !r.sample.starts_with('*') {
        r.sample = format!("{}{}", control.default_path, r.sample);
    }
    let shift = control
        .note_offset
        .saturating_add(control.octave_offset.saturating_mul(12));
    if shift != 0 {
        for k in [&mut r.lokey, &mut r.hikey, &mut r.pitch_keycenter]
            .into_iter()
            .flatten()
        {
            *k = k.saturating_add(shift);
        }
    }
}

struct TagPos {
    name: String,
    header_start: usize,
    header_end: usize,
}

/// Every `<...>` header in `text`, in order; `header_end` is the offset
/// right after the closing `>`.
fn find_tags(text: &str) -> Vec<TagPos> {
    let mut tags = Vec::new();
    let mut i = 0;
    while let Some(rel) = text[i..].find('<') {
        let start = i + rel;
        let Some(rel_end) = text[start..].find('>') else {
            break;
        };
        let end = start + rel_end + 1;
        let name = text[start + 1..end - 1].trim().to_lowercase();
        tags.push(TagPos {
            name,
            header_start: start,
            header_end: end,
        });
        i = end;
    }
    tags
}

/// Strips `//` comments to the end of the line and `/* */` blocks (not
/// inside quoted values, an accepted simplification).
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // One pass forward: searching ahead for each kind would rescan the file
    // at every comment.
    while let Some(at) = rest.find('/') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |n| &rest[n..]);
        } else if let Some(body) = rest.strip_prefix("/*") {
            out.push(' ');
            rest = body.find("*/").map_or("", |e| &body[e + 2..]);
        } else {
            out.push('/');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Splits a tag's content into `(opcode, value)` pairs; a value can
/// contain spaces (a sample path), so a new opcode starts only at an
/// `identifier=...` token.
fn tokenize_opcodes(block: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let mut current: Option<(String, String)> = None;
    // An empty token is a second space, which a value keeps.
    for token in block.split(char::is_whitespace) {
        if let Some(eq) = token.find('=') {
            let key = &token[..eq];
            if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                if let Some((k, v)) = current.take() {
                    result.push((k, v.trim().to_string()));
                }
                current = Some((key.to_lowercase(), token[eq + 1..].to_string()));
                continue;
            }
        }
        if let Some((_, v)) = &mut current {
            if !v.is_empty() {
                v.push(' ');
            }
            v.push_str(token);
        }
    }
    if let Some((k, v)) = current {
        result.push((k, v.trim().to_string()));
    }
    result
}

/// A key opcode is a MIDI number (`"60"`) or a note name (`"c4"`,
/// `"C#3"`, `"Eb2"`), `C4 = 60`.
pub fn parse_key(s: &str) -> Option<i32> {
    whole(s).or_else(|| parse_note_name(s))
}

fn parse_note_name(s: &str) -> Option<i32> {
    let s = s.trim();
    let bytes = s.as_bytes();
    let base = match *bytes.first()? {
        b'c' | b'C' => 0,
        b'd' | b'D' => 2,
        b'e' | b'E' => 4,
        b'f' | b'F' => 5,
        b'g' | b'G' => 7,
        b'a' | b'A' => 9,
        b'b' | b'B' => 11,
        _ => return None,
    };
    let mut idx = 1;
    let mut semitone = base;
    match bytes.get(idx) {
        Some(b'#') | Some(b's') | Some(b'S') => {
            semitone += 1;
            idx += 1;
        }
        Some(b'b') | Some(b'B') => {
            semitone -= 1;
            idx += 1;
        }
        _ => {}
    }
    let octave: i32 = s[idx..].parse().ok()?;
    octave
        .checked_add(1)?
        .checked_mul(12)?
        .checked_add(semitone)
}

mod drums;
mod modulators;
mod needs;
mod opcodes;
mod regions;
mod write;
pub use drums::{is_drum_kit, keep_kit_keys};
pub use modulators::{LfoParam, SfzEg, SfzLfoN};
pub use needs::{
    clean_address, includes, is_instrument, needs, read_note, source_note, NeededFile, Needs,
    SOURCE_FILE,
};
pub use regions::{add_player_mix, regions, RegionSet};
pub use write::write;

#[cfg(test)]
mod tests;
