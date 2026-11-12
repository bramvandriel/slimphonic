//! `clap.state`: magic, version, every param's f64 in id order, then the sample path; the
//! raw-PCM blob a dropped file sends; the previous version's shorter param list.

use crate::params::{PARAM_COUNT, PARAM_ENVELOPE_CURVE};
use crate::sample_source::load_audio_file;
use crate::{Plugin, Shared};
use clap_abi::*;
use clap_plugin_support::{apply_f64_values, read_f64_values, stream_read_exact, stream_write_all};
use sample_asset::SampleAsset;

// clap.state: magic+version, every param's f64 in id order,
// then the sample path (`u32` length + UTF-8; 0 = default tone).

pub(crate) const STATE_MAGIC: u32 = 0x534d_504c; // "SMPL"
pub(crate) const STATE_VERSION: u32 = 5;
/// Version 4 had the params before Envelope Curve and Start Delay, which
/// a load of one leaves at their defaults.
pub(crate) const STATE_VERSION_BEFORE_DELAY: u32 = 4;
pub(crate) const PARAM_COUNT_BEFORE_DELAY: u32 = PARAM_ENVELOPE_CURVE;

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
        true
    })
}

/// The live in-session sample format `ClapInstrument::load_sample`
/// sends: `[frame_count: u32 LE][frame_count*2 interleaved f32]`, no
/// magic or params. Used whenever a `.wav` is dropped on a track, so
/// `state_load` must keep recognizing it. The host pre-resamples to the
/// session rate, so the asset's rate is the current session rate.
pub(crate) unsafe fn state_load_raw_pcm(
    inst: &Shared,
    stream: *const ClapIStream,
    frame_count: u32,
) -> bool {
    let frame_count = frame_count as usize;
    let mut byte_buf = vec![0u8; frame_count * 2 * 4];
    if !stream_read_exact(stream, &mut byte_buf) {
        return false;
    }
    let data: Vec<f32> = byte_buf
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect();
    let rate = inst.sample_rate().max(1.0) as u32;
    inst.offer_asset(SampleAsset::new(2, rate, data));
    *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = None;
    true
}

/// The longest sample path a state load accepts: far above any real one,
/// far below a corrupt length's gigabytes.
pub(crate) const MAX_STATE_PATH_BYTES: usize = 1 << 20;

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
        if first_u32 != STATE_MAGIC {
            return state_load_raw_pcm(inst, stream, first_u32);
        }
        let mut version_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut version_buf) {
            return false;
        }
        let version = u32::from_le_bytes(version_buf);
        // Everything is read before anything is applied, so a blob cut
        // short leaves the instance as it was.
        let values = match version {
            STATE_VERSION => read_f64_values::<Shared>(stream),
            STATE_VERSION_BEFORE_DELAY => (0..PARAM_COUNT_BEFORE_DELAY)
                .map(|_| {
                    let mut buf = [0u8; 8];
                    stream_read_exact(stream, &mut buf).then(|| f64::from_le_bytes(buf))
                })
                .collect(),
            _ => return false,
        };
        let Some(mut values) = values else {
            return false;
        };
        values.resize(PARAM_COUNT as usize, f64::NAN);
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
        apply_f64_values(inst, &values);
        if let Some(path) = path {
            // A missing file must not fail the whole load: keep what's loaded
            // and remember the path for a later re-point.
            if let Ok(asset) = load_audio_file(&path) {
                inst.offer_asset(asset);
            }
            *inst.sample_path.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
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
