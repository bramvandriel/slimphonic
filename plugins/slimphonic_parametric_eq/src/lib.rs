//! The bundled 7-band parametric EQ, a CLAP effect in Rust built on
//! `crates/biquad`. Raw ABI structs come from `crates/clap_abi`; the
//! binary is committed, not built by the main `cargo build`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap parametric_eq
//!
//! Whenever an active band's frequency crosses roughly a quarter of the
//! session rate the whole cascade runs at 2x (`oversample.rs`); the
//! added latency is reported via `clap.latency` and `request_restart`
//! asks the host to re-query. Minimum-phase IIR only, no linear-phase
//! FFT mode: at the 512-2048-tap impulse lengths one could afford, it
//! resolves low bands worse than the biquads, for 5-40 ms of latency and
//! pre-ringing. Every parameter is a plain atomic read fresh each
//! block; nothing allocates on the audio thread.
//!
//! Main-thread callbacks (`state_load`, `params.*`, `latency.get`) touch
//! only atomics; a preset load flags `derived_dirty` and `process`
//! re-applies every band (see `Shared`). The total response is offered to
//! the host as a `clap.mini-curve-display/3` curve (`mini_curve.rs`).

#[cfg(test)]
mod mid_side_tests;
mod mini_curve;
mod oversample;
#[cfg(test)]
mod param_tests;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

use biquad::{EqBand, FilterKind, OnePoleSmoother, ParamEvent, ParamEventKind};
use oversample::{Oversample2x, OVERSAMPLE_LATENCY_SAMPLES};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, returns_true, write_c_string, Instance,
    LatencyCell, ParamEvents, ParamSpec, PluginInfo, PluginLatency, PluginParams, SegmentWalker,
};

// Band layout, defaults, and parameter identity

/// 7 bands in a fixed order (the low digit of each band's param ids),
/// with default seed frequencies spread across the spectrum.
const BAND_COUNT: usize = 7;
/// Bands 1 and 7 wait at the range's ends (Bram, 2026-11-05): switched on, they are a
/// rumble high-pass at 20 Hz and an air low-pass at 20 kHz.
const DEFAULT_BAND_FREQS_HZ: [f32; BAND_COUNT] =
    [20.0, 150.0, 350.0, 1000.0, 3000.0, 5000.0, 20_000.0];
/// Bands 1 and 7 start Off (Bram, 2026-11-05): a fresh EQ is flat and, with no band
/// above the oversampling threshold, adds no latency.
const DEFAULT_BAND_ON: [bool; BAND_COUNT] = [false, true, true, true, true, true, false];
/// Bands 1 and 7 cut at -24 dB/oct (two stages) once switched on.
const DEFAULT_BAND_SLOPES: [f32; BAND_COUNT] = [2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0];

/// A band's default Type: its kind, or Off.
fn default_band_type(band: usize) -> BandType {
    if DEFAULT_BAND_ON[band] {
        BandType::Filter(DEFAULT_BAND_KINDS[band])
    } else {
        BandType::Off
    }
}
const BAND_ZONE_NAMES: [&str; BAND_COUNT] = [
    "Sub", "Bass", "Low Mid", "Mid", "High Mid", "Presence", "Air",
];
/// Default type per band: high-pass and low-pass bookends, a presence
/// shelf, Peaking in between.
const DEFAULT_BAND_KINDS: [FilterKind; BAND_COUNT] = [
    FilterKind::HighPass,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::Peaking,
    FilterKind::HighShelf,
    FilterKind::LowPass,
];

/// The longest stretch rendered at once, so scratch buffers are sized once;
/// a longer block is rendered in chunks of this many frames.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Roughly fs/4: where a band's response starts skewing visibly under
/// the bilinear transform.
const OVERSAMPLE_THRESHOLD_FRACTION: f32 = 0.25;
/// Hysteresis around the threshold: 2x switches on above `threshold ×
/// 1.05` and off again only below `threshold × 0.95`, so a band automated
/// around 12 kHz at 48 kHz doesn't toggle it (and the latency) back and
/// forth.
const OVERSAMPLE_ON_FACTOR: f32 = 1.05;
const OVERSAMPLE_OFF_FACTOR: f32 = 0.95;
/// How long a switch in or out of 2x crossfades from the old path to the
/// new one, so the new path's fresh filter state doesn't click. The two
/// paths differ in latency (`OVERSAMPLE_LATENCY_SAMPLES` for 2x, none for
/// 1x), so the fade briefly blends two slightly offset signals: accepted,
/// and far better than the click it replaces.
const SWITCH_CROSSFADE_MS: f64 = 5.0;

const FREQ_MIN_HZ: f64 = 20.0;
const FREQ_MAX_HZ: f64 = 20_000.0;
/// Band and Output Gain range; the host's graph axis spans exactly this.
const GAIN_MIN_DB: f64 = -16.0;
const GAIN_MAX_DB: f64 = 16.0;
/// The Q param spans every type's range; `biquad::eq_q_range` narrows
/// it per type when the band is built.
/// Written out rather than widened from `f32`, so the host reads 0.1,
/// not 0.10000000149.
const Q_MIN: f64 = 0.1;
const Q_MAX: f64 = 18.0;
const _: () = assert!(Q_MIN as f32 == biquad::EQ_Q_MIN && Q_MAX as f32 == biquad::EQ_Q_MAX);
const MIN_SLOPE_STAGES: f64 = 1.0;
const MAX_SLOPE_STAGES: f64 = biquad::MAX_CASCADE_STAGES as f64;

/// A band's "Type" has one more option than `biquad::FilterKind`: `Off`
/// (`0.0`); `1.0..=7.0` map to `FILTER_KIND_ORDER`.
#[derive(Clone, Copy, PartialEq)]
enum BandType {
    Off,
    Filter(FilterKind),
}

