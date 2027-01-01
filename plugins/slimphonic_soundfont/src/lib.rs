//! The Slim SoundFont Player, a CLAP instrument: it plays the `.sfz` its state names, through
//! `crates/sfz` and `crates/region_engine`, in any host. `process.rs` is the audio half,
//! `state.rs` what a project keeps, `params.rs` the parameters: Attack, Release, Tone, Tune,
//! Level and one per MIDI controller, hidden until the file names it.
//!
//! The sounds load in the background (`crates/region_loader`), started by a state or by the host's pick
//! (`com.slimphonic.soundfont`); the old sound plays on until the new one is complete, and a
//! load that fails keeps it. A failure and sounds left out are said through `clap.log`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_soundfont

mod params;
mod process;
mod state;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_extension, returns_true, write_c_string, AudioPort,
    Instance, NotePort, ParamInfo, ParamSpec, PluginAudioPorts, PluginInfo, PluginNotePorts,
    PluginParams,
};
use process::AudioState;
use region_loader::{is_sf2, Description, Loader, Request};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// What only the main thread touches; `process` never locks it.
pub(crate) struct Main {
    /// The file asked for, and after a failed load the one that plays; empty for none.
    pub path: String,
    /// The number of the preset asked for in an `.sf2`, 0 for an `.sfz`.
    pub preset: u32,
    /// What `heard` was built from.
    pub loaded: String,
    pub loaded_preset: u32,
    /// Of the files when they were last read.
    pub fingerprint: String,
    /// Then too: the file's name, the files' size on disk and `source.json`'s text.
    pub name: String,
    pub size: u64,
    pub source: String,
    /// A state was written without them while the file was still being read.
    pub saved_early: bool,
    /// The controllers the file names.
    pub names: BTreeMap<u8, String>,
    /// Their values at load.
    pub defaults: [f32; 128],
    /// The last instrument that came in: what sounds.
    pub heard: Description,
    /// Counts the changes of what the host is told about.
    pub revision: u32,
    /// The latest load; `None` while it runs.
    pub report: Option<Result<Description, String>>,
    /// The playing file's values, kept while a state that names another one loads.
    pub before: Option<Values>,
}

impl Main {
    /// Whether what was asked for is what plays.
    pub(crate) fn is_in(&self) -> bool {
        self.path == self.loaded && self.preset == self.loaded_preset
    }
}

/// Every parameter's value, and whether it was given.
pub(crate) type Values = [(f64, bool); params::COUNT];

pub(crate) struct Shared {
    params: [AtomicU64; params::COUNT],
    /// The parameters a state or the host gave: a load leaves them.
    given: [AtomicBool; params::COUNT],
    main: Mutex<Main>,
    pub loader: Arc<Loader>,
    /// The audio thread's: the key switch in force, -1 for none.
    pub switch: AtomicI32,
}

