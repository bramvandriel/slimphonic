//! The bundled Drum Kit, a CLAP instrument in Rust: 16 one-shot sample
//! pads (MIDI notes 36..=51, pad 1 = note 36), each with volume/pan/
//! tune/choke group, summed through Warmth (`saturation::warm`) then
//! Glue (`compressor`). No native GUI; `ui/drumkit_ui.rs` draws the
//! panel. One sample per pad, no velocity layers (deferred). Note-off
//! is per pad: a one-shot by default, or "Note-off stops sample" chokes
//! it; a choke group or `CLAP_EVENT_NOTE_CHOKE` always stops it. Note
//! events are bucketed by sample offset and rendered in segments;
//! param events stay block-granular.
//!
//! Real-time safety: every parameter is an atomic. A pad's sample is
//! decoded on the main thread (`load_pad`) and handed to `process`
//! through that pad's `rt_handoff::Mailbox`; the replaced one comes back
//! to `on_main_thread` to be freed, so `process` never allocates or frees
//! for it (see `PluginInstance`).
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_drumkit.so drumkit.clap.tmp && mv drumkit.clap.tmp drumkit.clap

use clap_abi::*;
use resampling::{playback_ratio, AdsrParams, InterpolationQuality, VoicePool};
use rt_handoff::Mailbox;
use sample_asset::SampleAsset;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[cfg(test)]
mod alloc_tracking;

/// `#[cfg(test)]`-only counting allocator -- see `alloc_tracking`'s own
/// doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

const PAD_COUNT: usize = 16;
/// Pad 1 = MIDI note 36 (the MPC/Maschine low-note layout), ascending
/// through pad 16 = note 51.
const FIRST_PAD_NOTE: u8 = 36;
/// Upper bound on frames per block; scratch is sized once.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Overlapping hits one pad sustains before the oldest is stolen.
const PAD_VOICE_CAPACITY: usize = 4;
/// Each pad's `VoicePool` has one fixed note; choking it is "stop
/// everything on this pad".
const PAD_VOICE_NOTE: u8 = 0;

// Params: pad params are interleaved (`pad_index * 4 + slot`); Glue and
// Warmth follow.

const SLOT_VOLUME_DB: u32 = 0;
const SLOT_PAN: u32 = 1;
const SLOT_TUNE_SEMITONES: u32 = 2;
const SLOT_CHOKE_GROUP: u32 = 3;
const SLOTS_PER_PAD: u32 = 4;
const GLUE_PARAM_ID: u32 = (PAD_COUNT as u32) * SLOTS_PER_PAD;
const WARMTH_PARAM_ID: u32 = GLUE_PARAM_ID + 1;
/// One bool param per pad, appended after `WARMTH_PARAM_ID`; see the
/// module doc on note-off behavior.
const CHOKE_ON_RELEASE_BASE_ID: u32 = WARMTH_PARAM_ID + 1;
const TOTAL_PARAM_COUNT: u32 = CHOKE_ON_RELEASE_BASE_ID + PAD_COUNT as u32;

const VOLUME_MIN_DB: f64 = -60.0;
const VOLUME_MAX_DB: f64 = 12.0;
const TUNE_MIN_SEMITONES: f64 = -24.0;
const TUNE_MAX_SEMITONES: f64 = 24.0;
/// Matches `name_color::MAX_CHOKE_GROUPS` on the host side.
const MAX_CHOKE_GROUP: f64 = 16.0;

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A plain linear pan split (not equal-power): a per-pad placement knob,
/// not a mix-bus panner.
fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan.max(0.0)).min(1.0), (1.0 + pan.min(0.0)).min(1.0))
}

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len().saturating_sub(1));
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

fn load_audio_file(path: &str) -> Result<SampleAsset, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
    {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("unrecognized audio format: {e}"))?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("no supported audio track found in this file")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let mut interleaved: Vec<f32> = Vec::new();
    let mut src_rate: Option<u32> = None;
    let mut channels: usize = 1;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let spec = *decoded.spec();
        src_rate.get_or_insert(spec.rate);
        channels = spec.channels.count().clamp(1, 2);
        let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sample_buf.copy_interleaved_ref(decoded);
        let samples = sample_buf.samples();
        let src_channels = spec.channels.count().max(1);
        for frame in samples.chunks(src_channels) {
            if channels == 1 {
                interleaved.push(frame[0]);
            } else {
                interleaved.push(frame[0]);
                interleaved.push(frame[1]);
            }
        }
    }

    let src_rate = src_rate.ok_or("file contained no decodable audio")?;
    // See the identical check in slimphonic_sampler's own copy of this
    // decode function (plans/20260924.UntrustedInputHardening.md):
    // `src_rate` alone doesn't guarantee `interleaved` is non-empty.
    if interleaved.is_empty() {
        return Err("file contained no audio data".to_string());
    }
    Ok(SampleAsset::new(channels as u16, src_rate, interleaved))
}

/// The loaded file's stem, for `clap.note-name`, so the piano roll shows
/// "Kick" rather than a pad number.
fn sample_display_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

// Pad state

/// One pad's parameters, as atomics: written by param events,
/// `params_flush` and `state_load`, read by `process` and the main-thread
/// getters.
struct PadParams {
    volume_db: AtomicF32,
    pan: AtomicF32,
    tune_semitones: AtomicF32,
    choke_group: AtomicF32,
    /// `0.0` = one-shot (note-off is a no-op); `>= 0.5` = note-off chokes
    /// this pad.
    choke_on_release: AtomicF32,
}

impl PadParams {
    fn new() -> Self {
        Self {
            volume_db: AtomicF32::new(0.0),
            pan: AtomicF32::new(0.0),
            tune_semitones: AtomicF32::new(0.0),
            choke_group: AtomicF32::new(0.0),
            choke_on_release: AtomicF32::new(0.0),
        }
    }
}

/// A pad's display name and file, the main thread's own copy: what
/// `note_name_get`, `set_pad_name` and `state_save` use.
#[derive(Default)]
struct PadInfo {
    sample_path: Option<String>,
    sample_name: String,
    /// The path the last state load couldn't load onto this pad (see
    /// `get_unloaded_path`); cleared by any later load or clear. Saved
    /// back in its place, so the reference survives; the pad stays silent.
    unloaded_path: Option<String>,
}

/// A pad's playing state; audio thread only (see `audio_of`).
struct PadVoice {
    sample: Option<SampleAsset>,
    voice_pool: VoicePool,
}

