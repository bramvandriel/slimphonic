//! The bundled 7-band parametric EQ, a CLAP effect in Rust built on
//! `crates/biquad`. Raw ABI structs come from `crates/clap_abi`; the
//! binary is committed, not built by the main `cargo build`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_parametric_eq.so parametric_eq.clap
//!
//! Whenever an active band's frequency crosses roughly a quarter of the
//! session rate the whole cascade runs at 2x (`oversample.rs`); the
//! added latency is reported via `clap.latency` and `request_restart`
//! asks the host to re-query. Linear Phase mode (`linear_phase.rs`) is
//! a separate FIR path. Every parameter is a plain atomic read fresh
//! each block; nothing allocates on the audio thread.

mod linear_phase;
mod oversample;

use biquad::{EqBand, FilterKind, ParamEvent, ParamEventKind};
use linear_phase::{BandDesignParams, LinearPhaseChannel};
use oversample::{Oversample2x, OVERSAMPLE_LATENCY_SAMPLES};
use std::ffi::{c_char, c_void, CStr};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;

// Band layout, defaults, and parameter identity

/// 7 bands in a fixed order (the low digit of each band's param ids),
/// with default seed frequencies spread across the spectrum.
const BAND_COUNT: usize = 7;
const DEFAULT_BAND_FREQS_HZ: [f32; BAND_COUNT] =
    [40.0, 150.0, 350.0, 1000.0, 3000.0, 5000.0, 10_000.0];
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

/// Upper bound on frames per block (matches the host's
/// `MAX_BLOCK_FRAMES`), so scratch buffers are sized once; `process`
/// clamps to it defensively.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Roughly fs/4: where a band's response starts skewing visibly under
/// the bilinear transform.
const OVERSAMPLE_THRESHOLD_FRACTION: f32 = 0.25;

const FREQ_MIN_HZ: f64 = 20.0;
const FREQ_MAX_HZ: f64 = 20_000.0;
const GAIN_MIN_DB: f64 = -24.0;
const GAIN_MAX_DB: f64 = 24.0;
const Q_MIN: f64 = 0.1;
const Q_MAX: f64 = 18.0;
// A band switched to Low/High Pass keeps whatever Q it had; no
// reseed-on-type-change yet.
const DEFAULT_Q: f32 = 1.0;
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

    /// Not read yet: groundwork for a GUI deciding whether to show a
    /// band's Slope control.
    #[allow(dead_code)]
    fn shows_slope(self) -> bool {
        matches!(
            self,
            BandType::Filter(FilterKind::LowPass) | BandType::Filter(FilterKind::HighPass)
        )
    }
}

/// Which of a band's parameters: the low digit of its ids.
const SLOT_TYPE: u32 = 0;
const SLOT_FREQ: u32 = 1;
const SLOT_GAIN: u32 = 2;
const SLOT_Q: u32 = 3;
const SLOT_SLOPE: u32 = 4;
const BAND_SLOT_COUNT: u32 = 5;

fn band_param_id(band: usize, slot: u32) -> u32 {
    band as u32 * 10 + slot
}

/// Global parameters, with ids well past any band's range.
const PARAM_INPUT_GAIN: u32 = 1000;
const PARAM_OUTPUT_GAIN: u32 = 1001;
/// Standard (IIR, `0.0`) vs Linear Phase (FFT convolution, `1.0`).
const PARAM_MODE: u32 = 1002;
/// Linear Phase impulse-response length, an index into
/// `linear_phase::PRECISION_IR_LENS`; no effect in Standard mode.
const PARAM_PRECISION: u32 = 1003;
const GLOBAL_PARAM_IDS: [u32; 4] = [
    PARAM_INPUT_GAIN,
    PARAM_OUTPUT_GAIN,
    PARAM_MODE,
    PARAM_PRECISION,
];

const TOTAL_PARAM_COUNT: u32 =
    (BAND_COUNT as u32) * BAND_SLOT_COUNT + GLOBAL_PARAM_IDS.len() as u32;

