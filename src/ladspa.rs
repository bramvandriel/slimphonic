//! Hosts LADSPA plugins (the Linux Audio Developer's Simple Plugin API) —
//! a minimal, decades-stable C ABI: one exported `ladspa_descriptor`
//! function per `.so`, returning a plain struct of ports and callback
//! pointers. No SDK crate needed; the ABI is small and frozen enough to
//! hand-write the FFI bindings directly against `ladspa.h`'s layout.
//!
//! Two things live here: `scan_plugins`, which discovers what's
//! installed, and `instantiate`, which loads one specific plugin and wraps
//! it as an `effects::Effect` the chain can run.

use std::ffi::{c_char, c_void, CStr};
use std::os::raw::c_ulong;
use std::path::PathBuf;
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl};

type LadspaHandle = *mut c_void;

/// `libloading::Library::new` `dlopen`s with `RTLD_LAZY` by default —
/// see `clap_host.rs`'s own `open_library_eager` doc comment for the
/// full "why": lazy binding lets an already-loaded plugin's first call
/// into some external symbol land on the dynamic linker's own runtime
/// resolver at any later, unpredictable moment — including from the
/// audio thread mid-block — racing a concurrent `dlopen`/`dlsym`
/// elsewhere (loading a *different* plugin) on the same process-wide
/// linker lock. `RTLD_NOW` resolves everything up front, here, so a
/// loaded plugin never touches the dynamic linker again afterward.
fn open_library_eager(path: &std::path::Path) -> Result<libloading::Library, String> {
    unsafe {
        libloading::os::unix::Library::open(
            Some(path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
    }
    .map(libloading::Library::from)
    .map_err(|e| e.to_string())
}

const PORT_INPUT: i32 = 0x1;
const PORT_CONTROL: i32 = 0x4;
const PORT_AUDIO: i32 = 0x8;

const HINT_BOUNDED_BELOW: i32 = 0x1;
const HINT_BOUNDED_ABOVE: i32 = 0x2;
const HINT_SAMPLE_RATE: i32 = 0x8;
const HINT_LOGARITHMIC: i32 = 0x10;
const HINT_INTEGER: i32 = 0x20;
const HINT_DEFAULT_MASK: i32 = 0x3C0;

// --- raw FFI layout, matching ladspa.h field-for-field ---

#[repr(C)]
struct RawPortRangeHint {
    hint_descriptor: i32,
    lower_bound: f32,
    upper_bound: f32,
}

#[repr(C)]
struct RawDescriptor {
    unique_id: c_ulong,
    label: *const c_char,
    properties: i32,
    name: *const c_char,
    maker: *const c_char,
    copyright: *const c_char,
    port_count: c_ulong,
    port_descriptors: *const i32,
    port_names: *const *const c_char,
    port_range_hints: *const RawPortRangeHint,
    implementation_data: *mut c_void,
    instantiate: unsafe extern "C" fn(*const RawDescriptor, c_ulong) -> LadspaHandle,
    connect_port: unsafe extern "C" fn(LadspaHandle, c_ulong, *mut f32),
    activate: Option<unsafe extern "C" fn(LadspaHandle)>,
    run: unsafe extern "C" fn(LadspaHandle, c_ulong),
    run_adding: Option<unsafe extern "C" fn(LadspaHandle, c_ulong)>,
    set_run_adding_gain: Option<unsafe extern "C" fn(LadspaHandle, f32)>,
    deactivate: Option<unsafe extern "C" fn(LadspaHandle)>,
    cleanup: unsafe extern "C" fn(LadspaHandle),
}

type DescriptorFn = unsafe extern "C" fn(c_ulong) -> *const RawDescriptor;

unsafe fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

/// Where installed LADSPA plugins usually live — `$LADSPA_PATH` if set
/// (colon-separated, same convention every LADSPA host follows), else the
/// standard system directories packages install into.
fn default_search_paths() -> Vec<PathBuf> {
    if let Ok(p) = std::env::var("LADSPA_PATH") {
        if !p.is_empty() {
            return std::env::split_paths(&p).collect();
        }
    }
    vec![
        PathBuf::from("/usr/lib/ladspa"),
        PathBuf::from("/usr/lib/x86_64-linux-gnu/ladspa"),
        PathBuf::from("/usr/local/lib/ladspa"),
    ]
}

/// Enough about one plugin (one `.so` can export several, indexed 0, 1,
/// 2, ...) to list it in the Plugins tab and, on drop, load it for real.
/// Port-level detail (exact ranges, hints) is re-read from the live
/// descriptor at `instantiate` time rather than duplicated here.
#[derive(Clone)]
pub struct LadspaPluginInfo {
    pub path: PathBuf,
    pub index: u64,
    pub name: String,
    pub maker: String,
    pub audio_in_count: usize,
    pub audio_out_count: usize,
    pub control_count: usize,
}

/// Cached across the whole process — see `scan_plugins`'s own doc
/// comment for why a fresh disk scan on every call is both wasted work
/// and, multiplied across this app's own test suite (many short-lived
/// `SlimphonyApp` instances each triggering one scan), a real source of
/// slow/flaky test runs.
static SCAN_CACHE: std::sync::OnceLock<Vec<LadspaPluginInfo>> = std::sync::OnceLock::new();

/// Scans every plugin in every search-path `.so`, dlopen-ing each just
/// long enough to read its metadata — but only the *first* time this is
/// called in this process; every call after that just clones the same
/// cached result (`SCAN_CACHE`). Nothing in this app ever rescans for a
/// plugin installed mid-session (there's no "Rescan" button, and
/// `SlimphonyApp::new` — the only production call site — only ever runs
/// once per process), so there's no live-rescan behavior this trades
/// away; it only removes redundant repeat work, most visible in the
/// test suite, where dozens of short-lived `SlimphonyApp` instances used
/// to each pay for their own fresh scan.
pub fn scan_plugins() -> Vec<LadspaPluginInfo> {
    SCAN_CACHE
        .get_or_init(|| {
            let mut found = Vec::new();
            for dir in default_search_paths() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    found.extend(plugins_in_file(&entry.path()));
                }
            }
            found.sort_by_key(|a| a.name.to_lowercase());
            found
        })
        .clone()
}

