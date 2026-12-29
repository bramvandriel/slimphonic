//! `clap.state`: what was asked for, never what sounds. Magic, version, the `.sfz`'s path
//! (through the host's `com.slimphonic.state-paths`, as is without it) and fingerprint, every
//! parameter's value by id, and the controllers' names, so they are right before the sounds are
//! in and when the file is gone. Strings are a u32 length + bytes. The whole blob is read before
//! anything changes; another version is refused.

use crate::params;
use crate::Plugin;
use clap_abi::*;
use clap_plugin_support::{
    absolute_state_path, abstract_state_path, stream_read_exact, stream_write_all, PluginParams,
};
use std::collections::BTreeMap;

pub(crate) const MAGIC: u32 = 0x5446_5353; // "SSFT"
pub(crate) const VERSION: u32 = 1;

/// Far above any real path or label, far below a corrupt length's gigabytes.
const MAX_STRING: u32 = 1 << 16;

unsafe fn write_u32(stream: *const ClapOStream, value: u32) -> bool {
    stream_write_all(stream, &value.to_le_bytes())
}

unsafe fn write_str(stream: *const ClapOStream, s: &str) -> bool {
    write_u32(stream, s.len() as u32) && stream_write_all(stream, s.as_bytes())
}

unsafe fn read_u32(stream: *const ClapIStream) -> Option<u32> {
    let mut b = [0u8; 4];
    stream_read_exact(stream, &mut b).then(|| u32::from_le_bytes(b))
}

unsafe fn read_str(stream: *const ClapIStream) -> Option<String> {
    let len = read_u32(stream)?;
    if len > MAX_STRING {
        return None;
    }
    let mut b = vec![0u8; len as usize];
    if !stream_read_exact(stream, &mut b) {
        return None;
    }
    String::from_utf8(b).ok()
}

unsafe extern "C" fn save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let main = shared.main();
        let path = if main.path.is_empty() {
            String::new()
        } else {
            abstract_state_path(Plugin::host_of(plugin), &main.path)
        };
        if !(write_u32(stream, MAGIC)
            && write_u32(stream, VERSION)
            && write_str(stream, &path)
            && write_str(stream, &main.fingerprint)
            && write_u32(stream, params::COUNT as u32))
        {
            return false;
        }
        for id in (0..params::COUNT as u32).filter_map(params::id_at) {
            let value = shared.value(id).unwrap_or(0.0);
            if !(write_u32(stream, id) && stream_write_all(stream, &value.to_le_bytes())) {
                return false;
            }
        }
        write_u32(stream, main.names.len() as u32)
            && main
                .names
                .iter()
                .all(|(&cc, name)| write_u32(stream, u32::from(cc)) && write_str(stream, name))
    })
}

struct Saved {
    path: String,
    fingerprint: String,
    values: Vec<(u32, f64)>,
    names: BTreeMap<u8, String>,
}

unsafe fn read(stream: *const ClapIStream) -> Option<Saved> {
    if read_u32(stream)? != MAGIC || read_u32(stream)? != VERSION {
        return None;
    }
    let path = read_str(stream)?;
    let fingerprint = read_str(stream)?;
    let count = read_u32(stream)?;
    if count > params::COUNT as u32 {
        return None;
    }
    let mut values = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let id = read_u32(stream)?;
        let mut b = [0u8; 8];
        if !stream_read_exact(stream, &mut b) {
            return None;
        }
        values.push((id, f64::from_le_bytes(b)));
    }
    let count = read_u32(stream)?;
    if count > params::CONTROLLERS {
        return None;
    }
    let mut names = BTreeMap::new();
    for _ in 0..count {
        let cc = u8::try_from(read_u32(stream)?).ok()?;
        names.insert(cc, read_str(stream)?);
    }
    Some(Saved {
        path,
        fingerprint,
        values,
        names,
    })
}

unsafe extern "C" fn load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let host = Plugin::host_of(plugin);
        let Some(saved) = read(stream) else {
            return false;
        };
        // A parameter the state does not list is back at rest, or at the file's start value
        // once the sounds are in.
        // Each written once, so `process` never sees a value in between.
        let mut given = [false; params::COUNT];
        let mut values: [f64; params::COUNT] = std::array::from_fn(|i| {
            let spec = params::id_at(i as u32).and_then(params::spec);
            spec.map_or(0.0, |s| s.default)
        });
        for (id, value) in saved.values {
            let (Some(spec), Some(index)) = (params::spec(id), params::index_of(id)) else {
                continue;
            };
            if value.is_finite() {
                values[index] = value.clamp(spec.min, spec.max);
                given[index] = true;
            }
        }
        for (index, value) in (0..).zip(values) {
            if let Some(id) = params::id_at(index) {
                shared.set_value(id, value);
            }
        }
        let restart = {
            let mut main = shared.main();
            main.path = if saved.path.is_empty() {
                String::new()
            } else {
                absolute_state_path(host, &saved.path)
            };
            main.fingerprint = saved.fingerprint;
            main.names = saved.names;
            if main.path != main.loaded {
                main.defaults = [0.0; 128];
            }
            main.given = given;
            main.active && main.path != main.loaded
        };
        crate::rescan(host);
        // The sounds load in `activate`.
        if restart && !host.is_null() {
            ((*host).request_restart)(host);
        }
        Plugin::request_process(plugin);
        true
    })
}

pub(crate) static STATE_EXT: ClapPluginState = ClapPluginState { save, load };
