//! The bundled 7-band parametric EQ, a CLAP effect in Rust built on
//! `crates/biquad`. Raw ABI structs come from `crates/clap_abi`; the
//! binary is committed, not built by the main `cargo build`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_parametric_eq.so parametric_eq.clap.tmp && mv parametric_eq.clap.tmp parametric_eq.clap
//!
//! Whenever an active band's frequency crosses roughly a quarter of the
//! session rate the whole cascade runs at 2x (`oversample.rs`); the
//! added latency is reported via `clap.latency` and `request_restart`
//! asks the host to re-query. Minimum-phase IIR only: the Linear Phase
//! FFT path that used to sit beside it (git history, `linear_phase.rs`)
//! was dropped -- at the 512-2048-tap impulse lengths it could afford it
//! resolved low bands worse than the biquads, for 5-40 ms of latency
//! and pre-ringing. Every parameter is a plain atomic read fresh each
//! block; nothing allocates on the audio thread.
//!
//! Main-thread callbacks (`state_load`, `params.*`, `latency.get`) touch
//! only atomics; a preset load flags `derived_dirty` and `process`
//! re-applies every band (see `PluginInstance`).

#[cfg(test)]
mod alloc_tracking;
mod oversample;

/// `#[cfg(test)]`-only counting allocator so a test can prove `band_
/// events` doesn't reallocate once warmed up -- see `alloc_tracking`'s
/// own doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

use biquad::{EqBand, FilterKind, ParamEvent, ParamEventKind};
use oversample::{Oversample2x, OVERSAMPLE_LATENCY_SAMPLES};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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

/// The one global parameter, with an id well past any band's range.
const PARAM_OUTPUT_GAIN: u32 = 1000;
const GLOBAL_PARAM_IDS: [u32; 1] = [PARAM_OUTPUT_GAIN];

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

