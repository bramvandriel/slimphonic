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
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_drumkit.so drumkit.clap

use clap_abi::*;
use resampling::{playback_ratio, AdsrParams, InterpolationQuality, VoicePool};
use sample_asset::SampleAsset;
use std::ffi::{c_char, c_void, CStr};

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

struct Pad {
    sample: Option<SampleAsset>,
    sample_path: Option<String>,
    sample_name: String,
    voice_pool: VoicePool,
    volume_db: AtomicF32,
    pan: AtomicF32,
    tune_semitones: AtomicF32,
    choke_group: AtomicF32,
    /// `0.0` = one-shot (note-off is a no-op); `>= 0.5` = note-off chokes
    /// this pad.
    choke_on_release: AtomicF32,
}

impl Pad {
    fn new(sample_rate: f32) -> Self {
        Self {
            sample: None,
            sample_path: None,
            sample_name: String::new(),
            voice_pool: VoicePool::new(PAD_VOICE_CAPACITY, sample_rate),
            volume_db: AtomicF32::new(0.0),
            pan: AtomicF32::new(0.0),
            tune_semitones: AtomicF32::new(0.0),
            choke_group: AtomicF32::new(0.0),
            choke_on_release: AtomicF32::new(0.0),
        }
    }

    fn trigger(&mut self, sample_rate: f64, velocity: f32) {
        let Some(sample) = &self.sample else { return };
        let tuning_ratio = playback_ratio(0, 0, false, self.tune_semitones.get().round(), 0.0);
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

/// One bucketed note event within a block, kept alongside its own
/// sample offset (`PluginInstance::segments`) so the block renders in
/// offset-aligned segments. Was a `plugin_process`-local enum; moved to
/// module scope so `segments` -- previously a local `Vec` rebuilt every
/// block -- can live on `PluginInstance` instead and be drained rather
/// than reallocated (an adversarial performance review flagged this
/// file's own per-block `Vec::new()`).
enum PadEvent {
    // The note's normalized velocity, carried to the voice's gain (this
    // used to be discarded).
    NoteOn { pad_index: usize, velocity: f32 },
    NoteOff { pad_index: usize },
    ChokeAll,
}

struct PluginInstance {
    /// Kept for symmetry with the other plugins; nothing here needs a host
    /// callback yet.
    #[allow(dead_code)]
    host: *const ClapHost,
    sample_rate: f64,
    pads: Vec<Pad>, // len == PAD_COUNT; a Vec (not [Pad; 16]) since Pad isn't Copy and const-generic array init of a non-Copy type is awkward pre-2024
    glue_amount: AtomicF32,
    warmth_amount: AtomicF32,
    compressor: compressor::Compressor,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// Per-block scratch for `plugin_process` -- persisted and fully
    /// drained (never reallocated) each call via `mem::take` and back,
    /// rather than a local `Vec::new()` rebuilt every block. See
    /// `PadEvent`'s own doc comment.
    segments: Vec<(u32, PadEvent)>,
}

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        Self {
            host,
            sample_rate,
            pads: (0..PAD_COUNT)
                .map(|_| Pad::new(sample_rate as f32))
                .collect(),
            glue_amount: AtomicF32::new(0.0),
            warmth_amount: AtomicF32::new(0.0),
            compressor: compressor::Compressor::new(sample_rate as f32),
            scratch_l: vec![0.0; MAX_BLOCK_FRAMES],
            scratch_r: vec![0.0; MAX_BLOCK_FRAMES],
            segments: Vec::new(),
        }
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        if id == GLUE_PARAM_ID {
            return Some(self.glue_amount.get() as f64);
        }
        if id == WARMTH_PARAM_ID {
            return Some(self.warmth_amount.get() as f64);
        }
        if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&id) {
            let pad = self.pads.get((id - CHOKE_ON_RELEASE_BASE_ID) as usize)?;
            return Some(pad.choke_on_release.get() as f64);
        }
        let pad = self.pads.get((id / SLOTS_PER_PAD) as usize)?;
        Some(match id % SLOTS_PER_PAD {
            SLOT_VOLUME_DB => pad.volume_db.get() as f64,
            SLOT_PAN => pad.pan.get() as f64,
            SLOT_TUNE_SEMITONES => pad.tune_semitones.get() as f64,
            SLOT_CHOKE_GROUP => pad.choke_group.get() as f64,
            _ => return None,
        })
    }

    fn apply_param_value(&mut self, id: u32, value: f64) {
        let v = value as f32;
        if id == GLUE_PARAM_ID {
            self.glue_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if id == WARMTH_PARAM_ID {
            self.warmth_amount.set(v.clamp(0.0, 100.0));
            return;
        }
        if (CHOKE_ON_RELEASE_BASE_ID..TOTAL_PARAM_COUNT).contains(&id) {
            if let Some(pad) = self.pads.get((id - CHOKE_ON_RELEASE_BASE_ID) as usize) {
                pad.choke_on_release.set(if v >= 0.5 { 1.0 } else { 0.0 });
            }
            return;
        }
        let Some(pad) = self.pads.get((id / SLOTS_PER_PAD) as usize) else {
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

    /// Loads `path` onto `pad_index` (main thread only); `false` for a bad
    /// index or an undecodable file, leaving the pad untouched.
    fn load_pad(&mut self, pad_index: usize, path: &str) -> bool {
        let Some(pad) = self.pads.get_mut(pad_index) else {
            return false;
        };
        match load_audio_file(path) {
            Ok(asset) => {
                pad.sample_name = sample_display_name(path);
                pad.sample_path = Some(path.to_string());
                pad.sample = Some(asset);
                pad.voice_pool = VoicePool::new(PAD_VOICE_CAPACITY, self.sample_rate as f32);
                true
            }
            Err(_) => false,
        }
    }

    /// Overrides `pad_index`'s display name (see `set_pad_name` in
    /// `crates/clap_abi`); `note_name_get` reads it fresh.
    fn set_pad_name(&mut self, pad_index: usize, name: &str) -> bool {
        let Some(pad) = self.pads.get_mut(pad_index) else {
            return false;
        };
        pad.sample_name = name.to_string();
        true
    }

    fn request_restart_if_needed(&self) {
        // A named seam for a future param that needs a host callback.
    }
}

// process()

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0);
    for pad in &mut inst.pads {
        pad.voice_pool = VoicePool::new(PAD_VOICE_CAPACITY, inst.sample_rate as f32);
    }
    inst.compressor = compressor::Compressor::new(inst.sample_rate as f32);
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    for pad in &mut inst.pads {
        pad.choke();
    }
    inst.compressor.reset();
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
    let proc = &*process;
    let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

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
                    inst.apply_param_value(ev.param_id, ev.value);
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
            render_pads_segment(inst, cursor as usize, time as usize, out_l, out_r);
        }
        match event {
            PadEvent::NoteOn {
                pad_index,
                velocity,
            } => {
                let group = inst.pads[pad_index].choke_group.get();
                if group > 0.0 {
                    for j in 0..PAD_COUNT {
                        if j != pad_index && inst.pads[j].choke_group.get() == group {
                            inst.pads[j].choke();
                        }
                    }
                }
                inst.pads[pad_index].trigger(inst.sample_rate, velocity);
            }
            // A no-op unless this pad's own "Note-off stops sample" is
            // on — see this file's own top-of-file doc comment.
            PadEvent::NoteOff { pad_index } => {
                if inst.pads[pad_index].choke_on_release.get() >= 0.5 {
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
        render_pads_segment(inst, cursor as usize, frame_count, out_l, out_r);
    }
    // Fully drained by now; moved back so next block's growth (if any)
    // builds on today's capacity instead of starting from zero.
    inst.segments = segments;

    let warmth = (inst.warmth_amount.get() / 100.0).clamp(0.0, 1.0);
    if warmth > 0.0 {
        for i in 0..frame_count {
            out_l[i] = saturation::warm(out_l[i], warmth);
            out_r[i] = saturation::warm(out_r[i], warmth);
        }
    }

    let glue = (inst.glue_amount.get() / 100.0).clamp(0.0, 1.0);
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
}

/// Renders every pad with an active voice into `[start, end)` of the
/// shared bus (added in); the per-segment unit between events. An empty
/// segment costs nothing.
fn render_pads_segment(
    inst: &mut PluginInstance,
    start: usize,
    end: usize,
    out_l: &mut [f32],
    out_r: &mut [f32],
) {
    if start >= end {
        return;
    }
    for pad in &mut inst.pads {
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

        let (gain_l, gain_r) = pan_gains(pad.pan.get());
        let vol = db_to_linear(pad.volume_db.get());
        for i in 0..len {
            out_l[start + i] += scratch_l[i] * vol * gain_l;
            out_r[start + i] += scratch_r[i] * vol * gain_r;
        }
    }
}

// clap.audio-ports: one stereo output, no input

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        0
    } else {
        1
    }
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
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
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        1
    } else {
        0
    }
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    if !is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_c_string(&mut info.name, "Pads");
    true
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.note-name: every pad reports its name at its trigger key.

