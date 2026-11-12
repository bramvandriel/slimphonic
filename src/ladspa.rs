//! Hosts LADSPA plugins: one exported `ladspa_descriptor` per `.so`,
//! returning a plain struct of ports and callbacks, small enough to bind
//! by hand. `scan_plugins` discovers, `instantiate` loads one as an
//! `effects::Effect`.

use std::ffi::{c_char, c_void, CStr};
use std::os::raw::c_ulong;
use std::path::PathBuf;
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::effects::{ControlRange, Effect, EffectControl};
use crate::platform::os::Os;
use crate::plugin_library::{LibraryScan, ScanCache, ScanSafety};

type LadspaHandle = *mut c_void;

/// `plugin_library::open_library_eager`, as a plain `Library`: a LADSPA
/// library is closed again when its last instance goes.
// Off Linux `platform::dylib::Library` is this very type, so the `from` is the identity.
#[cfg_attr(not(target_os = "linux"), allow(clippy::useless_conversion))]
fn open_library_eager(path: &std::path::Path) -> Result<libloading::Library, String> {
    crate::plugin_library::open_library_eager(path)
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
#[derive(Clone, Copy)]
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

/// `$LADSPA_PATH` (colon-separated) if set, else the system directories.
pub(crate) fn search_paths() -> Vec<PathBuf> {
    search_paths_for(Os::CURRENT, std::env::var("LADSPA_PATH").ok().as_deref())
}

/// `search_paths` with its environment passed in. LADSPA is a Linux format: elsewhere no
/// folder is searched (the registry lists it on Linux only).
fn search_paths_for(os: Os, ladspa_path: Option<&str>) -> Vec<PathBuf> {
    match os {
        Os::Linux => {}
        Os::Windows | Os::MacOs => return Vec::new(),
    }
    if let Some(p) = ladspa_path.filter(|p| !p.is_empty()) {
        return std::env::split_paths(p).collect();
    }
    vec![
        PathBuf::from("/usr/lib/ladspa"),
        PathBuf::from("/usr/lib/x86_64-linux-gnu/ladspa"),
        PathBuf::from("/usr/local/lib/ladspa"),
    ]
}

/// One plugin (a `.so` can export several, by index), enough to list it
/// and load it; port detail is re-read at `instantiate`.
#[derive(Clone)]
pub struct LadspaPluginInfo {
    pub path: PathBuf,
    pub index: u64,
    /// The spec's registered `UniqueID`: what a `PluginKey` names a LADSPA plugin by.
    pub unique_id: u64,
    pub label: String,
    pub name: String,
    pub maker: String,
    pub audio_in_count: usize,
    pub audio_out_count: usize,
    pub control_count: usize,
}

impl crate::plugin_format::ScannedPlugin for LadspaPluginInfo {
    fn format(&self) -> crate::plugin_format::PluginFormat {
        crate::plugin_format::PluginFormat::Ladspa
    }
    fn path(&self) -> &std::path::Path {
        &self.path
    }
    fn in_file_id(&self) -> crate::plugin_format::InFileId<'_> {
        crate::plugin_format::InFileId::Index(self.index)
    }
    fn key_id(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Owned(self.unique_id.to_string())
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn vendor(&self) -> &str {
        &self.maker
    }
    /// LADSPA has no instruments.
    fn is_instrument(&self) -> bool {
        false
    }
    fn source(&self) -> crate::plugin_source::PluginSource {
        crate::plugin_source::PluginSource::Ladspa {
            path: self.path.clone(),
            index: self.index,
        }
    }
    fn hover_text(&self) -> String {
        format!(
            "{} (LADSPA {})\n{} in / {} out, {} control{}\nDrag onto a track or Master's chain.",
            self.maker,
            self.label,
            self.audio_in_count,
            self.audio_out_count,
            self.control_count,
            if self.control_count == 1 { "" } else { "s" }
        )
    }
}

static SCAN_CACHE: ScanCache<LadspaPluginInfo> = ScanCache::new();

/// Every plugin `scan_libraries_cached` found: the tests' scan.
#[cfg(test)]
pub fn scan_plugins() -> Vec<LadspaPluginInfo> {
    scan_libraries_cached(&ScanSafety::NONE).plugins
}

/// Every plugin in every search-path `.so`, and the `.so` files that are no LADSPA library,
/// cloned from `SCAN_CACHE` until `invalidate_scan_cache`. `safety` skips a quarantined
/// library and arms the marker around each one it opens.
pub(crate) fn scan_libraries_cached(safety: &ScanSafety) -> LibraryScan<LadspaPluginInfo> {
    SCAN_CACHE.get_or_scan(safety, || scan_libraries(&search_paths(), safety))
}

/// Forgets the cached scan; the next one walks the disk again.
pub fn invalidate_scan_cache() {
    SCAN_CACHE.invalidate();
}

/// Every `.so` directly in `roots` (no cache, no environment); one that is no LADSPA
/// library is listed as failed with why.
pub(crate) fn scan_libraries(
    roots: &[PathBuf],
    safety: &ScanSafety,
) -> LibraryScan<LadspaPluginInfo> {
    let mut scan = LibraryScan::default();
    for dir in roots {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_so_name(&path) {
                scan.record(&path, safety.load(&path, plugins_in_file));
            }
        }
    }
    scan.plugins.sort_by_key(|a| a.name.to_lowercase());
    scan
}

