//! `clap.state`: save, and a load that reads the whole blob before it
//! changes anything.

use super::*;

// clap.state: magic + version + every param's f64 in id order + per pad
// its own name, its layer count and each layer's path and rules
// (`LayerRules::to_bytes`) + the 128 controllers' starting values. Strings
// and byte runs are a u32 length + bytes, empty = none. Every path goes
// through the host's `com.slimphonic.state-paths` both ways (as is without
// it), so a project can hold the samples. Version 7 had one sample path
// then the name per pad and no controllers; versions 2-6 had two switches
// per pad where 7 has the Mode (`params_from_older_state` maps them);
// version 2 had no names either.

pub(crate) const STATE_MAGIC: u32 = 0x444B_5453; // "STKD" little-endian, a
                                                 // recognizable, unlikely-to-collide tag
pub(crate) const STATE_VERSION: u32 = 8;
pub(crate) const STATE_VERSION_ONE_SAMPLE: u32 = 7;
pub(crate) const STATE_VERSION_WITHOUT_NAMES: u32 = 2;

/// Where versions 2-6 kept what version 7 moved: each pad's "Note-Off
/// Stops Sample" at the Mode's ids, the envelopes where they still are,
/// then (version 5 on) each pad's Envelope switch, then (version 6)
/// Transients.
pub(crate) const OLD_NOTE_OFF_STOPS_BASE_ID: u32 = MODE_BASE_ID;
pub(crate) const OLD_ENVELOPE_SWITCH_BASE_ID: u32 = TRANSIENTS_PARAM_ID;
pub(crate) const OLD_TRANSIENTS_PARAM_ID: u32 = OLD_ENVELOPE_SWITCH_BASE_ID + PAD_COUNT as u32;

/// How many params a version 2-6 state holds, `None` for any other.
fn older_state_param_count(version: u32) -> Option<u32> {
    match version {
        2 | 3 => Some(ENVELOPE_BASE_ID),
        4 => Some(OLD_ENVELOPE_SWITCH_BASE_ID),
        5 => Some(OLD_TRANSIENTS_PARAM_ID),
        6 => Some(OLD_TRANSIENTS_PARAM_ID + 1),
        _ => None,
    }
}

/// Every param's value, in id order, from a version 2-6 state's `old`
/// values: the shared ids as saved, the rest at their defaults, and each
/// pad's Mode from its two switches: Gate for "Note-off stops sample"
/// (which cut at once), Envelope for that with the Envelope switch on too,
/// else Run (an Envelope switch alone shaped a one-shot, which Run plays
/// without the shape).
fn params_from_older_state(old: &[f64]) -> Vec<f64> {
    let on = |id: u32| old.get(id as usize).is_some_and(|&v| v >= 0.5);
    (0..TOTAL_PARAM_COUNT)
        .map(|id| {
            if let Some(pad) = mode_param(id) {
                let pad = pad as u32;
                let mode = match (
                    on(OLD_NOTE_OFF_STOPS_BASE_ID + pad),
                    on(OLD_ENVELOPE_SWITCH_BASE_ID + pad),
                ) {
                    (false, _) => PadMode::Run,
                    (true, false) => PadMode::Gate,
                    (true, true) => PadMode::Envelope,
                };
                return mode.value() as f64;
            }
            let saved_at = if id == TRANSIENTS_PARAM_ID {
                OLD_TRANSIENTS_PARAM_ID
            } else {
                id
            };
            old.get(saved_at as usize)
                .copied()
                .unwrap_or_else(|| param_spec(id).map_or(0.0, |spec| spec.default))
        })
        .collect()
}