const SMOOTHING_TIME_CONSTANT_MS: f32 = 10.0;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: AtomicU32,
    /// Set when params changed without events (`state_load`, `params.flush`
    /// from the main thread); `process` then re-applies every band from the
    /// atomics.
    derived_dirty: AtomicBool,
    band_params: [BandParams; BAND_COUNT],
    output_gain_db: AtomicF32,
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
            p.q.get().max(0.01),
            stages,
            sample_rate as f32,
            SMOOTHING_TIME_CONSTANT_MS,
        )
    }

    /// Applies one `clap.params` value change, shared by the in-block
    /// event stream and `params.flush`.
    fn apply_param_value(&self, param_id: u32, value: f64) {
        if param_id == PARAM_OUTPUT_GAIN {
            self.output_gain_db.set(value as f32);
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
        if param_id == PARAM_OUTPUT_GAIN {
            return Some(self.output_gain_db.get() as f64);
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

/// What only the audio-thread callbacks touch (see `audio_of`).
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
    /// Per-band param events for the block in progress, bucketed fresh
    /// each `process()` call -- persisted here and `clear()`-ed (never
    /// reallocated) rather than a local `vec![Vec::new(); BAND_COUNT]`,
    /// which unconditionally heap-allocated the outer `Vec` on the
    /// audio thread every single block regardless of whether any event
    /// existed (a real-time-safety bug found by an adversarial
    /// performance review). Same "generously-sized, fixed-capacity
    /// buffer beats a dynamically-resized one on the audio thread"
    /// reasoning `audio.rs`'s own `RoutingScratch` is built on.
    band_events: [Vec<ParamEvent>; BAND_COUNT],
}

/// One path's bands: an `EqBand` per band per channel (independent state,
/// shared targets), all at one rate. Plain arrays, so rebuilding in place
/// never allocates.
struct BandSet {
    l: [EqBand; BAND_COUNT],
    r: [EqBand; BAND_COUNT],
}

impl BandSet {
    fn new(shared: &Shared, rate: f64) -> Self {
        Self {
            l: std::array::from_fn(|i| shared.build_band(i, rate)),
            r: std::array::from_fn(|i| shared.build_band(i, rate)),
        }
    }

    /// Every band rebuilt from its atomics at `rate`, with fresh state.
    fn rebuild(&mut self, shared: &Shared, rate: f64) {
        for i in 0..BAND_COUNT {
            self.l[i] = shared.build_band(i, rate);
            self.r[i] = shared.build_band(i, rate);
        }
    }

    fn set_kind_and_stages(&mut self, band: usize, kind: FilterKind, stages: usize) {
        for bands in [&mut self.l, &mut self.r] {
            bands[band].set_kind(kind);
            bands[band].set_stage_count(stages);
        }
    }

    fn reset(&mut self) {
        for band in self.l.iter_mut().chain(self.r.iter_mut()) {
            band.reset();
        }
    }

    /// Runs every band that isn't Off over `l`/`r` in place.
    fn process(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        band_types: &[BandType; BAND_COUNT],
        events: &[Vec<ParamEvent>; BAND_COUNT],
    ) {
        for band in 0..BAND_COUNT {
            if band_types[band] == BandType::Off {
                continue;
            }
            biquad::process_block(&mut self.l[band], l, &events[band]);
            biquad::process_block(&mut self.r[band], r, &events[band]);
        }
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
            BandSet::new(shared, self.sample_rate),
            BandSet::new(shared, self.sample_rate * 2.0),
        ]));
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

    /// Switches the active path: the one switched to is rebuilt in place
    /// from the params (its state has been idle, so it starts fresh; the
    /// oversampler too when that's the 2x path), and the output crossfades
    /// to it from the old path over `SWITCH_CROSSFADE_MS`. No allocation.
    fn switch_oversampling(&mut self, shared: &Shared, active: bool) {
        self.oversampling_active = active;
        let rate = if active {
            self.sample_rate * 2.0
        } else {
            self.sample_rate
        };
        if let Some(paths) = self.paths.as_mut() {
            paths[usize::from(active)].rebuild(shared, rate);
        }
        if active {
            self.oversample_l.reset();
            self.oversample_r.reset();
        }
        self.crossfade_remaining = self.crossfade_len;
    }

    /// Runs path `oversampled` over `l`/`r` in place. `band_events` must
    /// hold session-rate offsets for the 1x path and doubled ones for 2x.
    fn run_path(&mut self, oversampled: bool, l: &mut [f32], r: &mut [f32]) {
        let Some(paths) = self.paths.as_mut() else {
            return;
        };
        if !oversampled {
            paths[0].process(l, r, &self.last_band_type, &self.band_events);
            return;
        }
        let os_len = l.len() * 2;
        self.oversample_l
            .upsample(l, &mut self.os_scratch_l[..os_len]);
        self.oversample_r
            .upsample(r, &mut self.os_scratch_r[..os_len]);
        paths[1].process(
            &mut self.os_scratch_l[..os_len],
            &mut self.os_scratch_r[..os_len],
            &self.last_band_type,
            &self.band_events,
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

/// The instance behind `plugin_data` (a leaked `Box` freed by
/// `plugin_destroy`), split by who may touch what. No `&mut PluginInstance`
/// is ever formed.
struct PluginInstance {
    /// For `request_restart` when reported latency changes.
    host: *const ClapHost,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `host` is immutable and `request_restart` is `[thread-safe]`.
// `shared` is atomics only. `audio` is only ever dereferenced through
// `audio_of`, and only from `process` and `reset` (audio thread) or
// `activate`/`deactivate`/`destroy` (main thread, while no processing can
// happen); CLAP never runs two of those at once, so at most one
// `&mut AudioState` exists. The main-thread callbacks that may run alongside
// `process` (`params.*`, `state.*`, `latency.get`) read and write only
// `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}
impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        Self {
            host,
            shared: Shared {
                latency: AtomicU32::new(0),
                derived_dirty: AtomicBool::new(false),
                band_params: std::array::from_fn(|i| {
                    BandParams::new(DEFAULT_BAND_FREQS_HZ[i], DEFAULT_BAND_KINDS[i])
                }),
                output_gain_db: AtomicF32::new(0.0),
            },
            audio: UnsafeCell::new(AudioState {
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
                // Room for a re-apply (3 events) plus automation, so a block
                // doesn't grow them.
                band_events: std::array::from_fn(|_| Vec::with_capacity(32)),
            }),
        }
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

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`
/// and `process` (see `PluginInstance`'s `Sync` argument), once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
        drop(inst);
        clap_abi::drop_guarded_plugin(plugin);
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0);
        inst.build_paths(shared);
        shared
            .latency
            .store(inst.current_latency_samples(), Ordering::Relaxed);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = audio_of(plugin);
        inst.paths = None;
    })
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = audio_of(plugin);
        if let Some(paths) = inst.paths.as_mut() {
            for path in paths.iter_mut() {
                path.reset();
            }
        }
        inst.oversample_l.reset();
        inst.oversample_r.reset();
        inst.crossfade_remaining = 0;
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let host = shared_of(plugin).host;
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        let proc = &*process;
        // Defensive: the scratch buffers are sized for this.
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        // Bucket param events by sample offset once, up front. `inst.band_
        // events` is cleared, not reallocated -- see its own doc comment.
        let mut type_or_slope_changed = [false; BAND_COUNT];
        for events in inst.band_events.iter_mut() {
            events.clear();
        }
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
                shared.apply_param_value(ev.param_id, ev.value);
                let band = (ev.param_id / 10) as usize;
                if band < BAND_COUNT {
                    match ev.param_id % 10 {
                        SLOT_TYPE | SLOT_SLOPE => type_or_slope_changed[band] = true,
                        _ => {
                            if let Some(e) =
                                decode_band_event(ev.param_id, (*header).time as usize, ev.value)
                            {
                                inst.band_events[band].push(e);
                            }
                        }
                    }
                }
            }
        }

        // Params changed without events (a preset or project load, a main-thread
        // flush): glide every band to its atomics and re-apply Type/Slope.
        if shared.derived_dirty.swap(false, Ordering::AcqRel) {
            for (band, p) in shared.band_params.iter().enumerate() {
                type_or_slope_changed[band] = true;
                let base = band as u32 * 10;
                for (slot, value) in [
                    (SLOT_FREQ, p.freq_hz.get()),
                    (SLOT_GAIN, p.gain_db.get()),
                    (SLOT_Q, p.q.get()),
                ] {
                    if let Some(e) = decode_band_event(base + slot, 0, value as f64) {
                        inst.band_events[band].insert(0, e);
                    }
                }
            }
        }

        // A Type/Slope change has no glide: applied directly, once per block.
        for (band, _) in type_or_slope_changed.iter().enumerate().filter(|(_, &c)| c) {
            let band_type =
                BandType::from_param_value(shared.band_params[band].band_type.get() as f64);
            let stages = shared.band_params[band]
                .slope_stages
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
            inst.last_band_type[band] = band_type;
            inst.last_slope_stages[band] = stages;
            if let BandType::Filter(kind) = band_type {
                if let Some(paths) = inst.paths.as_mut() {
                    for path in paths.iter_mut() {
                        path.set_kind_and_stages(band, kind, stages);
                    }
                }
            }
        }

        let latency_before = inst.current_latency_samples();

        let wants = inst.wants_oversampling(shared);
        if wants != inst.oversampling_active {
            // The whole plugin goes in or out of 2x as band frequencies cross
            // ~fs/4 (with hysteresis), crossfading between the two paths.
            inst.switch_oversampling(shared, wants);
        }

        let latency = inst.current_latency_samples();
        shared.latency.store(latency, Ordering::Relaxed);
        if latency != latency_before && !host.is_null() {
            // Thread-safe per `clap.latency`; calling the host's `changed`
            // from `process()` would violate its main-thread requirement.
            ((*host).request_restart)(host);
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

        let out_gain = db_to_linear(shared.output_gain_db.get());
        out_l.copy_from_slice(in_l);
        out_r.copy_from_slice(in_r);

        // During a switch's crossfade the old path runs too, on a copy of
        // the input, and the output fades from it to the active path.
        let crossfading = inst.crossfade_remaining > 0;
        if crossfading {
            inst.crossfade_l[..frame_count].copy_from_slice(in_l);
            inst.crossfade_r[..frame_count].copy_from_slice(in_r);
        }
        let active = inst.oversampling_active;
        // Event offsets are at the session rate: the 1x path runs first,
        // then they are doubled in place for the 2x path.
        for oversampled in [false, true] {
            if oversampled {
                for events in inst.band_events.iter_mut() {
                    for e in events.iter_mut() {
                        e.sample_offset *= 2;
                    }
                }
            }
            if oversampled == active {
                inst.run_path(oversampled, out_l, out_r);
            } else if crossfading {
                let mut old_l = std::mem::take(&mut inst.crossfade_l);
                let mut old_r = std::mem::take(&mut inst.crossfade_r);
                inst.run_path(
                    oversampled,
                    &mut old_l[..frame_count],
                    &mut old_r[..frame_count],
                );
                inst.crossfade_l = old_l;
                inst.crossfade_r = old_r;
            }
        }
        if crossfading {
            let len = inst.crossfade_len as f32;
            for i in 0..frame_count {
                let done = inst.crossfade_len - inst.crossfade_remaining.saturating_sub(i);
                let t = (done as f32 / len).min(1.0);
                out_l[i] = inst.crossfade_l[i] + (out_l[i] - inst.crossfade_l[i]) * t;
                out_r[i] = inst.crossfade_r[i] + (out_r[i] - inst.crossfade_r[i]) * t;
            }
            inst.crossfade_remaining = inst.crossfade_remaining.saturating_sub(frame_count);
        }

        if out_gain != 1.0 {
            for i in 0..frame_count {
                out_l[i] *= out_gain;
                out_r[i] *= out_gain;
            }
        }

        CLAP_PROCESS_CONTINUE
    })
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        shared_of(plugin).shared.latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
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
    })
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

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
        info.in_place_pair = 0;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || TOTAL_PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(id) = param_id_at_index(index) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = id;
        info.cookie = std::ptr::null_mut();

        if id == PARAM_OUTPUT_GAIN {
            write_c_string(&mut info.name, "Output Gain");
            write_c_string(&mut info.module, "");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = GAIN_MIN_DB;
            info.max_value = GAIN_MAX_DB;
            info.default_value = 0.0;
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
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
        match inst.param_value(param_id) {
            Some(v) => {
                *out_value = v;
                true
            }
            None => false,
        }
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let text = if param_id == PARAM_OUTPUT_GAIN {
            format!("{value:+.1} dB")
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
    })
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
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
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        if in_events.is_null() {
            return;
        }
        let inst = &shared_of(plugin).shared;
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
        // No per-sample events reach the bands this way; see `derived_dirty`.
        inst.derived_dirty.store(true, Ordering::Release);
    })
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
/// 2: Input Gain, Mode and Precision left the param list (and its order).
const STATE_VERSION: u32 = 2;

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
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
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
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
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
        // No events carry a preset load: `process` re-applies every band from
        // the atomics (this is the main thread, possibly during `process`).
        inst.derived_dirty.store(true, Ordering::Release);
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.parametric-eq";
const PLUGIN_NAME: &CStr = c"Slim Parametric EQ";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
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
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        // Leaked once on first request; one plugin, nothing to key by.
        static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
        DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
    })
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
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
        clap_abi::into_guarded_plugin(plugin)
    })
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn entry_deinit() {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
        if id == CLAP_PLUGIN_FACTORY_ID {
            &FACTORY as *const ClapPluginFactory as *const c_void
        } else {
            std::ptr::null()
        }
    })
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