/// The fixed order `BandType`'s integer encoding walks; never reorder
/// once shipped, a saved project's integer depends on it.
const FILTER_KIND_ORDER: [FilterKind; 7] = [
    FilterKind::LowPass,
    FilterKind::HighPass,
    FilterKind::BandPass,
    FilterKind::Notch,
    FilterKind::Peaking,
    FilterKind::LowShelf,
    FilterKind::HighShelf,
];

impl BandType {
    fn from_param_value(v: f64) -> Self {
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

    fn to_param_value(self) -> f64 {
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

    fn label(self) -> &'static str {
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
const SLOT_TYPE: u32 = 0;
const SLOT_FREQ: u32 = 1;
const SLOT_GAIN: u32 = 2;
const SLOT_Q: u32 = 3;
const SLOT_SLOPE: u32 = 4;
const SLOT_CHANNEL: u32 = 5;
const BAND_SLOT_COUNT: u32 = 6;

/// A band's Channel values: which part of the stereo image it filters.
const CHANNEL_LABELS: [&str; 3] = ["Stereo", "Mid", "Side"];

#[derive(Clone, Copy, PartialEq)]
enum Channel {
    Stereo,
    Mid,
    Side,
}

impl Channel {
    fn from_param_value(v: f32) -> Self {
        match v.round() as i32 {
            1 => Channel::Mid,
            2.. => Channel::Side,
            _ => Channel::Stereo,
        }
    }
}

/// How long a Channel change takes to fade the band to bypass, and again to
/// fade it in at the new Channel (a band switches Channel exactly at bypass).
const CHANNEL_FADE_MS: f64 = 5.0;

fn band_param_id(band: usize, slot: u32) -> u32 {
    band as u32 * 10 + slot
}

/// The global parameters, with ids well past any band's range.
const PARAM_OUTPUT_GAIN: u32 = 1000;
const PARAM_MID_GAIN: u32 = 1001;
const PARAM_SIDE_GAIN: u32 = 1002;
const GLOBAL_PARAM_IDS: [u32; 3] = [PARAM_OUTPUT_GAIN, PARAM_MID_GAIN, PARAM_SIDE_GAIN];
/// Mid Gain and Side Gain's range, in dB either way.
const MID_SIDE_GAIN_RANGE_DB: f64 = 16.0;

const TOTAL_PARAM_COUNT: u32 =
    (BAND_COUNT as u32) * BAND_SLOT_COUNT + GLOBAL_PARAM_IDS.len() as u32;

/// What a parameter id names: the one place an id is split into its parts.
#[derive(Clone, Copy)]
enum Param {
    Band { band: usize, slot: u32 },
    OutputGain,
    MidGain,
    SideGain,
}

/// The parameter an id names; `None` for an unknown id. The globals are
/// matched first, so their ids never read as a band's `id / 10`.
fn locate(id: u32) -> Option<Param> {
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
fn param_id_at_index(index: u32) -> Option<u32> {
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
fn param_spec(id: u32) -> Option<ParamSpec> {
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

fn mid_side_gain_spec(name: &'static str) -> ParamSpec {
    ParamSpec::new(name, -MID_SIDE_GAIN_RANGE_DB, MID_SIDE_GAIN_RANGE_DB, 0.0)
}

// Plugin state

/// One band's live parameter values, read at coefficient-recompute time,
/// written from `params.flush` or the event stream, never locked.
struct BandParams {
    band_type: AtomicF32,
    freq_hz: AtomicF32,
    gain_db: AtomicF32,
    q: AtomicF32,
    slope_stages: AtomicF32,
    /// An index into `CHANNEL_LABELS`.
    channel: AtomicF32,
}

impl BandParams {
    /// Band `band`'s defaults, the same ones `param_spec` reports.
    fn new(band: usize) -> Self {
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

const SMOOTHING_TIME_CONSTANT_MS: f32 = 10.0;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: LatencyCell,
    /// Set when params changed without events (`state_load`, `params.flush`
    /// from the main thread); `process` then re-applies every band from the
    /// atomics.
    derived_dirty: AtomicBool,
    band_params: [BandParams; BAND_COUNT],
    output_gain_db: AtomicF32,
    /// Mid Gain and Side Gain: one gain per lane, applied after the bands.
    mid_gain_db: AtomicF32,
    side_gain_db: AtomicF32,
    /// The session rate `activate` was given, for the mini curve (main
    /// thread), which computes the response the audio path runs.
    sample_rate: AtomicF32,
    /// The `clap.mini-curve-display` state.
    curve: clap_plugin_support::MiniCurveHost,
}

impl Shared {
    /// Band `i` built fresh from its atomics at `sample_rate`. `EqBand`
    /// holds no heap memory, so building one in place never allocates.
    fn build_band(&self, i: usize, sample_rate: f64) -> EqBand {
        let p = &self.band_params[i];
        let band_type = BandType::from_param_value(p.band_type.get() as f64);
        let kind = match band_type {
            BandType::Off => FilterKind::Peaking, // inert while Off — see `process`'s own bypass check
            BandType::Filter(k) => k,
        };
        let stages = p
            .slope_stages
            .get()
            .round()
            .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
        EqBand::new(
            kind,
            p.freq_hz.get(),
            p.gain_db.get(),
            p.q.get(),
            stages,
            sample_rate as f32,
            SMOOTHING_TIME_CONSTANT_MS,
        )
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl Shared {
    /// The atomic that holds parameter `param`'s value.
    fn atomic(&self, param: Param) -> Option<&AtomicF32> {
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

fn channel_label(value: f64) -> &'static str {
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
                .map(|i| i as f64),
            _ => clap_plugin_support::parse_leading_number(text),
        }
    }

    /// No events carry a flush or a preset load: `process` then
    /// re-applies every band from the atomics (see `derived_dirty`).
    fn after_flush_or_load(&self) {
        self.derived_dirty.store(true, Ordering::Release);
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// Both paths' bands, built at `activate()` (`None` before): index 0
    /// runs at the session rate, index 1 at double it. Only the active one
    /// runs, except during a switch's crossfade; both follow every param
    /// change.
    paths: Option<Box<[BandSet; 2]>>,
    /// Each channel's last built band type, so `process()` only touches
    /// `set_kind`/`set_stage_count` on an actual change (a type change has
    /// no glide).
    last_band_type: [BandType; BAND_COUNT],
    last_slope_stages: [usize; BAND_COUNT],
    /// The 2x-oversampling stage, one per channel.
    oversample_l: Oversample2x,
    oversample_r: Oversample2x,
    /// Whether the 2x path is the active one; also what `clap.latency`
    /// reports off.
    oversampling_active: bool,
    /// Samples left in a switch's crossfade from the other path to the
    /// active one (0: none), out of `crossfade_len`.
    crossfade_remaining: usize,
    crossfade_len: usize,
    /// The other path's output during a crossfade, sized once.
    crossfade_l: Vec<f32>,
    crossfade_r: Vec<f32>,
    /// Scratch for the 2x-rate signal, sized once.
    os_scratch_l: Vec<f32>,
    os_scratch_r: Vec<f32>,
    /// The block's param events, time-sorted: a re-apply's first, then the
    /// host's. A segment's slice of it goes to each band's render.
    events: ParamEvents,
    /// Mid Gain and Side Gain as linear gains, smoothed.
    mid_gain: OnePoleSmoother,
    side_gain: OnePoleSmoother,
}

/// One band's Channel and its fade: `channel` is what it filters now, `target`
/// what the stored Channel asks for. While they differ the band fades to bypass
/// (`pos` counts down to 0), switches there, and fades in (`pos` counts up to
/// the path's `fade_len`); `pos == fade_len` and no difference is steady.
#[derive(Clone, Copy)]
struct ChannelFade {
    channel: Channel,
    target: Channel,
    pos: usize,
}

/// A fade's wet weight over a piece: `pos / fade_len` at the piece's first frame,
/// moving one frame's step per frame (down while fading out, up while fading in).
#[derive(Clone, Copy)]
struct Ramp {
    pos: usize,
    up: bool,
    len: usize,
}

impl Ramp {
    fn at(&self, i: usize) -> f32 {
        let pos = if self.up {
            (self.pos + i).min(self.len)
        } else {
            self.pos - i
        };
        pos as f32 / self.len as f32
    }
}

/// One path's bands: an `EqBand` per band per channel (independent state,
/// shared targets), all at one rate. Plain arrays, so rebuilding in place
/// never allocates. A Mid or Side band filters one lane with one of its two
/// instances and leaves the other idle, so a switch rebuilds both.
struct BandSet {
    l: [EqBand; BAND_COUNT],
    r: [EqBand; BAND_COUNT],
    rate: f64,
    /// `CHANNEL_FADE_MS` in this path's frames: each path counts its own.
    fade_len: usize,
    fades: [ChannelFade; BAND_COUNT],
    /// A band just switched on from Off, which dropped its Freq/Gain/Q events
    /// meanwhile: its next render starts by gliding to the atomics.
    catch_up: [bool; BAND_COUNT],
    /// A fading band's input, to blend its output with.
    band_in_l: Vec<f32>,
    band_in_r: Vec<f32>,
}

impl BandSet {
    /// Built at `activate`; `max_frames` is the longest slice this path renders.
    fn new(shared: &Shared, rate: f64, max_frames: usize) -> Self {
        let fade_len = ((CHANNEL_FADE_MS / 1000.0 * rate) as usize).max(1);
        let mut set = Self {
            l: std::array::from_fn(|i| shared.build_band(i, rate)),
            r: std::array::from_fn(|i| shared.build_band(i, rate)),
            rate,
            fade_len,
            catch_up: [false; BAND_COUNT],
            fades: [ChannelFade {
                channel: Channel::Stereo,
                target: Channel::Stereo,
                pos: fade_len,
            }; BAND_COUNT],
            band_in_l: vec![0.0; max_frames],
            band_in_r: vec![0.0; max_frames],
        };
        set.rebuild(shared);
        set
    }

    /// Band `band` rebuilt from its atomics, both instances current, with
    /// fresh state and no fade, at the stored Channel.
    fn rebuild_band(&mut self, shared: &Shared, band: usize) {
        self.l[band] = shared.build_band(band, self.rate);
        self.r[band] = shared.build_band(band, self.rate);
        let channel = Channel::from_param_value(shared.band_params[band].channel.get());
        self.fades[band] = ChannelFade {
            channel,
            target: channel,
            pos: self.fade_len,
        };
    }

    /// Every band rebuilt from its atomics, with fresh state.
    fn rebuild(&mut self, shared: &Shared) {
        for band in 0..BAND_COUNT {
            self.rebuild_band(shared, band);
        }
    }

    /// Band `band` after a Type, Slope or Channel change (or a re-apply): its
    /// kind and stages, a switched-on Off band marked to catch up with the
    /// atomics, and the Channel it fades towards. An Off band has nothing to fade.
    fn apply_band(
        &mut self,
        shared: &Shared,
        band: usize,
        (band_type, stages): (BandType, usize),
        was_off: bool,
    ) {
        if let BandType::Filter(kind) = band_type {
            for bands in [&mut self.l, &mut self.r] {
                bands[band].set_kind(kind);
                bands[band].set_stage_count(stages);
            }
        }
        self.catch_up[band] |= was_off && band_type != BandType::Off;
        let channel = Channel::from_param_value(shared.band_params[band].channel.get());
        let fade = &mut self.fades[band];
        fade.target = channel;
        if band_type == BandType::Off {
            *fade = ChannelFade {
                channel,
                target: channel,
                pos: self.fade_len,
            };
        }
    }

    /// Clears every band's state and ends every fade at the stored Channel.
    fn reset(&mut self, shared: &Shared) {
        for band in 0..BAND_COUNT {
            let stored = Channel::from_param_value(shared.band_params[band].channel.get());
            if self.fades[band].channel == stored {
                self.l[band].reset();
                self.r[band].reset();
                self.fades[band].target = stored;
                self.fades[band].pos = self.fade_len;
            } else {
                self.rebuild_band(shared, band);
            }
        }
    }

    /// Runs every band that isn't Off over `l`/`r` in place. `events` are
    /// the ones landing on the first frame (a segment's own). A band whose
    /// Channel is changing is cut at the frame its fade reaches bypass; the
    /// second piece gets no events.
    fn process(
        &mut self,
        shared: &Shared,
        l: &mut [f32],
        r: &mut [f32],
        band_types: &[BandType; BAND_COUNT],
        events: &[clap_plugin_support::ParamEvent],
    ) {
        for (band, band_type) in band_types.iter().enumerate() {
            if *band_type == BandType::Off {
                continue;
            }
            let (mut start, mut events) = (0, events);
            while start < l.len() {
                let fade = self.fades[band];
                let switching = fade.channel != fade.target;
                let end = if switching {
                    (start + fade.pos).min(l.len())
                } else {
                    l.len()
                };
                if end > start {
                    let steady = !switching && fade.pos == self.fade_len;
                    let ramp = (!steady).then_some(Ramp {
                        pos: fade.pos,
                        up: !switching,
                        len: self.fade_len,
                    });
                    self.render_band(
                        shared,
                        band,
                        fade.channel,
                        (&mut l[start..end], &mut r[start..end]),
                        events,
                        ramp,
                    );
                    events = &[];
                }
                let fade = &mut self.fades[band];
                let moved = end - start;
                fade.pos = if switching {
                    fade.pos - moved
                } else {
                    (fade.pos + moved).min(self.fade_len)
                };
                if switching && fade.pos == 0 {
                    // Both instances: the idle one missed every event.
                    let target = fade.target;
                    self.rebuild_band(shared, band);
                    self.fades[band] = ChannelFade {
                        channel: target,
                        target,
                        pos: 0,
                    };
                }
                start = end;
            }
        }
    }

    /// One band over a piece at `channel`: Stereo filters left and right, Mid
    /// and Side encode (mid = (L + R) / 2, side = (L - R) / 2), filter that
    /// lane and decode. With a `ramp` the output is blended with the input,
    /// `in + w * (band - in)`.
    fn render_band(
        &mut self,
        shared: &Shared,
        band: usize,
        channel: Channel,
        (l, r): (&mut [f32], &mut [f32]),
        events: &[clap_plugin_support::ParamEvent],
        ramp: Option<Ramp>,
    ) {
        let n = l.len();
        if ramp.is_some() {
            self.band_in_l[..n].copy_from_slice(l);
            self.band_in_r[..n].copy_from_slice(r);
        }
        let p = &shared.band_params[band];
        let catch_up = std::mem::take(&mut self.catch_up[band]);
        let band_events = || {
            let catch_up = [
                (ParamEventKind::Freq, p.freq_hz.get()),
                (ParamEventKind::Gain, p.gain_db.get()),
                (ParamEventKind::Q, p.q.get()),
            ]
            .into_iter()
            .filter(move |_| catch_up)
            .map(|(kind, value)| ParamEvent {
                sample_offset: 0,
                kind,
                value,
            });
            catch_up.chain(band_events(events, band))
        };
        match channel {
            Channel::Stereo => {
                biquad::process_block_events(&mut self.l[band], l, band_events());
                biquad::process_block_events(&mut self.r[band], r, band_events());
            }
            Channel::Mid | Channel::Side => {
                encode_mid_side(l, r);
                if channel == Channel::Mid {
                    biquad::process_block_events(&mut self.l[band], l, band_events());
                } else {
                    biquad::process_block_events(&mut self.r[band], r, band_events());
                }
                decode_mid_side(l, r);
            }
        }
        if let Some(ramp) = ramp {
            for i in 0..n {
                let w = ramp.at(i);
                l[i] = self.band_in_l[i] + w * (l[i] - self.band_in_l[i]);
                r[i] = self.band_in_r[i] + w * (r[i] - self.band_in_r[i]);
            }
        }
    }
}

/// Left and right to mid and side, in place.
fn encode_mid_side(l: &mut [f32], r: &mut [f32]) {
    for (l, r) in l.iter_mut().zip(r.iter_mut()) {
        (*l, *r) = ((*l + *r) * 0.5, (*l - *r) * 0.5);
    }
}

/// Mid and side back to left and right, in place.
fn decode_mid_side(m: &mut [f32], s: &mut [f32]) {
    for (m, s) in m.iter_mut().zip(s.iter_mut()) {
        (*m, *s) = (*m + *s, *m - *s);
    }
}

impl AudioState {
    /// Whether the 2x path should be active: some band that isn't Off
    /// sits above the threshold, with hysteresis around it (see
    /// `OVERSAMPLE_ON_FACTOR`).
    fn wants_oversampling(&self, shared: &Shared) -> bool {
        let factor = if self.oversampling_active {
            OVERSAMPLE_OFF_FACTOR
        } else {
            OVERSAMPLE_ON_FACTOR
        };
        let limit = self.sample_rate as f32 * OVERSAMPLE_THRESHOLD_FRACTION * factor;
        // Reads the type atomic fresh, since `last_band_type` may be stale
        // within a rebuild.
        (0..BAND_COUNT).any(|i| {
            let band_type =
                BandType::from_param_value(shared.band_params[i].band_type.get() as f64);
            band_type != BandType::Off && shared.band_params[i].freq_hz.get() > limit
        })
    }

    /// `activate()`: both paths built at their rates, the active one chosen
    /// from the params (no hysteresis yet: nothing was active before).
    fn build_paths(&mut self, shared: &Shared) {
        self.oversampling_active = false;
        self.oversampling_active = self.wants_oversampling(shared);
        self.paths = Some(Box::new([
            BandSet::new(shared, self.sample_rate, MAX_BLOCK_FRAMES),
            BandSet::new(shared, self.sample_rate * 2.0, MAX_BLOCK_FRAMES * 2),
        ]));
        self.snap_mid_side_gains(shared);
        self.oversample_l.reset();
        self.oversample_r.reset();
        self.crossfade_remaining = 0;
        self.crossfade_len = ((SWITCH_CROSSFADE_MS / 1000.0 * self.sample_rate) as usize).max(1);
        for i in 0..BAND_COUNT {
            self.last_band_type[i] =
                BandType::from_param_value(shared.band_params[i].band_type.get() as f64);
            self.last_slope_stages[i] = shared.band_params[i]
                .slope_stages
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32)
                as usize;
        }
    }

    /// Mid Gain and Side Gain jump to their stored values (activate, reset).
    fn snap_mid_side_gains(&mut self, shared: &Shared) {
        let rate = self.sample_rate as f32;
        let gain = |db: &AtomicF32| decibel::db_to_gain(db.get());
        self.mid_gain =
            OnePoleSmoother::new(gain(&shared.mid_gain_db), SMOOTHING_TIME_CONSTANT_MS, rate);
        self.side_gain =
            OnePoleSmoother::new(gain(&shared.side_gain_db), SMOOTHING_TIME_CONSTANT_MS, rate);
    }

    /// Switches the active path: the one switched to is rebuilt in place
    /// from the params (its state has been idle, so it starts fresh; the
    /// oversampler too when that's the 2x path), and the output crossfades
    /// to it from the old path over `SWITCH_CROSSFADE_MS`. No allocation.
    fn switch_oversampling(&mut self, shared: &Shared, active: bool) {
        self.oversampling_active = active;
        if let Some(paths) = self.paths.as_mut() {
            paths[usize::from(active)].rebuild(shared);
        }
        if active {
            self.oversample_l.reset();
            self.oversample_r.reset();
        }
        self.crossfade_remaining = self.crossfade_len;
    }

    /// A re-apply's events into the cleared event list: every band's
    /// Freq/Gain/Q from its atomics, at frame 0. Returns how many.
    fn push_reapply(&mut self, shared: &Shared) -> usize {
        for (band, p) in shared.band_params.iter().enumerate() {
            let base = band as u32 * 10;
            self.events
                .push((0, base + SLOT_FREQ, p.freq_hz.get() as f64));
            self.events
                .push((0, base + SLOT_GAIN, p.gain_db.get() as f64));
            self.events.push((0, base + SLOT_Q, p.q.get() as f64));
        }
        self.events.len()
    }

    /// Applies `params` (indices into this block's events), whose first
    /// `reapplied` are a re-apply's: the host's events into the atomics,
    /// then the Type/Slope/Channel changes (no glide) of the bands they name, or of
    /// every band on a re-apply, and a switch into or out of 2x.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>, reapplied: usize) {
        let mut changed = [reapplied > 0; BAND_COUNT];
        // A re-apply's values were read from the atomics, so they are never
        // written back: a state load or flush landing since would be undone
        // (and saved), where left alone it re-applies next block.
        for &(_, id, value) in &self.events[params.start + reapplied..params.end] {
            shared.set_value(id, value);
            if let Some(Param::Band {
                band,
                slot: SLOT_TYPE | SLOT_SLOPE | SLOT_CHANNEL,
            }) = locate(id)
            {
                changed[band] = true;
            }
        }
        for band in (0..BAND_COUNT).filter(|&b| changed[b]) {
            let band_type =
                BandType::from_param_value(shared.band_params[band].band_type.get() as f64);
            let stages = shared.band_params[band]
                .slope_stages
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
            let was_off = self.last_band_type[band] == BandType::Off;
            self.last_band_type[band] = band_type;
            self.last_slope_stages[band] = stages;
            if let Some(paths) = self.paths.as_mut() {
                for path in paths.iter_mut() {
                    path.apply_band(shared, band, (band_type, stages), was_off);
                }
            }
        }

        let wants = self.wants_oversampling(shared);
        if wants != self.oversampling_active {
            // The whole plugin goes in or out of 2x as band frequencies cross
            // ~fs/4 (with hysteresis), crossfading between the two paths.
            self.switch_oversampling(shared, wants);
        }
    }

    /// Renders `input` to `out` after a segment's `params`, in chunks that fit
    /// the scratch buffers; only the first chunk carries the band events.
    fn render_segment(
        &mut self,
        shared: &Shared,
        input: (&[f32], &[f32]),
        out: (&mut [f32], &mut [f32]),
        params: std::ops::Range<usize>,
    ) {
        let mut params = params;
        let mut start = 0;
        while start < input.0.len() {
            let end = (start + MAX_BLOCK_FRAMES).min(input.0.len());
            self.render_chunk(
                shared,
                (&input.0[start..end], &input.1[start..end]),
                (&mut out.0[start..end], &mut out.1[start..end]),
                std::mem::take(&mut params),
            );
            start = end;
        }
    }

    /// One chunk: the input through the active path (and, during a switch's
    /// crossfade, the old path too, fading from it), then Output Gain.
    fn render_chunk(
        &mut self,
        shared: &Shared,
        (in_l, in_r): (&[f32], &[f32]),
        (out_l, out_r): (&mut [f32], &mut [f32]),
        params: std::ops::Range<usize>,
    ) {
        let n = in_l.len();
        out_l.copy_from_slice(in_l);
        out_r.copy_from_slice(in_r);
        let crossfading = self.crossfade_remaining > 0;
        if crossfading {
            self.crossfade_l[..n].copy_from_slice(in_l);
            self.crossfade_r[..n].copy_from_slice(in_r);
        }
        let active = self.oversampling_active;
        for oversampled in [false, true] {
            if oversampled == active {
                self.run_path(shared, oversampled, out_l, out_r, params.clone());
            } else if crossfading {
                let mut old_l = std::mem::take(&mut self.crossfade_l);
                let mut old_r = std::mem::take(&mut self.crossfade_r);
                self.run_path(
                    shared,
                    oversampled,
                    &mut old_l[..n],
                    &mut old_r[..n],
                    params.clone(),
                );
                self.crossfade_l = old_l;
                self.crossfade_r = old_r;
            }
        }
        if crossfading {
            let len = self.crossfade_len as f32;
            for i in 0..n {
                let done = self.crossfade_len - self.crossfade_remaining.saturating_sub(i);
                let t = (done as f32 / len).min(1.0);
                out_l[i] = self.crossfade_l[i] + (out_l[i] - self.crossfade_l[i]) * t;
                out_r[i] = self.crossfade_r[i] + (out_r[i] - self.crossfade_r[i]) * t;
            }
            self.crossfade_remaining = self.crossfade_remaining.saturating_sub(n);
        }
        self.apply_mid_side_gains(shared, out_l, out_r);
        let out_gain = decibel::db_to_gain(shared.output_gain_db.get());
        if out_gain != 1.0 {
            for i in 0..n {
                out_l[i] *= out_gain;
                out_r[i] *= out_gain;
            }
        }
    }

    /// Mid Gain and Side Gain over the finished chunk, each smoothed per sample;
    /// nothing at all while both sit at exactly 0 dB.
    fn apply_mid_side_gains(&mut self, shared: &Shared, l: &mut [f32], r: &mut [f32]) {
        self.mid_gain
            .set_target(decibel::db_to_gain(shared.mid_gain_db.get()));
        self.side_gain
            .set_target(decibel::db_to_gain(shared.side_gain_db.get()));
        let settled = |g: &OnePoleSmoother| g.value() == 1.0 && g.target() == 1.0;
        if settled(&self.mid_gain) && settled(&self.side_gain) {
            return;
        }
        encode_mid_side(l, r);
        for (m, s) in l.iter_mut().zip(r.iter_mut()) {
            *m *= self.mid_gain.tick();
            *s *= self.side_gain.tick();
        }
        decode_mid_side(l, r);
        // The exponential's last ulp never closes; stop short of it.
        for g in [&mut self.mid_gain, &mut self.side_gain] {
            if (g.value() - g.target()).abs() < 1e-6 {
                g.snap(g.target());
            }
        }
    }

    /// Runs path `oversampled` over `l`/`r` in place; the events in `params`
    /// land on the first frame.
    fn run_path(
        &mut self,
        shared: &Shared,
        oversampled: bool,
        l: &mut [f32],
        r: &mut [f32],
        params: std::ops::Range<usize>,
    ) {
        let Some(paths) = self.paths.as_mut() else {
            return;
        };
        if !oversampled {
            paths[0].process(shared, l, r, &self.last_band_type, &self.events[params]);
            return;
        }
        let os_len = l.len() * 2;
        self.oversample_l
            .upsample(l, &mut self.os_scratch_l[..os_len]);
        self.oversample_r
            .upsample(r, &mut self.os_scratch_r[..os_len]);
        paths[1].process(
            shared,
            &mut self.os_scratch_l[..os_len],
            &mut self.os_scratch_r[..os_len],
            &self.last_band_type,
            &self.events[params],
        );
        self.oversample_l
            .downsample(&self.os_scratch_l[..os_len], l);
        self.oversample_r
            .downsample(&self.os_scratch_r[..os_len], r);
    }

    /// The reported `clap.latency`: the oversampling latency when active.
    fn current_latency_samples(&self) -> u32 {
        if self.oversampling_active {
            OVERSAMPLE_LATENCY_SAMPLES
        } else {
            0
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    Instance::new(
        host,
        Shared {
            latency: LatencyCell::new(0),
            derived_dirty: AtomicBool::new(false),
            band_params: std::array::from_fn(BandParams::new),
            output_gain_db: AtomicF32::new(0.0),
            mid_gain_db: AtomicF32::new(0.0),
            side_gain_db: AtomicF32::new(0.0),
            sample_rate: AtomicF32::new(48_000.0),
            curve: clap_plugin_support::MiniCurveHost::new(),
        },
        AudioState {
            sample_rate: 48_000.0,
            paths: None,
            last_band_type: std::array::from_fn(|i| BandType::Filter(DEFAULT_BAND_KINDS[i])),
            last_slope_stages: [1; BAND_COUNT],
            oversample_l: Oversample2x::new(),
            oversample_r: Oversample2x::new(),
            oversampling_active: false,
            crossfade_remaining: 0,
            crossfade_len: 1,
            crossfade_l: vec![0.0; MAX_BLOCK_FRAMES],
            crossfade_r: vec![0.0; MAX_BLOCK_FRAMES],
            os_scratch_l: vec![0.0; MAX_BLOCK_FRAMES * 2],
            os_scratch_r: vec![0.0; MAX_BLOCK_FRAMES * 2],
            events: ParamEvents::new(),
            mid_gain: OnePoleSmoother::new(1.0, SMOOTHING_TIME_CONSTANT_MS, 48_000.0),
            side_gain: OnePoleSmoother::new(1.0, SMOOTHING_TIME_CONSTANT_MS, 48_000.0),
        },
    )
}

// DSP: applying events + coefficient refresh

/// The Freq/Gain/Q events of `band` in `events`, all on the first frame (a
/// segment starts where its events land; Type and Slope have no glide).
fn band_events(
    events: &[clap_plugin_support::ParamEvent],
    band: usize,
) -> impl Iterator<Item = ParamEvent> + '_ {
    events
        .iter()
        .filter_map(move |&(_, id, value)| match locate(id)? {
            Param::Band { band: b, .. } if b == band => decode_band_event(id, 0, value),
            _ => None,
        })
}

/// A CLAP param event as a `biquad::ParamEvent` if it targets Freq/Gain/Q
/// (Type and Slope have no glide and are handled separately).
fn decode_band_event(param_id: u32, sample_offset: usize, value: f64) -> Option<ParamEvent> {
    let Some(Param::Band { slot, .. }) = locate(param_id) else {
        return None;
    };
    let kind = match slot {
        SLOT_FREQ => ParamEventKind::Freq,
        SLOT_GAIN => ParamEventKind::Gain,
        SLOT_Q => ParamEventKind::Q,
        _ => return None,
    };
    Some(ParamEvent {
        sample_offset,
        kind,
        value: value as f32,
    })
}

// clap_plugin vtable

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0);
        shared.sample_rate.set(inst.sample_rate as f32);
        inst.build_paths(shared);
        shared.latency.set(inst.current_latency_samples());
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        inst.paths = None;
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        let shared = Plugin::shared_of(plugin);
        if let Some(paths) = inst.paths.as_mut() {
            for path in paths.iter_mut() {
                path.reset(shared);
            }
        }
        inst.snap_mid_side_gains(shared);
        inst.oversample_l.reset();
        inst.oversample_r.reset();
        inst.crossfade_remaining = 0;
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
        let host = Plugin::host_of(plugin);
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        // Params changed without events (a preset or project load, a main-thread
        // flush): glide every band to its atomics and re-apply Type/Slope. The
        // re-apply is the block's first `reapplied` events, at frame 0 (the
        // sort is stable, so they stay first).
        inst.events.clear();
        let mut reapplied = if shared.derived_dirty.swap(false, Ordering::AcqRel) {
            inst.push_reapply(shared)
        } else {
            0
        };
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        // Any band or Output Gain event, or a re-apply: the curve moved.
        if !inst.events.is_empty() {
            mini_curve::note_moved(plugin);
        }

        let silent = proc.audio_inputs_count == 0
            || proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_inputs).channel_count < 2
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_inputs).data32.is_null()
            || (*proc.audio_outputs).data32.is_null();
        if silent {
            // No audio to render: every event still lands in the atomics and bands.
            inst.apply_params(shared, 0..inst.events.len(), reapplied);
            shared.latency.publish(host, inst.current_latency_samples());
            return CLAP_PROCESS_CONTINUE;
        }
        let input = &*proc.audio_inputs;
        let output = &mut *proc.audio_outputs;
        let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
        let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(
                shared,
                segment.params.clone(),
                std::mem::take(&mut reapplied),
            );
            let f = segment.frames;
            inst.render_segment(
                shared,
                (&in_l[f.clone()], &in_r[f.clone()]),
                (&mut out_l[f.clone()], &mut out_r[f]),
                segment.params,
            );
        }
        shared.latency.publish(host, inst.current_latency_samples());

        // Nothing here outlasts its input by more than its filters'
        // ringing: once input and output are quiet, the host may stop
        // calling until input returns.
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
    })
}

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (
                CLAP_EXT_MINI_CURVE_DISPLAY,
                ext(clap_plugin_support::mini_curve_ext::<mini_curve::Curve>()),
            ),
        ],
    )
}