/// Every plugin exported by one specific `.so` — usually one, occasionally
/// a handful bundled together (`ladspa_descriptor` is indexed, not
/// singular). Used both by `scan_plugins` (every file in the standard
/// search paths) and directly by the Instruments tab's file browser (any
/// `.so` the user navigates to, anywhere on disk).
pub fn plugins_in_file(path: &std::path::Path) -> Vec<LadspaPluginInfo> {
    if path.extension().and_then(|e| e.to_str()) != Some("so") {
        return Vec::new();
    }
    let mut found = Vec::new();
    unsafe {
        let Ok(lib) = open_library_eager(path) else {
            return found;
        };
        let Ok(descriptor_fn) = lib.get::<DescriptorFn>(b"ladspa_descriptor") else {
            return found;
        };
        let mut index: c_ulong = 0;
        loop {
            let desc_ptr = descriptor_fn(index);
            if desc_ptr.is_null() {
                break;
            }
            let desc = &*desc_ptr;
            let (mut audio_in_count, mut audio_out_count, mut control_count) = (0, 0, 0);
            for i in 0..desc.port_count as isize {
                let pd = *desc.port_descriptors.offset(i);
                let (is_audio, is_input, is_control) = (
                    pd & PORT_AUDIO != 0,
                    pd & PORT_INPUT != 0,
                    pd & PORT_CONTROL != 0,
                );
                if is_audio && is_input {
                    audio_in_count += 1;
                } else if is_audio {
                    audio_out_count += 1;
                } else if is_control && is_input {
                    control_count += 1;
                }
            }
            found.push(LadspaPluginInfo {
                path: path.to_path_buf(),
                index: index as u64,
                name: c_str_to_string(desc.name),
                maker: c_str_to_string(desc.maker),
                audio_in_count,
                audio_out_count,
                control_count,
            });
            index += 1;
        }
    }
    found
}