/// A flat `0..TOTAL_PARAM_COUNT` index to the actual param id, the
/// inverse of the id layout, kept in one place.
fn param_id_at_index(index: u32) -> Option<u32> {
    if index < BAND_COUNT as u32 * BAND_SLOT_COUNT {
        let band = (index / BAND_SLOT_COUNT) as usize;
        let slot = index % BAND_SLOT_COUNT;
        Some(band_param_id(band, slot))
    } else {
        GLOBAL_PARAM_IDS
            .get((index - BAND_COUNT as u32 * BAND_SLOT_COUNT) as usize)
            .copied()
    }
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
}

impl BandParams {
    fn new(freq_hz: f32, kind: FilterKind) -> Self {
        Self {
            band_type: AtomicF32::new(BandType::Filter(kind).to_param_value() as f32),
            freq_hz: AtomicF32::new(freq_hz),
            gain_db: AtomicF32::new(0.0),
            q: AtomicF32::new(DEFAULT_Q),
            slope_stages: AtomicF32::new(1.0),
        }
    }
}

/// Everything one instance owns; `plugin_data` points at a leaked
/// `Box<PluginInstance>` freed by `plugin_destroy`.
struct PluginInstance {
    /// For `request_restart` when reported latency changes.
    host: *const ClapHost,
    sample_rate: f64,
    band_params: [BandParams; BAND_COUNT],
    input_gain_db: AtomicF32,
    output_gain_db: AtomicF32,
    /// One `EqBand` per band per channel (independent state, shared
    /// targets); `None` until `activate()` provides a rate. Built at the
    /// session rate or double it, see `build_bands_at_rate`.
    bands_l: Option<Vec<EqBand>>,
    bands_r: Option<Vec<EqBand>>,
    /// Each channel's last built band type, so `process()` only touches
    /// `set_kind`/`set_stage_count` on an actual change (a type change has
    /// no glide).
    last_band_type: [BandType; BAND_COUNT],
    last_slope_stages: [usize; BAND_COUNT],
    /// The 2x-oversampling stage, one per channel.
    oversample_l: Oversample2x,
    oversample_r: Oversample2x,
    /// Whether the bands are built for the oversampled rate; also what
    /// `clap.latency` reports off.
    oversampling_active: bool,
    /// Scratch for the 2x-rate signal, sized once.
    os_scratch_l: Vec<f32>,
    os_scratch_r: Vec<f32>,
    /// Standard vs Linear Phase, and the impulse-response precision.
    mode: AtomicF32,
    precision: AtomicF32,
    /// Whether the Linear Phase path is live; checked ahead of
    /// `oversampling_active` in `clap.latency` (mutually exclusive).
    linear_phase_active: bool,
    /// The precision index the channels are built for; a change needs a
    /// full rebuild, since every buffer length changes.
    linear_phase_precision_index: usize,
    /// Built lazily on first entering Linear Phase mode, never freed.
    linear_phase_l: Option<LinearPhaseChannel>,
    linear_phase_r: Option<LinearPhaseChannel>,
    /// The Blackman-Harris window, rebuilt on a precision change.
    lp_window: Vec<f32>,
    /// Reusable max-sized scratch for `design_impulse_response`, allocated
    /// once when Linear Phase mode is first entered.
    lp_ir_scratch: Vec<f32>,
    lp_design_scratch: Vec<f32>,
    /// An input copy for `LinearPhaseChannel::process`, which can't run in
    /// place; sized once.
    lp_in_scratch_l: Vec<f32>,
    lp_in_scratch_r: Vec<f32>,
}

