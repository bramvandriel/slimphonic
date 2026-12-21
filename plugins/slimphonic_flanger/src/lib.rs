//! The bundled Flanger, a CLAP effect: `crates/flanger` (a feedback comb whose delay sweeps as a
//! triangle in the logarithm of the delay, Low cut on the wet and in the loop) with a Sync that
//! locks the sweep to the song's beat, and Tape (through-zero). The latency is D0, 2 ms in whole
//! samples, constant (Tape on or off); Mix 0 is the input delayed by it, bit for bit.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_flanger
//!
//! Every parameter is a plain atomic; each segment between parameter events re-derives the
//! flanger's settings and, synced, the clock from them (`AudioState::configure`). `process`
//! returns `CLAP_PROCESS_TAIL` with `clap.tail` covering the loop's ring-out (`AudioState::tail`).

#[cfg(test)]
mod tests;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_transport, passes_to_fall, port_channels, returns_true,
    tail_frames, AudioPort, HostTransport, Instance, LatencyCell, ParamEvents, ParamSpec,
    PluginAudioPorts, PluginInfo, PluginLatency, PluginParams, PluginRender, PluginTail,
    RenderMode, SegmentWalker, SleepGap, TailCell, INFINITE_TAIL,
};
use flanger::{
    Flanger, FlangerSettings, Style, BUCKET_FLOOR_MS, CELL, LOW_CUT_RANGE_HZ, MAX_MS, MIN_MS,
};
use note_values::{Length, CHORUS, CHORUS_LABELS};
use std::ffi::{c_char, c_void, CStr};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder)

const PARAM_DELAY: u32 = 0;
const PARAM_DEPTH: u32 = 1;
const PARAM_RATE: u32 = 2;
const PARAM_SYNC: u32 = 3;
const PARAM_DIVISION: u32 = 4;
const PARAM_FEEDBACK: u32 = 5;
const PARAM_LOW_CUT: u32 = 6;
const PARAM_WIDTH: u32 = 7;
const PARAM_MIX: u32 = 8;
const PARAM_ENV: u32 = 9;
const PARAM_ENV_RELEASE: u32 = 10;
const PARAM_STYLE: u32 = 11;
const PARAM_COUNT: u32 = 12;

/// Style's choices: `flanger::Style` order, then Tape (through-zero, the Clean loop style).
const STYLE_LABELS: &[&str] = &["Clean", "Bucket", "Tape"];
const STYLE_TAPE: f32 = 2.0;

/// The comb's style for a Style value (Tape runs the Clean comb).
fn style_of(value: f32) -> Style {
    if (0.5..STYLE_TAPE).contains(&value) {
        Style::Bucket
    } else {
        Style::Clean
    }
}

/// Default "1 bar".
const DEFAULT_DIVISION: usize = 2;

/// Delay, Rate and Low cut are logarithmic knobs, linear here: the taper is the panel's
/// business. Low cut's lowest value, 19, is Off: anything under its 20 Hz floor reads as Off.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Delay", 0.1, 15.0, 2.0),
    ParamSpec::new("Depth", 0.0, 100.0, 60.0),
    ParamSpec::new("Rate", 0.02, 10.0, 0.25),
    ParamSpec::switch("Sync", false),
    ParamSpec::choice("Rate Division", CHORUS_LABELS, DEFAULT_DIVISION),
    ParamSpec::new("Feedback", -95.0, 95.0, 50.0),
    ParamSpec::new("Low cut", 19.0, 1000.0, 100.0),
    ParamSpec::new("Width", 0.0, 100.0, 50.0),
    ParamSpec::new("Mix", 0.0, 100.0, 100.0),
    ParamSpec::new("Env", -100.0, 100.0, 0.0),
    ParamSpec::new("Env release", 20.0, 2000.0, 250.0),
    ParamSpec::choice("Style", STYLE_LABELS, 0),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// `clap.tail`'s answer, worked out at `activate` and by every block.
    tail: TailCell,
    render: RenderMode,
    /// D0, published by `activate`: constant, Tape on or off, so no restart is ever asked.
    latency: LatencyCell,
    /// The left delay in ms after the last block, for `com.slimphonic.sweep` (with Tape on,
    /// the signed offset from the dry).
    sweep_ms: AtomicF32,
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }

    /// Nothing is built differently offline.
    fn render_mode_needs_restart(&self) -> bool {
        false
    }
}

