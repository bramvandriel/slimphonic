//! CLAP preset discovery (`factory/preset-discovery.h`), used for one question only: which
//! files does a plugin open, and is this file one of its own? The answer gates a file dropped
//! on the plugin's window (`ClapMainThread::load_preset_file`): a file is offered to
//! `clap.preset-load` only when a provider declares its extension and `get_metadata` names
//! this plugin.
//!
//! Every call here is foreign code reading an untrusted file. It runs on the calling thread:
//! the GUI thread in process (a crash is attributed by the crash recorder, as for any plugin
//! call), the child's main thread when the plugin is sandboxed (`plugin_sandbox/child.rs`
//! calls the same functions through `ClapMainThread`). The header says a factory is
//! thread-safe and a provider is not, so each provider is created, used and destroyed inside
//! one call on one thread. Every pointer the plugin hands back is checked, every string is
//! read to at most `MAX_STRING_BYTES` and no count is trusted.

use super::*;
use crate::lock::LockIgnorePoison;
use std::sync::{Mutex, OnceLock};

/// The longest string copied from a plugin; a longer one is cut at a character boundary.
pub(crate) const MAX_STRING_BYTES: usize = 256;
/// The most file types kept from a plugin, over all its providers.
pub(crate) const MAX_FILE_TYPES: usize = 64;
const MAX_PROVIDERS: u32 = 64;
const MAX_PRESETS_PER_FILE: usize = 4096;
const MAX_IDS_PER_PRESET: usize = 64;

/// One file type a provider declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetFileType {
    /// The id of the provider that declared it.
    pub provider: String,
    pub name: String,
    /// Without the dot; empty (or null) means every file.
    pub extension: String,
}

impl PresetFileType {
    fn matches(&self, path: &std::path::Path) -> bool {
        self.extension.is_empty()
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(&self.extension))
    }
}

/// A preset in the dropped file that is for this plugin. A file with one preset usually gives
/// no load key, which is as valid as one given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetMatch {
    pub load_key: Option<String>,
}

/// A plugin's preset-discovery factory, looked up and its declarations read only when first
/// asked (the first file dropped on the plugin's window): loading a plugin runs no provider,
/// and a library without the factory costs nothing. Shared by every instance of the library.
pub(crate) struct PresetDiscovery {
    /// The library's entry, asked for the factory; null when the factory was given.
    entry: *const ClapPluginEntry,
    factory: OnceLock<FactoryPtr>,
    types: OnceLock<Vec<PresetFileType>>,
}

struct FactoryPtr(*const ClapPresetDiscoveryFactory);

// The entry and factory belong to a library that is never unloaded, and the header makes the
// factory's methods thread-safe; a provider is only ever touched inside one call.
unsafe impl Send for PresetDiscovery {}
unsafe impl Sync for PresetDiscovery {}
unsafe impl Send for FactoryPtr {}
unsafe impl Sync for FactoryPtr {}

impl PresetDiscovery {
    /// For a library whose entry is initialized: the factory is asked for at first use.
    pub(super) fn lazy(entry: *const ClapPluginEntry) -> Arc<Self> {
        Arc::new(Self {
            entry,
            factory: OnceLock::new(),
            types: OnceLock::new(),
        })
    }

    /// For a factory already in hand (null: the plugin has none).
    #[cfg(test)]
    pub(super) fn with_factory(factory: *const ClapPresetDiscoveryFactory) -> Arc<Self> {
        let this = Self::lazy(std::ptr::null());
        let _ = this.factory.set(FactoryPtr(factory));
        this
    }

    /// The factory under either id, `get_factory` being a pointer lookup by the spec; null
    /// when the plugin has none.
    fn factory(&self) -> *const ClapPresetDiscoveryFactory {
        self.factory
            .get_or_init(|| {
                if self.entry.is_null() {
                    return FactoryPtr(std::ptr::null());
                }
                let _entry = crate::plugin_library::lock_module_entry();
                let ask = |id: &[u8]| unsafe {
                    ((*self.entry).get_factory)(id.as_ptr() as *const c_char)
                        as *const ClapPresetDiscoveryFactory
                };
                let mut found = ask(CLAP_PRESET_DISCOVERY_FACTORY_ID);
                if found.is_null() {
                    found = ask(CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT);
                }
                FactoryPtr(found)
            })
            .0
    }

