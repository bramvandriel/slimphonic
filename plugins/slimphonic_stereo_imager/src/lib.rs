//! The bundled Slim Stereo Imager, a CLAP effect: Polarity, Swap L/R, Width and a stereo Pan
//! as the basic controls, and the advanced ones (Mid and Side gain, Solo, Dual pan, Rotation,
//! a delay per channel, Width per band, Stereoize, Output), one chain (`chain.rs`, its blocks
//! in `stages.rs`) whose every stage is skipped while its controls sit at their defaults.
//! Latency 0.
//!
//! Stereo in, stereo out. A host that hands a mono input port gets that channel on both
//! sides; an output port with fewer than two channels is left untouched (as the Transient
//! Shaper does).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap stereo_imager
//!
//! Every parameter is a plain atomic; main-thread callbacks touch only atomics (see `Shared`).

mod chain;
mod stages;
#[cfg(test)]
mod tests;

use chain::{Chain, Settings};
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, returns_true, write_c_string, Instance,
    LatencyCell, ParamSpec, PluginInfo, PluginLatency, PluginParams, PluginRender, RenderMode,
    SegmentWalker,
};
use std::ffi::{c_char, c_void, CStr};

// Parameters (ids are saved state: never reorder)

const PARAM_WIDTH: u32 = 0;
const PARAM_PAN: u32 = 1;
const PARAM_SWAP: u32 = 2;
const PARAM_POLARITY_L: u32 = 3;
const PARAM_POLARITY_R: u32 = 4;
const PARAM_MID_GAIN: u32 = 5;
const PARAM_SIDE_GAIN: u32 = 6;
const PARAM_SOLO: u32 = 7;
const PARAM_PAN_L: u32 = 8;
const PARAM_PAN_R: u32 = 9;
const PARAM_ROTATION: u32 = 10;
const PARAM_DELAY_L: u32 = 11;
const PARAM_DELAY_R: u32 = 12;
const PARAM_LOW_WIDTH: u32 = 13;
const PARAM_MID_WIDTH: u32 = 14;
const PARAM_HIGH_WIDTH: u32 = 15;
const PARAM_LOW_SPLIT: u32 = 16;
const PARAM_HIGH_SPLIT: u32 = 17;
const PARAM_STEREOIZE: u32 = 18;
const PARAM_OUTPUT: u32 = 19;
const PARAM_COUNT: u32 = 20;

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Width", 0.0, 200.0, 100.0),
    ParamSpec::new("Pan", -100.0, 100.0, 0.0),
    ParamSpec::switch("Swap L/R", false),
    ParamSpec::switch("\u{d8} L", false),
    ParamSpec::switch("\u{d8} R", false),
    ParamSpec::new("Mid gain", -24.0, 12.0, 0.0),
    ParamSpec::new("Side gain", -24.0, 12.0, 0.0),
    ParamSpec::choice("Solo", &["Off", "Mid", "Side", "Left", "Right"], 0),
    ParamSpec::new("Pan L", -100.0, 100.0, -100.0),
    ParamSpec::new("Pan R", -100.0, 100.0, 100.0),
    ParamSpec::new("Rotation", -45.0, 45.0, 0.0),
    ParamSpec::new("Delay L", 0.0, 20.0, 0.0),
    ParamSpec::new("Delay R", 0.0, 20.0, 0.0),
    ParamSpec::new("Low width", 0.0, 200.0, 100.0),
    ParamSpec::new("Mid width", 0.0, 200.0, 100.0),
    ParamSpec::new("High width", 0.0, 200.0, 100.0),
    ParamSpec::new("Low split", 40.0, 800.0, 120.0),
    ParamSpec::new("High split", 1000.0, 12000.0, 3000.0),
    ParamSpec::new("Stereoize", 0.0, 100.0, 0.0),
    ParamSpec::new("Output", -24.0, 12.0, 0.0),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// Always 0: nothing here looks ahead.
    latency: LatencyCell,
    /// Solo is ignored while the host renders offline: an export never bounces a solo.
    render: RenderMode,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }

    /// The mode is read live (Solo), nothing is built differently.
    fn render_mode_needs_restart(&self) -> bool {
        false
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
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

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_WIDTH | PARAM_LOW_WIDTH | PARAM_MID_WIDTH | PARAM_HIGH_WIDTH
            | PARAM_STEREOIZE => format!("{value:.0} %"),
            PARAM_PAN | PARAM_PAN_L | PARAM_PAN_R => pan_text(value),
            PARAM_MID_GAIN | PARAM_SIDE_GAIN | PARAM_OUTPUT => format!("{value:.1} dB"),
            PARAM_ROTATION => format!("{value:+.1}\u{b0}"),
            PARAM_DELAY_L | PARAM_DELAY_R => format!("{value:.1} ms"),
            PARAM_LOW_SPLIT => format!("{value:.0} Hz"),
            PARAM_HIGH_SPLIT => format!("{:.2} kHz", value / 1000.0),
            // The switches and Solo show their words.
            PARAM_SWAP | PARAM_POLARITY_L | PARAM_POLARITY_R | PARAM_SOLO => {
                Self::spec(id)?.text(value)
            }
            _ => return None,
        })
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let spec = Self::spec(id)?;
        match id {
            PARAM_PAN | PARAM_PAN_L | PARAM_PAN_R => parse_pan(text),
            PARAM_HIGH_SPLIT => {
                let hz = spec.value_of(text)?;
                Some(if text.to_ascii_lowercase().contains('k') {
                    hz * 1000.0
                } else {
                    hz
                })
            }
            _ => spec.value_of(text),
        }
    }
}