impl PadVoice {
    fn trigger(&mut self, params: &PadParams, sample_rate: f64, velocity: f32) {
        let Some(sample) = &self.sample else { return };
        let tuning_ratio = playback_ratio(0, 0, false, params.tune_semitones.get().round(), 0.0);
        let sample_rate_ratio = sample.sample_rate as f32 / sample_rate.max(1.0) as f32;
        let ratio = tuning_ratio * sample_rate_ratio;
        // Near-instant attack (no click) then full sustain: a one-shot plays
        // until the sample runs out.
        let envelope = AdsrParams {
            attack_secs: 0.001,
            attack_tension: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.0,
            decay_tension: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            release_tension: 0.0,
        };
        self.voice_pool
            .note_on(PAD_VOICE_NOTE, 0, ratio, envelope, velocity);
    }

    fn choke(&mut self) {
        self.voice_pool.choke(PAD_VOICE_NOTE);
    }
}

/// A newly decoded pad sample on its way from `load_pad` (main thread) to
/// `process` through that pad's `Shared::swaps` mailbox, with a voice pool
/// built off the audio thread; after the swap the same box carries the
/// replaced ones back to be freed on the main thread.
struct PadSwap {
    sample: Option<SampleAsset>,
    voice_pool: VoicePool,
}

/// Live `PadSwap`s, so a test can prove none leak.
#[cfg(test)]
static LIVE_PAD_SWAPS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(test)]
impl Drop for PadSwap {
    fn drop(&mut self) {
        LIVE_PAD_SWAPS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One bucketed note event within a block, kept alongside its own
/// sample offset (`AudioState::segments`) so the block renders in
/// offset-aligned segments. Module scope so `segments` can persist and be
/// drained rather than reallocated every block.
enum PadEvent {
    // The note's normalized velocity, carried to the voice's gain.
    NoteOn { pad_index: usize, velocity: f32 },
    NoteOff { pad_index: usize },
    ChokeAll,
}

/// What both threads touch: atomics, per-pad mailboxes, and a `Mutex`
/// only the main thread locks.
struct Shared {
    pads: Vec<PadParams>, // len == PAD_COUNT
    glue_amount: AtomicF32,
    warmth_amount: AtomicF32,
    /// The rate `activate` last got (`f64` bits), for main-thread callers.
    sample_rate_bits: AtomicU64,
    /// One per pad.
    swaps: Vec<Mailbox<PadSwap>>,
    /// Main thread only.
    pad_info: Mutex<Vec<PadInfo>>,
}

/// What only the audio-thread callbacks touch: the samples and voices,
/// the choke actions and the Glue compressor's state.
struct AudioState {
    sample_rate: f64,
    pads: Vec<PadVoice>, // len == PAD_COUNT
    compressor: compressor::Compressor,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// Per-block scratch for `plugin_process` -- persisted and fully
    /// drained (never reallocated) each call via `mem::take` and back.
    segments: Vec<(u32, PadEvent)>,
}

/// The instance behind `plugin_data`, split by who may touch what (see
/// the `Sync` argument below). No `&mut PluginInstance` is ever formed.
struct PluginInstance {
    /// The host, for `request_callback`; null in unit tests.
    host: *const ClapHost,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `host` is an immutable pointer the host keeps valid for the
// plugin's lifetime, and `clap_host::request_callback` is `[thread-safe]`.
// `shared` is atomics, `Mailbox`es and a `Mutex`, all `Sync`. `audio` is
// only ever dereferenced through `audio_of`, and only from `process` and
// `reset` (audio thread) or from `activate`/`deactivate`/`destroy` (main
// thread, while no processing can happen). CLAP never runs two of those
// at once, so at most one `&mut AudioState` exists at any time, and none
// of the main-thread callbacks that may run alongside `process`
// (`params.*`, `state.*`, `note-name.get`, the drumkit-pad extension,
// `on_main_thread`) touches `audio`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        Self {
            host,
            shared: Shared {
                pads: (0..PAD_COUNT).map(|_| PadParams::new()).collect(),
                glue_amount: AtomicF32::new(0.0),
                warmth_amount: AtomicF32::new(0.0),
                sample_rate_bits: AtomicU64::new(f64::to_bits(sample_rate)),
                swaps: (0..PAD_COUNT).map(|_| Mailbox::new()).collect(),
                pad_info: Mutex::new((0..PAD_COUNT).map(|_| PadInfo::default()).collect()),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate,
                pads: (0..PAD_COUNT)
                    .map(|_| PadVoice {
                        sample: None,
                        voice_pool: VoicePool::new(PAD_VOICE_CAPACITY, sample_rate as f32),
                    })
                    .collect(),
                compressor: compressor::Compressor::new(sample_rate as f32),
                scratch_l: vec![0.0; MAX_BLOCK_FRAMES],
                scratch_r: vec![0.0; MAX_BLOCK_FRAMES],
                segments: Vec::new(),
            }),
        }
    }

    fn pad_info(&self) -> std::sync::MutexGuard<'_, Vec<PadInfo>> {
        self.shared
            .pad_info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        let shared = &self.shared;
        if id == GLUE_PARAM_ID {
            return Some(shared.glue_amount.get() as f64);
        }
        if id == WARMTH_PARAM_ID {
            return Some(shared.warmth_amount.get() as f64);
        }
        if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&id) {
            let pad = shared.pads.get((id - CHOKE_ON_RELEASE_BASE_ID) as usize)?;
            return Some(pad.choke_on_release.get() as f64);
        }
        let pad = shared.pads.get((id / SLOTS_PER_PAD) as usize)?;
        Some(match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => pad.volume_db.get() as f64,
            SLOT_PAN => pad.pan.get() as f64,
            SLOT_TUNE_SEMITONES => pad.tune_semitones.get() as f64,
            SLOT_CHOKE_GROUP => pad.choke_group.get() as f64,
            _ => return None,
        })
    }

    fn apply_param_value(&self, id: u32, value: f64) {
        let shared = &self.shared;
        let v = value as f32;
        if id == GLUE_PARAM_ID {
            shared.glue_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if id == WARMTH_PARAM_ID {
            shared.warmth_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&id) {
            if let Some(pad) = shared.pads.get((id - CHOKE_ON_RELEASE_BASE_ID) as usize) {
                pad.choke_on_release.set(if v >= 0.5 { 1.0 } else { 0.0 });
            }
            return;
        }
        let Some(pad) = shared.pads.get((id / SLOTS_PER_PAD) as usize) else {
            return;
        };
        match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => pad.volume_db.set(v),
            SLOT_PAN => pad.pan.set(v),
            SLOT_TUNE_SEMITONES => pad.tune_semitones.set(v),
            SLOT_CHOKE_GROUP => pad
                .choke_group
                .set(v.round().clamp(0.0, MAX_CHOKE_GROUP as f32)),
            _ => {}
        }
    }

    /// Loads `path` onto `pad_index` (main thread only): decodes here and
    /// hands the sample to `process` through the pad's mailbox; `false`
    /// for a bad index or an undecodable file, leaving the pad untouched.
    fn load_pad(&self, pad_index: usize, path: &str) -> bool {
        if pad_index >= PAD_COUNT {
            return false;
        }
        let Ok(asset) = load_audio_file(path) else {
            return false;
        };
        self.offer_pad(pad_index, Some((asset, path)));
        true
    }

    /// Empties `pad_index` if it holds a sample (main thread only), so a
    /// loaded state with no sample on that pad really has none.
    fn clear_pad(&self, pad_index: usize) {
        if self.pad_info()[pad_index].sample_path.is_some() {
            self.offer_pad(pad_index, None);
        }
    }

    /// Hands `pad_index` its new sample (or none) through its mailbox and
    /// updates the main-thread mirror. `pad_index` must be in range.
    fn offer_pad(&self, pad_index: usize, sample: Option<(SampleAsset, &str)>) {
        let swap = &self.shared.swaps[pad_index];
        swap.collect_retired();
        let sample_rate = f64::from_bits(self.shared.sample_rate_bits.load(Ordering::Relaxed));
        let (asset, path) = sample.unzip();
        #[cfg(test)]
        LIVE_PAD_SWAPS.fetch_add(1, Ordering::Relaxed);
        swap.offer(Box::new(PadSwap {
            sample: asset,
            voice_pool: VoicePool::new(PAD_VOICE_CAPACITY, sample_rate as f32),
        }));
        let mut info = self.pad_info();
        info[pad_index].sample_name = path.map(sample_display_name).unwrap_or_default();
        info[pad_index].sample_path = path.map(str::to_string);
        info[pad_index].unloaded_path = None;
    }

    /// Overrides `pad_index`'s display name (see `set_pad_name` in
    /// `crates/clap_abi`); `note_name_get` reads it fresh. Main thread.
    fn set_pad_name(&self, pad_index: usize, name: &str) -> bool {
        let mut info = self.pad_info();
        let Some(pad) = info.get_mut(pad_index) else {
            return false;
        };
        pad.sample_name = name.to_string();
        true
    }

    /// Installs every pending pad sample by swapping, retiring the replaced
    /// ones; returns whether any was installed. Audio-thread state.
    fn install_pending_swaps(&self, audio: &mut AudioState) -> bool {
        let mut installed = false;
        for (mailbox, pad) in self.shared.swaps.iter().zip(audio.pads.iter_mut()) {
            let Some(mut swap) = mailbox.take() else {
                continue;
            };
            std::mem::swap(&mut pad.sample, &mut swap.sample);
            std::mem::swap(&mut pad.voice_pool, &mut swap.voice_pool);
            pad.voice_pool.set_sample_rate(audio.sample_rate as f32);
            mailbox.retire(swap);
            installed = true;
        }
        installed
    }

    /// Frees whatever `process` retired. Main thread.
    fn collect_retired(&self) {
        for mailbox in &self.shared.swaps {
            mailbox.collect_retired();
        }
    }

    /// Asks the host for `on_main_thread`, where retired pads are freed.
    fn request_main_thread_callback(&self) {
        if !self.host.is_null() {
            // SAFETY: the host outlives the plugin; `request_callback` is
            // `[thread-safe]`.
            unsafe { ((*self.host).request_callback)(self.host) };
        }
    }

    fn request_restart_if_needed(&self) {
        // A named seam for a future param that needs a host callback.
    }
}

