//! The bundled Phaser, a CLAP effect: `crates/phaser` (2 to 12 all-pass stages swept as a
//! triangle in the logarithm of their frequency, the feedback solved without a unit delay) with a
//! Sync that locks the sweep to the song's beat. No latency; Mix 100 % is the full phaser.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_phaser
//!
//! Every parameter is a plain atomic; each segment between parameter events re-derives the
//! phaser's settings and, synced, the clock from them (`AudioState::configure`). `process`
//! returns `CLAP_PROCESS_TAIL` with `clap.tail` from the stages, the feedback and the sweep's
//! lowest frequency (`AudioState::tail`).

#[cfg(test)]
mod tests;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_transport, port_channels, returns_true, tail_frames,
    AudioPort, HostTransport, Instance, ParamEvents, ParamSpec, PluginAudioPorts, PluginInfo,
    PluginParams, PluginRender, PluginTail, RenderMode, SegmentWalker, SleepGap, TailCell,
};
use note_values::{Length, CHORUS, CHORUS_LABELS};
use phaser::{Phaser, PhaserSettings, Style, CELL};
use std::ffi::{c_char, c_void, CStr};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder)

const PARAM_CENTRE: u32 = 0;
const PARAM_DEPTH: u32 = 1;
const PARAM_RATE: u32 = 2;
const PARAM_SYNC: u32 = 3;
const PARAM_DIVISION: u32 = 4;
const PARAM_STAGES: u32 = 5;
const PARAM_FEEDBACK: u32 = 6;
const PARAM_WIDTH: u32 = 7;
const PARAM_MIX: u32 = 8;
const PARAM_ENV: u32 = 9;
const PARAM_ENV_RELEASE: u32 = 10;
const PARAM_STYLE: u32 = 11;
const PARAM_COUNT: u32 = 12;

/// Style's choices, in `phaser::Style` order.
const STYLE_LABELS: &[&str] = &["Clean", "Vintage"];

/// Default "1 bar".
const DEFAULT_DIVISION: usize = 2;

/// Stages is a choice of the even counts 2..12: index `i` is `2 (i + 1)` stages.
const STAGE_LABELS: [&str; 6] = ["2", "4", "6", "8", "10", "12"];

/// Centre and Rate are logarithmic knobs, linear here: the taper is the panel's business.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Centre", 50.0, 8000.0, 700.0),
    ParamSpec::new("Depth", 0.0, 100.0, 60.0),
    ParamSpec::new("Rate", 0.02, 10.0, 0.5),
    ParamSpec::switch("Sync", false),
    ParamSpec::choice("Rate Division", CHORUS_LABELS, DEFAULT_DIVISION),
    ParamSpec::choice("Stages", &STAGE_LABELS, 1),
    ParamSpec::new("Feedback", -90.0, 90.0, 35.0),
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
    /// The left channel's centre frequency in Hz after the last block, for `com.slimphonic.sweep`.
    sweep_hz: AtomicF32,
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
            PARAM_CENTRE => format!("{value:.0} Hz"),
            PARAM_RATE => format!("{value:.2} Hz"),
            PARAM_DEPTH | PARAM_WIDTH | PARAM_MIX => format!("{value:.0}%"),
            PARAM_FEEDBACK | PARAM_ENV => format!("{value:+.0}%"),
            PARAM_ENV_RELEASE => format!("{value:.0} ms"),
            _ => Self::spec(id)?.text(value),
        })
    }
}

/// Stages is a choice of the even counts 2..12: index `i` is `2 (i + 1)` stages.
fn stage_count(shared: &Shared) -> usize {
    2 * (shared.params[PARAM_STAGES as usize].get() as usize + 1)
}