/// LADSPA's port-range-hint default, per the spec: a fixed value (0/1/100/
/// 440), or a fraction of the port's bounded range (0%/25%/50%/75%/100%,
/// interpolated logarithmically if the port is marked as such).
fn default_from_hint(hint_descriptor: i32, lower: Option<f32>, upper: Option<f32>) -> f32 {
    let logarithmic = hint_descriptor & HINT_LOGARITHMIC != 0;
    let frac = |f: f32| -> f32 {
        match (lower, upper) {
            (Some(lo), Some(hi)) => {
                if logarithmic && lo > 0.0 && hi > 0.0 {
                    (lo.ln() + f * (hi.ln() - lo.ln())).exp()
                } else {
                    lo + f * (hi - lo)
                }
            }
            (Some(lo), None) => lo,
            (None, Some(hi)) => hi,
            (None, None) => 0.0,
        }
    };
    match hint_descriptor & HINT_DEFAULT_MASK {
        0x40 => frac(0.0),
        0x80 => frac(0.25),
        0xC0 => frac(0.5),
        0x100 => frac(0.75),
        0x140 => frac(1.0),
        0x200 => 0.0,
        0x240 => 1.0,
        0x280 => 100.0,
        0x2C0 => 440.0,
        _ => frac(0.5),
    }
}

/// The audio-thread side of one loaded LADSPA instance: connects its
/// audio ports to fixed-size scratch buffers (allocated once, addresses
/// never move — LADSPA connects a pointer once and expects it to keep
/// pointing at valid memory every subsequent `run`) and its control ports
/// to a small owned buffer this refreshes from the GUI-facing atomics
/// before every block.
pub struct LadspaEffect {
    _library: Arc<libloading::Library>,
    handle: LadspaHandle,
    run_fn: unsafe extern "C" fn(LadspaHandle, c_ulong),
    deactivate_fn: Option<unsafe extern "C" fn(LadspaHandle)>,
    cleanup_fn: unsafe extern "C" fn(LadspaHandle),
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    control_storage: Vec<f32>,
    control_input_storage_indices: Vec<usize>,
    control_atomics: Vec<Arc<AtomicF32>>,
    max_block: usize,
}

// The raw pointers here (`handle`, and the function pointers pulled out of
// the descriptor) only ever get touched from whichever single thread owns
// this `Box<dyn Effect>` at a time (the audio callback thread, via the
// chain's `try_lock`) — never concurrently, so it's safe to move between
// threads even though it isn't `Sync`.
unsafe impl Send for LadspaEffect {}

impl Drop for LadspaEffect {
    fn drop(&mut self) {
        unsafe {
            if let Some(deactivate) = self.deactivate_fn {
                deactivate(self.handle);
            }
            (self.cleanup_fn)(self.handle);
        }
    }
}

impl Effect for LadspaEffect {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        if channels == 0 {
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        for (i, &storage_idx) in self.control_input_storage_indices.iter().enumerate() {
            self.control_storage[storage_idx] = self.control_atomics[i].get();
        }

        // Deinterleave into the plugin's own mono buffers. A mono input
        // gets the average of whatever channels exist; a plugin with two
        // or more audio inputs is treated as a stereo pair (extra inputs
        // beyond the second are left silent — no LADSPA plugin in the
        // wild has more than that).
        let n_in = self.in_bufs.len();
        for (slot, buf) in self.in_bufs.iter_mut().enumerate() {
            for (frame, buf_sample) in buf.iter_mut().enumerate().take(frame_count) {
                let base = frame * channels;
                *buf_sample = if n_in >= 2 {
                    if slot == 0 {
                        buffer[base]
                    } else {
                        *buffer.get(base + 1).unwrap_or(&buffer[base])
                    }
                } else {
                    (0..channels).map(|c| buffer[base + c]).sum::<f32>() / channels as f32
                };
            }
        }

        unsafe {
            (self.run_fn)(self.handle, frame_count as c_ulong);
        }

        let n_out = self.out_bufs.len();
        if n_out == 0 {
            return; // analysis-only plugin (a meter, say) — leaves audio untouched
        }
        for frame in 0..frame_count {
            let base = frame * channels;
            if n_out >= 2 {
                if channels >= 1 {
                    buffer[base] = self.out_bufs[0][frame];
                }
                if channels >= 2 {
                    buffer[base + 1] = self.out_bufs[1][frame];
                }
                for c in 2..channels {
                    buffer[base + c] = (self.out_bufs[0][frame] + self.out_bufs[1][frame]) * 0.5;
                }
            } else {
                let v = self.out_bufs[0][frame];
                for c in 0..channels {
                    buffer[base + c] = v;
                }
            }
        }
    }
}

