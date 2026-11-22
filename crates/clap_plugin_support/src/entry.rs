//! The descriptors, factory and `clap_entry` of a `.clap` holding one or more plugins,
//! plus the trivial plugin callbacks most plugins leave empty.

use clap_abi::{
    ffi_guard, ClapPlugin, ClapPluginDescriptor, ClapPluginFactory, CLAP_PLUGIN_FACTORY_ID,
    CLAP_VERSION,
};
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What the descriptor says about the plugin.
pub struct PluginInfo {
    pub id: &'static CStr,
    pub name: &'static CStr,
    pub vendor: &'static CStr,
    pub version: &'static CStr,
    pub description: &'static CStr,
    pub features: &'static [&'static CStr],
}

/// Builds the descriptor. The NULL-terminated features array is leaked:
/// the entry macro calls this once and keeps the result for the process.
pub fn descriptor(info: &PluginInfo) -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        info.features
            .iter()
            .map(|f| f.as_ptr())
            .chain(std::iter::once(std::ptr::null()))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: info.id.as_ptr(),
        name: info.name.as_ptr(),
        vendor: info.vendor.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: info.version.as_ptr(),
        description: info.description.as_ptr(),
        features: features.as_ptr(),
    }
}

/// Whether the host asked for this plugin's id.
///
/// # Safety
/// `plugin_id` must be a NUL-terminated string (or null).
pub unsafe fn plugin_id_matches(info: &PluginInfo, plugin_id: *const c_char) -> bool {
    !plugin_id.is_null() && CStr::from_ptr(plugin_id) == info.id
}

/// `clap_plugin_entry.get_factory`'s answer: `factory` for the plugin
/// factory id, null for anything else.
///
/// # Safety
/// `factory_id` must be a NUL-terminated string (or null).
pub unsafe fn factory_for_id(
    factory_id: *const c_char,
    factory: &'static ClapPluginFactory,
) -> *const c_void {
    if !factory_id.is_null()
        && CStr::from_ptr(factory_id).to_bytes_with_nul() == CLAP_PLUGIN_FACTORY_ID
    {
        factory as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

/// The path the host gave `clap_plugin_entry.init`: the `.clap` file itself.
static PLUGIN_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Where this plugin's `.clap` sits, as the host named it at `init` (`None` before it, or when
/// the host gave none), for a plugin that reads files kept beside its binary.
pub fn plugin_path() -> Option<&'static Path> {
    PLUGIN_PATH.get().map(PathBuf::as_path)
}

/// A path from the host's string: byte for byte on Unix, UTF-8 (the host's own encoding) elsewhere.
fn path_of(name: &CStr) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes()))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(name.to_string_lossy().into_owned())
    }
}

/// `clap_plugin_entry.init`: remembers the plugin's path ([`plugin_path`]); nothing else to set up.
///
/// # Safety
/// Called by the host only; `plugin_path` is a NUL-terminated string or null.
pub unsafe extern "C" fn entry_init(plugin_path: *const c_char) -> bool {
    ffi_guard(false, || {
        if !plugin_path.is_null() {
            let name = CStr::from_ptr(plugin_path);
            // The first path stands: a host that inits twice names the same file.
            let _ = PLUGIN_PATH.set(path_of(name));
        }
        true
    })
}

/// `clap_plugin_entry.deinit`: nothing to tear down.
///
/// # Safety
/// Called by the host only.
pub unsafe extern "C" fn entry_deinit() {
    ffi_guard((), || {})
}

/// For `init` and `start_processing` when there is nothing to do.
///
/// # Safety
/// Called by the host only.
pub unsafe extern "C" fn returns_true(_plugin: *const ClapPlugin) -> bool {
    ffi_guard(false, || true)
}

/// For `deactivate`, `stop_processing` and `on_main_thread` when there is
/// nothing to do.
///
/// # Safety
/// Called by the host only.
pub unsafe extern "C" fn does_nothing(_plugin: *const ClapPlugin) {
    ffi_guard((), || {})
}