/// Writes `bytes` as a u32 length plus the bytes (a string as UTF-8).
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_write_all`.
unsafe fn write_state_bytes(stream: *const ClapOStream, bytes: &[u8]) -> bool {
    stream_write_all(stream, &(bytes.len() as u32).to_le_bytes()) && stream_write_all(stream, bytes)
}

/// The longest state string (a path or a pad name) a load accepts: far
/// above any real one, far below a corrupt length's gigabytes.
pub(crate) const MAX_STATE_STRING_BYTES: u32 = 1 << 20;

/// Reads what `write_state_string` wrote, as raw bytes; `None` for a
/// length over `MAX_STATE_STRING_BYTES`.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
pub(crate) unsafe fn read_state_bytes(stream: *const ClapIStream) -> Option<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut len_buf) {
        return None;
    }
    let len = u32::from_le_bytes(len_buf);
    if len > MAX_STATE_STRING_BYTES {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    stream_read_exact(stream, &mut buf).then_some(buf)
}

/// One pad's name and layers from a state of `version`: version 8's layer
/// list, or an older one's single path as one whole-sample layer. `None`
/// for a truncated or corrupt stream.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
unsafe fn read_pad_state(
    stream: *const ClapIStream,
    version: u32,
    host: *const ClapHost,
) -> Option<(String, Vec<LayerSpec>)> {
    let path_of = |bytes: Vec<u8>| -> Option<String> {
        let path = String::from_utf8(bytes).ok()?;
        // A name the host stored relative to its project.
        Some(if path.is_empty() {
            path
        } else {
            absolute_state_path(host, &path)
        })
    };
    if version < STATE_VERSION {
        let path_buf = read_state_bytes(stream)?;
        let name = if version != STATE_VERSION_WITHOUT_NAMES {
            String::from_utf8_lossy(&read_state_bytes(stream)?).into_owned()
        } else {
            String::new()
        };
        // A path that is not UTF-8 names no file this kit can open.
        let layers = match path_of(path_buf) {
            Some(path) if !path.is_empty() => vec![LayerSpec {
                path,
                rules: LayerRules::whole_sample(),
            }],
            _ => Vec::new(),
        };
        return Some((name, layers));
    }
    let name = String::from_utf8_lossy(&read_state_bytes(stream)?).into_owned();
    let mut count = [0u8; 4];
    if !stream_read_exact(stream, &mut count) {
        return None;
    }
    let count = u32::from_le_bytes(count);
    if count > CLAP_DRUMKIT_MAX_LAYERS {
        return None;
    }
    let mut layers = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let path = path_of(read_state_bytes(stream)?)?;
        let rules = LayerRules::from_bytes(&read_state_bytes(stream)?)?;
        layers.push(LayerSpec { path, rules });
    }
    Some((name, layers))
}

pub(crate) unsafe extern "C" fn state_save(
    plugin: *const ClapPlugin,
    stream: *const ClapOStream,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = Plugin::shared_of(plugin);
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..TOTAL_PARAM_COUNT {
            let value = inst.value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        let host = Plugin::host_of(plugin);
        if !stream_write_all(stream, &(MAX_PADS as u32).to_le_bytes()) {
            return false;
        }
        for (pad, key) in inst.pad_info().iter().zip(&inst.pad_keys) {
            let name = pad.custom_name.as_deref().unwrap_or("");
            if !stream_write_all(stream, &[key.load(Ordering::Relaxed)])
                || !write_state_bytes(stream, name.as_bytes())
                || !stream_write_all(stream, &(pad.layers.len() as u32).to_le_bytes())
            {
                return false;
            }
            // A layer whose file was missing at load keeps its reference,
            // so saving before the file is back doesn't lose it. The host
            // may copy the file into its project and name the copy.
            for layer in &pad.layers {
                let stored = if layer.path.is_empty() {
                    String::new()
                } else {
                    abstract_state_path(host, &layer.path)
                };
                if !write_state_bytes(stream, stored.as_bytes())
                    || !write_state_bytes(stream, &layer.rules.to_bytes())
                {
                    return false;
                }
            }
        }
        let cc: Vec<u8> = inst
            .cc_defaults
            .iter()
            .map(|v| v.load(Ordering::Relaxed))
            .collect();
        stream_write_all(stream, &cc)
    })
}

/// `clap.state.load`, then a `request_process`: a sleeping kit takes its
/// new pads from their mailboxes at once, not at the next hit.
pub(crate) unsafe extern "C" fn state_load(
    plugin: *const ClapPlugin,
    stream: *const ClapIStream,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let loaded = state_load_inner(plugin, stream);
        Plugin::request_process(plugin);
        loaded
    })
}

unsafe fn state_load_inner(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly while `process` runs: decodes here and hands
        // each pad over through its mailbox, never touching `audio`.
        let inst = Plugin::shared_of(plugin);
        inst.collect_retired();
        // The whole blob is read before anything is applied, so one cut
        // short or corrupt leaves the kit as it was.
        let Some(state) = read_state(stream, Plugin::host_of(plugin)) else {
            return false;
        };
        apply_f64_values(inst, &state.params);
        // Every pad off its key first, so the state's keys land whole.
        for pad in 0..MAX_PADS {
            inst.set_pad_key(pad, None);
        }
        for (pad, (key, ..)) in state.pads.iter().enumerate() {
            inst.set_pad_key(pad, (*key <= 127).then_some(*key));
        }
        for pad in state.pads.len()..MAX_PADS {
            inst.clear_pad(pad);
        }
        for (index, value) in state.cc.iter().enumerate() {
            inst.set_cc_default(index, *value);
        }
        for (pad_index, (_, name, layers)) in state.pads.into_iter().enumerate() {
            // A pad with no sample, or none that decodes, ends up empty, as
            // on a fresh instance, but keeps its layers for the next save.
            if layers.is_empty() || inst.load_layers(pad_index, layers.clone()).is_none() {
                inst.clear_pad(pad_index);
                let mut info = inst.pad_info();
                info[pad_index].unloaded_path = layers
                    .iter()
                    .map(|l| l.path.clone())
                    .find(|p| !p.is_empty());
                info[pad_index].layers = layers;
            }
            inst.set_pad_name(pad_index, &name);
        }
        note_names_changed(plugin);
        true
    })
}

/// A decoded state: every param in id order, each pad's `(key, name,
/// layers)` and the controllers' starting values.
struct KitState {
    params: Vec<f64>,
    pads: Vec<(u8, String, Vec<LayerSpec>)>,
    cc: [u8; 128],
}

/// The whole state of `stream`, `None` for an unknown, truncated or corrupt one.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
unsafe fn read_state(stream: *const ClapIStream, host: *const ClapHost) -> Option<KitState> {
    let mut header = [0u8; 8];
    if !stream_read_exact(stream, &mut header) {
        return None;
    }
    let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let saved_params = match version {
        STATE_VERSION | STATE_VERSION_ONE_SAMPLE => TOTAL_PARAM_COUNT,
        // An unrecognized/future format: decline rather than misread it.
        _ => older_state_param_count(version)?,
    };
    if magic != STATE_MAGIC {
        return None;
    }
    let mut params = Vec::with_capacity(saved_params as usize);
    for _ in 0..saved_params {
        let mut buf = [0u8; 8];
        if !stream_read_exact(stream, &mut buf) {
            return None;
        }
        params.push(f64::from_le_bytes(buf));
    }
    if version < STATE_VERSION_ONE_SAMPLE {
        params = params_from_older_state(&params);
    }
    let pad_count = if version >= STATE_VERSION {
        let mut count = [0u8; 4];
        if !stream_read_exact(stream, &mut count) {
            return None;
        }
        u32::from_le_bytes(count) as usize
    } else {
        PAD_COUNT
    };
    if pad_count > MAX_PADS {
        return None;
    }
    let mut pads = Vec::with_capacity(pad_count);
    for pad in 0..pad_count {
        let key = if version >= STATE_VERSION {
            let mut key = [0u8; 1];
            if !stream_read_exact(stream, &mut key) {
                return None;
            }
            key[0]
        } else {
            default_key(pad)
        };
        let (name, layers) = read_pad_state(stream, version, host)?;
        pads.push((key, name, layers));
    }
    let mut cc = [0u8; 128];
    if version >= STATE_VERSION && !stream_read_exact(stream, &mut cc) {
        return None;
    }
    Some(KitState { params, pads, cc })
}

pub(crate) static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};