// clap.audio-ports: one stereo input, one stereo output

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

/// The generic `clap.params`, with `flush` also marking the curve: a
/// bypassed slot gets its param changes through `flush` alone, with no
/// `process` to notice the band moved.
static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    flush: params_flush,
    ..Plugin::params_ext()
};

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
) {
    (Plugin::params_ext().flush)(plugin, in_events, out_events);
    clap_abi::ffi_guard((), || {
        if param_values(in_events).next().is_some() {
            mini_curve::note_moved(plugin);
        }
    })
}

// clap.state: magic+version, then every param's f64 in
// `param_id_at_index` order.

const STATE_MAGIC: u32 = 0x5350_4551; // "SPEQ"
/// 3: Channel per band and Mid/Side Gain joined the param list (and its order).
const STATE_VERSION: u32 = 3;

/// The generic f64 state, with `load` also marking the curve (a preset
/// loaded into a bypassed slot).
static STATE_EXT: ClapPluginState = ClapPluginState {
    load: state_load,
    ..Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>()
};

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let loaded = (Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>().load)(plugin, stream);
    if loaded {
        clap_abi::ffi_guard((), || mini_curve::note_moved(plugin));
    }
    loaded
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.parametric-eq";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Parametric EQ",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A 7-band parametric EQ (RBJ biquads)",
    features: &[c"audio-effect", c"equalizer"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        mini_curve::init(plugin);
        true
    })
}

unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || mini_curve::on_main_thread(plugin))
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with every
    /// param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, false);
    }

    /// A param step at frame N takes effect at frame N, not at frame 0.
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        let input: Vec<f32> = (0..1024u32)
            .map(|i| (((i * 7919) % 211) as f32 / 211.0 - 0.5) * 0.8)
            .collect();
        clap_test_host::assert_param_step_lands_on_its_frame(
            || clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID),
            super::PARAM_OUTPUT_GAIN,
            -12.0,
            &input,
        );
    }

    /// A block longer than the scratch buffers is rendered whole, not cut off.
    #[test]
    fn a_block_past_the_scratch_size_is_rendered_to_its_end() {
        let frames = 3 * super::MAX_BLOCK_FRAMES + 5;
        let input = vec![0.5f32; frames];
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let plugin = clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &[]);
        assert!(l[frames - 100..].iter().all(|v| (v - 0.5).abs() < 0.05));
    }

    /// A block of 5000 param events (past `PARAM_EVENT_CAPACITY`) allocates nothing:
    /// the list and every band's bucket were built with their capacity.
    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            5000,
        );
    }
}

#[cfg(test)]
mod thread_safety_tests {
    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }

    /// The interleaving the loop above hits only now and then, made certain:
    /// `process` reads the bands for a re-apply, a state load lands, then
    /// `process` applies what it read. A save right after returns the loaded
    /// state, not the one the re-apply read.
    #[test]
    fn a_state_loaded_while_process_reapplies_an_older_one_is_what_a_save_returns() {
        use super::*;
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let older = plugin.save().expect("save");
        plugin.flush_values(&[
            (10 + SLOT_FREQ, 440.0),
            (10 + SLOT_GAIN, 6.0),
            (10 + SLOT_Q, 2.0),
        ]);
        let loaded = plugin.save().expect("save");
        assert!(older != loaded, "the two states differ in band 2");
        assert!(plugin.load(&older), "state_load");

        // SAFETY: this thread is the only one calling the plugin, and the
        // loads in between touch only `Shared`.
        let (shared, inst) = unsafe {
            (
                Plugin::shared_of(plugin.ptr()),
                Plugin::audio_of(plugin.ptr()),
            )
        };
        assert!(shared.derived_dirty.swap(false, Ordering::AcqRel));
        inst.events.clear();
        let reapplied = inst.push_reapply(shared);
        assert!(plugin.load(&loaded), "state_load");
        inst.apply_params(shared, 0..reapplied, reapplied);

        assert!(
            plugin.save().expect("save") == loaded,
            "the save holds the bands loaded last"
        );
    }
}