// process()

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`
/// and `process` (see `PluginInstance`'s `Sync` argument), and only once
/// per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
        drop(inst);
        clap_abi::drop_guarded_plugin(plugin);
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = shared_of(plugin);
        let audio = audio_of(plugin);
        audio.sample_rate = sample_rate.max(1.0);
        inst.shared
            .sample_rate_bits
            .store(audio.sample_rate.to_bits(), Ordering::Relaxed);
        for pad in &mut audio.pads {
            pad.voice_pool = VoicePool::new(PAD_VOICE_CAPACITY, audio.sample_rate as f32);
        }
        audio.compressor = compressor::Compressor::new(audio.sample_rate as f32);
        // Pads loaded before activation; main thread, so collected at once.
        inst.install_pending_swaps(audio);
        inst.collect_retired();
        true
    })
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let audio = audio_of(plugin);
        for pad in &mut audio.pads {
            pad.choke();
        }
        audio.compressor.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared_inst = shared_of(plugin);
        let shared = &shared_inst.shared;
        let inst = audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        // Pad samples `load_pad` decoded on the main thread: installed by
        // swapping, the replaced ones handed back to be freed there.
        if shared_inst.install_pending_swaps(inst) {
            shared_inst.request_main_thread_callback();
        }

        if proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        if output.channel_count < 2 || output.data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);
        out_l.fill(0.0);
        out_r.fill(0.0);

        // Note events bucketed by sample offset, applied between render
        // segments; `PARAM_VALUE` stays block-granular. `inst.segments` is
        // always fully drained below, so it's already empty here on every
        // call -- no separate clear needed.
        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            let n = (events.size)(proc.in_events);
            for i in 0..n {
                let header = (events.get)(proc.in_events, i);
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                match (*header).event_type {
                    CLAP_EVENT_PARAM_VALUE => {
                        let ev = &*(header as *const ClapEventParamValue);
                        shared_inst.apply_param_value(ev.param_id, ev.value);
                    }
                    CLAP_EVENT_NOTE_ON => {
                        let ev = &*(header as *const ClapEventNote);
                        if ev.key >= FIRST_PAD_NOTE as i16
                            && (ev.key as usize) < FIRST_PAD_NOTE as usize + PAD_COUNT
                        {
                            let pad_index = (ev.key - FIRST_PAD_NOTE as i16) as usize;
                            // Clamped defensively: FFI-sourced.
                            let velocity = (ev.velocity as f32).clamp(0.0, 1.0);
                            inst.segments.push((
                                (*header).time,
                                PadEvent::NoteOn {
                                    pad_index,
                                    velocity,
                                },
                            ));
                        }
                    }
                    CLAP_EVENT_NOTE_OFF => {
                        let ev = &*(header as *const ClapEventNote);
                        if ev.key >= FIRST_PAD_NOTE as i16
                            && (ev.key as usize) < FIRST_PAD_NOTE as usize + PAD_COUNT
                        {
                            let pad_index = (ev.key - FIRST_PAD_NOTE as i16) as usize;
                            inst.segments
                                .push(((*header).time, PadEvent::NoteOff { pad_index }));
                        }
                    }
                    CLAP_EVENT_NOTE_CHOKE => {
                        inst.segments.push(((*header).time, PadEvent::ChokeAll));
                    }
                    _ => {}
                }
            }
        }
        inst.segments.sort_by_key(|(time, _)| *time);

        let mut cursor = 0u32;
        // Moved out of `inst` for the rest of this function -- see the
        // Sampler's own identical `mem::take` reasoning (`render_pads_
        // segment` below takes `&mut PluginInstance` as a whole, which the
        // borrow checker can't reconcile with also holding a live borrow
        // into `inst.segments` across that call).
        let mut segments = std::mem::take(&mut inst.segments);
        for (time, event) in segments.drain(..) {
            let time = time.min(frame_count as u32);
            if time > cursor {
                render_pads_segment(inst, shared, cursor as usize, time as usize, out_l, out_r);
            }
            match event {
                PadEvent::NoteOn {
                    pad_index,
                    velocity,
                } => {
                    let group = shared.pads[pad_index].choke_group.get();
                    if group > 0.0 {
                        for j in 0..PAD_COUNT {
                            if j != pad_index && shared.pads[j].choke_group.get() == group {
                                inst.pads[j].choke();
                            }
                        }
                    }
                    let sample_rate = inst.sample_rate;
                    inst.pads[pad_index].trigger(&shared.pads[pad_index], sample_rate, velocity);
                }
                // A no-op unless this pad's own "Note-off stops sample" is
                // on — see this file's own top-of-file doc comment.
                PadEvent::NoteOff { pad_index } => {
                    if shared.pads[pad_index].choke_on_release.get() >= 0.5 {
                        inst.pads[pad_index].choke();
                    }
                }
                PadEvent::ChokeAll => {
                    for pad in &mut inst.pads {
                        pad.choke();
                    }
                }
            }
            cursor = time;
        }
        if (cursor as usize) < frame_count {
            render_pads_segment(inst, shared, cursor as usize, frame_count, out_l, out_r);
        }
        // Fully drained by now; moved back so next block's growth (if any)
        // builds on today's capacity instead of starting from zero.
        inst.segments = segments;

        let warmth = (shared.warmth_amount.get() / 100.0).clamp(0.0, 1.0);
        if warmth > 0.0 {
            for i in 0..frame_count {
                out_l[i] = saturation::warm(out_l[i], warmth);
                out_r[i] = saturation::warm(out_r[i], warmth);
            }
        }

        let glue = (shared.glue_amount.get() / 100.0).clamp(0.0, 1.0);
        if glue > 0.0 {
            // A fixed glue recipe (4:1, 25ms attack, 120ms release, -18dB
            // threshold); the knob only scales `mix`.
            for i in 0..frame_count {
                inst.compressor.process_stereo(
                    &mut out_l[i],
                    &mut out_r[i],
                    -18.0,
                    4.0,
                    25.0,
                    120.0,
                    3.0,
                    glue,
                );
            }
        }

        CLAP_PROCESS_CONTINUE
    })
}

