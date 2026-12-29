//! The Slim SoundFont Player, a CLAP instrument: it plays the `.sfz` its state names, through
//! `crates/sfz` and `crates/region_engine`, in any host. `load.rs` turns the path into an engine,
//! `process.rs` is the audio half, `state.rs` what a project keeps, `params.rs` the parameters:
//! Attack, Release, Tone, Tune, Level and one per MIDI controller, hidden until the file names
//! it. Attack, Release, Tone and Tune are stored but not heard: the engine has no setter yet.
//!
//! The sounds load in `activate`; a state with another path asks for a restart. A load that
//! fails or leaves sounds out is said through `clap.log`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_soundfont

mod load;
mod params;
mod process;
mod state;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_extension, returns_true, AudioPort, Instance, NotePort,
    ParamInfo, ParamSpec, PluginAudioPorts, PluginInfo, PluginNotePorts, PluginParams,
};
use process::AudioState;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// What only the main thread touches; `process` never locks it.
pub(crate) struct Main {
    /// The `.sfz` asked for; empty for none.
    pub path: String,
    /// Of the files when they were last read.
    pub fingerprint: String,
    /// The controllers the file names.
    pub names: BTreeMap<u8, String>,
    /// Their values at load.
    pub defaults: [f32; 128],
    /// The path the engine was built from.
    pub loaded: String,
    pub active: bool,
    /// The last load.
    pub report: Option<Result<load::Description, String>>,
}

pub(crate) struct Shared {
    params: [AtomicU64; params::COUNT],
    /// The parameters a state or the host gave: a load leaves them.
    given: [AtomicBool; params::COUNT],
    main: Mutex<Main>,
}