impl PluginTail for Shared {
    fn tail(&self) -> &TailCell {
        &self.tail
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    /// Every value is clamped into its range: a loaded state may hold anything.
    fn set_value(&self, id: u32, value: f64) {
        let (Some(p), Some(spec)) = (self.params.get(id as usize), PARAM_SPECS.get(id as usize))
        else {
            return;
        };
        if value.is_finite() {
            p.set(value.clamp(spec.min, spec.max) as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_DELAY => format!("{value:.2} ms"),
            PARAM_RATE => format!("{value:.2} Hz"),
            PARAM_DEPTH | PARAM_WIDTH | PARAM_MIX => format!("{value:.0}%"),
            PARAM_FEEDBACK | PARAM_ENV => format!("{value:+.0}%"),
            PARAM_ENV_RELEASE => format!("{value:.0} ms"),
            PARAM_LOW_CUT if value < LOW_CUT_RANGE_HZ.0 as f64 => "Off".to_string(),
            PARAM_LOW_CUT => format!("{value:.0} Hz"),
            _ => Self::spec(id)?.text(value),
        })
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        if id == PARAM_LOW_CUT && text.trim().eq_ignore_ascii_case("off") {
            return Some(PARAM_SPECS[PARAM_LOW_CUT as usize].min);
        }
        Self::spec(id)?.value_of(text)
    }
}

/// Seconds a tail is padded by: two sweep cells, the filter's ring-in and the glides.
const TAIL_MARGIN_S: f64 = 0.1;
/// The loop is heard to -120 dBFS from a full scale input 10 dB over (as the Delay's).
const TAIL_FALL_DB: f64 = 10.0 + 120.0;
/// A first-order high-pass rings as `exp(-2 pi f t)`: 130 dB is `3.4 / f` seconds with room.
const LOW_CUT_RING: f64 = 3.4;

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    flanger: Flanger,
    /// This block's transport, and the last tempo seen (120 before any).
    transport: HostTransport,
    tempo_bpm: f64,
    sleep_gap: SleepGap,
    events: ParamEvents,
}