/// Renders every pad with an active voice into `[start, end)` of the
/// shared bus (added in); the per-segment unit between events. An empty
/// segment costs nothing.
fn render_pads_segment(
    inst: &mut AudioState,
    shared: &Shared,
    start: usize,
    end: usize,
    out_l: &mut [f32],
    out_r: &mut [f32],
) {
    if start >= end {
        return;
    }
    for (pad, params) in inst.pads.iter_mut().zip(&shared.pads) {
        if pad.voice_pool.active_voice_count() == 0 {
            continue;
        }
        let Some(sample) = &pad.sample else { continue };
        let len = end - start;
        let scratch_l = &mut inst.scratch_l[..len];
        let scratch_r = &mut inst.scratch_r[..len];
        scratch_l.fill(0.0);
        scratch_r.fill(0.0);
        let right_channel = if sample.channels >= 2 { 1 } else { 0 };
        let left_source = sample_asset::SampleAssetChannel {
            asset: sample,
            channel: 0,
        };
        let right_source = sample_asset::SampleAssetChannel {
            asset: sample,
            channel: right_channel,
        };
        pad.voice_pool.render_stereo(
            &left_source,
            &right_source,
            InterpolationQuality::Cubic,
            scratch_l,
            scratch_r,
        );

        let (gain_l, gain_r) = pan_gains(params.pan.get());
        let vol = db_to_linear(params.volume_db.get());
        for i in 0..len {
            out_l[start + i] += scratch_l[i] * vol * gain_l;
            out_r[start + i] += scratch_r[i] * vol * gain_r;
        }
    }
}

// clap.audio-ports: one stereo output, no input

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 0 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, "Output");
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 1 } else { 0 })
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if !is_input || index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Pads");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.note-name: every pad reports its name at its trigger key.

unsafe extern "C" fn note_name_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || PAD_COUNT as u32)
}

unsafe extern "C" fn note_name_get(
    plugin: *const ClapPlugin,
    index: u32,
    out: *mut ClapNoteName,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let info = shared_of(plugin).pad_info();
        let Some(pad) = info.get(index as usize) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let name = if pad.sample_name.is_empty() {
            format!("Pad {}", index + 1)
        } else {
            pad.sample_name.clone()
        };
        let out = &mut *out;
        write_c_string(
            std::slice::from_raw_parts_mut(out.name.as_mut_ptr(), out.name.len()),
            &name,
        );
        out.port = -1;
        out.key = FIRST_PAD_NOTE as i16 + index as i16;
        out.channel = -1;
        true
    })
}

static NOTE_NAME_EXT: ClapPluginNoteName = ClapPluginNoteName {
    count: note_name_count,
    get: note_name_get,
};

// com.slimphonic.drumkit.pad: load a file onto one pad

unsafe extern "C" fn drumkit_pad_load(
    plugin: *const ClapPlugin,
    pad_index: u32,
    path: *const u8,
    path_len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if path.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(path, path_len as usize);
        let Ok(path) = std::str::from_utf8(bytes) else {
            return false;
        };
        shared_of(plugin).load_pad(pad_index as usize, path)
    })
}