/// Plan step 5.6: switching in and out of 2x has hysteresis and never
/// allocates.
#[cfg(test)]
mod oversampling_switch_tests {
    use super::*;

    /// The Presence band (a high shelf, on by default; the Air band starts Off).
    const SWEPT_BAND: usize = 5;

    fn set_freq(plugin: &clap_test_host::TestPlugin, hz: f64) {
        plugin.flush_values(&[(band_param_id(SWEPT_BAND, SLOT_FREQ), hz)]);
    }

    /// Processes `blocks` blocks and returns how often the reported
    /// latency changed (each change is one switch in or out of 2x), and
    /// the allocations and frees counted inside `process` alone.
    fn run(
        plugin: &clap_test_host::TestPlugin,
        blocks: usize,
        latency: &mut Option<u32>,
    ) -> (usize, usize, usize) {
        let input: Vec<f32> = (0..256).map(|i| (i as f32 * 0.3).sin() * 0.5).collect();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let (mut toggles, mut allocs, mut frees) = (0, 0, 0);
        for _ in 0..blocks {
            let a = alloc_counter::thread_alloc_count();
            let f = alloc_counter::thread_free_count();
            plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
            allocs += alloc_counter::thread_alloc_count() - a;
            frees += alloc_counter::thread_free_count() - f;
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
            let now = plugin.latency();
            if latency.is_some() && now != *latency {
                toggles += 1;
            }
            *latency = now;
        }
        (toggles, allocs, frees)
    }

