//! The bundled Slim Wind Instruments, a CLAP instrument: a thin wrapper over `wind_core`, a trumpet
//! and a tenor sax played one note per key, each note pushed up from how it was struck by the breath
//! (the mod wheel, the Breath parameter, a note's Pressure: the highest counts). First listen:
//! eight parameters, no panel (the app shows the Generic tab); the list may change until stage
//! S3, and a saved project stores it by id. The wrapper owns the parameters (`params.rs`),
//! `clap.state` (parameters only), the event walk and the sleep rule (`process.rs`) and finds
//! the sound sets (`loader.rs`: the process-wide cache of the sets beside the `.clap`; without
//! one that instrument plays silence and tells the host).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_winds
//!
//! Real-time safety: every parameter is an atomic, copied into the audio state at the start of
//! each block; `process` touches nothing else shared and never allocates (`alloc_tests`).

mod loader;
mod params;
mod process;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, returns_true, AudioPort, Instance, NotePort, ParamSpec,
    PluginAudioPorts, PluginInfo, PluginNotePorts, PluginParams,
};
use params::*;
use process::AudioState;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// What every thread touches: each param's `f64` bits.
pub(crate) struct Shared {
    params: [AtomicU64; PARAM_COUNT],
    /// Per instrument the keys its set sounds, `lowest | highest << 8` (lowest above highest:
    /// none, a set that failed to load); written once in `init`.
    key_ranges: [AtomicU16; INSTRUMENT_COUNT],
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT as u32;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params
            .get(id as usize)
            .map(|p| f64::from_bits(p.load(Ordering::Relaxed)))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        ((id as usize) < PARAM_COUNT).then(|| value_text(id as usize, value))
    }
}

/// The instance behind `plugin_data`. The main-thread callbacks that may run alongside
/// `process` (`params.*`) touch only `Shared`.
type Plugin = Instance<Shared, AudioState>;

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicU64::new(PARAM_SPECS[i].default.to_bits())),
        key_ranges: [const { AtomicU16::new(NO_KEYS) }; INSTRUMENT_COUNT],
    };
    ClapPlugin {
        desc,
        plugin_data: Instance::new(host, shared, AudioState::new()).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

/// Loads the sound sets (the first instance in the process decodes them) and tells the host
/// about a failure; an instrument without its set plays silence.
unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        let sets = loader::load_sets();
        loader::report(&sets, Plugin::host_of(plugin));
        for (range, set) in Plugin::shared_of(plugin).key_ranges.iter().zip(&sets.sets) {
            let roots = set.iter().flat_map(|set| set.roots.iter().map(|r| r.midi));
            let packed = roots
                .clone()
                .min()
                .zip(roots.max())
                .map_or(NO_KEYS, |(lo, hi)| u16::from(lo) | u16::from(hi) << 8);
            range.store(packed, Ordering::Relaxed);
        }
        Plugin::audio_of(plugin).keep_sets(sets);
        true
    })
}

/// `key_ranges` value for no key: lowest 255 is above any highest.
const NO_KEYS: u16 = 0x00FF;

/// `com.slimphonic.key-range`: the chosen instrument's lowest to highest root. Main thread; it
/// reads only atomics.
unsafe extern "C" fn key_range_get(plugin: *const ClapPlugin, out: *mut [u64; 2]) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        let instrument = instrument_of(shared.value(PARAM_INSTRUMENT as u32).unwrap_or(f64::NAN));
        let packed = shared.key_ranges[instrument].load(Ordering::Relaxed);
        *out = key_mask(packed as u8, (packed >> 8) as u8);
    })
}

static KEY_RANGE_EXT: ClapPluginKeyRange = ClapPluginKeyRange { get: key_range_get };

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::audio_of(plugin).activate(Plugin::shared_of(plugin), sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        Plugin::audio_of(plugin).process(Plugin::shared_of(plugin), &*process)
    })
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_KEY_RANGE, ext(&KEY_RANGE_EXT)),
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
        ],
    )
}

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Stereo Out")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

impl PluginNotePorts for Shared {
    const INPUTS: &'static [NotePort] = &[NotePort::clap_and_midi(0, "Notes In")];
    const OUTPUTS: &'static [NotePort] = &[];
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = Plugin::note_ports_ext();

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

const STATE_MAGIC: u32 = 0x444E_5753; // "SWND"
/// Bumped whenever the param list changes: a blob of another layout must fail cleanly rather
/// than land its values on the wrong params.
const STATE_VERSION: u32 = 2;

/// The generic f64 state: parameters only (the sound sets are never saved).
static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

const PLUGIN_ID: &CStr = c"com.slimphonic.winds";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Wind Instruments",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Slimphonic's built-in sampled wind instruments",
    features: &[c"instrument", c"sampler", c"stereo"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod test_set;

#[cfg(test)]
mod alloc_tests;

#[cfg(test)]
mod plugin_tests;