unsafe extern "C" fn drumkit_pad_set_name(
    plugin: *const ClapPlugin,
    pad_index: u32,
    name: *const u8,
    name_len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if name.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(name, name_len as usize);
        let Ok(name) = std::str::from_utf8(bytes) else {
            return false;
        };
        shared_of(plugin).set_pad_name(pad_index as usize, name)
    })
}

unsafe extern "C" fn drumkit_pad_get_unloaded_path(
    plugin: *const ClapPlugin,
    pad_index: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let info = shared_of(plugin).pad_info();
        let Some(path) = info
            .get(pad_index as usize)
            .and_then(|pad| pad.unloaded_path.as_deref())
        else {
            return 0;
        };
        if !out.is_null() {
            let n = path.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(path.as_ptr(), out, n);
        }
        path.len() as u32
    })
}

static DRUMKIT_PAD_EXT: ClapPluginDrumkitPad = ClapPluginDrumkitPad {
    load_pad: drumkit_pad_load,
    set_pad_name: drumkit_pad_set_name,
    get_unloaded_path: drumkit_pad_get_unloaded_path,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || TOTAL_PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if index >= TOTAL_PARAM_COUNT || info.is_null() {
            return false;
        }
        let id = index;
        let info = &mut *info;
        info.id = id;
        info.cookie = std::ptr::null_mut();

        if id == GLUE_PARAM_ID {
            write_c_string(&mut info.name, "Glue");
            write_c_string(&mut info.module, "");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = 0.0;
            info.max_value = 100.0;
            info.default_value = 0.0;
            return true;
        }
        if id == WARMTH_PARAM_ID {
            write_c_string(&mut info.name, "Warmth");
            write_c_string(&mut info.module, "");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = 0.0;
            info.max_value = 100.0;
            info.default_value = 0.0;
            return true;
        }
        if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&id) {
            let pad = id - CHOKE_ON_RELEASE_BASE_ID;
            write_c_string(&mut info.module, &format!("Pad {}", pad + 1));
            write_c_string(
                &mut info.name,
                &format!("Pad {} Note-Off Stops Sample", pad + 1),
            );
            // Not automatable — same reasoning as `SLOT_CHOKE_GROUP` below:
            // a structural playback-mode choice, not a performance knob.
            info.flags = CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            info.default_value = 0.0;
            return true;
        }

        let pad = id / SLOTS_PER_PAD;
        write_c_string(&mut info.module, &format!("Pad {}", pad + 1));
        match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => {
                write_c_string(&mut info.name, &format!("Pad {} Volume", pad + 1));
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = VOLUME_MIN_DB;
                info.max_value = VOLUME_MAX_DB;
                info.default_value = 0.0;
            }
            SLOT_PAN => {
                write_c_string(&mut info.name, &format!("Pad {} Pan", pad + 1));
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = -1.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
            }
            SLOT_TUNE_SEMITONES => {
                write_c_string(&mut info.name, &format!("Pad {} Tune", pad + 1));
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = TUNE_MIN_SEMITONES;
                info.max_value = TUNE_MAX_SEMITONES;
                info.default_value = 0.0;
            }
            SLOT_CHOKE_GROUP => {
                write_c_string(&mut info.name, &format!("Pad {} Choke Group", pad + 1));
                // Not automatable: a structural routing choice.
                info.flags = CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = MAX_CHOKE_GROUP;
                info.default_value = 0.0;
            }
            _ => return false,
        }
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || match shared_of(plugin).param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let text = if param_id == GLUE_PARAM_ID || param_id == WARMTH_PARAM_ID {
            format!("{value:.0}%")
        } else if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&param_id) {
            if value >= 0.5 {
                "On".to_string()
            } else {
                "Off".to_string()
            }
        } else {
            match param_id % SLOTS_PER_PAD {
                SLOT_VOLUME_DB => format!("{value:+.1} dB"),
                SLOT_PAN => format!("{value:+.2}"),
                SLOT_TUNE_SEMITONES => format!("{value:+.0} st"),
                SLOT_CHOKE_GROUP => {
                    if value <= 0.0 {
                        "None".to_string()
                    } else {
                        format!("Group {}", value.round() as i32)
                    }
                }
                _ => return false,
            }
        };
        if out_buf.is_null() {
            return false;
        }
        let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
        let bytes = text.as_bytes();
        let n = bytes.len().min(out.len().saturating_sub(1));
        out[..n].copy_from_slice(&bytes[..n]);
        if n < out.len() {
            out[n] = 0;
        }
        true
    })
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Ok(text) = CStr::from_ptr(text).to_str() else {
            return false;
        };
        let numeric: String = text
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
            .collect();
        match numeric.parse::<f64>() {
            Ok(v) => {
                *out_value = v;
                true
            }
            Err(_) => false,
        }
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        if in_events.is_null() {
            return;
        }
        // Either thread; touches only the param atomics.
        let inst = shared_of(plugin);
        let events = &*in_events;
        let n = (events.size)(in_events);
        for i in 0..n {
            let header = (events.get)(in_events, i);
            if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            inst.apply_param_value(ev.param_id, ev.value);
        }
        inst.request_restart_if_needed();
    })
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// clap.state: magic + version + every param's f64 in id order + each
// pad's sample path (empty = none).

const STATE_MAGIC: u32 = 0x444B_5453; // "STKD" little-endian, a
                                      // recognizable, unlikely-to-collide tag