fn is_so_name(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("so")
}

/// Every plugin exported by one `.so`, or why it is no LADSPA library (the
/// loader's error, or no `ladspa_descriptor`); used by the scan and the
/// on-disk browser.
pub fn plugins_in_file(path: &std::path::Path) -> Result<Vec<LadspaPluginInfo>, String> {
    if !is_so_name(path) {
        return Err("not a .so file".into());
    }
    let mut found = Vec::new();
    // Before the library, which closes inside it on return.
    let _entry = crate::plugin_library::lock_module_entry();
    unsafe {
        let lib = open_library_eager(path)?;
        let Ok(descriptor_fn) = lib.get::<DescriptorFn>(b"ladspa_descriptor") else {
            return Err("no ladspa_descriptor entry point: not a LADSPA plugin".into());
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
                unique_id: desc.unique_id as u64,
                label: c_str_to_string(desc.label),
                name: c_str_to_string(desc.name),
                maker: c_str_to_string(desc.maker),
                audio_in_count,
                audio_out_count,
                control_count,
            });
            index += 1;
        }
    }
    Ok(found)
}

/// LADSPA's port-range-hint default: a fixed value or a fraction of the
/// range (logarithmic if so marked).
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

/// A control input port's (min, max, default) at `sample_rate`: the
/// hint's bounds, times the rate for a `HINT_SAMPLE_RATE` port, with a
/// made-up upper end when the port has none.
fn control_range(hint: &RawPortRangeHint, sample_rate: u32) -> (f32, f32, f32) {
    let scale = if hint.hint_descriptor & HINT_SAMPLE_RATE != 0 {
        sample_rate as f32
    } else {
        1.0
    };
    let lower =
        (hint.hint_descriptor & HINT_BOUNDED_BELOW != 0).then_some(hint.lower_bound * scale);
    let upper =
        (hint.hint_descriptor & HINT_BOUNDED_ABOVE != 0).then_some(hint.upper_bound * scale);
    let default = default_from_hint(hint.hint_descriptor, lower, upper);
    let min = lower.unwrap_or(0.0);
    let max = upper.unwrap_or_else(|| {
        if hint.hint_descriptor & HINT_INTEGER != 0 {
            10.0
        } else {
            (default.abs() * 2.0).max(1.0)
        }
    });
    (min, max, default)
}

/// The audio-thread side of one LADSPA instance: audio ports connected
/// to fixed scratch buffers (addresses never move), control ports to an
/// owned buffer refreshed from the atomics before every block.
pub struct LadspaEffect {
    /// Released in `drop`, under the module entry lock with `cleanup`: the
    /// last reference `dlclose`s, running the library's destructors.
    library: std::mem::ManuallyDrop<Arc<libloading::Library>>,
    /// Kept for `reactivate`, which instantiates anew at another rate.
    descriptor: *const RawDescriptor,
    /// Every port's connection, by port index, for reconnecting a new
    /// handle to the same buffers.
    port_buffers: Vec<*mut f32>,
    handle: LadspaHandle,
    run_fn: unsafe extern "C" fn(LadspaHandle, c_ulong),
    deactivate_fn: Option<unsafe extern "C" fn(LadspaHandle)>,
    cleanup_fn: unsafe extern "C" fn(LadspaHandle),
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    control_storage: Vec<f32>,
    control_input_storage_indices: Vec<usize>,
    control_atomics: Vec<Arc<AtomicF32>>,
    /// Parallel to `control_atomics`: each control's heard slot.
    control_heard: Vec<crate::atomic_value::HeardSlot>,
    /// This block's serial (`set_transport`): which heard values are current.
    block_serial: u64,
    /// The `HINT_SAMPLE_RATE` control ports' hints and their controls'
    /// shared ranges, rescaled by `reactivate`.
    rate_scaled: Vec<(RawPortRangeHint, Arc<ControlRange>)>,
    max_block: usize,
}