/// Loads `info` for real: dlopens its `.so`, instantiates the specific
/// plugin at `info.index`, connects every port, and activates it. Returns
/// the audio-thread processor plus the GUI-facing control list (already
/// initialized to each port's LADSPA-specified default) sharing the exact
/// atomics the processor reads every block.
pub fn instantiate(
    info: &LadspaPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    unsafe {
        let lib = Arc::new(open_library_eager(&info.path)?);
        let desc_ptr: *const RawDescriptor = {
            let sym: libloading::Symbol<DescriptorFn> =
                lib.get(b"ladspa_descriptor").map_err(|e| e.to_string())?;
            sym(info.index as c_ulong)
        };
        if desc_ptr.is_null() {
            return Err(format!(
                "{} is no longer available at index {}",
                info.name, info.index
            ));
        }
        let desc = &*desc_ptr;

        let handle = (desc.instantiate)(desc_ptr, sample_rate as c_ulong);
        if handle.is_null() {
            return Err(format!("{} failed to instantiate", info.name));
        }

        let mut in_bufs: Vec<Vec<f32>> = Vec::new();
        let mut out_bufs: Vec<Vec<f32>> = Vec::new();
        let mut control_storage: Vec<f32> = Vec::with_capacity(desc.port_count as usize);
        let mut control_input_storage_indices: Vec<usize> = Vec::new();
        let mut control_atomics: Vec<Arc<AtomicF32>> = Vec::new();
        let mut controls_out: Vec<EffectControl> = Vec::new();

        for i in 0..desc.port_count as isize {
            let pd = *desc.port_descriptors.offset(i);
            let (is_audio, is_input, is_control) = (
                pd & PORT_AUDIO != 0,
                pd & PORT_INPUT != 0,
                pd & PORT_CONTROL != 0,
            );
            let name = c_str_to_string(*desc.port_names.offset(i));
            let hint = &*desc.port_range_hints.offset(i);

            if is_audio && is_input {
                in_bufs.push(vec![0.0f32; max_block]);
                let ptr = in_bufs.last_mut().unwrap().as_mut_ptr();
                (desc.connect_port)(handle, i as c_ulong, ptr);
            } else if is_audio {
                out_bufs.push(vec![0.0f32; max_block]);
                let ptr = out_bufs.last_mut().unwrap().as_mut_ptr();
                (desc.connect_port)(handle, i as c_ulong, ptr);
            } else if is_control && is_input {
                let sr_scale = if hint.hint_descriptor & HINT_SAMPLE_RATE != 0 {
                    sample_rate as f32
                } else {
                    1.0
                };
                let lower = (hint.hint_descriptor & HINT_BOUNDED_BELOW != 0)
                    .then_some(hint.lower_bound * sr_scale);
                let upper = (hint.hint_descriptor & HINT_BOUNDED_ABOVE != 0)
                    .then_some(hint.upper_bound * sr_scale);
                let default = default_from_hint(hint.hint_descriptor, lower, upper);
                let min = lower.unwrap_or(0.0);
                let max = upper.unwrap_or_else(|| {
                    if hint.hint_descriptor & HINT_INTEGER != 0 {
                        10.0
                    } else {
                        (default.abs() * 2.0).max(1.0)
                    }
                });

                control_storage.push(default);
                let storage_idx = control_storage.len() - 1;
                let ptr = control_storage.as_mut_ptr().add(storage_idx);
                (desc.connect_port)(handle, i as c_ulong, ptr);

                let atomic = Arc::new(AtomicF32::new(default));
                control_input_storage_indices.push(storage_idx);
                control_atomics.push(atomic.clone());
                controls_out.push(EffectControl::new(name, atomic, min, max, default));
            } else if is_control {
                // Control OUTPUT port (a meter, say) — every port must be
                // connected somewhere or `run` may crash; nothing reads
                // this yet, so it's just a valid landing spot.
                control_storage.push(0.0);
                let storage_idx = control_storage.len() - 1;
                let ptr = control_storage.as_mut_ptr().add(storage_idx);
                (desc.connect_port)(handle, i as c_ulong, ptr);
            }
        }

        if let Some(activate) = desc.activate {
            activate(handle);
        }

        let effect = LadspaEffect {
            _library: lib,
            handle,
            run_fn: desc.run,
            deactivate_fn: desc.deactivate,
            cleanup_fn: desc.cleanup,
            in_bufs,
            out_bufs,
            control_storage,
            control_input_storage_indices,
            control_atomics,
            max_block,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls_out))
    }
}