const SMOOTHING_TIME_CONSTANT_MS: f32 = 10.0;

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        Self {
            host,
            sample_rate: 48_000.0,
            band_params: std::array::from_fn(|i| {
                BandParams::new(DEFAULT_BAND_FREQS_HZ[i], DEFAULT_BAND_KINDS[i])
            }),
            input_gain_db: AtomicF32::new(0.0),
            output_gain_db: AtomicF32::new(0.0),
            bands_l: None,
            bands_r: None,
            last_band_type: std::array::from_fn(|i| BandType::Filter(DEFAULT_BAND_KINDS[i])),
            last_slope_stages: [1; BAND_COUNT],
            oversample_l: Oversample2x::new(),
            oversample_r: Oversample2x::new(),
            oversampling_active: false,
            os_scratch_l: vec![0.0; MAX_BLOCK_FRAMES * 2],
            os_scratch_r: vec![0.0; MAX_BLOCK_FRAMES * 2],
            mode: AtomicF32::new(0.0),
            // Index 1 (1024 samples): a middle-ground default.
            precision: AtomicF32::new(1.0),
            linear_phase_active: false,
            linear_phase_precision_index: 1,
            linear_phase_l: None,
            linear_phase_r: None,
            lp_window: Vec::new(),
            lp_ir_scratch: Vec::new(),
            lp_design_scratch: Vec::new(),
            lp_in_scratch_l: vec![0.0; MAX_BLOCK_FRAMES],
            lp_in_scratch_r: vec![0.0; MAX_BLOCK_FRAMES],
        }
    }

    /// A fresh set of 7 `EqBand`s from the stored atomics at `sample_rate`;
    /// shared by `activate()`, `state_load` and the oversampling rebuild.
    fn build_bands_at_rate(&self, sample_rate: f64) -> Vec<EqBand> {
        (0..BAND_COUNT)
            .map(|i| {
                let p = &self.band_params[i];
                let band_type = BandType::from_param_value(p.band_type.get() as f64);
                let kind = match band_type {
                    BandType::Off => FilterKind::Peaking, // inert while Off — see `process`'s own bypass check
                    BandType::Filter(k) => k,
                };
                let stages =
                    p.slope_stages
                        .get()
                        .round()
                        .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
                EqBand::new(
                    kind,
                    p.freq_hz.get(),
                    p.gain_db.get(),
                    p.q.get().max(0.01),
                    stages,
                    sample_rate as f32,
                    SMOOTHING_TIME_CONSTANT_MS,
                )
            })
            .collect()
    }

    /// Whether any active band's frequency sits above the oversampling
    /// threshold; the whole plugin then runs at 2x.
    fn any_band_needs_oversampling(&self) -> bool {
        let threshold = self.sample_rate as f32 * OVERSAMPLE_THRESHOLD_FRACTION;
        // Reads the type atomic fresh, since `last_band_type` may be stale
        // within a rebuild.
        (0..BAND_COUNT).any(|i| {
            let band_type = BandType::from_param_value(self.band_params[i].band_type.get() as f64);
            band_type != BandType::Off && self.band_params[i].freq_hz.get() > threshold
        })
    }

    /// Re-derives `oversampling_active` and, on a change, rebuilds both
    /// channels' filters at the new rate and resets the oversampler.
    fn rebuild_bands_for_current_oversampling_state(&mut self) {
        self.oversampling_active = self.any_band_needs_oversampling();
        let rate = if self.oversampling_active {
            self.sample_rate * 2.0
        } else {
            self.sample_rate
        };
        self.bands_l = Some(self.build_bands_at_rate(rate));
        self.bands_r = Some(self.build_bands_at_rate(rate));
        self.oversample_l.reset();
        self.oversample_r.reset();
        for i in 0..BAND_COUNT {
            self.last_band_type[i] =
                BandType::from_param_value(self.band_params[i].band_type.get() as f64);
            self.last_slope_stages[i] = self.band_params[i]
                .slope_stages
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32)
                as usize;
        }
    }

    fn selected_precision_index(&self) -> usize {
        self.precision
            .get()
            .round()
            .clamp(0.0, (linear_phase::PRECISION_IR_LENS.len() - 1) as f32) as usize
    }

    /// (Re)builds the Linear Phase channels for the current precision and
    /// applies a fresh impulse response with no crossfade (a discrete
    /// transition). Allocates; only for this rare transition.
    fn rebuild_linear_phase_channels(&mut self) {
        let ir_len = linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index];
        self.linear_phase_l = Some(LinearPhaseChannel::new(
            ir_len,
            linear_phase::CHUNK,
            MAX_BLOCK_FRAMES,
        ));
        self.linear_phase_r = Some(LinearPhaseChannel::new(
            ir_len,
            linear_phase::CHUNK,
            MAX_BLOCK_FRAMES,
        ));
        self.lp_window = linear_phase::blackman_harris_window(ir_len);
        self.lp_ir_scratch = vec![0.0; ir_len];
        self.lp_design_scratch = vec![0.0; ir_len];
        self.design_and_apply_linear_phase_ir(true);
    }

    /// Designs an impulse response from the band params and applies it
    /// directly (`initial`) or queues it for a one-chunk crossfade (a
    /// parameter change while Linear Phase is running).
    fn design_and_apply_linear_phase_ir(&mut self, initial: bool) {
        let ir_len = linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index];
        let bands: [BandDesignParams; BAND_COUNT] = std::array::from_fn(|i| {
            let p = &self.band_params[i];
            let band_type = BandType::from_param_value(p.band_type.get() as f64);
            BandDesignParams {
                kind: match band_type {
                    BandType::Off => None,
                    BandType::Filter(k) => Some(k),
                },
                freq_hz: p.freq_hz.get(),
                gain_db: p.gain_db.get(),
                q: p.q.get().max(0.01),
                stage_count: p
                    .slope_stages
                    .get()
                    .round()
                    .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32)
                    as usize,
            }
        });
        linear_phase::design_impulse_response(
            &bands,
            self.sample_rate as f32,
            &self.lp_window[..ir_len],
            &mut self.lp_ir_scratch[..ir_len],
            &mut self.lp_design_scratch[..ir_len],
        );
        if initial {
            if let Some(ch) = &mut self.linear_phase_l {
                ch.set_initial_impulse_response(&self.lp_ir_scratch[..ir_len]);
            }
            if let Some(ch) = &mut self.linear_phase_r {
                ch.set_initial_impulse_response(&self.lp_ir_scratch[..ir_len]);
            }
        } else {
            if let Some(ch) = &mut self.linear_phase_l {
                ch.queue_pending_ir(&self.lp_ir_scratch[..ir_len]);
            }
            if let Some(ch) = &mut self.linear_phase_r {
                ch.queue_pending_ir(&self.lp_ir_scratch[..ir_len]);
            }
        }
    }

    /// The reported `clap.latency`: Linear Phase's when active, else the
    /// oversampling latency.
    fn current_latency_samples(&self) -> u32 {
        if self.linear_phase_active {
            linear_phase::total_latency_samples(
                linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index],
            )
        } else if self.oversampling_active {
            OVERSAMPLE_LATENCY_SAMPLES
        } else {
            0
        }
    }

    /// Applies one `clap.params` value change, shared by the in-block
    /// event stream and `params.flush`.
    fn apply_param_value(&self, param_id: u32, value: f64) {
        if param_id == PARAM_INPUT_GAIN {
            self.input_gain_db.set(value as f32);
            return;
        }
        if param_id == PARAM_OUTPUT_GAIN {
            self.output_gain_db.set(value as f32);
            return;
        }
        if param_id == PARAM_MODE {
            self.mode.set(value as f32);
            return;
        }
        if param_id == PARAM_PRECISION {
            self.precision.set(value as f32);
            return;
        }
        let band = (param_id / 10) as usize;
        let Some(p) = self.band_params.get(band) else {
            return;
        };
        match param_id % 10 {
            SLOT_TYPE => p.band_type.set(value as f32),
            SLOT_FREQ => p.freq_hz.set(value as f32),
            SLOT_GAIN => p.gain_db.set(value as f32),
            SLOT_Q => p.q.set(value as f32),
            SLOT_SLOPE => p.slope_stages.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, param_id: u32) -> Option<f64> {
        if param_id == PARAM_INPUT_GAIN {
            return Some(self.input_gain_db.get() as f64);
        }
        if param_id == PARAM_OUTPUT_GAIN {
            return Some(self.output_gain_db.get() as f64);
        }
        if param_id == PARAM_MODE {
            return Some(self.mode.get() as f64);
        }
        if param_id == PARAM_PRECISION {
            return Some(self.precision.get() as f64);
        }
        let band = (param_id / 10) as usize;
        let p = self.band_params.get(band)?;
        Some(match param_id % 10 {
            SLOT_TYPE => p.band_type.get() as f64,
            SLOT_FREQ => p.freq_hz.get() as f64,
            SLOT_GAIN => p.gain_db.get() as f64,
            SLOT_Q => p.q.get() as f64,
            SLOT_SLOPE => p.slope_stages.get() as f64,
            _ => return None,
        })
    }
}

