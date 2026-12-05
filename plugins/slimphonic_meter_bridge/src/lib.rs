//! The bundled Slim Meter Bridge, a CLAP effect that changes nothing: its output is its main
//! input, bit for bit. It declares a second stereo input, "Compare with", exactly as the Gate
//! declares its sidechain, so the host's sidechain picker appears for it; every measurement is
//! the host's, made from taps (plan 20261203.ReferenceTrack, M2b). No parameters, no state, no
//! latency (those extensions are simply not offered).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap meter_bridge

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, returns_true, write_c_string, PluginInfo,
};
use std::ffi::{c_char, c_void, CStr};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// Nothing is shared and nothing is kept between blocks.
type Plugin = clap_plugin_support::Instance<(), ()>;

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: Plugin::new(host, (), ()).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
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

unsafe extern "C" fn activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
    true
}

unsafe extern "C" fn reset(_: *const ClapPlugin) {}

/// Main input to output, whatever the second input does. Where the host runs the effect in
/// place a channel's two pointers are one and there is nothing to copy; `ptr::copy` also
/// answers for buffers that overlap without being the same.
unsafe extern "C" fn process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let proc = &*process;
        if proc.audio_outputs_count == 0 || (*proc.audio_outputs).data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &*proc.audio_outputs;
        let frames = proc.frames_count as usize;
        let has_input = proc.audio_inputs_count > 0
            && !(*proc.audio_inputs).data32.is_null()
            && (*proc.audio_inputs).channel_count > 0;
        for channel in 0..output.channel_count as usize {
            let out = *output.data32.add(channel);
            if !has_input {
                std::ptr::write_bytes(out, 0, frames);
                continue;
            }
            let input = &*proc.audio_inputs;
            // A mono main input feeds both sides.
            let from = *input
                .data32
                .add(channel.min(input.channel_count as usize - 1));
            if from != out {
                std::ptr::copy(from, out, frames);
            }
        }
        CLAP_PROCESS_CONTINUE
    })
}

unsafe extern "C" fn get_extension(_: *const ClapPlugin, id: *const c_char) -> *const c_void {
    ext_lookup(id, &[(CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT))])
}

// clap.audio-ports: the main stereo pair and "Compare with", declared as the Gate's sidechain.

unsafe extern "C" fn audio_ports_count(_: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 2 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let name = match (is_input, index) {
            (_, 0) => {
                if is_input {
                    "Input"
                } else {
                    "Output"
                }
            }
            (true, 1) => "Compare with",
            _ => return false,
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = index;
        write_c_string(&mut info.name, name);
        info.flags = if index == 0 {
            CLAP_AUDIO_PORT_IS_MAIN
        } else {
            0
        };
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        // Output over input in place is allowed (main ports pair at id 0): `process` copies only
        // what differs.
        info.in_place_pair = if index == 0 { 0 } else { u32::MAX };
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.meter_bridge";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Meter Bridge",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Passes its input through untouched; the host measures it against a second input",
    features: &[c"audio-effect", c"analyzer", c"utility"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod tests;