// The raw pointers are only touched by whichever single thread owns
// this `Box<dyn Effect>` at a time.
unsafe impl Send for LadspaEffect {}

impl Drop for LadspaEffect {
    fn drop(&mut self) {
        // See `plugin_library::lock_module_entry`.
        let _entry = crate::plugin_library::lock_module_entry();
        unsafe {
            if let Some(deactivate) = self.deactivate_fn {
                deactivate(self.handle);
            }
            (self.cleanup_fn)(self.handle);
            std::mem::ManuallyDrop::drop(&mut self.library);
        }
    }
}

impl Effect for LadspaEffect {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    /// LADSPA fixes the rate at `instantiate`, so this makes a new
    /// instance at `sample_rate`, connects it to the same port buffers
    /// (the control values carry over: they live in `control_storage` and
    /// the shared atomics, not in the instance) and replaces the old one.
    ///
    /// Ports whose range scales with the rate (`HINT_SAMPLE_RATE`) get
    /// their range and default recomputed, in the controls' shared
    /// `ControlRange`, so every panel and the automation mapping follow.
    /// The value stays what it was: it is what the plugin sees (in Hz,
    /// say), so a rate change doesn't retune a filter. That can leave it
    /// outside the new range (a cutoff above the new Nyquist) until the
    /// user moves it; the plugin gets the same value it did before.
    ///
    /// Rescaling in place, rather than rebuilding the slot's controls:
    /// the slot is shared (`Arc<EffectSlot>`), identified by its id for
    /// automation targets, and holds GUI state a rebuild would have to
    /// copy field by field; clones of its controls elsewhere would also
    /// keep the old bounds.
    fn reactivate(&mut self, sample_rate: u32) -> bool {
        let _entry = crate::plugin_library::lock_module_entry();
        unsafe {
            let desc = &*self.descriptor;
            let handle = (desc.instantiate)(self.descriptor, sample_rate as c_ulong);
            if handle.is_null() {
                return false;
            }
            for (port, &buffer) in self.port_buffers.iter().enumerate() {
                if !buffer.is_null() {
                    (desc.connect_port)(handle, port as c_ulong, buffer);
                }
            }
            if let Some(activate) = desc.activate {
                activate(handle);
            }
            if let Some(deactivate) = self.deactivate_fn {
                deactivate(self.handle);
            }
            (self.cleanup_fn)(self.handle);
            self.handle = handle;
        }
        for (hint, range) in &self.rate_scaled {
            let (min, max, default) = control_range(hint, sample_rate);
            range.set(min, max, default);
        }
        true
    }

    fn set_transport(
        &mut self,
        transport: &crate::instrument::TransportInfo,
        _playhead_samples: u64,
    ) {
        self.block_serial = transport.block_serial;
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
            self.control_storage[storage_idx] =
                self.control_heard[i].delivered(&self.control_atomics[i], self.block_serial);
        }

        // Deinterleave: a mono input gets the channel average; two or more
        // inputs are a stereo pair (extras stay silent).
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

/// Loads `info` for real: dlopen, instantiate, connect every port,
/// activate. Returns the processor plus the control list, initialized to
/// each port's default.
pub fn instantiate(
    info: &LadspaPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Held for the whole load; see `plugin_library::lock_module_entry`.
    let _entry = crate::plugin_library::lock_module_entry();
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
        instantiate_descriptor(lib, desc_ptr, &info.name, sample_rate, max_block)
    }
}

