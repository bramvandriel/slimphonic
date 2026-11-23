//! The parametric EQ's parameter table: band layout and defaults, ids, `locate`,
//! specs, value text and the `PluginParams` impl over `Shared`'s atomics.

use crate::*;
use biquad::FilterKind;
use clap_plugin_support::{ParamSpec, PluginParams};

// Band layout, defaults, and parameter identity

/// 7 bands in a fixed order (the low digit of each band's param ids),
/// with default seed frequencies spread across the spectrum.
pub(crate) const BAND_COUNT: usize = 7;
/// Bands 1 and 7 wait at the range's ends (Bram, 2026-11-05): switched on, they are a
/// rumble high-pass at 20 Hz and an air low-pass at 20 kHz.
pub(crate) const DEFAULT_BAND_FREQS_HZ: [f32; BAND_COUNT] =
    [20.0, 150.0, 350.0, 1000.0, 3000.0, 5000.0, 20_000.0];
/// Bands 1 and 7 start Off (Bram, 2026-11-05): a fresh EQ is flat and, with no band
/// above the oversampling threshold, adds no latency.
pub(crate) const DEFAULT_BAND_ON: [bool; BAND_COUNT] = [false, true, true, true, true, true, false];
/// Bands 1 and 7 cut at -24 dB/oct (two stages) once switched on.
pub(crate) const DEFAULT_BAND_SLOPES: [f32; BAND_COUNT] = [2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0];

/// A band's default Type: its kind, or Off.
pub(crate) fn default_band_type(band: usize) -> BandType {
    if DEFAULT_BAND_ON[band] {
        BandType::Filter(DEFAULT_BAND_KINDS[band])
    } else {
        BandType::Off
    }
}
pub(crate) const BAND_ZONE_NAMES: [&str; BAND_COUNT] = [
    "Sub", "Bass", "Low Mid", "Mid", "High Mid", "Presence", "Air",
];
/// Default type per band: high-pass and low-pass bookends, a presence
/// shelf, Peaking in between.
pub(crate) const DEFAULT_BAND_KINDS: [FilterKind; BAND_COUNT] = [
    FilterKind::HighPass,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::HighShelf,
    FilterKind::LowPass,
];

pub(crate) const FREQ_MIN_HZ: f64 = 20.0;
pub(crate) const FREQ_MAX_HZ: f64 = 20_000.0;
/// Band and Output Gain range; the host's graph axis spans exactly this.
pub(crate) const GAIN_MIN_DB: f64 = -16.0;
pub(crate) const GAIN_MAX_DB: f64 = 16.0;
/// The Q param spans every type's range; `biquad::eq_q_range` narrows
/// it per type when the band is built.
/// Written out rather than widened from `f32`, so the host reads 0.1,
/// not 0.10000000149.
pub(crate) const Q_MIN: f64 = 0.1;
pub(crate) const Q_MAX: f64 = 18.0;
const _: () = assert!(Q_MIN as f32 == biquad::EQ_Q_MIN && Q_MAX as f32 == biquad::EQ_Q_MAX);
pub(crate) const MIN_SLOPE_STAGES: f64 = 1.0;
pub(crate) const MAX_SLOPE_STAGES: f64 = biquad::MAX_CASCADE_STAGES as f64;

/// A band's "Type" has one more option than `biquad::FilterKind`: `Off`
/// (`0.0`); `1.0..=7.0` map to `FILTER_KIND_ORDER`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum BandType {
    Off,
    Filter(FilterKind),
}

/// The fixed order `BandType`'s integer encoding walks; never reorder
/// once shipped, a saved project's integer depends on it.
pub(crate) const FILTER_KIND_ORDER: [FilterKind; 7] = [
    FilterKind::LowPass,
    FilterKind::HighPass,
    FilterKind::BandPass,
    FilterKind::Notch,
    FilterKind::Peaking,
    FilterKind::LowShelf,
    FilterKind::HighShelf,
];

impl BandType {
    pub(crate) fn from_param_value(v: f64) -> Self {
        let step = v.round() as i64;
        if step <= 0 {
            BandType::Off
        } else {
            match FILTER_KIND_ORDER.get((step - 1) as usize) {
                Some(&kind) => BandType::Filter(kind),
                None => BandType::Filter(*FILTER_KIND_ORDER.last().unwrap()),
            }
        }
    }

    pub(crate) fn to_param_value(self) -> f64 {
        match self {
            BandType::Off => 0.0,
            BandType::Filter(kind) => {
                1.0 + FILTER_KIND_ORDER
                    .iter()
                    .position(|&k| k == kind)
                    .unwrap_or(0) as f64
            }
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            BandType::Off => "Off",
            BandType::Filter(FilterKind::LowPass) => "Low Pass",
            BandType::Filter(FilterKind::HighPass) => "High Pass",
            BandType::Filter(FilterKind::BandPass) => "Band Pass",
            BandType::Filter(FilterKind::Notch) => "Notch",
            BandType::Filter(FilterKind::Peaking) => "Peaking",
            BandType::Filter(FilterKind::LowShelf) => "Low Shelf",
            BandType::Filter(FilterKind::HighShelf) => "High Shelf",
        }
    }
}