unsafe extern "C" fn note_name_count(_plugin: *const ClapPlugin) -> u32 {
    PAD_COUNT as u32
}

unsafe extern "C" fn note_name_get(
    plugin: *const ClapPlugin,
    index: u32,
    out: *mut ClapNoteName,
) -> bool {
    let inst = instance_of(plugin);
    let Some(pad) = inst.pads.get(index as usize) else {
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
    if path.is_null() {
        return false;
    }
    let bytes = std::slice::from_raw_parts(path, path_len as usize);
    let Ok(path) = std::str::from_utf8(bytes) else {
        return false;
    };
    instance_of(plugin).load_pad(pad_index as usize, path)
}

unsafe extern "C" fn drumkit_pad_set_name(
    plugin: *const ClapPlugin,
    pad_index: u32,
    name: *const u8,
    name_len: u32,
) -> bool {
    if name.is_null() {
        return false;
    }
    let bytes = std::slice::from_raw_parts(name, name_len as usize);
    let Ok(name) = std::str::from_utf8(bytes) else {
        return false;
    };
    instance_of(plugin).set_pad_name(pad_index as usize, name)
}

static DRUMKIT_PAD_EXT: ClapPluginDrumkitPad = ClapPluginDrumkitPad {
    load_pad: drumkit_pad_load,
    set_pad_name: drumkit_pad_set_name,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    TOTAL_PARAM_COUNT
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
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
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    let inst = instance_of(plugin);
    match inst.param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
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
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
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
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    let inst = instance_of(plugin);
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
    let inst = instance_of(plugin);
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
    for pad in &inst.pads {
        let path_bytes = pad.sample_path.as_deref().unwrap_or("").as_bytes();
        if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes())
            || !stream_write_all(stream, path_bytes)
        {
            return false;
        }
    }
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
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
        if let Ok(path) = String::from_utf8(path_buf) {
            if !path.is_empty() {
                inst.load_pad(pad_index, &path);
            }
        }
    }
    true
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
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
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
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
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
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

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
        let mut inst = PluginInstance::new(std::ptr::null());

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
