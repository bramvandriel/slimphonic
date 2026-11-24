//! The bundled Chorus, a CLAP effect: `crates/chorus` (three Types, a tempo clock) with its own
//! wet chain, `tone.rs`: Low cut, High cut, Colour, Width. The dry is never filtered or
//! delayed; latency 0. Offline renders (`clap.render`) run the same code as real time: Colour
//! is never oversampled, which would delay the wet against the dry.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_chorus
//!
//! Every parameter is a plain atomic; each segment between parameter events re-derives the
//! chorus's settings, the cuts and, synced, the clock from them (`AudioState::configure`).
//! `process` returns `CLAP_PROCESS_TAIL` with `clap.tail` covering the longest delay line and
//! the Low cut's ring, and Colour's DC blocker when Colour is on (`AudioState::tail`).

mod tone;

#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tone_tests;

use chorus::{Chorus, ChorusSettings, Clock, CELL};
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_transport, param_values, returns_true, tail_frames,
    write_c_string, Cycle, HostTransport, Instance, ParamEvents, ParamSpec, PluginInfo,
    PluginParams, PluginRender, PluginTail, RenderMode, SegmentWalker, SleepGap, TailCell,
};
use note_values::{Length, CHORUS, CHORUS_LABELS};
use std::ffi::{c_char, c_void, CStr};
use tone::Tone;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder)

const PARAM_TYPE: u32 = 0;
const PARAM_RATE: u32 = 1;
const PARAM_SYNC: u32 = 2;
const PARAM_DIVISION: u32 = 3;
const PARAM_DEPTH: u32 = 4;
const PARAM_WIDTH: u32 = 5;
const PARAM_LOW_CUT: u32 = 6;
const PARAM_HIGH_CUT: u32 = 7;
const PARAM_COLOUR: u32 = 8;
const PARAM_MIX: u32 = 9;
const PARAM_COUNT: u32 = 10;

const TYPE_NAMES: [&str; 3] = ["Classic", "Ensemble", "Wide"];
/// Default "1 bar".
const DEFAULT_DIVISION: f64 = 2.0;