/// Which of a band's parameters: the low digit of its ids.
pub(crate) const SLOT_TYPE: u32 = 0;
pub(crate) const SLOT_FREQ: u32 = 1;
pub(crate) const SLOT_GAIN: u32 = 2;
pub(crate) const SLOT_Q: u32 = 3;
pub(crate) const SLOT_SLOPE: u32 = 4;
pub(crate) const SLOT_CHANNEL: u32 = 5;
pub(crate) const BAND_SLOT_COUNT: u32 = 6;

/// A band's Channel values: which part of the stereo image it filters.
pub(crate) const CHANNEL_LABELS: [&str; 3] = ["Stereo", "Mid", "Side"];

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Channel {
    Stereo,
    Mid,
    Side,
}

impl Channel {
    pub(crate) fn from_param_value(v: f32) -> Self {
        match v.round() as i32 {
            1 => Channel::Mid,
            2.. => Channel::Side,
            _ => Channel::Stereo,
        }
    }
}

pub(crate) fn band_param_id(band: usize, slot: u32) -> u32 {
    band as u32 * 10 + slot
}

/// The global parameters, with ids well past any band's range.
pub(crate) const PARAM_OUTPUT_GAIN: u32 = 1000;
pub(crate) const PARAM_MID_GAIN: u32 = 1001;
pub(crate) const PARAM_SIDE_GAIN: u32 = 1002;
pub(crate) const GLOBAL_PARAM_IDS: [u32; 3] = [PARAM_OUTPUT_GAIN, PARAM_MID_GAIN, PARAM_SIDE_GAIN];
/// Mid Gain and Side Gain's range, in dB either way.
pub(crate) const MID_SIDE_GAIN_RANGE_DB: f64 = 16.0;

pub(crate) const TOTAL_PARAM_COUNT: u32 =
    (BAND_COUNT as u32) * BAND_SLOT_COUNT + GLOBAL_PARAM_IDS.len() as u32;

/// What a parameter id names: the one place an id is split into its parts.
#[derive(Clone, Copy)]
pub(crate) enum Param {
    Band { band: usize, slot: u32 },
    OutputGain,
    MidGain,
    SideGain,
}

/// The parameter an id names; `None` for an unknown id. The globals are
/// matched first, so their ids never read as a band's `id / 10`.
pub(crate) fn locate(id: u32) -> Option<Param> {
    match id {
        PARAM_OUTPUT_GAIN => Some(Param::OutputGain),
        PARAM_MID_GAIN => Some(Param::MidGain),
        PARAM_SIDE_GAIN => Some(Param::SideGain),
        _ => {
            let (band, slot) = ((id / 10) as usize, id % 10);
            (band < BAND_COUNT && slot < BAND_SLOT_COUNT).then_some(Param::Band { band, slot })
        }
    }
}

/// A flat `0..TOTAL_PARAM_COUNT` index to the actual param id, the
/// inverse of the id layout, kept in one place.
pub(crate) fn param_id_at_index(index: u32) -> Option<u32> {
    let bands = BAND_COUNT as u32 * BAND_SLOT_COUNT;
    if index < bands {
        Some(band_param_id(
            (index / BAND_SLOT_COUNT) as usize,
            index % BAND_SLOT_COUNT,
        ))
    } else {
        GLOBAL_PARAM_IDS.get((index - bands) as usize).copied()
    }
}

/// Every parameter's description, by id: each band's six, named per band
/// and grouped under its zone, then the three globals.
pub(crate) fn param_spec(id: u32) -> Option<ParamSpec> {
    let (band, slot) = match locate(id)? {
        Param::OutputGain => {
            return Some(ParamSpec::new("Output Gain", GAIN_MIN_DB, GAIN_MAX_DB, 0.0))
        }
        Param::MidGain => return Some(mid_side_gain_spec("Mid Gain")),
        Param::SideGain => return Some(mid_side_gain_spec("Side Gain")),
        Param::Band { band, slot } => (band, slot),
    };
    let (slot_name, spec) = match slot {
        SLOT_TYPE => {
            let default = default_band_type(band).to_param_value();
            let max = FILTER_KIND_ORDER.len() as f64;
            ("Type", ParamSpec::new("", 0.0, max, default).stepped())
        }
        SLOT_FREQ => {
            let default = DEFAULT_BAND_FREQS_HZ[band] as f64;
            (
                "Freq",
                ParamSpec::new("", FREQ_MIN_HZ, FREQ_MAX_HZ, default),
            )
        }
        SLOT_GAIN => ("Gain", ParamSpec::new("", GAIN_MIN_DB, GAIN_MAX_DB, 0.0)),
        SLOT_Q => {
            let default = biquad::eq_default_q(DEFAULT_BAND_KINDS[band]) as f64;
            ("Q", ParamSpec::new("", Q_MIN, Q_MAX, default))
        }
        SLOT_SLOPE => {
            let default = DEFAULT_BAND_SLOPES[band] as f64;
            let spec = ParamSpec::new("", MIN_SLOPE_STAGES, MAX_SLOPE_STAGES, default).stepped();
            ("Slope", spec)
        }
        _ => {
            let max = (CHANNEL_LABELS.len() - 1) as f64;
            ("Channel", ParamSpec::new("", 0.0, max, 0.0).stepped())
        }
    };
    Some(
        spec.with_name(format!("Band {} {slot_name}", band + 1))
            .with_module(BAND_ZONE_NAMES[band]),
    )
}