impl Shared {
    pub(crate) fn main(&self) -> MutexGuard<'_, Main> {
        self.main.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn values(&self) -> Values {
        std::array::from_fn(|i| {
            let value = f64::from_bits(self.params[i].load(Ordering::Relaxed));
            (value, self.given[i].load(Ordering::Relaxed))
        })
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

    /// The file's start values, for the controllers nobody gave.
    pub(crate) fn start_values(&self, controls: &[f32; 128]) {
        for (cc, &start) in (0..).zip(controls) {
            let id = params::CC_BASE + cc;
            if let Some(index) = params::index_of(id).filter(|_| !self.given(id)) {
                self.put(index, f64::from(start));
            }
        }
    }

    /// What the file in memory says: the names, the defaults and the fingerprint.
    pub(crate) fn apply(&self, main: &mut Main) {
        main.fingerprint = main.heard.fingerprint.clone();
        main.name = main.heard.name.clone();
        main.size = main.heard.size;
        main.source = main.heard.source.clone();
        let labels = main.heard.labels.iter();
        main.names = labels.map(|(&cc, label)| (cc, short(label))).collect();
        main.defaults = main.heard.controls;
    }

    /// Loads `path` (of an `.sf2`, the preset of number `preset`; empty: nothing) in the
    /// background, the player's own volume and pan on an `.sfz` that leaves them free.
    pub(crate) fn load(&self, path: String, preset: u32, host: *const ClapHost) {
        let request = Request {
            instrument: (!path.is_empty()).then(|| (path.into(), preset)),
            ..Request::default()
        };
        self.loader.start(
            request,
            |_| {},
            |regions, instrument| {
                if let Some(i) = instrument {
                    sfz::add_player_mix(regions, !i.owns_cc7, !i.owns_cc10);
                }
            },
            // SAFETY: `destroy` joins the loader.
            unsafe { Loader::wake_host(host) },
        );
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

/// A host cuts a long name at its end: the label gives way, never the " (CC n)" after it.
fn short(label: &str) -> String {
    let room = clap_abi::CLAP_NAME_SIZE - 1 - " (CC 127)".len();
    let mut end = label.len().min(room);
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    label[..end].to_string()
}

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
            preset: 0,
            loaded: String::new(),
            loaded_preset: 0,
            fingerprint: String::new(),
            name: String::new(),
            size: 0,
            source: String::new(),
            saved_early: false,
            names: BTreeMap::new(),
            defaults: [0.0; 128],
            heard: Description::default(),
            revision: 0,
            report: None,
            before: None,
        }),
        loader: Arc::default(),
        switch: AtomicI32::new(-1),
    };
    ClapPlugin {
        desc,
        plugin_data: Instance::new(host, shared, AudioState::new()).into_plugin_data(),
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

/// Takes in what the worker found, once its sounds are in (a failed load at once): names,
/// defaults, the log.
unsafe fn settle(plugin: *const ClapPlugin) {
    let shared = Plugin::shared_of(plugin);
    let Some(report) = shared.loader.take_found() else {
        return;
    };
    let host = Plugin::host_of(plugin);
    let (asked, preset) = {
        let main = shared.main();
        (main.path.clone(), main.preset)
    };
    say(host, &asked, &report);
    let mut went_back = false;
    let stale;
    {
        let mut main = shared.main();
        match &report {
            Ok(found) => {
                main.heard = found.clone();
                main.loaded = asked;
                main.loaded_preset = preset;
                main.before = None;
            }
            // What plays is what is kept; with nothing playing, what was asked for.
            Err(_) if !main.loaded.is_empty() => {
                main.path = main.loaded.clone();
                main.preset = main.loaded_preset;
                went_back = true;
                for (i, (value, given)) in main.before.take().into_iter().flatten().enumerate() {
                    shared.put(i, value);
                    shared.set_given(i, given);
                }
            }
            Err(_) => {}
        }
        main.revision += 1;
        main.report = Some(report);
        if main.is_in() {
            shared.apply(&mut main);
        }
        stale = std::mem::take(&mut main.saved_early) || went_back;
    }
    rescan(host);
    // A song saved during the load names a file that failed, or lacks what this one is
    // known by. Nothing else marks it: a freeze waiting for the load would be thrown away.
    let state = host_extension::<ClapHostState>(host, CLAP_EXT_STATE).filter(|_| stale);
    if let Some(state) = state {
        (state.mark_dirty)(host);
    }
}

/// Cancels the load and waits for its thread, so none outlives the plugin.
unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let loader = &Plugin::shared_of(plugin).loader;
        loader.cancel();
        loader.join();
    });
    Plugin::destroy(plugin);
}

unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        settle(plugin);
        Plugin::shared_of(plugin).loader.free();
    })
}

/// Starts loading `path`: another instrument, or with `moved` the one asked for found at
/// another place, whose knobs and controllers keep their values.
unsafe extern "C" fn soundfont_load(
    plugin: *const ClapPlugin,
    path: *const c_char,
    preset: u32,
    moved: bool,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(path) = (!path.is_null())
            .then(|| CStr::from_ptr(path).to_str().ok())
            .flatten()
        else {
            return false;
        };
        // An `.sfz` holds one instrument.
        if preset != 0 && !is_sf2(Path::new(path)) {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        if !moved {
            // The new file's values count again.
            for cc in 0..params::CONTROLLERS {
                if let Some(index) = params::index_of(params::CC_BASE + cc) {
                    shared.set_given(index, false);
                }
            }
            // And the knobs over the file go to rest; Level is the listener's and stays.
            for id in [params::ATTACK, params::RELEASE, params::TONE, params::TUNE] {
                if let (Some(index), Some(spec)) = (params::index_of(id), params::spec(id)) {
                    shared.put(index, spec.default);
                    shared.set_given(index, false);
                }
            }
        }
        {
            let mut main = shared.main();
            // Another path is not known by this one's name, size and note.
            if main.path != path {
                main.name.clear();
                main.size = 0;
                main.source.clear();
            }
            main.fingerprint.clear();
            main.path = path.to_string();
            main.preset = preset;
            main.report = None;
            main.revision += 1;
        }
        shared.load(path.to_string(), preset, Plugin::host_of(plugin));
        true
    })
}