    /// A fresh EQ (bands 1 and 7 Off, the rest at their defaults) runs at 1x: no latency.
    #[test]
    fn a_fresh_eq_adds_no_latency() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let mut latency = None;
        run(&plugin, 4, &mut latency);
        assert_eq!(latency, Some(0));
    }

    /// A band swept across the threshold and back 100 times switches
    /// exactly once per crossing, and `process` allocates and frees
    /// nothing through all of it.
    #[test]
    fn sweeping_across_the_threshold_switches_once_per_crossing_without_allocating() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let threshold = 48_000.0 * OVERSAMPLE_THRESHOLD_FRACTION as f64;
        let mut latency = None;
        run(&plugin, 4, &mut latency);
        let (mut toggles, mut allocs, mut frees) = (0, 0, 0);
        for _ in 0..100 {
            for hz in [threshold * 1.2, threshold * 0.8] {
                set_freq(&plugin, hz);
                let (t, a, f) = run(&plugin, 8, &mut latency);
                toggles += t;
                allocs += a;
                frees += f;
            }
        }
        assert_eq!(toggles, 200, "one switch per crossing, 100 each way");
        assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
    }

    /// Wobbling within the hysteresis band (±4 % around the threshold)
    /// never switches.
    #[test]
    fn wobbling_near_the_threshold_does_not_toggle() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let threshold = 48_000.0 * OVERSAMPLE_THRESHOLD_FRACTION as f64;
        let mut latency = None;
        // Into 2x first (above the switch-on point), then wobble.
        set_freq(&plugin, threshold * 1.1);
        run(&plugin, 4, &mut latency);
        assert_eq!(latency, Some(OVERSAMPLE_LATENCY_SAMPLES));
        let mut toggles = 0;
        for i in 0..200 {
            set_freq(&plugin, threshold * if i % 2 == 0 { 0.96 } else { 1.04 });
            toggles += run(&plugin, 2, &mut latency).0;
        }
        assert_eq!(toggles, 0);
        // And from 1x: wobbling below the switch-on point stays at 1x.
        set_freq(&plugin, threshold * 0.8);
        run(&plugin, 4, &mut latency);
        assert_eq!(latency, Some(0));
        for i in 0..200 {
            set_freq(&plugin, threshold * if i % 2 == 0 { 0.96 } else { 1.04 });
            toggles += run(&plugin, 2, &mut latency).0;
        }
        assert_eq!(toggles, 0);
    }

    /// The switch itself doesn't click: a steady 1 kHz sine's largest
    /// sample-to-sample step stays near its steady-state one through the
    /// blocks where the path switches (the crossfade covers the new path's
    /// fresh filter state).
    #[test]
    fn a_switch_crossfades_instead_of_clicking() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let threshold = 48_000.0 * OVERSAMPLE_THRESHOLD_FRACTION as f64;
        let mut phase = 0.0f32;
        let step = 2.0 * std::f32::consts::PI * 1_000.0 / 48_000.0;
        let mut previous = 0.0f32;
        let mut largest_step = |plugin: &clap_test_host::TestPlugin, blocks: usize| {
            let mut largest = 0.0f32;
            for _ in 0..blocks {
                let input: Vec<f32> = (0..256)
                    .map(|_| {
                        phase += step;
                        phase.sin() * 0.5
                    })
                    .collect();
                let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
                plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
                for &x in &l {
                    largest = largest.max((x - previous).abs());
                    previous = x;
                }
            }
            largest
        };
        largest_step(&plugin, 20);
        let steady = largest_step(&plugin, 20);
        for hz in [threshold * 1.2, threshold * 0.8, threshold * 1.2] {
            set_freq(&plugin, hz);
            let at_switch = largest_step(&plugin, 4);
            assert!(
                at_switch < steady * 2.0,
                "switch to {hz} Hz: step {at_switch} vs steady {steady}"
            );
            largest_step(&plugin, 20);
        }
    }
}