// DSP: applying events + coefficient refresh

/// A CLAP param event as a `biquad::ParamEvent` if it targets Freq/Gain/Q
/// (Type and Slope have no glide and are handled separately).
fn decode_band_event(param_id: u32, sample_offset: usize, value: f64) -> Option<ParamEvent> {
    let slot = param_id % 10;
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

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0);
    inst.rebuild_bands_for_current_oversampling_state();
    true
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    inst.bands_l = None;
    inst.bands_r = None;
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    if let Some(bands) = &mut inst.bands_l {
        for b in bands {
            b.reset();
        }
    }
    if let Some(bands) = &mut inst.bands_r {
        for b in bands {
            b.reset();
        }
    }
    inst.oversample_l.reset();
    inst.oversample_r.reset();
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
    let proc = &*process;
    // Defensive: the scratch buffers are sized for this.
    let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

    // Bucket param events by sample offset once, up front.
    let mut type_or_slope_changed = [false; BAND_COUNT];
    let mut band_events: Vec<Vec<ParamEvent>> = vec![Vec::new(); BAND_COUNT];
    if !proc.in_events.is_null() {
        let events = &*proc.in_events;
        let n = (events.size)(proc.in_events);
        for i in 0..n {
            let header = (events.get)(proc.in_events, i);
            if header.is_null()
                || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
                || (*header).event_type != CLAP_EVENT_PARAM_VALUE
            {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            inst.apply_param_value(ev.param_id, ev.value);
            let band = (ev.param_id / 10) as usize;
            if band < BAND_COUNT {
                match ev.param_id % 10 {
                    SLOT_TYPE | SLOT_SLOPE => type_or_slope_changed[band] = true,
                    _ => {
                        if let Some(e) =
                            decode_band_event(ev.param_id, (*header).time as usize, ev.value)
                        {
                            band_events[band].push(e);
                        }
                    }
                }
            }
        }
    }

    // A Type/Slope change has no glide: applied directly, once per block.
    for band in 0..BAND_COUNT {
        if !type_or_slope_changed[band] {
            continue;
        }
        let band_type = BandType::from_param_value(inst.band_params[band].band_type.get() as f64);
        let stages = inst.band_params[band]
            .slope_stages
            .get()
            .round()
            .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
        inst.last_band_type[band] = band_type;
        inst.last_slope_stages[band] = stages;
        if let BandType::Filter(kind) = band_type {
            if let Some(bands) = &mut inst.bands_l {
                bands[band].set_kind(kind);
                bands[band].set_stage_count(stages);
            }
            if let Some(bands) = &mut inst.bands_r {
                bands[band].set_kind(kind);
                bands[band].set_stage_count(stages);
            }
        }
    }

    let latency_before = inst.current_latency_samples();

    let mode_is_linear = inst.mode.get() >= 0.5;
    let any_band_param_changed = type_or_slope_changed.iter().any(|&c| c)
        || band_events.iter().any(|events| !events.is_empty());
    if mode_is_linear {
        let selected_precision = inst.selected_precision_index();
        if !inst.linear_phase_active
            || inst.linear_phase_precision_index != selected_precision
            || inst.linear_phase_l.is_none()
        {
            inst.linear_phase_precision_index = selected_precision;
            inst.rebuild_linear_phase_channels();
        } else if any_band_param_changed {
            inst.design_and_apply_linear_phase_ir(false);
        }
        inst.linear_phase_active = true;
    } else if inst.linear_phase_active {
        // Back to Standard: the smoothers weren't ticking, so snap-rebuild.
        inst.linear_phase_active = false;
        inst.rebuild_bands_for_current_oversampling_state();
    } else if inst.any_band_needs_oversampling() != inst.oversampling_active {
        // Switch the whole plugin in or out of 2x as band frequencies cross
        // ~fs/4 (Standard mode only); rebuilds only on a transition.
        inst.rebuild_bands_for_current_oversampling_state();
    }

    if inst.current_latency_samples() != latency_before && !inst.host.is_null() {
        // Thread-safe per `clap.latency`; calling the host's `changed`
        // from `process()` would violate its main-thread requirement.
        ((*inst.host).request_restart)(inst.host);
    }

    if proc.audio_inputs_count == 0 || proc.audio_outputs_count == 0 || frame_count == 0 {
        return CLAP_PROCESS_CONTINUE;
    }
    let input = &*proc.audio_inputs;
    let output = &mut *proc.audio_outputs;
    if input.channel_count < 2
        || output.channel_count < 2
        || input.data32.is_null()
        || output.data32.is_null()
    {
        return CLAP_PROCESS_CONTINUE;
    }
    let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
    let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
    let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
    let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

    let in_gain = db_to_linear(inst.input_gain_db.get());
    let out_gain = db_to_linear(inst.output_gain_db.get());
    for i in 0..frame_count {
        out_l[i] = in_l[i] * in_gain;
        out_r[i] = in_r[i] * in_gain;
    }

    if inst.linear_phase_active {
        // `LinearPhaseChannel::process` can't run in place.
        inst.lp_in_scratch_l[..frame_count].copy_from_slice(out_l);
        inst.lp_in_scratch_r[..frame_count].copy_from_slice(out_r);
        if let Some(ch) = &mut inst.linear_phase_l {
            ch.process(&inst.lp_in_scratch_l[..frame_count], out_l);
        }
        if let Some(ch) = &mut inst.linear_phase_r {
            ch.process(&inst.lp_in_scratch_r[..frame_count], out_r);
        }
    } else if inst.oversampling_active {
        // Event offsets are at the session rate; doubled in place for the
        // upsampled block.
        for events in band_events.iter_mut() {
            for e in events.iter_mut() {
                e.sample_offset *= 2;
            }
        }

        let os_len = frame_count * 2;
        inst.oversample_l
            .upsample(out_l, &mut inst.os_scratch_l[..os_len]);
        inst.oversample_r
            .upsample(out_r, &mut inst.os_scratch_r[..os_len]);

        if let (Some(bands_l), Some(bands_r)) = (&mut inst.bands_l, &mut inst.bands_r) {
            for band in 0..BAND_COUNT {
                if inst.last_band_type[band] == BandType::Off {
                    continue;
                }
                biquad::process_block(
                    &mut bands_l[band],
                    &mut inst.os_scratch_l[..os_len],
                    &band_events[band],
                );
                biquad::process_block(
                    &mut bands_r[band],
                    &mut inst.os_scratch_r[..os_len],
                    &band_events[band],
                );
            }
        }

        inst.oversample_l
            .downsample(&inst.os_scratch_l[..os_len], out_l);
        inst.oversample_r
            .downsample(&inst.os_scratch_r[..os_len], out_r);
    } else if let (Some(bands_l), Some(bands_r)) = (&mut inst.bands_l, &mut inst.bands_r) {
        for band in 0..BAND_COUNT {
            if inst.last_band_type[band] == BandType::Off {
                continue;
            }
            biquad::process_block(&mut bands_l[band], out_l, &band_events[band]);
            biquad::process_block(&mut bands_r[band], out_r, &band_events[band]);
        }
    }

    if out_gain != 1.0 {
        for i in 0..frame_count {
            out_l[i] *= out_gain;
            out_r[i] *= out_gain;
        }
    }

    CLAP_PROCESS_CONTINUE
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    instance_of(plugin).current_latency_samples()
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE_EXT as *const ClapPluginState as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &LATENCY_EXT as *const ClapPluginLatency as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

// clap.audio-ports: one stereo input, one stereo output

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = 0;
    true
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    TOTAL_PARAM_COUNT
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    let Some(id) = param_id_at_index(index) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = id;
    info.cookie = std::ptr::null_mut();

    if id == PARAM_INPUT_GAIN || id == PARAM_OUTPUT_GAIN {
        write_c_string(
            &mut info.name,
            if id == PARAM_INPUT_GAIN {
                "Input Gain"
            } else {
                "Output Gain"
            },
        );
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE;
        info.min_value = GAIN_MIN_DB;
        info.max_value = GAIN_MAX_DB;
        info.default_value = 0.0;
        return true;
    }
    if id == PARAM_MODE {
        write_c_string(&mut info.name, "Mode");
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
        info.min_value = 0.0;
        info.max_value = 1.0;
        info.default_value = 0.0;
        return true;
    }
    if id == PARAM_PRECISION {
        write_c_string(&mut info.name, "Precision");
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
        info.min_value = 0.0;
        info.max_value = (linear_phase::PRECISION_IR_LENS.len() - 1) as f64;
        info.default_value = 1.0;
        return true;
    }

    let band = (id / 10) as usize;
    let Some(zone) = BAND_ZONE_NAMES.get(band) else {
        return false;
    };
    write_c_string(&mut info.module, zone);
    match id % 10 {
        SLOT_TYPE => {
            write_c_string(&mut info.name, &format!("Band {} Type", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = FILTER_KIND_ORDER.len() as f64;
            info.default_value = BandType::Filter(DEFAULT_BAND_KINDS[band]).to_param_value();
        }
        SLOT_FREQ => {
            write_c_string(&mut info.name, &format!("Band {} Freq", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = FREQ_MIN_HZ;
            info.max_value = FREQ_MAX_HZ;
            info.default_value = DEFAULT_BAND_FREQS_HZ[band] as f64;
        }
        SLOT_GAIN => {
            write_c_string(&mut info.name, &format!("Band {} Gain", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = GAIN_MIN_DB;
            info.max_value = GAIN_MAX_DB;
            info.default_value = 0.0;
        }
        SLOT_Q => {
            write_c_string(&mut info.name, &format!("Band {} Q", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = Q_MIN;
            info.max_value = Q_MAX;
            info.default_value = DEFAULT_Q as f64;
        }
        SLOT_SLOPE => {
            write_c_string(&mut info.name, &format!("Band {} Slope", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = MIN_SLOPE_STAGES;
            info.max_value = MAX_SLOPE_STAGES;
            info.default_value = 1.0;
        }
        _ => return false,
    }
    true
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    let inst = instance_of(plugin);
    match inst.param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    let text = if param_id == PARAM_INPUT_GAIN || param_id == PARAM_OUTPUT_GAIN {
        format!("{value:+.1} dB")
    } else if param_id == PARAM_MODE {
        if value >= 0.5 {
            "Linear Phase".to_string()
        } else {
            "Standard".to_string()
        }
    } else if param_id == PARAM_PRECISION {
        let index = (value.round() as usize).min(linear_phase::PRECISION_IR_LENS.len() - 1);
        let ir_len = linear_phase::PRECISION_IR_LENS[index];
        let label = ["Low", "Medium", "High"].get(index).copied().unwrap_or("");
        format!("{label} ({ir_len})")
    } else if param_id % 10 == SLOT_TYPE {
        BandType::from_param_value(value).label().to_string()
    } else if param_id % 10 == SLOT_FREQ {
        format!("{value:.1} Hz")
    } else if param_id % 10 == SLOT_GAIN {
        format!("{value:+.1} dB")
    } else if param_id % 10 == SLOT_Q {
        format!("{value:.2}")
    } else if param_id % 10 == SLOT_SLOPE {
        format!("{} dB/oct", (value.round() as i32) * 12)
    } else {
        return false;
    };
    let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
    let bytes = text.as_bytes();
    let n = bytes.len().min(out.len().saturating_sub(1));
    out[..n].copy_from_slice(&bytes[..n]);
    if n < out.len() {
        out[n] = 0;
    }
    true
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    let Ok(text) = CStr::from_ptr(text).to_str() else {
        return false;
    };
    // Accepts a plain leading number ("6", "-3.5dB", "1200 Hz").
    let numeric: String = text
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
        .collect();
    match numeric.parse::<f64>() {
        Ok(v) => {
            *out_value = v;
            true
        }
        Err(_) => false,
    }
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    let inst = instance_of(plugin);
    let events = &*in_events;
    let n = (events.size)(in_events);
    for i in 0..n {
        let header = (events.get)(in_events, i);
        if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
            continue;
        }
        let ev = &*(header as *const ClapEventParamValue);
        inst.apply_param_value(ev.param_id, ev.value);
    }
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// clap.state: magic+version, then every param's f64 in
// `param_id_at_index` order.

const STATE_MAGIC: u32 = 0x5350_4551; // "SPEQ"
const STATE_VERSION: u32 = 1;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    let inst = instance_of(plugin);
    if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
        || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
    {
        return false;
    }
    for index in 0..TOTAL_PARAM_COUNT {
        let id = param_id_at_index(index).unwrap();
        let value = inst.param_value(id).unwrap_or(0.0);
        if !stream_write_all(stream, &value.to_le_bytes()) {
            return false;
        }
    }
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
    let mut header = [0u8; 8];
    if !stream_read_exact(stream, &mut header) {
        return false;
    }
    let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if magic != STATE_MAGIC || version != STATE_VERSION {
        return false;
    }
    for index in 0..TOTAL_PARAM_COUNT {
        let mut buf = [0u8; 8];
        if !stream_read_exact(stream, &mut buf) {
            return false;
        }
        let value = f64::from_le_bytes(buf);
        let id = param_id_at_index(index).unwrap();
        inst.apply_param_value(id, value);
    }
    // A preset load has no Type/Slope event, so rebuild the running filters
    // here if already active; a soft click on preset change is expected.
    if inst.bands_l.is_some() {
        inst.rebuild_bands_for_current_oversampling_state();
    }
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphony.parametric-eq";
const PLUGIN_NAME: &CStr = c"Slimphony Parametric EQ";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"A 7-band parametric EQ (RBJ biquads)";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_EQ: &CStr = c"equalizer";

/// Built once and leaked: every pointer in the descriptor must stay valid
/// for the process lifetime, and the features array is heap-allocated.
fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_EQ.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    // Leaked once on first request; one plugin, nothing to key by.
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
        return std::ptr::null();
    };
    if id != PLUGIN_ID.to_str().unwrap() {
        return std::ptr::null();
    }
    let instance = Box::new(PluginInstance::new(host));
    let plugin = ClapPlugin {
        desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
        plugin_data: Box::into_raw(instance) as *mut c_void,
        init: plugin_init,
        destroy: plugin_destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: plugin_start_processing,
        stop_processing: plugin_stop_processing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    };
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

/// The one symbol a CLAP host looks for (`clap_entry`), a `static` per
/// the spec.
#[no_mangle]
#[allow(non_upper_case_globals)] // the CLAP spec's own required symbol name
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};