/// The ranges that are logarithmic (Rate, both cuts) are linear here: the host's knob taper is
/// the panel's business.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Type", 0.0, (TYPE_NAMES.len() - 1) as f64, 0.0).stepped(),
    ParamSpec::new("Rate", 0.05, 10.0, 0.5),
    ParamSpec::new("Sync", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new(
        "Rate Division",
        0.0,
        (CHORUS.len() - 1) as f64,
        DEFAULT_DIVISION,
    )
    .stepped(),
    ParamSpec::new("Depth", 0.0, 100.0, 50.0),
    ParamSpec::new("Width", 0.0, 100.0, 100.0),
    ParamSpec::new("Low cut", 20.0, 1000.0, 150.0),
    ParamSpec::new("High cut", 1000.0, 20_000.0, 10_000.0),
    ParamSpec::new("Colour", 0.0, 100.0, 0.0),
    ParamSpec::new("Mix", 0.0, 100.0, 50.0),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// `clap.tail`'s answer, worked out at `activate` and by every block.
    tail: TailCell,
    render: RenderMode,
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

    /// A stepped value is rounded, every value clamped into its range: a loaded state may hold
    /// anything.
    fn set_value(&self, id: u32, value: f64) {
        let (Some(p), Some(spec)) = (self.params.get(id as usize), PARAM_SPECS.get(id as usize))
        else {
            return;
        };
        if value.is_finite() {
            let value = if spec.is_stepped() {
                value.round()
            } else {
                value
            };
            p.set(value.clamp(spec.min, spec.max) as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        let index = |len: usize| (value.round().max(0.0) as usize).min(len - 1);
        Some(match id {
            PARAM_TYPE => TYPE_NAMES[index(TYPE_NAMES.len())].to_string(),
            PARAM_RATE => format!("{value:.2} Hz"),
            PARAM_SYNC => if value >= 0.5 { "On" } else { "Off" }.to_string(),
            PARAM_DIVISION => CHORUS_LABELS[index(CHORUS_LABELS.len())].to_string(),
            PARAM_DEPTH | PARAM_WIDTH | PARAM_COLOUR | PARAM_MIX => format!("{value:.0}%"),
            PARAM_LOW_CUT => format!("{value:.0} Hz"),
            PARAM_HIGH_CUT => format!("{:.1} kHz", value / 1000.0),
            _ => return None,
        })
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let labels: &[&str] = match id {
            PARAM_TYPE => &TYPE_NAMES,
            PARAM_DIVISION => CHORUS_LABELS,
            PARAM_SYNC => &["Off", "On"],
            _ => &[],
        };
        if let Some(i) = labels
            .iter()
            .position(|l| l.eq_ignore_ascii_case(text.trim()))
        {
            return Some(i as f64);
        }
        let number = clap_plugin_support::parse_leading_number(text)?;
        let khz = id == PARAM_HIGH_CUT && text.to_ascii_lowercase().contains('k');
        Some(if khz { number * 1000.0 } else { number })
    }
}

/// The Type's settings at its default Depth (the crate's constructors).
fn type_settings(kind: usize) -> ChorusSettings {
    match kind {
        0 => ChorusSettings::classic(),
        1 => ChorusSettings::ensemble(),
        _ => ChorusSettings::wide(),
    }
}

/// How long the longest line any Type can read at full Depth holds, in seconds: base, the
/// farthest tap, twice the default (half) depth and the shimmer.
fn longest_line_s() -> f64 {
    let ms = |k| {
        let s = type_settings(k);
        let taps = &s.voicing.taps[..s.voicing.tap_count];
        let far = taps.iter().map(|t| t.offset_ms).fold(0.0, f32::max);
        s.base_delay_ms + far + 2.0 * s.depth_ms + s.voicing.shimmer_ms
    };
    (0..TYPE_NAMES.len()).map(ms).fold(0.0, f32::max) as f64 / 1000.0
}

/// Two sweep cells (16 frames each) and the High cut's and Colour's short rings, in seconds.
const TAIL_MARGIN_S: f64 = 0.012;
/// A 12 dB/oct Butterworth high-pass rings as `exp(-4.44 f t)`: to -120 dBFS from 10 dB over
/// full scale is 130 dB, `ln(10^(130/20)) / 4.44 / f` = `3.37 / f`.
const LOW_CUT_RING: f64 = 3.4;
/// Colour's DC blocker (`warmth`, 10 Hz, after the cuts) rings as `exp(-2 pi 10 Hz t)` from the
/// same 130 dB: `ln(10^6.5) / (2 pi 10 Hz)`, about 0.24 s, whatever the Low cut.
const COLOUR_DC_RING_S: f64 = 6.5 * std::f64::consts::LN_10 / (std::f64::consts::TAU * 10.0);

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    chorus: Chorus,
    tone: Tone,
    /// This block's transport, and the last tempo seen (120 before any).
    transport: HostTransport,
    tempo_bpm: f64,
    sleep_gap: SleepGap,
    events: ParamEvents,
}

impl AudioState {
    fn new(sample_rate: f32, shared: &Shared) -> Self {
        Self {
            sample_rate,
            chorus: Chorus::new(sample_rate),
            tone: Tone::new(
                sample_rate,
                shared.params[PARAM_WIDTH as usize].get() / 100.0,
            ),
            transport: HostTransport::default(),
            tempo_bpm: 120.0,
            sleep_gap: SleepGap::default(),
            events: ParamEvents::new(),
        }
    }

    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.set_value(id, value);
        }
    }

    /// The host let the plugin sleep `frames`: the chorus moves on over the silence and the wet
    /// chain starts clean.
    fn catch_up(&mut self, frames: u64) {
        self.chorus.advance(frames);
        self.tone.reset();
    }

    fn reset(&mut self) {
        self.chorus.reset();
        self.tone.reset();
        self.sleep_gap.forget();
    }

    /// Gives the chorus and the tone chain what the atomics say for the next segment. Returns
    /// the cycle the song's line is followed in when the chorus is locked to it (Sync on, the
    /// song playing), else lets it run free.
    fn configure(&mut self, shared: &Shared) -> Option<Cycle> {
        let p = |id: u32| shared.params[id as usize].get();
        let kind = p(PARAM_TYPE) as usize;
        let sync = p(PARAM_SYNC) >= 0.5;
        let division = CHORUS[p(PARAM_DIVISION) as usize];
        let quarters = division.quarters(self.transport.quarters_per_bar.unwrap_or(4.0));

        let mut settings = type_settings(kind);
        // The constructors' depth is half the Type's maximum.
        settings.depth_ms *= p(PARAM_DEPTH) / 50.0;
        // Synced, this rate is the free run's (stopped, up to the clock's 40 Hz) and what the
        // depth rule reads.
        settings.rate_hz = if sync {
            (self.tempo_bpm / 60.0 / quarters) as f32
        } else {
            p(PARAM_RATE)
        };
        self.chorus.set(&settings);
        self.tone.set_cuts(p(PARAM_LOW_CUT), p(PARAM_HIGH_CUT));

        let locked = sync && self.transport.playing && self.transport.song_pos_beats.is_some();
        if !locked {
            self.chorus.set_clock(None);
        }
        locked.then_some(match division.length {
            Length::Quarters(q) => Cycle::Quarters(q),
            Length::Bars(n) => Cycle::Bars(n),
        })
    }

    /// One segment: `l` and `r` hold the dry and leave as the mix. The wet chain rests once a
    /// Mix of 0 has faded out (the chorus counts the frame, so block cuts never change a bit).
    /// A locked chorus follows the song's line one sweep cell at a time: the segment is cut where
    /// the sweep's cells start and each cell's clock is the line from that cell's first frame, so
    /// a tempo ramp's bend is sampled on the same frames whatever the host's block cuts. A cell
    /// the segment starts inside keeps the clock its first frame got in the block before.
    fn process_segment(&mut self, shared: &Shared, start: usize, l: &mut [f32], r: &mut [f32]) {
        let cycle = self.configure(shared);
        let mix = shared.params[PARAM_MIX as usize].get() / 100.0;
        let (colour, width) = (
            shared.params[PARAM_COLOUR as usize].get() / 100.0,
            shared.params[PARAM_WIDTH as usize].get() / 100.0,
        );
        let (mut l, mut r, mut done) = (l, r, 0);
        while !l.is_empty() {
            let to_cell = self.chorus.frames_to_next_cell() as usize;
            let len = if cycle.is_some() { to_cell } else { l.len() }.min(l.len());
            if let (Some(cycle), true) = (cycle, to_cell == CELL as usize) {
                let (cycles, cycles_per_frame) = self.transport.clock(
                    start + done,
                    CELL as usize,
                    self.sample_rate as f64,
                    self.tempo_bpm,
                    cycle,
                );
                self.chorus.set_clock(Some(Clock {
                    cycles,
                    cycles_per_frame,
                }));
            }
            let (head_l, rest_l) = l.split_at_mut(len);
            let (head_r, rest_r) = r.split_at_mut(len);
            (l, r, done) = (rest_l, rest_r, done + len);
            let (l, r) = (head_l, head_r);
            let tone = &mut self.tone;
            self.chorus.process_with(l, r, mix, |wet_l, wet_r, woke| {
                if woke {
                    tone.reset();
                }
                tone.process(wet_l, wet_r, colour, width);
            });
        }
    }

    /// How long the output can be heard after the input stopped, in frames (`clap.tail`): the
    /// longest line any Type can read plus the Low cut's ring at its current corner and, with
    /// Colour on, its DC blocker's.
    fn tail(&self, shared: &Shared) -> u32 {
        let low_cut = shared.params[PARAM_LOW_CUT as usize].get() as f64;
        let colour = shared.params[PARAM_COLOUR as usize].get() > 0.0;
        tail_frames(
            longest_line_s()
                + TAIL_MARGIN_S
                + LOW_CUT_RING / low_cut.max(1.0)
                + if colour { COLOUR_DC_RING_S } else { 0.0 },
            self.sample_rate as f64,
        )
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
    };
    let audio = AudioState::new(48_000.0, &shared);
    Instance::new(host, shared, audio)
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
        *inst = AudioState::new(sample_rate.max(1.0) as f32, shared);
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
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_TAIL: i32 = 3;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        inst.transport = host_transport(process);
        if let Some(tempo) = inst.transport.tempo_bpm {
            inst.tempo_bpm = tempo;
        }

        let silent = proc.audio_inputs_count == 0
            || proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_inputs).channel_count < 2
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_inputs).data32.is_null()
            || (*proc.audio_outputs).data32.is_null();
        if silent {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let input = &*proc.audio_inputs;
        let output = &mut *proc.audio_outputs;
        let (out_ptr_l, out_ptr_r) = (*output.data32, *output.data32.add(1));
        // Work in place on the output, which a host may share with the input (`copy`, not
        // `copy_nonoverlapping`).
        core::ptr::copy(*input.data32, out_ptr_l, frame_count);
        core::ptr::copy(*input.data32.add(1), out_ptr_r, frame_count);

        let slept = inst.sleep_gap.skipped(proc.steady_time, frame_count as u32);
        if slept > 0 {
            inst.catch_up(slept);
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
        shared.tail.set(inst.tail(shared));
        CLAP_PROCESS_TAIL
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x4348_4f52; // "CHOR"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.tail, clap.render (accepted, nothing differs offline), clap.params

static TAIL_EXT: ClapPluginTail = Plugin::tail_ext();
static RENDER_EXT: ClapPluginRender = Plugin::render_ext();
static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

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
            (CLAP_EXT_TAIL, ext(&TAIL_EXT)),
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

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.chorus";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Chorus",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A stereo chorus: Classic, Ensemble and Wide, tempo sync, cuts on the wet",
    features: &[c"audio-effect", c"chorus", c"stereo"],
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