/// The file at `from` is at `to`: its name follows, nothing is loaded unless a load still reads
/// the old place.
unsafe extern "C" fn soundfont_file_moved(
    plugin: *const ClapPlugin,
    from: *const c_char,
    to: *const c_char,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let (Ok(from), Ok(to)) = (CStr::from_ptr(from).to_str(), CStr::from_ptr(to).to_str())
        else {
            return false;
        };
        let shared = Plugin::shared_of(plugin);
        let mut main = shared.main();
        let (asked, playing) = (main.path == from, main.loaded == from);
        if playing {
            main.loaded = to.to_string();
        }
        if asked {
            main.path = to.to_string();
        }
        if !(asked || playing) {
            return false;
        }
        main.revision += 1;
        let preset = main.preset;
        drop(main);
        if asked && shared.loader.loading() {
            shared.load(to.to_string(), preset, Plugin::host_of(plugin));
        }
        true
    })
}

unsafe extern "C" fn soundfont_status(
    plugin: *const ClapPlugin,
    out: *mut ClapSoundfontStatus,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(out) = out.as_mut() else {
            return false;
        };
        // A failure the worker has just found shows at once.
        settle(plugin);
        let shared = Plugin::shared_of(plugin);
        let loader = &shared.loader;
        let loading = loader.loading();
        let main = shared.main();
        let job = loader.job();
        out.loading = loading;
        out.done = job.progress.done.load(Ordering::Relaxed);
        out.total = job.progress.total.load(Ordering::Relaxed);
        out.revision = main.revision;
        out.switch = shared.switch.load(Ordering::Relaxed);
        out.pending = !main.is_in();
        out.memory = match main.report {
            None => job.progress.memory.load(Ordering::Relaxed),
            Some(_) => main.heard.bytes,
        };
        let why = match &main.report {
            Some(Err(why)) => why,
            _ => "",
        };
        write_c_string(&mut out.error, why);
        true
    })
}

/// The lines of `describe`; a name's own line breaks become spaces.
fn describe(main: &Main) -> String {
    let mut text = String::new();
    let mut fact = |kind: char, what: &str| {
        let what = what.replace(['\n', '\r'], " ");
        text.extend([kind, ' ']);
        text.push_str(&what);
        text.push('\n');
    };
    let heard = &main.heard;
    fact('p', &main.path);
    if is_sf2(Path::new(&main.path)) {
        fact('n', &main.preset.to_string());
    }
    // What a file that is gone is looked for by: a state's, kept through a failed load.
    if !main.fingerprint.is_empty() {
        fact('i', &format!("{} {}", main.fingerprint, main.size));
        fact('o', &main.source);
    }
    // The pick's own, not what still sounds while it comes in.
    if let Some(Ok(asked)) = &main.report {
        for name in &asked.missing {
            fact('m', name);
        }
    }
    for (opcode, regions) in &heard.unsupported {
        fact('u', &format!("{regions} {opcode}"));
    }
    for (key, label) in &heard.switches {
        fact('s', &format!("{key} {label}"));
    }
    for cc in &heard.unnamed {
        fact('c', &cc.to_string());
    }
    fact('k', &format!("{} {}", heard.keys as u64, heard.keys >> 64));
    text
}

unsafe extern "C" fn soundfont_describe(
    plugin: *const ClapPlugin,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let text = describe(&Plugin::shared_of(plugin).main());
        if !out.is_null() && text.len() <= capacity as usize {
            std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        }
        u32::try_from(text.len()).unwrap_or(0)
    })
}

static SOUNDFONT_EXT: ClapPluginSoundfont = ClapPluginSoundfont {
    load: soundfont_load,
    status: soundfont_status,
    describe: soundfont_describe,
    file_moved: soundfont_file_moved,
};

/// A load of `path` that failed or left sounds out, to the host's log and stderr.
unsafe fn say(host: *const ClapHost, path: &str, report: &Result<Description, String>) {
    let name = Path::new(path).file_stem().unwrap_or_default();
    let name = name.to_string_lossy();
    let (severity, text) = match report {
        Err(why) => (CLAP_LOG_ERROR, format!("{name} could not be loaded: {why}")),
        Ok(found) if !found.missing.is_empty() => {
            let count = found.missing.len();
            let noun = if count == 1 { "sound" } else { "sounds" };
            let names = found.missing[..count.min(3)].join(", ");
            let more = if count > 3 { ", ..." } else { "" };
            let text = format!("{name}: {count} {noun} missing: {names}{more}");
            (CLAP_LOG_WARNING, text)
        }
        Ok(_) => return,
    };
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
        // Returns at once: a load goes on, `process` takes its sounds when they are there.
        Plugin::audio_of(plugin).activate(shared, sample_rate as f32);
        settle(plugin);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).reset(Plugin::shared_of(plugin))
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let status = Plugin::audio_of(plugin).process(shared, &*process);
        if shared.loader.wake.load(Ordering::Acquire) {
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
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&state::STATE_EXT)),
            (CLAP_EXT_SOUNDFONT, ext(&SOUNDFONT_EXT)),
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
