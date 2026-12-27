//! Opening a VST3 module, the one way the scan, the web catalogue's probe and every load
//! reach a factory.
//!
//! The module rule: a module is opened once per process (`MODULES`, a `plugin_library::
//! PerLibrary`, under the module entry lock): `dlopen`, `ModuleEntry`, `GetPluginFactory`,
//! and the factory's `IPluginFactory3`, when it has one, then gets `setHostContext` with a
//! host application this process keeps, so the context lives as long as the module. Every
//! later scan and load reuses that factory. As the process ends, `exit_modules` releases it and
//! calls `ModuleExit` once, so a module frees its shared resources while the process is whole,
//! not from its static destructors. The library is never unloaded (`LeakedLibrary`).

use super::*;
#[cfg(target_os = "linux")]
use crate::platform::dylib::Library;

/// An opened, entered module: its library (never closed) and its factory (the module's own
/// reference, kept until `exit_modules`).
#[derive(Clone)]
pub(super) struct Vst3Module {
    /// Every instance holds a clone (`Vst3Core::_lib`), so a count of one means none is alive.
    pub(super) lib: Arc<LeakedLibrary>,
    pub(super) factory: *mut c_void,
    /// `ExitDll`, optional on Windows, or Linux's `ModuleExit` ("system" is "C" there).
    exit: Option<ExitDllFn>,
}

// The factory is a process-wide object of a module that is never unloaded, called only under
// the module entry lock.
unsafe impl Send for Vst3Module {}
unsafe impl Sync for Vst3Module {}

static MODULES: crate::plugin_library::PerLibrary<Vst3Module> =
    crate::plugin_library::PerLibrary::new();

/// `so_path`'s module, opened and entered the first time it is asked for (bound eagerly,
/// never closed). The caller holds `lock_module_entry` around what it does with the factory.
pub(super) unsafe fn open_module(so_path: &std::path::Path) -> Result<Vst3Module, String> {
    MODULES.get_or_open(so_path, |so_path| open_and_enter(so_path))
}

/// Exits every entered module no instance is alive of. Main thread, as the process ends.
// LINUX-CHECK: a VST3 module's ModuleExit runs at app close
pub(crate) fn exit_modules() {
    exit_idle(&MODULES);
}

fn exit_idle(modules: &crate::plugin_library::PerLibrary<Vst3Module>) {
    let _entry = crate::plugin_library::lock_module_entry();
    let idle = modules.take_where(|path, module| {
        let idle = Arc::strong_count(&module.lib) == 1;
        if !idle {
            eprintln!("VST3: {} still has an instance, not exited", path.display());
        }
        idle
    });
    for module in idle {
        // SAFETY: entered once, no instance left, and out of the table: nothing calls it again.
        unsafe {
            release(module.factory);
            if let Some(exit) = module.exit {
                exit();
            }
        }
    }
}

/// `open_module`'s first open of `so_path`.
#[cfg(target_os = "linux")]
unsafe fn open_and_enter(so_path: &std::path::Path) -> Result<Vst3Module, String> {
    let lib = open_library_eager(so_path).map_err(|e| e.to_string())?;
    let module_entry: ModuleEntryFn = *lib
        .get::<ModuleEntryFn>(b"ModuleEntry\0")
        .map_err(|e| e.to_string())?;
    // Must exist in a well-formed module.
    let exit = lib.get::<ExitDllFn>(b"ModuleExit\0");
    let exit = Some(*exit.map_err(|_| "no ModuleExit symbol")?);
    let get_factory: GetPluginFactoryFn = *lib
        .get::<GetPluginFactoryFn>(b"GetPluginFactory\0")
        .map_err(|e| e.to_string())?;
    let raw = lib.into_raw();
    if !module_entry(raw) {
        // Never entered: nothing was activated, so closing is safe.
        drop(Library::from_raw(raw));
        return Err("ModuleEntry failed".into());
    }
    let lib = Arc::new(LeakedLibrary::new(Library::from_raw(raw)));
    crate::plugin_library::note_kept_open(so_path);
    let factory = factory_with_context(so_path, get_factory)?;
    Ok(Vst3Module { lib, factory, exit })
}

/// `open_module`'s first open of `dll_path` on Windows: `LoadLibrary`, then `InitDll` when
/// the module exports it (it and `ExitDll` are optional there, unlike Linux's pair).
#[cfg(windows)]
unsafe fn open_and_enter(dll_path: &std::path::Path) -> Result<Vst3Module, String> {
    let lib = open_library_eager(dll_path).map_err(|e| e.to_string())?;
    let get_factory: GetPluginFactoryFn = *lib
        .get::<GetPluginFactoryFn>(b"GetPluginFactory\0")
        .map_err(|e| e.to_string())?;
    if let Ok(init) = lib.get::<InitDllFn>(b"InitDll\0") {
        if !init() {
            // Never entered: nothing was activated, so unloading is safe.
            return Err("InitDll failed".into());
        }
    }
    let exit = lib.get::<ExitDllFn>(b"ExitDll\0").ok().map(|exit| *exit);
    let lib = Arc::new(LeakedLibrary::new(lib));
    crate::plugin_library::note_kept_open(dll_path);
    let factory = factory_with_context(dll_path, get_factory)?;
    Ok(Vst3Module { lib, factory, exit })
}