#[cfg(test)]
mod band_events_alloc_tests {
    use super::*;

    /// The bug this guards: `band_events` used to be a local
    /// `vec![Vec::new(); BAND_COUNT]` rebuilt every `plugin_process`
    /// call, unconditionally heap-allocating the outer `Vec` on the
    /// real-time audio thread every block regardless of whether any
    /// param event existed (found by an adversarial performance
    /// review). Now it's a persisted instance field, `clear()`-ed
    /// rather than reallocated. This test exercises the same clear/
    /// push cycle `plugin_process` does directly on `PluginInstance`,
    /// rather than through the full C-ABI `plugin_process` entry point
    /// (which would need a hand-built `ClapProcess`/event-list harness
    /// this crate doesn't otherwise have) -- the property under test is
    /// specifically about `band_events`'s own allocation behavior, not
    /// `plugin_process`'s full FFI surface.
    #[test]
    fn band_events_does_not_reallocate_once_warmed_up() {
        let mut instance = PluginInstance::new(std::ptr::null());
        let inst = instance.audio.get_mut();
        let sample_event = ParamEvent {
            sample_offset: 0,
            kind: ParamEventKind::Freq,
            value: 0.0,
        };

        // Warm-up: each band's inner `Vec` grows once, deliberately
        // excluded from the count.
        for events in inst.band_events.iter_mut() {
            events.push(sample_event);
        }
        for events in inst.band_events.iter_mut() {
            events.clear();
        }

        let before = crate::alloc_tracking::thread_alloc_count();
        for _ in 0..50 {
            for events in inst.band_events.iter_mut() {
                events.clear();
            }
            for events in inst.band_events.iter_mut() {
                events.push(sample_event);
            }
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated clear+push cycles once every band's Vec has grown past zero capacity once");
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
}

/// Plan step 5.6: switching in and out of 2x has hysteresis and never
/// allocates.
#[cfg(test)]
mod oversampling_switch_tests {
    use super::*;

    const AIR_BAND: usize = 6;

    fn set_freq(plugin: &clap_test_host::TestPlugin, hz: f64) {
        plugin.flush_values(&[(band_param_id(AIR_BAND, SLOT_FREQ), hz)]);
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
            let a = crate::alloc_tracking::thread_alloc_count();
            let f = crate::alloc_tracking::thread_free_count();
            plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
            allocs += crate::alloc_tracking::thread_alloc_count() - a;
            frees += crate::alloc_tracking::thread_free_count() - f;
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
            let now = plugin.latency();
            if latency.is_some() && now != *latency {
                toggles += 1;
            }
            *latency = now;
        }
        (toggles, allocs, frees)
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