impl Shared {
    pub(crate) fn main(&self) -> MutexGuard<'_, Main> {
        self.main.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stores a value nobody gave.
    pub(crate) fn put(&self, index: usize, value: f64) {
        self.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn given(&self, id: u32) -> bool {
        params::index_of(id).is_some_and(|i| self.given[i].load(Ordering::Relaxed))
    }

    pub(crate) fn set_given(&self, index: usize, given: bool) {
        self.given[index].store(given, Ordering::Relaxed);
    }

    /// What the file in memory says: the values of the controllers nobody gave, the names,
    /// the defaults and the fingerprint.
    pub(crate) fn apply(&self, main: &mut Main) {
        let Some(Ok(found)) = &main.report else {
            return;
        };
        for (cc, &start) in (0..).zip(&found.controls) {
            let id = params::CC_BASE + cc;
            if let Some(index) = params::index_of(id).filter(|_| !self.given(id)) {
                self.put(index, f64::from(start));
            }
        }
        main.fingerprint = found.fingerprint.clone();
        main.names = found.labels.clone();
        main.defaults = found.controls;
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = params::COUNT as u32;

    fn id_at(index: u32) -> Option<u32> {
        params::id_at(index)
    }

    fn spec(id: u32) -> Option<ParamSpec> {
        params::spec(id)
    }

    fn value(&self, id: u32) -> Option<f64> {
        params::index_of(id).map(|i| f64::from_bits(self.params[i].load(Ordering::Relaxed)))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(i) = params::index_of(id) {
            self.put(i, value);
            self.set_given(i, true);
        }
    }

    fn names(id: u32) -> Option<(Cow<'static, str>, Cow<'static, str>)> {
        match params::cc_of(id) {
            Some(cc) => Some((format!("CC {cc}").into(), "".into())),
            None => params::spec(id).map(|s| (s.name.into(), s.module.into())),
        }
    }

    fn info(&self, id: u32) -> Option<ParamInfo> {
        let spec = params::spec(id)?;
        let (mut name, module) = Self::names(id)?;
        let (mut flags, mut default) = (spec.flags, spec.default);
        if let Some(cc) = params::cc_of(id) {
            let main = self.main();
            default = f64::from(main.defaults[usize::from(cc)]);
            if let Some(label) = main.names.get(&cc) {
                name = format!("{label} (CC {cc})").into();
                flags &= !CLAP_PARAM_IS_HIDDEN;
            }
        }
        Some(ParamInfo {
            name,
            module,
            flags,
            default,
        })
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        params::value_to_text(id, value)
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        params::text_to_value(id, text)
    }
}

/// The instance behind `plugin_data`.
type Plugin = Instance<Shared, AudioState>;

/// Tells the host that names and values changed (`[main-thread]`).
pub(crate) unsafe fn rescan(host: *const ClapHost) {
    if let Some(ext) = host_extension::<ClapHostParams>(host, CLAP_EXT_PARAMS) {
        (ext.rescan)(host, CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_VALUES);
    }
}

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    let shared = Shared {
        params: std::array::from_fn(|i| {
            let spec = params::id_at(i as u32).and_then(params::spec);
            AtomicU64::new(spec.map_or(0.0, |s| s.default).to_bits())
        }),
        given: std::array::from_fn(|_| AtomicBool::new(false)),
        main: Mutex::new(Main {
            path: String::new(),
            fingerprint: String::new(),
            names: BTreeMap::new(),
            defaults: [0.0; 128],
            loaded: String::new(),
            active: false,
            report: None,
        }),
    };
    ClapPlugin {
        desc,
        plugin_data: Instance::new(host, shared, AudioState::new()).into_plugin_data(),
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

/// Loads the state's `.sfz` unless the engine already holds it; its values and names go into
/// the parameters. A file that does not load leaves the player silent and says why.
/// `true` when a file came in.
unsafe fn load_asked_for(plugin: *const ClapPlugin, sample_rate: f32) -> bool {
    let shared = Plugin::shared_of(plugin);
    let audio = Plugin::audio_of(plugin);
    let (path, loaded) = {
        let main = shared.main();
        (main.path.clone(), main.loaded.clone())
    };
    if path == loaded && audio.engine.is_some() {
        if let Some(engine) = &mut audio.engine {
            engine.set_sample_rate(sample_rate);
        }
        return false;
    }
    audio.engine = None;
    let result = (!path.is_empty()).then(|| {
        let (cancel, progress) = (AtomicBool::new(false), load::Progress::default());
        load::load(Path::new(&path), sample_rate, &cancel, &progress)
    });
    let report = result.map(|loaded| {
        loaded.map(|(engine, found)| {
            audio.engine = Some(engine);
            found
        })
    });
    if let Some(report) = &report {
        say(Plugin::host_of(plugin), report);
    }
    let mut main = shared.main();
    main.loaded = if audio.engine.is_some() {
        path
    } else {
        String::new()
    };
    main.report = report;
    shared.apply(&mut main);
    audio.engine.is_some()
}

/// A load that failed or left sounds out, to the host's log and stderr.
unsafe fn say(host: *const ClapHost, report: &Result<load::Description, String>) {
    let (severity, what) = match report {
        Err(why) => (CLAP_LOG_ERROR, why.clone()),
        Ok(found) if !found.missing.is_empty() => {
            let count = found.missing.len();
            let noun = if count == 1 { "sound" } else { "sounds" };
            let names = found.missing.join(", ");
            (CLAP_LOG_WARNING, format!("{count} {noun} missing: {names}"))
        }
        Ok(_) => return,
    };
    let text = format!("Slim SoundFont Player: {what}");
    eprintln!("{text}");
    if let Some(log) = host_extension::<ClapHostLog>(host, CLAP_EXT_LOG) {
        let text = CString::new(text.replace('\0', "")).unwrap_or_default();
        (log.log)(host, severity, text.as_ptr());
    }
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let came_in = load_asked_for(plugin, sample_rate as f32);
        let initial = {
            let mut main = shared.main();
            main.active = true;
            main.defaults
        };
        Plugin::audio_of(plugin).activate(shared, sample_rate as f32, initial);
        if came_in {
            rescan(Plugin::host_of(plugin));
        }
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::shared_of(plugin).main().active = false)
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).reset(Plugin::shared_of(plugin))
    })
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
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&state::STATE_EXT)),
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

const PLUGIN_ID: &CStr = c"com.slimphonic.soundfont";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim SoundFont Player",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Slimphonic's built-in player for SFZ instruments",
    features: &[c"instrument", c"sampler", c"stereo"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod plugin_tests;