    /// Whether the plugin has a preset-discovery factory.
    pub(crate) fn exists(&self) -> bool {
        !self.factory().is_null()
    }

    /// Every declared file type, asked of the plugin the first time only.
    pub(crate) fn file_types(&self) -> &[PresetFileType] {
        self.types
            .get_or_init(|| unsafe { declared_file_types(self.factory()) })
    }

    /// The distinct extensions the plugin declared, lowercase, wildcards left out.
    pub(crate) fn extensions(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for ty in self.file_types() {
            let ext = ty.extension.to_ascii_lowercase();
            if !ext.is_empty() && !seen.contains(&ext) {
                seen.push(ext);
            }
        }
        seen
    }

    /// `presets_for` over the declarations already read.
    pub(crate) fn presets_for(
        &self,
        path: &std::path::Path,
        plugin_id: &str,
    ) -> Result<Option<PresetMatch>, String> {
        unsafe { find_presets(self.factory(), self.file_types(), path, plugin_id) }
    }
}

/// Reads a plugin's C string: `None` for null, else at most `MAX_STRING_BYTES` bytes up to the
/// first NUL, cut at the first byte that is not valid UTF-8 (a cut inside a character
/// included). `.1` is whether the plugin's string was longer than what was kept.
unsafe fn read_string(p: *const c_char) -> Option<(String, bool)> {
    if p.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut cut = true;
    for i in 0..MAX_STRING_BYTES {
        let b = *p.add(i) as u8;
        if b == 0 {
            cut = false;
            break;
        }
        bytes.push(b);
    }
    // A string that ends exactly at the cap is not cut.
    if cut && *p.add(MAX_STRING_BYTES) == 0 {
        cut = false;
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => {
            let valid = e.utf8_error().valid_up_to();
            String::from_utf8_lossy(&e.as_bytes()[..valid]).into_owned()
        }
    };
    Some((text, cut))
}

// The indexer we hand a provider: it records what is declared.

type Declared = Mutex<Vec<(String, String)>>;

unsafe fn declared<'a>(indexer: *const ClapPresetDiscoveryIndexer) -> Option<&'a Declared> {
    let data = indexer.as_ref()?.indexer_data as *const Declared;
    data.as_ref()
}

unsafe extern "C" fn declare_filetype(
    indexer: *const ClapPresetDiscoveryIndexer,
    filetype: *const ClapPresetDiscoveryFiletype,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let (Some(list), Some(filetype)) = (declared(indexer), filetype.as_ref()) else {
            return false;
        };
        let name = read_string(filetype.name).map(|s| s.0).unwrap_or_default();
        let ext = read_string(filetype.file_extension)
            .map(|s| s.0)
            .unwrap_or_default();
        let ext = ext.trim_start_matches('.').to_string();
        let mut list = list.lock_ignore_poison();
        if list.len() >= MAX_FILE_TYPES {
            return false;
        }
        list.push((name, ext));
        true
    })
}

unsafe extern "C" fn declare_location(
    _: *const ClapPresetDiscoveryIndexer,
    _: *const ClapPresetDiscoveryLocation,
) -> bool {
    true
}

unsafe extern "C" fn declare_soundpack(
    _: *const ClapPresetDiscoveryIndexer,
    _: *const ClapPresetDiscoverySoundpack,
) -> bool {
    true
}

unsafe extern "C" fn indexer_extension(
    _: *const ClapPresetDiscoveryIndexer,
    _: *const c_char,
) -> *const c_void {
    std::ptr::null()
}

fn indexer_for(list: &Declared) -> ClapPresetDiscoveryIndexer {
    ClapPresetDiscoveryIndexer {
        clap_version: CLAP_VERSION,
        name: c"Slimphonic".as_ptr(),
        vendor: std::ptr::null(),
        url: std::ptr::null(),
        version: std::ptr::null(),
        indexer_data: list as *const Declared as *mut c_void,
        declare_filetype,
        declare_location,
        declare_soundpack,
        get_extension: indexer_extension,
    }
}