impl AudioState {
    fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            flanger: Flanger::new(sample_rate),
            transport: HostTransport::default(),
            tempo_bpm: 120.0,
            sleep_gap: SleepGap::default(),
            events: ParamEvents::new(),
        }
    }

    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
    }

    fn reset(&mut self) {
        self.flanger.reset();
        self.sleep_gap.forget();
    }

    /// Gives the flanger what the atomics say for the next segment. Returns the cycle the
    /// song's line is followed in when the sweep is locked to it (Sync on, the song playing),
    /// else lets it run free.
    fn configure(&mut self, shared: &Shared) -> Option<Length> {
        let p = |id: u32| shared.params[id as usize].get();
        let sync = p(PARAM_SYNC) >= 0.5;
        let division = CHORUS[p(PARAM_DIVISION) as usize];
        let quarters = division.quarters(self.transport.quarters_per_bar.unwrap_or(4.0));
        // Synced, this rate is the free run's (stopped) and what the depth rule reads.
        let rate_hz = if sync {
            (self.tempo_bpm / 60.0 / quarters) as f32
        } else {
            p(PARAM_RATE)
        };
        let low_cut = p(PARAM_LOW_CUT);
        self.flanger.set(&FlangerSettings {
            manual_ms: p(PARAM_DELAY),
            depth: p(PARAM_DEPTH) / 100.0,
            rate_hz,
            feedback: p(PARAM_FEEDBACK) / 100.0,
            low_cut_hz: (low_cut >= LOW_CUT_RANGE_HZ.0).then_some(low_cut),
            width: p(PARAM_WIDTH) / 100.0,
            mix: p(PARAM_MIX) / 100.0,
            tape: p(PARAM_STYLE) >= STYLE_TAPE,
            env: p(PARAM_ENV) / 100.0,
            env_release_ms: p(PARAM_ENV_RELEASE),
            style: style_of(p(PARAM_STYLE)),
        });
        let locked = sync && self.transport.playing && self.transport.song_pos_beats.is_some();
        if !locked {
            self.flanger.set_clock(None);
        }
        locked.then_some(division.length)
    }

    /// One segment: `l` and `r` hold the dry and leave as the mix. A locked sweep follows the
    /// song's line one cell at a time: the segment is cut where the sweep's cells start and each
    /// cell's clock is the line from that cell's first frame, so block cuts change no bit.
    fn process_segment(&mut self, shared: &Shared, start: usize, l: &mut [f32], r: &mut [f32]) {
        let cycle = self.configure(shared);
        let (mut l, mut r, mut done) = (l, r, 0);
        while !l.is_empty() {
            let to_cell = self.flanger.frames_to_next_cell() as usize;
            let len = if cycle.is_some() { to_cell } else { l.len() }.min(l.len());
            if let (Some(cycle), true) = (cycle, to_cell == CELL as usize) {
                let sr = self.sample_rate as f64;
                let clock =
                    self.transport
                        .clock(start + done, CELL as usize, sr, self.tempo_bpm, cycle);
                self.flanger.set_clock(Some(clock));
            }
            let (head_l, rest_l) = l.split_at_mut(len);
            let (head_r, rest_r) = r.split_at_mut(len);
            self.flanger.process_stereo(head_l, head_r);
            (l, r, done) = (rest_l, rest_r, done + len);
        }
    }

    /// How long the output can be heard after the input stopped, in frames (`clap.tail`): the
    /// passes the loop needs to fall from its peak gain `2 / (1 - |g|)` to -120 dBFS, one
    /// longest delay each (and one more for the first), plus the Low cut's ring.
    fn tail(&self, shared: &Shared) -> u32 {
        let p = |id: u32| shared.params[id as usize].get() as f64;
        let g = self.flanger.loop_gain() as f64;
        // The sweep's far end: Delay, moved down by Env's reach, x k, which never passes MAX_MS.
        let reach = (flanger::ENV_REACH_OCT as f64 * p(PARAM_ENV).abs() / 100.0).exp2();
        // Bucket's floor lifts Manual and its sweep rises from the floor, past the Clean cap.
        let bucket = style_of(p(PARAM_STYLE) as f32) == Style::Bucket;
        let floor = if bucket { BUCKET_FLOOR_MS } else { MIN_MS } as f64;
        let manual = (p(PARAM_DELAY) * reach).clamp(floor, MAX_MS as f64);
        let swept = (manual * (1.0 + 3.0 * p(PARAM_DEPTH) / 100.0)).min(MAX_MS as f64);
        let longest_s = if bucket {
            swept
        } else {
            swept.min(manual * manual / MIN_MS as f64)
        } / 1000.0;
        let build_up_db = decibel::gain_to_db_f64(2.0 / (1.0 - g));
        let low_cut = p(PARAM_LOW_CUT);
        let ring = if low_cut >= LOW_CUT_RANGE_HZ.0 as f64 {
            LOW_CUT_RING / low_cut
        } else {
            0.0
        };
        match passes_to_fall(g, TAIL_FALL_DB + build_up_db) {
            Some(passes) => tail_frames(
                (passes + 1) as f64 * longest_s
                    + self.flanger.latency() as f64 / self.sample_rate as f64
                    + ring
                    + TAIL_MARGIN_S,
                self.sample_rate as f64,
            ),
            None => INFINITE_TAIL,
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32)),
        tail: TailCell::default(),
        render: RenderMode::default(),
        latency: LatencyCell::default(),
        sweep_ms: AtomicF32::new(PARAM_SPECS[PARAM_DELAY as usize].default as f32),
    };
    Instance::new(host, shared, AudioState::new(48_000.0))
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        // Allocates the lines: activate, never the callback.
        *inst = AudioState::new(sample_rate.max(1.0) as f32);
        inst.configure(shared);
        shared.tail.set(inst.tail(shared));
        shared.latency.set(inst.flanger.latency());
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.fill(proc.in_events);

        inst.transport = host_transport(process);
        if let Some(tempo) = inst.transport.tempo_bpm {
            inst.tempo_bpm = tempo;
        }

        let io = port_channels(proc.audio_inputs, proc.audio_inputs_count, 0, 2)
            .zip(port_channels(
                proc.audio_outputs,
                proc.audio_outputs_count,
                0,
                2,
            ))
            .filter(|_| frame_count > 0);
        let Some((inputs, outputs)) = io else {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        };
        let (out_ptr_l, out_ptr_r) = outputs;
        // Work in place on the output, which a host may share with the input (`copy`, not
        // `copy_nonoverlapping`).
        core::ptr::copy(inputs.0, out_ptr_l, frame_count);
        core::ptr::copy(inputs.1, out_ptr_r, frame_count);

        let slept = inst.sleep_gap.skipped(proc.steady_time, frame_count as u32);
        if slept > 0 {
            inst.flanger.advance(slept);
        }
        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let f = segment.frames;
            if !f.is_empty() {
                let seg_l = std::slice::from_raw_parts_mut(out_ptr_l.add(f.start), f.len());
                let seg_r = std::slice::from_raw_parts_mut(out_ptr_r.add(f.start), f.len());
                inst.process_segment(shared, f.start, seg_l, seg_r);
            }
        }
        shared.sweep_ms.set(inst.flanger.left_delay_ms());
        shared.tail.set(inst.tail(shared));
        CLAP_PROCESS_TAIL
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x464c_4e47; // "FLNG"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.tail, clap.render (accepted, nothing differs offline), clap.params

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();
static TAIL_EXT: ClapPluginTail = Plugin::tail_ext();
static RENDER_EXT: ClapPluginRender = Plugin::render_ext();
static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// com.slimphonic.sweep: the live delay, for the panel's comb graph

unsafe extern "C" fn sweep_get(plugin: *const ClapPlugin) -> f32 {
    clap_abi::ffi_guard(0.0, || Plugin::shared_of(plugin).sweep_ms.get())
}

static SWEEP_EXT: ClapPluginSweep = ClapPluginSweep { get: sweep_get };

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_SWEEP, ext(&SWEEP_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_TAIL, ext(&TAIL_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

// clap.audio-ports: one main stereo pair, no sidechain

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[AudioPort::stereo("Input")];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.flanger";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Flanger",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A stereo flanger: a swept feedback comb, tempo sync, a Low cut on the wet",
    features: &[c"audio-effect", c"flanger", c"stereo"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);
