//! `clap.state`: save, and a load that reads the whole blob before it
//! changes anything.

use super::*;

// clap.state: magic + version + every param's f64 in id order + the kit's `.sfz`, its
// fingerprint, size on disk and `source.json`'s text (what a lost one is looked for by) + the
// pad count + per pad its key (255: none), its source (`CLAP_DRUMKIT_SOURCE_*`), its file (empty
// but for a file pad) and its own name. Strings are a u32 length + bytes, empty = none. Every
// path goes through the host's `com.slimphonic.state-paths` both ways (as is without it), so a
// project can hold the files. Any other version is refused.

pub(crate) const STATE_MAGIC: u32 = 0x444B_5453; // "STKD" little-endian, a
                                                 // recognizable, unlikely-to-collide tag
pub(crate) const STATE_VERSION: u32 = 9;
const NO_STATE_KEY: u8 = u8::MAX;

pub(crate) unsafe extern "C" fn state_save(
    plugin: *const ClapPlugin,
    stream: *const ClapOStream,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        if !write_u32(stream, STATE_MAGIC) || !write_u32(stream, STATE_VERSION) {
            return false;
        }
        for id in 0..TOTAL_PARAM_COUNT {
            let value = shared.value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        // A file that is missing keeps its reference, so saving before it is back doesn't
        // lose it. The host may copy a file into its project and name the copy.
        let host = Plugin::host_of(plugin);
        let stored = |path: &str| {
            if path.is_empty() {
                String::new()
            } else {
                abstract_state_path(host, path)
            }
        };
        let kit = shared.kit();
        let (fingerprint, size, note) = &kit.known;
        if !(write_str(stream, &stored(&kit.sfz))
            && write_str(stream, fingerprint)
            && stream_write_all(stream, &size.to_le_bytes())
            && write_str(stream, note)
            && write_u32(stream, kit.pads.len() as u32))
        {
            return false;
        }
        kit.pads.iter().all(|pad| {
            let (source, file) = match &pad.source {
                Source::Empty => (CLAP_DRUMKIT_SOURCE_EMPTY, ""),
                Source::Kit => (CLAP_DRUMKIT_SOURCE_KIT, ""),
                Source::File(path) => (CLAP_DRUMKIT_SOURCE_FILE, path.as_str()),
            };
            stream_write_all(stream, &[pad.key.unwrap_or(NO_STATE_KEY)])
                && write_u32(stream, source)
                && write_str(stream, &stored(file))
                && write_str(stream, &pad.name)
        })
    })
}

/// A decoded state: every param in id order, the `.sfz` and the pads.
struct State {
    params: Vec<f64>,
    sfz: String,
    known: (String, u64, String),
    pads: Vec<Pad>,
}

/// The whole state of `stream`, `None` for an unknown, truncated or corrupt one.
///
/// # Safety
/// `stream` must be a live host stream, as for `stream_read_exact`.
unsafe fn read_state(stream: *const ClapIStream, host: *const ClapHost) -> Option<State> {
    // An older or unrecognized format: decline rather than misread it.
    if read_u32(stream)? != STATE_MAGIC || read_u32(stream)? != STATE_VERSION {
        return None;
    }
    let mut params = Vec::with_capacity(TOTAL_PARAM_COUNT as usize);
    for _ in 0..TOTAL_PARAM_COUNT {
        let mut buf = [0u8; 8];
        if !stream_read_exact(stream, &mut buf) {
            return None;
        }
        params.push(f64::from_le_bytes(buf));
    }
    // A name the host stored relative to its project.
    let path = |stored: String| {
        if stored.is_empty() {
            stored
        } else {
            absolute_state_path(host, &stored)
        }
    };
    let sfz = path(read_str(stream)?);
    let fingerprint = read_str(stream)?;
    let mut size = [0u8; 8];
    if !stream_read_exact(stream, &mut size) {
        return None;
    }
    let known = (fingerprint, u64::from_le_bytes(size), read_str(stream)?);
    let count = read_u32(stream)? as usize;
    if count > MAX_PADS {
        return None;
    }
    let mut pads = Vec::with_capacity(count);
    for _ in 0..count {
        let mut key = [0u8; 1];
        if !stream_read_exact(stream, &mut key) {
            return None;
        }
        let kind = read_u32(stream)?;
        let file = path(read_str(stream)?);
        let source = match kind {
            CLAP_DRUMKIT_SOURCE_EMPTY => Source::Empty,
            CLAP_DRUMKIT_SOURCE_KIT => Source::Kit,
            CLAP_DRUMKIT_SOURCE_FILE => Source::File(file),
            _ => return None,
        };
        pads.push(Pad {
            key: (key[0] <= 127).then_some(key[0]),
            source,
            name: read_str(stream)?,
        });
    }
    Some(State {
        params,
        sfz,
        known,
        pads,
    })
}

/// The `.sfz` is parsed here, so names and missing files are known at once; the sounds follow.
/// A state asking for what plays already loads nothing.
pub(crate) unsafe extern "C" fn state_load(
    plugin: *const ClapPlugin,
    stream: *const ClapIStream,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        // The whole blob is read before anything is applied, so one cut short or corrupt
        // leaves the kit as it was.
        let Some(state) = read_state(stream, Plugin::host_of(plugin)) else {
            return false;
        };
        apply_f64_values(shared, &state.params);
        let mut kit = shared.kit();
        if kit.restore(state.sfz, state.pads) {
            kit.index();
            drop(kit);
            note_names_changed(plugin);
        } else {
            kit.known = state.known;
            kit.read();
            changed(plugin, kit);
        }
        true
    })
}

pub(crate) static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};