/// Seconds a tail is padded by: two sweep cells, the glides and the Stages dip.
const TAIL_MARGIN_S: f64 = 0.1;

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    phaser: Phaser,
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
            phaser: Phaser::new(sample_rate),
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
        self.phaser.reset();
        self.sleep_gap.forget();
    }

    /// Gives the phaser what the atomics say for the next segment. Returns the cycle the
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
        self.phaser.set(&PhaserSettings {
            centre_hz: p(PARAM_CENTRE),
            depth: p(PARAM_DEPTH) / 100.0,
            rate_hz,
            stages: stage_count(shared),
            feedback: p(PARAM_FEEDBACK) / 100.0,
            width: p(PARAM_WIDTH) / 100.0,
            mix: p(PARAM_MIX) / 100.0,
            env: p(PARAM_ENV) / 100.0,
            env_release_ms: p(PARAM_ENV_RELEASE),
            style: if p(PARAM_STYLE) >= 0.5 {
                Style::Vintage
            } else {
                Style::Clean
            },
        });
        let locked = sync && self.transport.playing && self.transport.song_pos_beats.is_some();
        if !locked {
            self.phaser.set_clock(None);
        }
        locked.then_some(division.length)
    }

    /// One segment: `l` and `r` hold the dry and leave as the mix. A locked sweep follows the
    /// song's line one cell at a time: the segment is cut where the sweep's cells start and each
    /// cell's clock is the line from that cell's first frame, so block cuts change no bit.
    /// The Chorus's and the Flanger's loop, copied on purpose.
    fn process_segment(&mut self, shared: &Shared, start: usize, l: &mut [f32], r: &mut [f32]) {
        let cycle = self.configure(shared);
        let (mut l, mut r, mut done) = (l, r, 0);
        while !l.is_empty() {
            let to_cell = self.phaser.frames_to_next_cell() as usize;
            let len = if cycle.is_some() { to_cell } else { l.len() }.min(l.len());
            if let (Some(cycle), true) = (cycle, to_cell == CELL as usize) {
                let sr = self.sample_rate as f64;
                let clock =
                    self.transport
                        .clock(start + done, CELL as usize, sr, self.tempo_bpm, cycle);
                self.phaser.set_clock(Some(clock));
            }
            let (head_l, rest_l) = l.split_at_mut(len);
            let (head_r, rest_r) = r.split_at_mut(len);
            self.phaser.process_stereo(head_l, head_r);
            (l, r, done) = (rest_l, rest_r, done + len);
        }
    }

    /// How long the output can be heard after the input stopped, in frames (`clap.tail`).
    fn tail(&self, shared: &Shared) -> u32 {
        let p = |id: u32| shared.params[id as usize].get();
        let seconds = phaser::tail_seconds(
            stage_count(shared),
            p(PARAM_FEEDBACK) / 100.0,
            self.phaser.lowest_fc_hz(),
        );
        tail_frames(seconds as f64 + TAIL_MARGIN_S, self.sample_rate as f64)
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
        sweep_hz: AtomicF32::new(PARAM_SPECS[PARAM_CENTRE as usize].default as f32),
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
        *inst = AudioState::new(sample_rate.max(1.0) as f32);
        inst.configure(shared);
        shared.tail.set(inst.tail(shared));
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
            inst.phaser.advance(slept);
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
        shared.sweep_hz.set(inst.phaser.left_fc_hz());
        shared.tail.set(inst.tail(shared));
        CLAP_PROCESS_TAIL
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x5048_5352; // "PHSR"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.tail, clap.render (accepted, nothing differs offline), clap.params

static TAIL_EXT: ClapPluginTail = Plugin::tail_ext();
static RENDER_EXT: ClapPluginRender = Plugin::render_ext();
static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// com.slimphonic.sweep: the left centre frequency in Hz, for the panel's graph

unsafe extern "C" fn sweep_get(plugin: *const ClapPlugin) -> f32 {
    clap_abi::ffi_guard(0.0, || Plugin::shared_of(plugin).sweep_hz.get())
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

const PLUGIN_ID: &CStr = c"com.slimphonic.phaser";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Phaser",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A stereo phaser: 2 to 12 swept all-pass stages, feedback, tempo sync",
    features: &[c"audio-effect", c"phaser", c"stereo"],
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