/// "L50", "C", "R100": the pan as a mixer shows it.
fn pan_text(value: f64) -> String {
    let n = value.abs().round() as i32;
    match n {
        0 => "C".to_string(),
        _ if value < 0.0 => format!("L{n}"),
        _ => format!("R{n}"),
    }
}

/// The value of "L50", "R100", "C" (any case) or a plain signed number.
fn parse_pan(text: &str) -> Option<f64> {
    let text = text.trim();
    let first = text.chars().next()?.to_ascii_lowercase();
    let number = || clap_plugin_support::parse_leading_number(&text[1..]);
    match first {
        'c' => Some(0.0),
        'l' => number().map(|n| -n.abs()),
        'r' => number().map(f64::abs),
        _ => clap_plugin_support::parse_leading_number(text),
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    chain: Chain,
    /// This block's own `(time, param_id, value)` events -- persisted and `clear()`-ed (never
    /// reallocated) each `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics, then re-derives.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
        self.chain.set_targets(&shared.settings());
        if shared.render.is_offline() {
            self.chain.drop_solo();
        }
    }
}

impl Shared {
    fn settings(&self) -> Settings {
        let p = |id: u32| self.params[id as usize].get();
        let on = |id: u32| p(id) >= 0.5;
        let gain = |id: u32| 10f32.powf(p(id) * 0.05);
        Settings {
            width: p(PARAM_WIDTH) * 0.01,
            pan: p(PARAM_PAN) * 0.01,
            swap: on(PARAM_SWAP),
            polarity_l: on(PARAM_POLARITY_L),
            polarity_r: on(PARAM_POLARITY_R),
            mid_gain: gain(PARAM_MID_GAIN),
            side_gain: gain(PARAM_SIDE_GAIN),
            solo: if self.render.is_offline() {
                0
            } else {
                p(PARAM_SOLO).round() as u8
            },
            positions: [p(PARAM_PAN_L) * 0.01, p(PARAM_PAN_R) * 0.01],
            rotation: p(PARAM_ROTATION).to_radians(),
            delay_ms: [p(PARAM_DELAY_L), p(PARAM_DELAY_R)],
            band_widths: [PARAM_LOW_WIDTH, PARAM_MID_WIDTH, PARAM_HIGH_WIDTH]
                .map(|id| p(id) * 0.01),
            splits_hz: [p(PARAM_LOW_SPLIT), p(PARAM_HIGH_SPLIT)],
            stereoize: p(PARAM_STEREOIZE) * 0.01,
            output: gain(PARAM_OUTPUT),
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
            params: std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32)),
            latency: LatencyCell::new(0),
            render: RenderMode::default(),
        },
        AudioState {
            chain: Chain::new(48_000.0, &Settings::default()),
            events: clap_plugin_support::ParamEvents::new(),
        },
    )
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
        inst.chain = Chain::new(sample_rate.max(1.0) as f32, &shared.settings());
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
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        inst.chain.set_targets(&shared.settings());
        inst.chain.snap();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        let silent = proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_outputs).data32.is_null();
        if silent {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_ptr_l = *output.data32;
        let out_ptr_r = *output.data32.add(1);

        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            std::slice::from_raw_parts_mut(out_ptr_l, frame_count).fill(0.0);
            std::slice::from_raw_parts_mut(out_ptr_r, frame_count).fill(0.0);
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let main_in = &*proc.audio_inputs;
        let in_ptr_l = *main_in.data32;
        let in_ptr_r = if main_in.channel_count >= 2 {
            *main_in.data32.add(1)
        } else {
            in_ptr_l
        };
        // The chain works in place and a host may hand us the same buffers for input and
        // output, so copy first (`copy`, not `copy_nonoverlapping`: they may be one buffer).
        core::ptr::copy(in_ptr_l, out_ptr_l, frame_count);
        core::ptr::copy(in_ptr_r, out_ptr_r, frame_count);

        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let len = segment.frames.len();
            let seg_l = std::slice::from_raw_parts_mut(out_ptr_l.add(segment.frames.start), len);
            let seg_r = std::slice::from_raw_parts_mut(out_ptr_r.add(segment.frames.start), len);
            for (l, r) in seg_l.iter_mut().zip(seg_r) {
                (*l, *r) = inst.chain.tick(*l, *r);
            }
        }

        CLAP_PROCESS_CONTINUE
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x5349_4d47; // "SIMG"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.latency: always 0, clap.render

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();
static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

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
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

// clap.audio-ports: one main stereo pair, no sidechain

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
        if info.is_null() || index != 0 {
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

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.stereo_imager";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Stereo Imager",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Width, pan, swap, polarity, delay and bands for a stereo signal",
    features: &[c"audio-effect", c"stereo", c"utility"],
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
