//! `clap.state`: what was asked for, never what sounds. Magic, version, the file's path
//! (through the host's `com.slimphonic.state-paths`, as is without it), the preset's number in an
//! `.sf2`, fingerprint, name,
//! size on disk and `source.json`'s text (what an instrument that is gone is known by),
//! parameter values by id, and the controllers' names, so they are right before the sounds are
//! in and when the file is gone. Before the sounds are in only the parameters a state or the
//! host gave are written: the rest take the file's start values. Strings are a u32 length +
//! bytes. The whole blob is read before anything changes; another version is refused.

use crate::params;
use crate::Plugin;
use clap_abi::*;
use clap_plugin_support::{
    absolute_state_path, abstract_state_path, read_str, read_u32, stream_read_exact,
    stream_write_all, write_str, write_u32, PluginParams,
};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

pub(crate) const MAGIC: u32 = 0x5446_5353; // "SSFT"
pub(crate) const VERSION: u32 = 3;

unsafe extern "C" fn save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let mut main = shared.main();
        // What the file is known by. A load the worker has finished is known, taken by a
        // block or not; one still being read is noted, for `settle` to mark the song.
        let loader = &shared.loader;
        let found = loader.found_latest().filter(|_| !main.is_in());
        if found.is_none()
            && loader.finished.load(Ordering::SeqCst) != loader.seq.load(Ordering::SeqCst)
        {
            main.saved_early |= main.name.is_empty();
        }
        let (fingerprint, name, size, source) = match &found {
            Some(f) => (&f.fingerprint, &f.name, f.size, &f.source),
            None => (&main.fingerprint, &main.name, main.size, &main.source),
        };
        let path = if main.path.is_empty() {
            String::new()
        } else {
            abstract_state_path(Plugin::host_of(plugin), &main.path)
        };
        let inside = main.is_in();
        let ids: Vec<u32> = (0..params::COUNT as u32)
            .filter_map(params::id_at)
            .filter(|&id| inside || shared.given(id))
            .collect();
        if !(write_u32(stream, MAGIC)
            && write_u32(stream, VERSION)
            && write_str(stream, &path)
            && write_u32(stream, main.preset)
            && write_str(stream, fingerprint)
            && write_str(stream, name)
            && stream_write_all(stream, &size.to_le_bytes())
            && write_str(stream, source)
            && write_u32(stream, ids.len() as u32))
        {
            return false;
        }
        for id in ids {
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
    preset: u32,
    fingerprint: String,
    name: String,
    size: u64,
    source: String,
    values: Vec<(u32, f64)>,
    names: BTreeMap<u8, String>,
}

unsafe fn read(stream: *const ClapIStream) -> Option<Saved> {
    if read_u32(stream)? != MAGIC || read_u32(stream)? != VERSION {
        return None;
    }
    let path = read_str(stream)?;
    let preset = read_u32(stream)?;
    let fingerprint = read_str(stream)?;
    let name = read_str(stream)?;
    let mut size = [0u8; 8];
    if !stream_read_exact(stream, &mut size) {
        return None;
    }
    let source = read_str(stream)?;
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
        preset,
        fingerprint,
        name,
        size: u64::from_le_bytes(size),
        source,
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
        let path = if saved.path.is_empty() {
            String::new()
        } else {
            absolute_state_path(host, &saved.path)
        };
        // A parameter the state does not list is back at rest, or at the file's start value
        // once the sounds are in.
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
        let load = {
            let mut main = shared.main();
            // Asked for already, and playing or on its way: no second load.
            let failed = matches!(main.report, Some(Err(_)));
            let playing = path == main.loaded && saved.preset == main.loaded_preset;
            let held = path == main.path && saved.preset == main.preset && (playing || !failed);
            // This state's values are for its file: the playing one's come back if that one
            // does not load.
            if playing {
                main.before = None;
            } else if !main.loaded.is_empty() && main.before.is_none() {
                main.before = Some(shared.values());
            }
            // Each written once, so `process` never sees a value in between. A controller
            // nobody gave keeps its value: the sound playing now goes on until the file's
            // start values are in.
            for (index, value) in values.into_iter().enumerate() {
                let Some(id) = params::id_at(index as u32) else {
                    continue;
                };
                shared.set_given(index, given[index]);
                if given[index] || params::cc_of(id).is_none() {
                    shared.put(index, value);
                }
            }
            main.path = path.clone();
            main.preset = saved.preset;
            main.fingerprint = saved.fingerprint;
            main.name = saved.name;
            main.size = saved.size;
            main.source = saved.source;
            main.names = saved.names;
            if held {
                if playing {
                    shared.start_values(&main.heard.controls);
                    shared.apply(&mut main);
                }
            } else {
                main.defaults = [0.0; 128];
                main.report = None;
                main.revision += 1;
            }
            !held
        };
        if load {
            shared.loader.start(path, saved.preset, host);
        }
        crate::rescan(host);
        Plugin::request_process(plugin);
        true
    })
}

pub(crate) static STATE_EXT: ClapPluginState = ClapPluginState { save, load };