/// `instantiate` from the descriptor on: instantiate, connect every port,
/// activate. `desc_ptr` must be valid for as long as `lib` is loaded.
unsafe fn instantiate_descriptor(
    lib: Arc<libloading::Library>,
    desc_ptr: *const RawDescriptor,
    name: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    {
        let desc = &*desc_ptr;

        let handle = (desc.instantiate)(desc_ptr, sample_rate as c_ulong);
        if handle.is_null() {
            return Err(format!("{name} failed to instantiate"));
        }

        let mut in_bufs: Vec<Vec<f32>> = Vec::new();
        let mut out_bufs: Vec<Vec<f32>> = Vec::new();
        let mut control_storage: Vec<f32> = Vec::with_capacity(desc.port_count as usize);
        let mut control_input_storage_indices: Vec<usize> = Vec::new();
        let mut control_atomics: Vec<Arc<AtomicF32>> = Vec::new();
        let mut control_heard = Vec::new();
        let mut controls_out: Vec<EffectControl> = Vec::new();
        let mut rate_scaled = Vec::new();
        let mut port_buffers: Vec<*mut f32> = vec![std::ptr::null_mut(); desc.port_count as usize];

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
                port_buffers[i as usize] = ptr;
            } else if is_audio {
                out_bufs.push(vec![0.0f32; max_block]);
                let ptr = out_bufs.last_mut().unwrap().as_mut_ptr();
                (desc.connect_port)(handle, i as c_ulong, ptr);
                port_buffers[i as usize] = ptr;
            } else if is_control && is_input {
                let (min, max, default) = control_range(hint, sample_rate);

                control_storage.push(default);
                let storage_idx = control_storage.len() - 1;
                let ptr = control_storage.as_mut_ptr().add(storage_idx);
                (desc.connect_port)(handle, i as c_ulong, ptr);
                port_buffers[i as usize] = ptr;

                let atomic = Arc::new(AtomicF32::new(default));
                control_input_storage_indices.push(storage_idx);
                control_atomics.push(atomic.clone());
                let control = EffectControl::new(name, atomic, min, max, default);
                control_heard.push(control.heard.clone());
                if hint.hint_descriptor & HINT_SAMPLE_RATE != 0 {
                    rate_scaled.push((*hint, control.range.clone()));
                }
                controls_out.push(control);
            } else if is_control {
                // A control output port (a meter) must still be connected
                // somewhere or `run` may crash.
                control_storage.push(0.0);
                let storage_idx = control_storage.len() - 1;
                let ptr = control_storage.as_mut_ptr().add(storage_idx);
                (desc.connect_port)(handle, i as c_ulong, ptr);
                port_buffers[i as usize] = ptr;
            }
        }

        if let Some(activate) = desc.activate {
            activate(handle);
        }

        let effect = LadspaEffect {
            library: std::mem::ManuallyDrop::new(lib),
            descriptor: desc_ptr,
            port_buffers,
            handle,
            run_fn: desc.run,
            deactivate_fn: desc.deactivate,
            cleanup_fn: desc.cleanup,
            in_bufs,
            out_bufs,
            control_storage,
            control_input_storage_indices,
            control_atomics,
            control_heard,
            block_serial: 0,
            rate_scaled,
            max_block,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls_out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn roots_for_the_three_systems() {
        assert_eq!(
            search_paths_for(Os::Linux, None),
            [
                "/usr/lib/ladspa",
                "/usr/lib/x86_64-linux-gnu/ladspa",
                "/usr/local/lib/ladspa"
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            search_paths_for(
                Os::Linux,
                Some(
                    std::env::join_paths(["/a", "/b"])
                        .unwrap()
                        .to_str()
                        .unwrap()
                )
            ),
            ["/a", "/b"].map(PathBuf::from)
        );
        assert_eq!(
            search_paths_for(Os::Linux, Some("")),
            search_paths_for(Os::Linux, None)
        );
        assert!(search_paths_for(Os::Windows, Some("/a")).is_empty());
        assert!(search_paths_for(Os::MacOs, None).is_empty());
    }

    const CUTOFF: RawPortRangeHint = RawPortRangeHint {
        hint_descriptor: HINT_BOUNDED_BELOW | HINT_BOUNDED_ABOVE | HINT_SAMPLE_RATE | 0xC0,
        lower_bound: 0.0,
        upper_bound: 0.5,
    };
    const MIX: RawPortRangeHint = RawPortRangeHint {
        hint_descriptor: HINT_BOUNDED_BELOW | HINT_BOUNDED_ABOVE | 0xC0,
        lower_bound: 0.0,
        upper_bound: 1.0,
    };

    #[test]
    fn a_rate_scaled_range_follows_the_rate_and_a_plain_one_does_not() {
        assert_eq!(control_range(&CUTOFF, 48_000), (0.0, 24_000.0, 12_000.0));
        assert_eq!(control_range(&CUTOFF, 96_000), (0.0, 48_000.0, 24_000.0));
        assert_eq!(control_range(&MIX, 48_000), control_range(&MIX, 96_000));
        let lower_only = RawPortRangeHint {
            hint_descriptor: HINT_BOUNDED_BELOW | HINT_SAMPLE_RATE | 0x40,
            lower_bound: 0.001,
            upper_bound: 0.0,
        };
        let (min, max, default) = control_range(&lower_only, 44_100);
        assert!((min - 44.1).abs() < 1e-3 && (default - min).abs() < 1e-6);
        assert!(
            (max - 88.2).abs() < 1e-3,
            "twice the default when unbounded above"
        );
    }

    /// A fake plugin: one output that carries the cutoff port's value, so
    /// a test sees exactly what the plugin sees, and the rate it was
    /// instantiated at.
    struct Fake {
        ports: [*mut f32; 3],
    }
    static LAST_RATE: AtomicU32 = AtomicU32::new(0);

    // `c_ulong` is `u32` on Windows, `u64` on Linux.
    #[cfg_attr(windows, allow(clippy::unnecessary_cast))]
    unsafe extern "C" fn fake_instantiate(_: *const RawDescriptor, rate: c_ulong) -> LadspaHandle {
        LAST_RATE.store(rate as u32, Ordering::Relaxed);
        Box::into_raw(Box::new(Fake {
            ports: [std::ptr::null_mut(); 3],
        })) as LadspaHandle
    }
    unsafe extern "C" fn fake_connect(h: LadspaHandle, port: c_ulong, data: *mut f32) {
        (*(h as *mut Fake)).ports[port as usize] = data;
    }
    unsafe extern "C" fn fake_run(h: LadspaHandle, frames: c_ulong) {
        let fake = &*(h as *mut Fake);
        for i in 0..frames as usize {
            *fake.ports[0].add(i) = *fake.ports[1];
        }
    }
    unsafe extern "C" fn fake_cleanup(h: LadspaHandle) {
        drop(Box::from_raw(h as *mut Fake));
    }

    fn fake_descriptor() -> &'static RawDescriptor {
        const OUT: i32 = PORT_AUDIO;
        const IN_CONTROL: i32 = PORT_INPUT | PORT_CONTROL;
        let leak = |s: &str| CString::new(s).unwrap().into_raw() as *const c_char;
        let descriptors: &'static [i32; 3] = Box::leak(Box::new([OUT, IN_CONTROL, IN_CONTROL]));
        let names: &'static [*const c_char; 3] =
            Box::leak(Box::new([leak("Out"), leak("Cutoff"), leak("Mix")]));
        let hints: &'static [RawPortRangeHint; 3] = Box::leak(Box::new([
            RawPortRangeHint {
                hint_descriptor: 0,
                lower_bound: 0.0,
                upper_bound: 0.0,
            },
            CUTOFF,
            MIX,
        ]));
        Box::leak(Box::new(RawDescriptor {
            unique_id: 1,
            label: leak("fake"),
            properties: 0,
            name: leak("Fake"),
            maker: leak(""),
            copyright: leak(""),
            port_count: 3,
            port_descriptors: descriptors.as_ptr(),
            port_names: names.as_ptr(),
            port_range_hints: hints.as_ptr(),
            implementation_data: std::ptr::null_mut(),
            instantiate: fake_instantiate,
            connect_port: fake_connect,
            activate: None,
            run: fake_run,
            run_adding: None,
            set_run_adding_gain: None,
            deactivate: None,
            cleanup: fake_cleanup,
        }))
    }

    /// After a rate change a `HINT_SAMPLE_RATE` port's range and default
    /// follow the new rate, for every clone of the control, while the
    /// value the plugin sees stays the same; a plain port is untouched.
    #[test]
    // Off Linux `platform::dylib::Library` is libloading's own, so the `from` is the identity.
    #[cfg_attr(not(target_os = "linux"), allow(clippy::useless_conversion))]
    fn reactivate_rescales_rate_scaled_bounds_and_keeps_the_value() {
        let lib = Arc::new(libloading::Library::from(crate::platform::dylib::this()));
        let (mut effect, controls) =
            unsafe { instantiate_descriptor(lib, fake_descriptor(), "Fake", 48_000, 64) }
                .expect("instantiates");
        let (cutoff, mix) = (&controls[0], &controls[1]);
        let panel_copy = cutoff.clone();
        assert_eq!(
            (cutoff.min(), cutoff.max(), cutoff.default()),
            (0.0, 24_000.0, 12_000.0)
        );
        cutoff.value.set(5_000.0);

        assert!(effect.reactivate(96_000));
        assert_eq!(LAST_RATE.load(Ordering::Relaxed), 96_000);
        assert_eq!(
            (cutoff.min(), cutoff.max(), cutoff.default()),
            (0.0, 48_000.0, 24_000.0)
        );
        assert_eq!(panel_copy.max(), 48_000.0, "clones share the range");
        assert_eq!((mix.min(), mix.max(), mix.default()), (0.0, 1.0, 0.5));
        assert_eq!(cutoff.value.get(), 5_000.0);

        let mut buffer = vec![0.0f32; 8];
        effect.process(&mut buffer, 1, 96_000);
        assert!(
            buffer.iter().all(|&s| s == 5_000.0),
            "the plugin still sees 5 kHz"
        );
    }
}