/// Defines `pub static clap_entry` for a `.clap` holding one plugin: `plugin_entry!` with
/// one pair. `info` is a path to a `PluginInfo` const or static; `create` is a
/// `fn(*const ClapHost, *const ClapPluginDescriptor) -> ClapPlugin` that builds the plugin
/// (its vtable and `plugin_data`).
///
/// ```ignore
/// clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);
/// ```
#[macro_export]
macro_rules! single_plugin_entry {
    (info: $info:path, create: $create:path $(,)?) => {
        $crate::plugin_entry!(plugins: [($info, $create)]);
    };
}

/// Defines `pub static clap_entry` for a `.clap` holding one or more plugins, each a
/// `(info, create)` pair as in `single_plugin_entry!`, listed by the factory in this order.
/// The factory finds the plugin by its id, calls its `create` with its own descriptor and
/// wraps the result with `clap_abi::into_guarded_plugin`; every callback runs in
/// `ffi_guard`. Two descriptors may share one `create` (the Drum Kit and the Groovebox).
///
/// ```ignore
/// clap_plugin_support::plugin_entry!(plugins: [(KIT_INFO, new_plugin), (BOX_INFO, new_plugin)]);
/// ```
#[macro_export]
macro_rules! plugin_entry {
    (plugins: [$(($info:path, $create:path)),+ $(,)?]) => {
        #[no_mangle]
        #[allow(non_upper_case_globals)]
        pub static clap_entry: $crate::clap_abi::ClapPluginEntry = {
            use std::ffi::{c_char, c_void};
            use $crate::clap_abi::{
                ClapHost, ClapPlugin, ClapPluginDescriptor, ClapPluginEntry, ClapPluginFactory,
            };

            type Create = fn(*const ClapHost, *const ClapPluginDescriptor) -> ClapPlugin;
            static INFOS: &[&$crate::PluginInfo] = &[$(&$info),+];
            static CREATES: &[Create] = &[$($create),+];
            static DESCRIPTORS: std::sync::OnceLock<Vec<ClapPluginDescriptor>> =
                std::sync::OnceLock::new();

            fn descriptor_at(index: usize) -> Option<&'static ClapPluginDescriptor> {
                DESCRIPTORS
                    .get_or_init(|| INFOS.iter().map(|info| $crate::descriptor(info)).collect())
                    .get(index)
            }

            unsafe extern "C" fn clap_entry_plugin_count(
                _factory: *const ClapPluginFactory,
            ) -> u32 {
                $crate::clap_abi::ffi_guard(0, || INFOS.len() as u32)
            }

            unsafe extern "C" fn clap_entry_plugin_descriptor(
                _factory: *const ClapPluginFactory,
                index: u32,
            ) -> *const ClapPluginDescriptor {
                $crate::clap_abi::ffi_guard(std::ptr::null(), || {
                    descriptor_at(index as usize)
                        .map_or(std::ptr::null(), |d| d as *const ClapPluginDescriptor)
                })
            }

            unsafe extern "C" fn clap_entry_create_plugin(
                _factory: *const ClapPluginFactory,
                host: *const ClapHost,
                plugin_id: *const c_char,
            ) -> *const ClapPlugin {
                $crate::clap_abi::ffi_guard(std::ptr::null(), || {
                    let Some(index) = INFOS
                        .iter()
                        .position(|info| $crate::plugin_id_matches(info, plugin_id))
                    else {
                        return std::ptr::null();
                    };
                    let Some(desc) = descriptor_at(index) else {
                        return std::ptr::null();
                    };
                    $crate::clap_abi::into_guarded_plugin(CREATES[index](host, desc))
                })
            }

            static CLAP_ENTRY_FACTORY: ClapPluginFactory = ClapPluginFactory {
                get_plugin_count: clap_entry_plugin_count,
                get_plugin_descriptor: clap_entry_plugin_descriptor,
                create_plugin: clap_entry_create_plugin,
            };

            unsafe extern "C" fn clap_entry_get_factory(
                factory_id: *const c_char,
            ) -> *const c_void {
                $crate::clap_abi::ffi_guard(std::ptr::null(), || {
                    $crate::factory_for_id(factory_id, &CLAP_ENTRY_FACTORY)
                })
            }

            ClapPluginEntry {
                clap_version: $crate::clap_abi::CLAP_VERSION,
                init: $crate::entry_init,
                deinit: $crate::entry_deinit,
                get_factory: clap_entry_get_factory,
            }
        };
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Instance;

    /// The one test that gives `entry_init` a path (the entry test below passes none): the path it
    /// is given is the one kept.
    #[test]
    fn entry_init_records_the_plugin_path() {
        assert!(plugin_path().is_none());
        let named = c"/somewhere/plugins/x/x86_64-unknown-linux-gnu/x.clap";
        assert!(unsafe { entry_init(named.as_ptr()) });
        assert_eq!(plugin_path(), Some(path_of(named).as_path()));
        // A second init, or one with no path, leaves it as it was.
        assert!(unsafe { entry_init(c"/elsewhere.clap".as_ptr()) });
        assert!(unsafe { entry_init(std::ptr::null()) });
        assert_eq!(plugin_path(), Some(path_of(named).as_path()));
    }
    use clap_abi::{ClapHost, ClapProcess};

    const INFO: PluginInfo = PluginInfo {
        id: c"com.slimphonic.test",
        name: c"Slim Test",
        vendor: c"Slimphonic",
        version: c"0.1.0",
        description: c"A test",
        features: &[c"audio-effect", c"utility"],
    };

    type TestPlugin = Instance<(), ()>;

    unsafe extern "C" fn activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn reset(_: *const ClapPlugin) {}
    unsafe extern "C" fn process(_: *const ClapPlugin, _: *const ClapProcess) -> i32 {
        1
    }
    unsafe extern "C" fn get_extension(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
        ClapPlugin {
            desc,
            plugin_data: TestPlugin::new(host, (), ()).into_plugin_data(),
            init: returns_true,
            destroy: TestPlugin::destroy,
            activate,
            deactivate: does_nothing,
            start_processing: returns_true,
            stop_processing: does_nothing,
            reset,
            process,
            get_extension,
            on_main_thread: does_nothing,
        }
    }

    crate::single_plugin_entry!(info: INFO, create: new_plugin);

    #[test]
    fn entry_serves_one_plugin_by_id() {
        unsafe {
            assert!((clap_entry.init)(std::ptr::null()));
            assert!((clap_entry.get_factory)(c"clap.other".as_ptr()).is_null());
            let factory = (clap_entry.get_factory)(c"clap.plugin-factory".as_ptr())
                as *const ClapPluginFactory;
            assert!(!factory.is_null());
            let f = &*factory;
            assert_eq!((f.get_plugin_count)(factory), 1);
            assert!((f.get_plugin_descriptor)(factory, 1).is_null());
            let desc = (f.get_plugin_descriptor)(factory, 0);
            assert_eq!(
                desc,
                (f.get_plugin_descriptor)(factory, 0),
                "one descriptor"
            );
            let d = &*desc;
            assert_eq!(CStr::from_ptr(d.id), INFO.id);
            assert_eq!(CStr::from_ptr(d.name), INFO.name);
            assert_eq!(CStr::from_ptr(*d.features), c"audio-effect");
            assert_eq!(CStr::from_ptr(*d.features.add(1)), c"utility");
            assert!((*d.features.add(2)).is_null());

            let none = (f.create_plugin)(factory, std::ptr::null(), c"com.other".as_ptr());
            assert!(none.is_null());
            let plugin = (f.create_plugin)(factory, std::ptr::null(), INFO.id.as_ptr());
            assert!(!plugin.is_null());
            assert_eq!((*plugin).desc, desc);
            assert!(((*plugin).init)(plugin));
            ((*plugin).destroy)(plugin);
            (clap_entry.deinit)();
        }
    }
}
