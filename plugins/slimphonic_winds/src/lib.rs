//! The bundled Slim Wind Instruments, a CLAP instrument: a thin wrapper over `wind_core`, a trumpet,
//! a tenor sax, a clarinet and a flute (only the chosen one in memory) played one note per key, each
//! note pushed up from how it was struck by the breath (the mod wheel, the Breath parameter, a
//! note's Pressure: the highest counts). Eight parameters, drawn by the app's own panel
//! (`src/ui/winds_ui.rs`; Tune and Glide only on the Generic tab); a saved project stores them by
//! id. The wrapper owns the parameters (`params.rs`),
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
use loader::Loader;
use params::*;
use process::AudioState;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// What every thread touches: each param's `f64` bits.
pub(crate) struct Shared {
    params: [AtomicU64; PARAM_COUNT],
    /// Loading the chosen instrument's set (`loader.rs`).
    loader: Arc<Loader>,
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
    let loader = Loader::new();
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicU64::new(PARAM_SPECS[i].default.to_bits())),
        loader: loader.clone(),
    };
    ClapPlugin {
        desc,
        plugin_data: Instance::new(host, shared, AudioState::new(loader)).into_plugin_data(),
        init: returns_true,
        destroy: plugin_destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

/// `com.slimphonic.key-range`: the chosen instrument's lowest to highest root. Main thread; it
/// reads only atomics.
unsafe extern "C" fn key_range_get(plugin: *const ClapPlugin, out: *mut [u64; 2]) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        let instrument = instrument_of(shared.value(PARAM_INSTRUMENT as u32).unwrap_or(f64::NAN));
        // A set that failed to load sounds no key.
        let (lowest, highest) = if shared.loader.failed(instrument) {
            (255, 0)
        } else {
            KEY_RANGES[instrument]
        };
        *out = key_mask(lowest, highest);
    })
}

/// Waits for a loading worker, so none outlives the plugin.
unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::shared_of(plugin).loader.join_worker());
    Plugin::destroy(plugin);
}

/// Frees what `process` handed back, tells the host of a set that failed to load and starts the
/// worker that loads a newly chosen instrument.
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin)
            .loader
            .serve(Plugin::host_of(plugin))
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
        // Only the chosen instrument is loaded (the first instance in the process decodes it);
        // one without its set plays silence and tells the host.
        let shared = Plugin::shared_of(plugin);
        let instrument = instrument_of(shared.value(PARAM_INSTRUMENT as u32).unwrap_or(f64::NAN));
        let set = loader::load_set(instrument);
        loader::report(set.as_ref().err(), Plugin::host_of(plugin));
        Plugin::audio_of(plugin).activate(shared, sample_rate, instrument, set.ok());
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let status = Plugin::audio_of(plugin).process(shared, &*process);
        if shared.loader.take_wake() {
            Plugin::request_callback(plugin);
        }
        status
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
const STATE_VERSION: u32 = 3;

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