/// Creates the provider `id`, runs `init`, hands it to `body` and destroys it, all here.
/// `None` when the plugin gives no provider or its `init` fails (it is destroyed all the same).
unsafe fn with_provider<R>(
    factory: *const ClapPresetDiscoveryFactory,
    indexer: &ClapPresetDiscoveryIndexer,
    id: *const c_char,
    body: impl FnOnce(&ClapPresetDiscoveryProvider) -> R,
) -> Option<R> {
    let create = (*factory).create?;
    let provider = create(factory, indexer, id);
    let p = provider.as_ref()?;
    let ready = p.init.is_some_and(|init| init(provider));
    let result = ready.then(|| body(p));
    if let Some(destroy) = p.destroy {
        destroy(provider);
    }
    result
}

/// The provider ids of `factory` with the pointer each was read from (`create` takes the
/// plugin's own string back).
unsafe fn provider_ids(factory: *const ClapPresetDiscoveryFactory) -> Vec<(String, *const c_char)> {
    let f = &*factory;
    let (Some(count), Some(get_descriptor)) = (f.count, f.get_descriptor) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for index in 0..count(factory).min(MAX_PROVIDERS) {
        let Some(desc) = get_descriptor(factory, index).as_ref() else {
            continue;
        };
        if let Some((id, _)) = read_string(desc.id) {
            ids.push((id, desc.id));
        }
    }
    ids
}

/// Every file type each provider of `factory` declares: per provider `create` with our
/// indexer, `init`, `destroy`. At most `MAX_FILE_TYPES` in all. A null factory declares none.
pub(super) unsafe fn declared_file_types(
    factory: *const ClapPresetDiscoveryFactory,
) -> Vec<PresetFileType> {
    if factory.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (provider, id) in provider_ids(factory) {
        let list: Declared = Mutex::new(Vec::new());
        let indexer = indexer_for(&list);
        if with_provider(factory, &indexer, id, |_| ()).is_none() {
            continue;
        }
        for (name, extension) in list.into_inner().unwrap_or_default() {
            out.push(PresetFileType {
                provider: provider.clone(),
                name,
                extension,
            });
        }
    }
    out.truncate(MAX_FILE_TYPES);
    out
}

// The receiver we hand `get_metadata`: it records each preset's load key and plugin ids.

#[derive(Default)]
struct Preset {
    load_key: Option<String>,
    /// The key was longer than we keep: loading it would load another preset.
    key_unusable: bool,
    clap_ids: Vec<String>,
}

#[derive(Default)]
struct Recorded {
    presets: Vec<Preset>,
    error: Option<String>,
}

type Received = Mutex<Recorded>;

unsafe fn received<'a>(
    receiver: *const ClapPresetDiscoveryMetadataReceiver,
) -> Option<&'a Received> {
    let data = receiver.as_ref()?.receiver_data as *const Received;
    data.as_ref()
}

unsafe extern "C" fn on_error(
    receiver: *const ClapPresetDiscoveryMetadataReceiver,
    _: i32,
    message: *const c_char,
) {
    clap_abi::ffi_guard((), || {
        let Some(rec) = received(receiver) else {
            return;
        };
        let mut rec = rec.lock_ignore_poison();
        if rec.error.is_none() {
            rec.error = Some(read_string(message).map(|s| s.0).unwrap_or_default());
        }
    })
}

unsafe extern "C" fn begin_preset(
    receiver: *const ClapPresetDiscoveryMetadataReceiver,
    _name: *const c_char,
    load_key: *const c_char,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(rec) = received(receiver) else {
            return false;
        };
        let mut rec = rec.lock_ignore_poison();
        if rec.presets.len() >= MAX_PRESETS_PER_FILE {
            return false;
        }
        let key = read_string(load_key);
        rec.presets.push(Preset {
            key_unusable: key.as_ref().is_some_and(|(_, cut)| *cut),
            load_key: key.map(|(k, _)| k).filter(|k| !k.is_empty()),
            clap_ids: Vec::new(),
        });
        true
    })
}