const STATE_VERSION: u32 = 2;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = shared_of(plugin);
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..TOTAL_PARAM_COUNT {
            let value = inst.param_value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        for pad in inst.pad_info().iter() {
            // A pad whose file was missing at load keeps its reference, so
            // saving before the file is back doesn't lose it.
            let path = pad.sample_path.as_deref().or(pad.unloaded_path.as_deref());
            let path_bytes = path.unwrap_or("").as_bytes();
            if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes())
                || !stream_write_all(stream, path_bytes)
            {
                return false;
            }
        }
        true
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly while `process` runs: decodes here and hands
        // each pad over through its mailbox, never touching `audio`.
        let inst = shared_of(plugin);
        inst.collect_retired();
        let mut header = [0u8; 8];
        if !stream_read_exact(stream, &mut header) {
            return false;
        }
        let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if magic != STATE_MAGIC || version != STATE_VERSION {
            return false; // an unrecognized/future format — decline rather than misread it
        }
        for id in 0..TOTAL_PARAM_COUNT {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            inst.apply_param_value(id, f64::from_le_bytes(buf));
        }
        for pad_index in 0..PAD_COUNT {
            let mut len_buf = [0u8; 4];
            if !stream_read_exact(stream, &mut len_buf) {
                return false;
            }
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut path_buf = vec![0u8; len];
            if !stream_read_exact(stream, &mut path_buf) {
                return false;
            }
            // A pad with no sample, or one whose file can't be decoded, ends
            // up empty, as on a fresh instance.
            let path = String::from_utf8_lossy(&path_buf).into_owned();
            let loaded = !path.is_empty()
                && std::str::from_utf8(&path_buf).is_ok()
                && inst.load_pad(pad_index, &path);
            if !loaded {
                inst.clear_pad(pad_index);
                // After `clear_pad`, which resets it.
                inst.pad_info()[pad_index].unloaded_path = (!path.is_empty()).then_some(path);
            }
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.drumkit";
const PLUGIN_NAME: &CStr = c"Slim Drum Kit";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr =
    c"A 16-pad one-shot drum sampler with Glue compression and Warmth saturation";
const FEATURE_INSTRUMENT: &CStr = c"instrument";
const FEATURE_DRUM: &CStr = c"drum-machine";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_INSTRUMENT.as_ptr(),
            FEATURE_DRUM.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
        DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
    })
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
            return std::ptr::null();
        };
        if id != PLUGIN_ID.to_str().unwrap() {
            return std::ptr::null();
        }
        let instance = Box::new(PluginInstance::new(host));
        let plugin = ClapPlugin {
            desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
            plugin_data: Box::into_raw(instance) as *mut c_void,
            init: plugin_init,
            destroy: plugin_destroy,
            activate: plugin_activate,
            deactivate: plugin_deactivate,
            start_processing: plugin_start_processing,
            stop_processing: plugin_stop_processing,
            reset: plugin_reset,
            process: plugin_process,
            get_extension: plugin_get_extension,
            on_main_thread: plugin_on_main_thread,
        };
        clap_abi::into_guarded_plugin(plugin)
    })
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn entry_deinit() {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
        if id == CLAP_PLUGIN_FACTORY_ID {
            &FACTORY as *const ClapPluginFactory as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_NOTE_PORTS {
            &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
        } else if id == CLAP_EXT_NOTE_NAME {
            &NOTE_NAME_EXT as *const ClapPluginNoteName as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_DRUMKIT_PAD {
            &DRUMKIT_PAD_EXT as *const ClapPluginDrumkitPad as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

/// Frees what `process` retired (see `PluginInstance::install_pending_swaps`).
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        shared_of(plugin).collect_retired();
    })
}

/// The one symbol a CLAP host looks for by name (`b"clap_entry\0"`) in
/// a `.clap` file — a `static`, not a function, per the CLAP spec.
#[no_mangle]
#[allow(non_upper_case_globals)]
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

#[cfg(test)]
mod scratch_alloc_tests {
    use super::*;

    /// The bug this guards: `segments` used to be a local `Vec::new()`
    /// rebuilt every `plugin_process` call (found by an adversarial
    /// performance review). Now it's a persisted `PluginInstance`
    /// field, moved out via `mem::take` and back rather than
    /// reallocated. Exercises the same push/drain/mem::take cycle
    /// directly on the field, rather than through the full C-ABI
    /// `plugin_process` entry point (no existing harness for that in
    /// this crate).
    #[test]
    fn segments_does_not_reallocate_once_warmed_up() {
        let mut instance = PluginInstance::new(std::ptr::null());
        let inst = instance.audio.get_mut();

        // Warm-up: the Vec grows once, deliberately excluded from the
        // count.
        inst.segments.push((0, PadEvent::ChokeAll));
        let mut segments = std::mem::take(&mut inst.segments);
        segments.clear();
        inst.segments = segments;

        let before = crate::alloc_tracking::thread_alloc_count();
        for _ in 0..50 {
            let mut segments = std::mem::take(&mut inst.segments);
            segments.push((0, PadEvent::ChokeAll));
            for _ in segments.drain(..) {}
            inst.segments = segments;
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated take/push/drain/put-back cycles once segments has grown past zero capacity once");
    }
}

/// Pad loading (`PadSwap` through `Shared::swaps`) driven through the
/// real C ABI, with a stub host.
#[cfg(test)]
mod handoff_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;

    /// Tests that count `LIVE_PAD_SWAPS` run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    static CALLBACK_REQUESTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn host_get_extension(_: *const ClapHost, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }
    unsafe extern "C" fn host_noop(_: *const ClapHost) {}
    unsafe extern "C" fn host_request_callback(_: *const ClapHost) {
        CALLBACK_REQUESTS.fetch_add(1, Ordering::Relaxed);
    }

    /// A created, activated, processing plugin; `destroy` on drop.
    struct Plugin {
        ptr: *const ClapPlugin,
        _host: Box<ClapHost>,
    }
    unsafe impl Send for Plugin {}
    unsafe impl Sync for Plugin {}

    impl Plugin {
        fn new() -> Self {
            let host = Box::new(ClapHost {
                clap_version: CLAP_VERSION,
                host_data: std::ptr::null_mut(),
                name: std::ptr::null(),
                vendor: std::ptr::null(),
                url: std::ptr::null(),
                version: std::ptr::null(),
                get_extension: host_get_extension,
                request_restart: host_noop,
                request_process: host_noop,
                request_callback: host_request_callback,
            });
            unsafe {
                let ptr = factory_create_plugin(std::ptr::null(), &*host, PLUGIN_ID.as_ptr());
                assert!(!ptr.is_null());
                assert!(((*ptr).init)(ptr));
                assert!(((*ptr).activate)(ptr, 48_000.0, 1, 512));
                assert!(((*ptr).start_processing)(ptr));
                Self { ptr, _host: host }
            }
        }

        /// One block into caller-owned buffers, with note-ons for `keys`.
        fn process_into(&self, l: &mut [f32], r: &mut [f32], keys: &[i16]) {
            let note = |key: i16| ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: CLAP_EVENT_NOTE_ON,
                    flags: 0,
                },
                note_id: -1,
                port_index: 0,
                channel: 0,
                key,
                velocity: 1.0,
            };
            let mut notes = [note(0), note(0), note(0), note(0)];
            let count = keys.len().min(notes.len());
            for (note, &key) in notes.iter_mut().zip(keys) {
                note.key = key;
            }
            struct Events<'a>(&'a [ClapEventNote]);
            unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
                let events = &*((*list).ctx as *const Events);
                events.0.len() as u32
            }
            unsafe extern "C" fn get(
                list: *const ClapInputEvents,
                i: u32,
            ) -> *const ClapEventHeader {
                let events = &*((*list).ctx as *const Events);
                &events.0[i as usize].header
            }
            let events = Events(&notes[..count]);
            let in_events = ClapInputEvents {
                ctx: &events as *const Events as *mut c_void,
                size,
                get,
            };
            let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
            let mut output = ClapAudioBuffer {
                data32: channels.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: 2,
                latency: 0,
                constant_mask: 0,
            };
            let process = ClapProcess {
                steady_time: -1,
                frames_count: l.len() as u32,
                transport: std::ptr::null(),
                audio_inputs: std::ptr::null(),
                audio_outputs: &mut output,
                audio_inputs_count: 0,
                audio_outputs_count: 1,
                in_events: &in_events,
                out_events: std::ptr::null(),
            };
            unsafe { ((*self.ptr).process)(self.ptr, &process) };
        }

        fn load_pad(&self, pad: u32, path: &str) -> bool {
            unsafe { drumkit_pad_load(self.ptr, pad, path.as_ptr(), path.len() as u32) }
        }

        fn note_name(&self, index: u32) -> String {
            let mut out = ClapNoteName {
                name: [0; 256],
                port: 0,
                key: 0,
                channel: 0,
            };
            unsafe {
                assert!(note_name_get(self.ptr, index, &mut out));
                CStr::from_ptr(out.name.as_ptr())
                    .to_string_lossy()
                    .into_owned()
            }
        }

        /// A full `clap.state` blob with default params and `paths` per pad.
        fn state_blob(&self, paths: &[&str; PAD_COUNT]) -> Vec<u8> {
            let defaults = PluginInstance::new(std::ptr::null());
            let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
            bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
            for id in 0..TOTAL_PARAM_COUNT {
                bytes.extend_from_slice(&defaults.param_value(id).unwrap().to_le_bytes());
            }
            for path in paths {
                bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
                bytes.extend_from_slice(path.as_bytes());
            }
            bytes
        }

        fn save_state(&self) -> Vec<u8> {
            unsafe extern "C" fn write(s: *const ClapOStream, buf: *const c_void, n: u64) -> i64 {
                let out = &mut *((*s).ctx as *mut Vec<u8>);
                out.extend_from_slice(std::slice::from_raw_parts(buf as *const u8, n as usize));
                n as i64
            }
            let mut out = Vec::new();
            let stream = ClapOStream {
                ctx: &mut out as *mut Vec<u8> as *mut c_void,
                write,
            };
            assert!(unsafe { state_save(self.ptr, &stream) });
            out
        }

        fn state_load(&self, bytes: &[u8]) -> bool {
            struct Reader<'a>(&'a [u8], usize);
            unsafe extern "C" fn read(s: *const ClapIStream, buf: *mut c_void, n: u64) -> i64 {
                let r = &mut *((*s).ctx as *mut Reader);
                let n = (n as usize).min(r.0.len() - r.1);
                std::ptr::copy_nonoverlapping(r.0[r.1..].as_ptr(), buf as *mut u8, n);
                r.1 += n;
                n as i64
            }
            let mut reader = Reader(bytes, 0);
            let stream = ClapIStream {
                ctx: &mut reader as *mut Reader as *mut c_void,
                read,
            };
            unsafe { state_load(self.ptr, &stream) }
        }

        fn on_main_thread(&self) {
            unsafe { ((*self.ptr).on_main_thread)(self.ptr) };
        }

        fn unloaded_path(&self, pad: u32) -> Option<String> {
            let mut buf = vec![0u8; 4096];
            let n = unsafe {
                drumkit_pad_get_unloaded_path(self.ptr, pad, buf.as_mut_ptr(), buf.len() as u32)
            };
            (n > 0).then(|| String::from_utf8(buf[..n as usize].to_vec()).unwrap())
        }

        fn pad_frames(&self, pad: usize) -> Option<usize> {
            let audio = unsafe { &*shared_of(self.ptr).audio.get() };
            audio.pads[pad].sample.as_ref().map(|s| s.frame_count())
        }
    }

    impl Drop for Plugin {
        fn drop(&mut self) {
            unsafe {
                ((*self.ptr).stop_processing)(self.ptr);
                ((*self.ptr).deactivate)(self.ptr);
                ((*self.ptr).destroy)(self.ptr);
            }
        }
    }

    /// A mono 16-bit WAV of `frames` samples at `value`.
    fn write_wav(path: &std::path::Path, frames: u32, value: i16) {
        let data_len = frames * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..frames {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slim_drumkit_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A loaded state with no sample on a pad, or a sample file that can't
    /// be decoded, empties that pad (as on a fresh instance), so the kit
    /// saved afterwards is the kit that was loaded.
    #[test]
    fn a_state_without_a_usable_pad_sample_clears_that_pad() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("clear");
        let kick = dir.join("kick.wav");
        write_wav(&kick, 2_000, 12_000);
        let kick = kick.to_str().unwrap().to_string();
        let missing = dir.join("missing.wav");
        let missing = missing.to_str().unwrap();
        let plugin = Plugin::new();
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);

        assert!(plugin.load_pad(3, &kick));
        assert!(plugin.load_pad(5, &kick));
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(plugin.pad_frames(3), Some(2_000));
        assert_eq!(plugin.pad_frames(5), Some(2_000));

        let mut paths = [""; PAD_COUNT];
        paths[5] = missing;
        assert!(plugin.state_load(&plugin.state_blob(&paths)));
        plugin.process_into(&mut l, &mut r, &[]);
        plugin.on_main_thread();
        assert_eq!(plugin.pad_frames(3), None, "no sample in the state");
        assert_eq!(plugin.pad_frames(5), None, "an undecodable sample file");
        assert_eq!(plugin.note_name(3), "Pad 4", "back to its default name");
        assert_eq!(plugin.note_name(5), "Pad 6", "back to its default name");

        // The host reads back what couldn't be loaded, to report it.
        assert_eq!(plugin.unloaded_path(3), None, "empty in the state");
        assert_eq!(plugin.unloaded_path(5).as_deref(), Some(missing));
        // The reference survives a save and reload; the pad stays silent.
        let saved = plugin.save_state();
        assert!(plugin.state_load(&saved));
        assert_eq!(plugin.unloaded_path(5).as_deref(), Some(missing));
        assert_eq!(plugin.pad_frames(5), None);
        assert_eq!(plugin.save_state(), saved, "the round trip keeps the path");
        let mut short = [0u8; 4];
        let full = unsafe { drumkit_pad_get_unloaded_path(plugin.ptr, 5, short.as_mut_ptr(), 4) };
        assert_eq!(full as usize, missing.len(), "full length, truncated copy");
        assert_eq!(&short, &missing.as_bytes()[..4]);
        assert!(plugin.load_pad(5, &kick));
        assert_eq!(plugin.unloaded_path(5), None, "a later load clears it");
        let mut expected = [""; PAD_COUNT];
        expected[5] = &kick;
        assert_eq!(
            plugin.save_state(),
            plugin.state_blob(&expected),
            "the loaded sample replaces the missing path"
        );
        let mut paths = [""; PAD_COUNT];
        paths[5] = &kick;
        assert!(plugin.state_load(&plugin.state_blob(&paths)));
        assert_eq!(
            plugin.unloaded_path(5),
            None,
            "a later state load that works"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One thread plays a pattern (with choke groups and Glue/Warmth on)
    /// for ~2 s while another keeps loading pads, loading whole kits via
    /// `state_load`, renaming pads and reading note names and params, as
    /// CLAP allows. Output stays finite, the last loads win, names follow,
    /// and no `PadSwap` leaks.
    #[test]
    fn loading_pads_while_processing_is_safe_and_the_last_load_wins() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let live_before = LIVE_PAD_SWAPS.load(Ordering::Relaxed);
        let dir = temp_dir("handoff");
        let kick = dir.join("kick.wav");
        let snare = dir.join("snare.wav");
        let hat = dir.join("hat.wav");
        write_wav(&kick, 4_000, 12_000);
        write_wav(&snare, 3_000, -9_000);
        write_wav(&hat, 1_500, 5_000);
        let (kick, snare, hat) = (
            kick.to_str().unwrap().to_string(),
            snare.to_str().unwrap().to_string(),
            hat.to_str().unwrap().to_string(),
        );

        let plugin = Arc::new(Plugin::new());
        unsafe {
            let inst = shared_of(plugin.ptr);
            inst.apply_param_value(GLUE_PARAM_ID, 60.0);
            inst.apply_param_value(WARMTH_PARAM_ID, 40.0);
            inst.apply_param_value(SLOT_CHOKE_GROUP, 1.0); // pad 1
            inst.apply_param_value(SLOTS_PER_PAD + SLOT_CHOKE_GROUP, 1.0); // pad 2
        }
        let stop = Arc::new(AtomicBool::new(false));
        let audio = {
            let (plugin, stop) = (plugin.clone(), stop.clone());
            std::thread::spawn(move || {
                let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
                let mut blocks = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let pad = (blocks % 4) as i16;
                    let keys: &[i16] = if blocks.is_multiple_of(3) {
                        &[FIRST_PAD_NOTE as i16 + pad]
                    } else {
                        &[]
                    };
                    plugin.process_into(&mut l, &mut r, keys);
                    assert!(l.iter().chain(&r).all(|s| s.is_finite()));
                    if blocks.is_multiple_of(97) {
                        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
                    }
                    blocks += 1;
                }
                blocks
            })
        };

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut loads = 0u32;
        let mut kit = [""; PAD_COUNT];
        kit[0] = &kick;
        kit[1] = &snare;
        kit[2] = &hat;
        let kit_blob = plugin.state_blob(&kit);
        while std::time::Instant::now() < deadline {
            loads += 1;
            if loads.is_multiple_of(5) {
                assert!(plugin.state_load(&kit_blob));
            } else {
                let path = [&kick, &snare, &hat][(loads % 3) as usize];
                assert!(plugin.load_pad(loads % 4, path));
            }
            let mut out = 0.0;
            for id in 0..TOTAL_PARAM_COUNT {
                unsafe { assert!(params_get_value(plugin.ptr, id, &mut out)) };
            }
            let _ = plugin.note_name(loads % PAD_COUNT as u32);
            plugin.on_main_thread();
        }
        // End on known loads, then let the audio side install them.
        assert!(plugin.load_pad(3, &hat));
        assert!(plugin.load_pad(3, &kick));
        unsafe {
            let name = "Big Kick";
            assert!(drumkit_pad_set_name(
                plugin.ptr,
                3,
                name.as_ptr(),
                name.len() as u32
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::Relaxed);
        let blocks = audio.join().unwrap();
        plugin.on_main_thread();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_into(&mut l, &mut r, &[]);
        plugin.on_main_thread();

        assert!(
            blocks > 100,
            "the audio thread really ran ({blocks} blocks)"
        );
        assert!(loads > 10, "the main thread really loaded ({loads} loads)");
        assert_eq!(plugin.pad_frames(3), Some(4_000), "the last load won");
        assert_eq!(plugin.note_name(3), "Big Kick");
        assert_eq!(plugin.note_name(15), "Pad 16");

        drop(plugin);
        assert_eq!(
            LIVE_PAD_SWAPS.load(Ordering::Relaxed),
            live_before,
            "no PadSwap leaked"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Installing a pad sample in `process`, and `reset`, neither allocate
    /// nor free on the processing thread.
    #[test]
    fn a_pad_swap_install_and_a_reset_neither_allocate_nor_free() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("alloc");
        let long = dir.join("long.wav");
        write_wav(&long, 48_000, 10_000);
        let plugin = Plugin::new();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        assert!(plugin.load_pad(0, long.to_str().unwrap()));
        plugin.process_into(&mut l, &mut r, &[FIRST_PAD_NOTE as i16]);
        plugin.on_main_thread();
        assert!(plugin.load_pad(0, long.to_str().unwrap()));
        let requests_before = CALLBACK_REQUESTS.load(Ordering::Relaxed);

        let allocs = crate::alloc_tracking::thread_alloc_count();
        let frees = crate::alloc_tracking::thread_free_count();
        plugin.process_into(&mut l, &mut r, &[]); // installs the swap
        unsafe { ((*plugin.ptr).reset)(plugin.ptr) };
        plugin.process_into(&mut l, &mut r, &[]);
        assert_eq!(
            crate::alloc_tracking::thread_alloc_count(),
            allocs,
            "allocations"
        );
        assert_eq!(crate::alloc_tracking::thread_free_count(), frees, "frees");

        assert_eq!(plugin.pad_frames(0), Some(48_000));
        assert!(
            CALLBACK_REQUESTS.load(Ordering::Relaxed) > requests_before,
            "asked to collect"
        );
        plugin.on_main_thread();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