#[cfg(not(any(target_os = "linux", windows)))]
unsafe fn open_and_enter(_so_path: &std::path::Path) -> Result<Vst3Module, String> {
    Err("VST3 modules are entered on Linux and Windows only for now".into())
}

/// The entered module's factory, with the host context set on it.
pub(super) unsafe fn factory_with_context(
    so_path: &std::path::Path,
    get_factory: GetPluginFactoryFn,
) -> Result<*mut c_void, String> {
    let factory = get_factory() as *mut c_void;
    if factory.is_null() {
        return Err("GetPluginFactory returned null".into());
    }
    set_host_context(factory, so_path);
    Ok(factory)
}

/// `IPluginFactory3::setHostContext` with a new host application, whose reference is kept for
/// the rest of the process. A factory without `IPluginFactory3` gets none (the spec's
/// fallback: each component's `initialize` still gets its own).
unsafe fn set_host_context(factory: *mut c_void, so_path: &std::path::Path) {
    let Some(factory3) = qi(factory, &IID_IPLUGIN_FACTORY3) else {
        return;
    };
    let vtbl = &*(*(factory3 as *const *const IPluginFactory3Vtbl));
    let name = so_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let host_app = super::host_objects::new_host_application_raw(&name);
    if (vtbl.set_host_context)(factory3, host_app) != K_RESULT_OK {
        eprintln!("VST3: {name} refused the factory's host context");
    }
    release(factory3);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static ENTRIES: AtomicUsize = AtomicUsize::new(0);
    static CONTEXTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn counting_entry(_: *mut c_void) -> bool {
        ENTRIES.fetch_add(1, Ordering::SeqCst);
        true
    }

    unsafe extern "C" fn context_factory() -> *mut IPluginFactory {
        test_factory::new_with_context_hook(|context| {
            // The context is a real host application: it answers `IHostApplication`.
            let host = qi(context, &IID_IHOST_APPLICATION).expect("a host application");
            release(host);
            CONTEXTS.fetch_add(1, Ordering::SeqCst);
        }) as *mut IPluginFactory
    }

    /// Two opens of one module (scan, then load), as `open_module` caches them: one
    /// `ModuleEntry`, one factory, one context.
    #[cfg(target_os = "linux")]
    #[test]
    fn module_entry_runs_once_per_module() {
        let tmp = test_tmp::TestDir::new("slim-tools");
        let so = tmp.path().join("fake.so");
        std::fs::write(&so, b"").unwrap();
        let modules = crate::plugin_library::PerLibrary::<Vst3Module>::new();
        let mut factories = Vec::new();
        for _ in 0..2 {
            let module = modules.get_or_open(&so, |so| unsafe {
                assert!(counting_entry(std::ptr::null_mut()));
                Ok::<_, String>(Vst3Module {
                    lib: Arc::new(LeakedLibrary::new(crate::platform::dylib::this())),
                    factory: factory_with_context(so, context_factory)?,
                    exit: None,
                })
            });
            factories.push(module.unwrap().factory);
        }
        assert_eq!(factories[0], factories[1], "one factory");
        assert_eq!(ENTRIES.load(Ordering::SeqCst), 1);
        assert_eq!(CONTEXTS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn each_module_without_an_instance_is_exited_once_after_its_factory_is_gone() {
        unsafe extern "system" fn exit<const N: usize>() -> bool {
            test_factory::EVENTS.with_borrow_mut(|events| events.push(["exit 0", "exit 1"][N]));
            true
        }
        let modules = crate::plugin_library::PerLibrary::<Vst3Module>::new();
        let enter = |name: &str, exit: ExitDllFn| {
            let module = modules.get_or_open(name.as_ref(), |path| {
                let lib = Arc::new(LeakedLibrary::new(crate::platform::dylib::this()));
                let (factory, exit) = (test_factory::new(), Some(exit));
                unsafe { set_host_context(factory, path) };
                Ok::<_, String>(Vst3Module { lib, factory, exit })
            });
            module.unwrap().lib
        };
        let (first, second) = (enter("0.vst3", exit::<0>), enter("1.vst3", exit::<1>));
        let pass = || {
            exit_idle(&modules);
            test_factory::EVENTS.take()
        };
        assert!(pass().is_empty(), "both have an instance");
        drop(first);
        assert_eq!(pass(), ["factory gone", "exit 0"]);
        drop(second);
        assert_eq!(pass(), ["factory gone", "exit 1"], "it had stayed entered");
        assert!(pass().is_empty(), "exited once");
    }
}

/// A fake `IPluginFactory3` with two classes for the module and scan tests: an effect whose
/// sub-categories say "Fx" and whose controller class says "Instrument" (as RipplerX's
/// does), with ASCII names that differ from the Unicode ones.
#[cfg(test)]
pub(super) mod test_factory {
    use super::*;
    use std::sync::atomic::Ordering;

    #[repr(C)]
    struct Fake {
        vtbl: *const IPluginFactory3Vtbl,
        on_context: fn(*mut c_void),
        refs: AtomicU32,
    }

    thread_local! {
        /// What happened to this thread's modules, in order.
        pub(super) static EVENTS: std::cell::RefCell<Vec<&'static str>> = Default::default();
    }

    /// Leaked, like a module's factory.
    pub(in crate::vst3_host) fn new_with_context_hook(on_context: fn(*mut c_void)) -> *mut c_void {
        Box::into_raw(Box::new(Fake {
            vtbl: &VTBL,
            on_context,
            refs: AtomicU32::new(1),
        })) as *mut c_void
    }

    pub(in crate::vst3_host) fn new() -> *mut c_void {
        new_with_context_hook(|_| {})
    }

    pub(in crate::vst3_host) const EFFECT_CID: TUid = [7; 16];

    unsafe extern "C" fn query(this: *mut c_void, iid: *const TUid, obj: *mut *mut c_void) -> i32 {
        let iid = *iid;
        if [
            IID_FUNKNOWN,
            IID_IPLUGIN_FACTORY,
            IID_IPLUGIN_FACTORY2,
            IID_IPLUGIN_FACTORY3,
        ]
        .contains(&iid)
        {
            *obj = this;
            add_ref(this);
            K_RESULT_OK
        } else {
            *obj = std::ptr::null_mut();
            K_NO_INTERFACE
        }
    }
    unsafe extern "C" fn add_ref(this: *mut c_void) -> u32 {
        (*(this as *const Fake)).refs.fetch_add(1, Ordering::SeqCst) + 1
    }
    unsafe extern "C" fn drop_ref(this: *mut c_void) -> u32 {
        let left = (*(this as *const Fake)).refs.fetch_sub(1, Ordering::SeqCst) - 1;
        if left == 0 {
            EVENTS.with_borrow_mut(|events| events.push("factory gone"));
        }
        left
    }
    unsafe extern "C" fn info(_: *mut c_void, _: *mut PFactoryInfo) -> TResult {
        K_RESULT_OK
    }
    unsafe extern "C" fn count(_: *mut c_void) -> i32 {
        2
    }
    fn fill(index: i32, cid: &mut TUid, category: &mut [u8]) -> bool {
        let name: &[u8] = match index {
            0 => b"Audio Module Class",
            1 => b"Component Controller Class",
            _ => return false,
        };
        *cid = if index == 0 { EFFECT_CID } else { [8; 16] };
        category[..name.len()].copy_from_slice(name);
        true
    }
    fn sub_categories(index: i32) -> &'static [u8] {
        if index == 0 {
            b"Fx|Pitch Shift"
        } else {
            b"Instrument"
        }
    }
    unsafe extern "C" fn class_info(_: *mut c_void, index: i32, out: *mut PClassInfo) -> TResult {
        let out = &mut *out;
        if !fill(index, &mut out.cid, &mut out.category) {
            return K_INVALID_ARGUMENT;
        }
        out.name[..5].copy_from_slice(b"Ascii");
        K_RESULT_OK
    }
    unsafe extern "C" fn class_info2(_: *mut c_void, index: i32, out: *mut PClassInfo2) -> TResult {
        let out = &mut *out;
        if !fill(index, &mut out.cid, &mut out.category) {
            return K_INVALID_ARGUMENT;
        }
        let sub = sub_categories(index);
        out.sub_categories[..sub.len()].copy_from_slice(sub);
        K_RESULT_OK
    }
    unsafe extern "C" fn class_info_w(
        _: *mut c_void,
        index: i32,
        out: *mut PClassInfoW,
    ) -> TResult {
        let out = &mut *out;
        if !fill(index, &mut out.cid, &mut out.category) {
            return K_INVALID_ARGUMENT;
        }
        for (slot, unit) in out.name.iter_mut().zip("Wide Ünïcode".encode_utf16()) {
            *slot = unit;
        }
        let sub = sub_categories(index);
        out.sub_categories[..sub.len()].copy_from_slice(sub);
        K_RESULT_OK
    }
    unsafe extern "C" fn create(
        _: *mut c_void,
        _: *const TUid,
        _: *const TUid,
        obj: *mut *mut c_void,
    ) -> TResult {
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    }
    unsafe extern "C" fn set_context(this: *mut c_void, context: *mut c_void) -> TResult {
        ((*(this as *const Fake)).on_context)(context);
        K_RESULT_OK
    }

    static VTBL: IPluginFactory3Vtbl = IPluginFactory3Vtbl {
        base: IPluginFactory2Vtbl {
            base: IPluginFactoryVtbl {
                query_interface: query,
                add_ref,
                release: drop_ref,
                get_factory_info: info,
                count_classes: count,
                get_class_info: class_info,
                create_instance: create,
            },
            get_class_info2: class_info2,
        },
        get_class_info_unicode: class_info_w,
        set_host_context: set_context,
    };
}