unsafe extern "C" fn add_plugin_id(
    receiver: *const ClapPresetDiscoveryMetadataReceiver,
    id: *const ClapUniversalPluginId,
) {
    clap_abi::ffi_guard((), || {
        let (Some(rec), Some(id)) = (received(receiver), id.as_ref()) else {
            return;
        };
        let (Some((abi, _)), Some((id, id_cut))) = (read_string(id.abi), read_string(id.id)) else {
            return;
        };
        let mut rec = rec.lock_ignore_poison();
        if let Some(preset) = rec.presets.last_mut() {
            if abi.eq_ignore_ascii_case("clap")
                && !id_cut
                && preset.clap_ids.len() < MAX_IDS_PER_PRESET
            {
                preset.clap_ids.push(id);
            }
        }
    })
}

unsafe extern "C" fn ignore_text(_: *const ClapPresetDiscoveryMetadataReceiver, _: *const c_char) {}
unsafe extern "C" fn ignore_flags(_: *const ClapPresetDiscoveryMetadataReceiver, _: u32) {}
unsafe extern "C" fn ignore_timestamps(
    _: *const ClapPresetDiscoveryMetadataReceiver,
    _: ClapTimestamp,
    _: ClapTimestamp,
) {
}
unsafe extern "C" fn ignore_pair(
    _: *const ClapPresetDiscoveryMetadataReceiver,
    _: *const c_char,
    _: *const c_char,
) {
}

fn receiver_for(rec: &Received) -> ClapPresetDiscoveryMetadataReceiver {
    ClapPresetDiscoveryMetadataReceiver {
        receiver_data: rec as *const Received as *mut c_void,
        on_error,
        begin_preset,
        add_plugin_id,
        set_soundpack_id: ignore_text,
        set_flags: ignore_flags,
        add_creator: ignore_text,
        set_description: ignore_text,
        set_timestamps: ignore_timestamps,
        add_feature: ignore_text,
        add_extra_info: ignore_pair,
    }
}

/// Whether `path` holds a preset for the CLAP plugin `plugin_id`, by the providers of
/// `factory` that declare its extension (or every file). `Ok(Some)` carries the first such
/// preset's load key; `Ok(None)` is no provider claiming the file, or none naming this plugin;
/// `Err` is a provider's own error when no other provider found a preset. The app asks
/// through `PresetDiscovery::presets_for`, which reads the declarations once.
#[cfg(test)]
pub(super) unsafe fn presets_for(
    factory: *const ClapPresetDiscoveryFactory,
    path: &std::path::Path,
    plugin_id: &str,
) -> Result<Option<PresetMatch>, String> {
    if factory.is_null() {
        return Ok(None);
    }
    find_presets(factory, &declared_file_types(factory), path, plugin_id)
}

unsafe fn find_presets(
    factory: *const ClapPresetDiscoveryFactory,
    types: &[PresetFileType],
    path: &std::path::Path,
    plugin_id: &str,
) -> Result<Option<PresetMatch>, String> {
    let Ok(location) = CString::new(path.to_string_lossy().as_bytes()) else {
        return Err("its path has a NUL byte".to_string());
    };
    let mut first_error = None;
    for (provider, id) in provider_ids(factory) {
        if !types
            .iter()
            .any(|t| t.provider == provider && t.matches(path))
        {
            continue;
        }
        let list: Declared = Mutex::new(Vec::new());
        let indexer = indexer_for(&list);
        let rec: Received = Mutex::new(Recorded::default());
        let receiver = receiver_for(&rec);
        let asked = with_provider(factory, &indexer, id, |p| {
            p.get_metadata.map(|get_metadata| {
                get_metadata(
                    p,
                    CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                    location.as_ptr(),
                    &receiver,
                )
            })
        })
        .flatten();
        let rec = rec.into_inner().unwrap_or_default();
        let found = rec
            .presets
            .iter()
            .find(|p| !p.key_unusable && p.clap_ids.iter().any(|id| id == plugin_id));
        if let Some(preset) = found {
            return Ok(Some(PresetMatch {
                load_key: preset.load_key.clone(),
            }));
        }
        if first_error.is_none() && (asked == Some(false) || rec.error.is_some()) {
            first_error = Some(
                rec.error
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| "the plugin could not read the file".to_string()),
            );
        }
    }
    first_error.map_or(Ok(None), Err)
}
