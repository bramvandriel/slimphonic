//! `clap.state`: magic, version, every param's f64 in id order, the sample path, then the
//! slice table; the sample message a dropped file sends. Only this version loads: the host
//! brings an older state's params back by name and the sample as a sample message.

use crate::derive::lock;
use crate::params::PARAM_COUNT;
use crate::sample_source::load_audio_file;
use crate::{Plugin, Shared};
use clap_abi::*;
use clap_plugin_support::{apply_f64_values, read_f64_values, stream_read_exact, stream_write_all};
use sample_asset::{SampleAsset, SliceTable};

// clap.state, little-endian: magic, version, every param's f64 in id order, the sample path
// (`u32` length + UTF-8; 0 = default tone), the slice table (`u32` length +
// `SliceTable::to_bytes`).

pub(crate) const STATE_MAGIC: u32 = 0x534d_504c; // "SMPL"
pub(crate) const STATE_VERSION: u32 = 6;

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let value = shared.params.value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        let path = shared.sample_path.lock().unwrap_or_else(|e| e.into_inner());
        let path_bytes = path.as_deref().unwrap_or("").as_bytes();
        if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes())
            || !stream_write_all(stream, path_bytes)
        {
            return false;
        }
        let table = shared.slice_settings();
        stream_write_all(stream, &(table.len() as u32).to_le_bytes())
            && stream_write_all(stream, &table)
    })
}

/// Bytes read from the stream per step: memory follows what arrives, never the claimed count.
pub(crate) const SAMPLE_CHUNK_BYTES: usize = 1 << 16;

/// The live sample message `ClapMainThread::load_sample` sends after `CLAP_SAMPLER_SAMPLE_MAGIC`
/// (read by the caller): `[frame_count: u32 LE][frame_count*2 interleaved f32 LE]`, no params.
/// The host pre-resamples to the session rate, so the asset's rate is the current one. A count
/// over `CLAP_SAMPLER_MAX_SAMPLE_FRAMES`, a failed reservation or a stream that ends early
/// refuses the load with the instance untouched.
unsafe fn state_load_sample(inst: &Shared, stream: *const ClapIStream) -> bool {
    let mut count_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut count_buf) {
        return false;
    }
    let frame_count = u32::from_le_bytes(count_buf);
    if frame_count > CLAP_SAMPLER_MAX_SAMPLE_FRAMES {
        return false;
    }
    let mut remaining = frame_count as usize * 2 * 4;
    let mut data: Vec<f32> = Vec::new();
    let mut chunk = [0u8; SAMPLE_CHUNK_BYTES];
    while remaining > 0 {
        let n = remaining.min(SAMPLE_CHUNK_BYTES);
        if !stream_read_exact(stream, &mut chunk[..n]) || data.try_reserve(n / 4).is_err() {
            return false;
        }
        data.extend(
            chunk[..n]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| f32::from_le_bytes(c)),
        );
        remaining -= n;
    }
    let rate = inst.sample_rate().max(1.0) as u32;
    inst.offer_asset(SampleAsset::new(2, rate, data));
    *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *lock(&inst.playing_path) = None;
    true
}

/// The longest sample path a state load accepts: far above any real one,
/// far below a corrupt length's gigabytes.
pub(crate) const MAX_STATE_PATH_BYTES: usize = 1 << 20;
/// The most slice-table bytes a state load reads: a full table is about 5 KB.
pub(crate) const MAX_STATE_TABLE_BYTES: usize = 1 << 16;

/// Up to `len` bytes (at most `MAX_STATE_TABLE_BYTES`), fewer where the stream ends first.
unsafe fn read_up_to(stream: *const ClapIStream, len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len.min(MAX_STATE_TABLE_BYTES)];
    let mut filled = 0;
    while filled < bytes.len() {
        let n = ((*stream).read)(
            stream,
            bytes[filled..].as_mut_ptr().cast(),
            (bytes.len() - filled) as u64,
        );
        if n <= 0 {
            break;
        }
        filled += n as usize;
    }
    bytes.truncate(filled);
    bytes
}

/// The slice table after the path: what is valid is kept in order, the rest dropped and
/// counted in one log line. A state cut short before or inside it keeps what it has.
unsafe fn read_slice_table(stream: *const ClapIStream) -> SliceTable {
    let mut len_buf = [0u8; 4];
    let bytes = if stream_read_exact(stream, &mut len_buf) {
        read_up_to(stream, u32::from_le_bytes(len_buf) as usize)
    } else {
        Vec::new()
    };
    let (table, dropped) = SliceTable::from_bytes(&bytes);
    if dropped > 0 {
        eprintln!("Slim Sampler: its saved slice table had {dropped} invalid values, left out");
    }
    table
}

/// `clap.state.load`, then a `request_process`: a sleeping sampler takes
/// the new sample from its mailbox at once, not at the next note.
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

pub(crate) unsafe fn state_load_inner(
    plugin: *const ClapPlugin,
    stream: *const ClapIStream,
) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly while `process` runs: decodes here and hands
        // the result over through the mailbox, never touching `audio`.
        let inst = Plugin::shared_of(plugin);
        inst.swap.collect_retired();
        let mut first4 = [0u8; 4];
        if !stream_read_exact(stream, &mut first4) {
            return false;
        }
        let first_u32 = u32::from_le_bytes(first4);
        if first_u32 == CLAP_SAMPLER_SAMPLE_MAGIC {
            return state_load_sample(inst, stream);
        }
        if first_u32 != STATE_MAGIC {
            return false;
        }
        let mut version_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut version_buf) {
            return false;
        }
        let version = u32::from_le_bytes(version_buf);
        // Everything is read before anything is applied, so a blob cut
        // short leaves the instance as it was.
        if version != STATE_VERSION {
            return false;
        }
        let Some(values) = read_f64_values::<Shared>(stream) else {
            return false;
        };
        let mut len_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut len_buf) {
            return false;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_STATE_PATH_BYTES {
            return false;
        }
        let path = if len > 0 {
            let mut path_buf = vec![0u8; len];
            if !stream_read_exact(stream, &mut path_buf) {
                return false;
            }
            let Ok(path) = String::from_utf8(path_buf) else {
                return false;
            };
            Some(path)
        } else {
            None
        };
        let table = read_slice_table(stream);
        apply_f64_values(inst, &values);
        lock(&inst.slices).table = table;
        let mut offered = false;
        if let Some(path) = path {
            // The sample already playing (an undo, a reloaded state) keeps its asset and
            // voices: only the params and the table change.
            let playing = lock(&inst.playing_path).as_deref() == Some(path.as_str());
            if !playing {
                // A missing file must not fail the whole load: keep what's loaded
                // and remember the path for a later re-point.
                let decoded = load_audio_file(&path).ok();
                offered = decoded.is_some();
                if let Some(asset) = decoded {
                    inst.offer_asset(asset);
                }
                *lock(&inst.playing_path) = offered.then(|| path.clone());
            }
            *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
        }
        if !offered {
            inst.publish_slices();
        }
        // Main thread, so a loaded Polyphony is reported at once.
        inst.report_voice_info();
        true
    })
}

pub(crate) static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};