pub(crate) fn mid_side_gain_spec(name: &'static str) -> ParamSpec {
    ParamSpec::new(name, -MID_SIDE_GAIN_RANGE_DB, MID_SIDE_GAIN_RANGE_DB, 0.0)
}

/// One band's live parameter values, read at coefficient-recompute time,
/// written from `params.flush` or the event stream, never locked.
pub(crate) struct BandParams {
    pub(crate) band_type: AtomicF32,
    pub(crate) freq_hz: AtomicF32,
    pub(crate) gain_db: AtomicF32,
    pub(crate) q: AtomicF32,
    pub(crate) slope_stages: AtomicF32,
    /// An index into `CHANNEL_LABELS`.
    pub(crate) channel: AtomicF32,
}

impl BandParams {
    /// Band `band`'s defaults, the same ones `param_spec` reports.
    pub(crate) fn new(band: usize) -> Self {
        let kind = DEFAULT_BAND_KINDS[band];
        Self {
            band_type: AtomicF32::new(default_band_type(band).to_param_value() as f32),
            freq_hz: AtomicF32::new(DEFAULT_BAND_FREQS_HZ[band]),
            gain_db: AtomicF32::new(0.0),
            q: AtomicF32::new(biquad::eq_default_q(kind)),
            slope_stages: AtomicF32::new(DEFAULT_BAND_SLOPES[band]),
            channel: AtomicF32::new(0.0),
        }
    }
}

impl Shared {
    /// The atomic that holds parameter `param`'s value.
    pub(crate) fn atomic(&self, param: Param) -> Option<&AtomicF32> {
        Some(match param {
            Param::OutputGain => &self.output_gain_db,
            Param::MidGain => &self.mid_gain_db,
            Param::SideGain => &self.side_gain_db,
            Param::Band { band, slot } => {
                let p = &self.band_params[band];
                match slot {
                    SLOT_TYPE => &p.band_type,
                    SLOT_FREQ => &p.freq_hz,
                    SLOT_GAIN => &p.gain_db,
                    SLOT_Q => &p.q,
                    SLOT_SLOPE => &p.slope_stages,
                    SLOT_CHANNEL => &p.channel,
                    _ => return None,
                }
            }
        })
    }
}

pub(crate) fn channel_label(value: f64) -> &'static str {
    CHANNEL_LABELS[(value.round().max(0.0) as usize).min(CHANNEL_LABELS.len() - 1)]
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn id_at(index: u32) -> Option<u32> {
        param_id_at_index(index)
    }

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    /// Applies one `clap.params` value change, shared by the in-block
    /// event stream and `params.flush`.
    fn set_value(&self, param_id: u32, value: f64) {
        if let Some(atomic) = locate(param_id).and_then(|p| self.atomic(p)) {
            atomic.set(value as f32);
        }
    }

    fn value(&self, param_id: u32) -> Option<f64> {
        Some(self.atomic(locate(param_id)?)?.get() as f64)
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match locate(id)? {
            Param::OutputGain | Param::MidGain | Param::SideGain => format!("{value:+.1} dB"),
            Param::Band { slot, .. } => match slot {
                SLOT_TYPE => BandType::from_param_value(value).label().to_string(),
                SLOT_FREQ => format!("{value:.1} Hz"),
                SLOT_GAIN => format!("{value:+.1} dB"),
                SLOT_Q => format!("{value:.2}"),
                SLOT_SLOPE => format!("{} dB/oct", (value.round() as i32) * 12),
                _ => channel_label(value).to_string(),
            },
        })
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        match locate(id)? {
            Param::Band {
                slot: SLOT_CHANNEL, ..
            } => CHANNEL_LABELS
                .iter()
                .position(|l| l.eq_ignore_ascii_case(text.trim()))
                .map(|i| i as f64)
                .or_else(|| clap_plugin_support::parse_leading_number(text)),
            _ => clap_plugin_support::parse_leading_number(text),
        }
    }

    /// No events carry a flush or a preset load: `process` then
    /// re-applies every band from the atomics (see `derived_dirty`).
    fn after_flush_or_load(&self) {
        self.derived_dirty.store(true, Ordering::Release);
    }
}
