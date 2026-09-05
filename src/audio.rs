use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::effects::EffectChain;
use crate::instrument::Instrument;

/// How many bars the timeline spans. Shared between the audio engine (loop
/// wraparound) and the GUI (ruler/lane drawing) so they can never disagree.
pub const TIMELINE_BARS: u32 = 8;

pub fn total_beats(time_sig_num: u32) -> f32 {
    (TIMELINE_BARS * time_sig_num.max(1)) as f32
}

fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// Decoded, resampled-to-device-rate audio, interleaved stereo. Shared via
/// `Arc` so placing a clip is just a pointer copy, not a data copy.
pub struct AudioBuffer {
    pub samples: Vec<f32>,
    pub frames: usize,
}

/// A note from a channel's piano roll, mirrored here from the GUI-side
/// `piano_roll::MidiNote` list every frame so the audio thread can trigger
/// it during playback without ever touching GUI state directly.
pub struct PlacedMidiNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
}

/// Per-channel state shared between the GUI and the audio callback thread.
/// Knob values are plain atomics so the callback never blocks on them; the
/// clip list is a `Mutex` because it only changes when a file is loaded
/// (rare), and the callback skips a track for one buffer via `try_lock`
/// rather than ever waiting on it.
pub struct TrackHandle {
    input_gain_bits: AtomicU32,
    output_gain_bits: AtomicU32,
    pan_bits: AtomicU32,
    muted: AtomicBool,
    /// This channel's piano-roll notes, resynced wholesale from the GUI
    /// every frame (cheap enough at hobby-project note counts) rather than
    /// diffed — read only by the audio thread's own trigger logic.
    pub midi_notes: Mutex<Vec<PlacedMidiNote>>,
    /// The instrument module (sampler, synth, ...) plugged into this
    /// channel's slot, if any. `note_on`/`note_off` are called from
    /// whatever thread drives live input (the MIDI thread, or a GUI test
    /// button) and block briefly to never drop an event; the audio thread
    /// only ever `try_lock`s it, so it never waits on those callers.
    instrument: Mutex<Option<Box<dyn Instrument>>>,
    /// Whether each of the 128 MIDI notes is currently sounding on this
    /// track — updated wherever a note actually gets triggered (live
    /// input, the test-note button, or piano-roll playback), read by the
    /// piano roll to light up the note that's playing. Lock-free so any of
    /// those callers, including the audio thread itself, can update it.
    active_notes: [AtomicBool; 128],
    /// This channel's insert-effect chain, run on its own rendered signal
    /// (post-instrument, post-gain) before it's summed into the master
    /// bus — see `effects::EffectChain`.
    pub effects: EffectChain,
}

impl TrackHandle {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            input_gain_bits: AtomicU32::new(80f32.to_bits()),
            output_gain_bits: AtomicU32::new(80f32.to_bits()),
            pan_bits: AtomicU32::new(50f32.to_bits()),
            muted: AtomicBool::new(false),
            midi_notes: Mutex::new(Vec::new()),
            instrument: Mutex::new(None),
            active_notes: std::array::from_fn(|_| AtomicBool::new(false)),
            effects: EffectChain::new(),
        })
    }

    pub fn mark_note_on(&self, note: u8) {
        if let Some(cell) = self.active_notes.get(note as usize) {
            cell.store(true, Ordering::Relaxed);
        }
    }
    pub fn mark_note_off(&self, note: u8) {
        if let Some(cell) = self.active_notes.get(note as usize) {
            cell.store(false, Ordering::Relaxed);
        }
    }
    pub fn is_note_active(&self, note: u8) -> bool {
        self.active_notes.get(note as usize).map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
    }

    pub fn set_input_gain(&self, v: f32) {
        store_f32(&self.input_gain_bits, v);
    }
    pub fn set_output_gain(&self, v: f32) {
        store_f32(&self.output_gain_bits, v);
    }
    pub fn set_pan(&self, v: f32) {
        store_f32(&self.pan_bits, v);
    }
    pub fn set_muted(&self, m: bool) {
        self.muted.store(m, Ordering::Relaxed);
    }

    pub fn set_midi_notes(&self, notes: Vec<PlacedMidiNote>) {
        *self.midi_notes.lock().unwrap() = notes;
    }

    pub fn set_instrument(&self, instrument: Option<Box<dyn Instrument>>) {
        *self.instrument.lock().unwrap() = instrument;
    }

    pub fn note_on(&self, note: u8, velocity: u8) {
        self.mark_note_on(note);
        if let Some(instrument) = self.instrument.lock().unwrap().as_mut() {
            instrument.note_on(note, velocity);
        }
    }

    pub fn note_off(&self, note: u8) {
        self.mark_note_off(note);
        if let Some(instrument) = self.instrument.lock().unwrap().as_mut() {
            instrument.note_off(note);
        }
    }

    /// Hard-silences this track's instrument (every voice, release tails
    /// included) and clears its lit-up notes — used by transport Stop.
    pub fn reset_instrument(&self) {
        if let Some(instrument) = self.instrument.lock().unwrap().as_mut() {
            instrument.reset();
        }
        for cell in &self.active_notes {
            cell.store(false, Ordering::Relaxed);
        }
    }

    /// Feeds `buffer` into this track's instrument via `clap.state`, if
    /// it's a `ClapInstrument` with one (the bundled Sampler is; a plain
    /// effect-only plugin or one with no `clap.state` extension isn't).
    /// Returns whether it was actually loaded — the GUI's WAV-drop
    /// handler uses that to decide whether to swap in a fresh Sampler
    /// instance instead. Called from the GUI/main thread only (CLAP's
    /// `state.load()` is `[main-thread]`), same as `note_on`/`note_off`.
    pub fn instrument_load_sample(&self, buffer: Arc<AudioBuffer>) -> bool {
        if let Some(instrument) = self.instrument.lock().unwrap().as_mut() {
            if let Some(clap_instrument) = instrument.as_any_mut().downcast_mut::<crate::clap_host::ClapInstrument>() {
                return clap_instrument.load_sample(&buffer);
            }
        }
        false
    }

    /// Test-only direct access to render this track's instrument, without
    /// going through the real audio callback — lets a test exercise the
    /// exact instrument that `add_channel`/`load_wav_as_sampler` installed
    /// and confirm it actually produces audio, not just that its slot
    /// type matches.
    #[cfg(test)]
    pub fn render_for_test(&self, output: &mut [f32], out_channels: usize, sample_rate: u32, gain_l: f32, gain_r: f32) {
        if let Some(instrument) = self.instrument.lock().unwrap().as_mut() {
            instrument.render(output, out_channels, sample_rate, gain_l, gain_r);
        }
    }
}

/// Picks the output device's best f32 stream config: prefers an explicitly
/// stereo (2-channel) one — without this, `find` takes whatever f32 config
/// the device lists first, which on some devices is mono or multi-channel,
/// silently breaking left/right panning even though the pan math itself is
/// correct, since there'd be no real "right speaker" to hear it on.
fn pick_output_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfigRange, String> {
    let mut f32_configs: Vec<_> = device
        .supported_output_configs()
        .map_err(|e| e.to_string())?
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .collect();
    f32_configs.sort_by_key(|c| if c.channels() == 2 { 0 } else { 1 });
    f32_configs.into_iter().next().ok_or_else(|| "output device has no f32 stream format".to_string())
}

pub struct AudioEngine {
    _stream: cpal::Stream,
    pub sample_rate: u32,
    /// The buffer size the user last asked for via `set_buffer_size` —
    /// `None` means "device default". Cpal doesn't expose what a Default
    /// request actually resolves to, so this reflects the request, not a
    /// measured value.
    pub buffer_size_frames: Option<u32>,
    /// Frames per callback as actually observed from the running stream
    /// (`output.len() / channels` on the most recent callback) — cpal
    /// doesn't expose what a `BufferSize::Default` request resolves to
    /// ahead of time, so this is how the GUI shows a real number instead
    /// of just "Default" once the stream has actually started. Zero until
    /// the first callback fires.
    observed_buffer_frames: Arc<AtomicU32>,
    playing: Arc<AtomicBool>,
    playhead_samples: Arc<AtomicU64>,
    tempo_bpm_bits: Arc<AtomicU32>,
    time_sig_num: Arc<AtomicU32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>>,
    /// The master bus's own insert-effect chain, run once on the fully
    /// summed mix, after every track's own chain has already run on its
    /// individual signal.
    pub master_effects: Arc<EffectChain>,
}

impl AudioEngine {
    pub fn new() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no default output device")?;
        let range = pick_output_config(&device)?;

        // Some devices/drivers advertise a max sample rate far above
        // anything sensible (e.g. 384kHz) purely because their range is
        // wide open; blindly taking the max wastes CPU for no audible
        // benefit. Prefer a standard rate that's actually within range.
        let (min_rate, max_rate) = (range.min_sample_rate().0, range.max_sample_rate().0);
        let target_rate = [48000, 44100]
            .into_iter()
            .find(|r| (min_rate..=max_rate).contains(r))
            .unwrap_or(max_rate);

        let playing = Arc::new(AtomicBool::new(false));
        let playhead_samples = Arc::new(AtomicU64::new(0));
        let tempo_bpm_bits = Arc::new(AtomicU32::new(120f32.to_bits()));
        let time_sig_num = Arc::new(AtomicU32::new(4));
        let master_volume_bits = Arc::new(AtomicU32::new(80f32.to_bits()));
        let master_pan_bits = Arc::new(AtomicU32::new(50f32.to_bits()));
        let tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>> = Arc::new(Mutex::new(Vec::new()));
        let master_effects = Arc::new(EffectChain::new());
        let observed_buffer_frames = Arc::new(AtomicU32::new(0));

        let (stream, sample_rate) = build_stream(
            &device,
            &range,
            target_rate,
            None,
            playing.clone(),
            playhead_samples.clone(),
            tempo_bpm_bits.clone(),
            time_sig_num.clone(),
            master_volume_bits.clone(),
            master_pan_bits.clone(),
            tracks.clone(),
            master_effects.clone(),
            observed_buffer_frames.clone(),
        )?;

        Ok(Self {
            _stream: stream,
            sample_rate,
            buffer_size_frames: None,
            observed_buffer_frames,
            playing,
            playhead_samples,
            tempo_bpm_bits,
            time_sig_num,
            master_volume_bits,
            master_pan_bits,
            tracks,
            master_effects,
        })
    }

    /// Rebuilds the output stream at a different buffer size (frames per
    /// callback) — `None` for the device's own default. Every track,
    /// effect, and transport state is untouched (all shared via `Arc`
    /// already); only the cpal stream itself is torn down and recreated,
    /// so a channel that glitches under a plugin-heavy chain can be given
    /// more headroom without losing anything.
    pub fn set_buffer_size(&mut self, frames: Option<u32>) -> Result<(), String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no default output device")?;
        let range = pick_output_config(&device)?;

        // A fresh atomic, not the old one, so a stale observed size from
        // the previous stream can't briefly linger under the new one.
        self.observed_buffer_frames = Arc::new(AtomicU32::new(0));
        let (stream, sample_rate) = build_stream(
            &device,
            &range,
            self.sample_rate,
            frames,
            self.playing.clone(),
            self.playhead_samples.clone(),
            self.tempo_bpm_bits.clone(),
            self.time_sig_num.clone(),
            self.master_volume_bits.clone(),
            self.master_pan_bits.clone(),
            self.tracks.clone(),
            self.master_effects.clone(),
            self.observed_buffer_frames.clone(),
        )?;

        self._stream = stream;
        self.sample_rate = sample_rate;
        self.buffer_size_frames = frames;
        Ok(())
    }

    /// The actual frames-per-callback the running stream is using, as
    /// observed from a real callback — `None` until the first one fires.
    /// Used by the GUI to show a concrete number even when the user asked
    /// for "Default" rather than a specific size.
    pub fn observed_buffer_frames(&self) -> Option<u32> {
        match self.observed_buffer_frames.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    pub fn add_track(&self) -> Arc<TrackHandle> {
        let handle = TrackHandle::new();
        self.tracks.lock().unwrap().push(handle.clone());
        handle
    }

    /// Removes a track from the mix entirely (used when a channel/track is
    /// deleted). Cheap and rare enough to just lock and retain.
    pub fn remove_track(&self, track: &Arc<TrackHandle>) {
        self.tracks.lock().unwrap().retain(|t| !Arc::ptr_eq(t, track));
    }

    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Relaxed);
        self.playhead_samples.store(0, Ordering::Relaxed);
        // Hard-silence every track's instrument — release tails included —
        // rather than just halting the transport, so nothing keeps
        // ringing after Stop. Each instrument is immediately ready for
        // fresh input right after (a reset voice is just an idle one).
        if let Ok(tracks) = self.tracks.lock() {
            for track in tracks.iter() {
                track.reset_instrument();
            }
        }
    }

    pub fn seek(&self, beats: f32) {
        let tempo = load_f32(&self.tempo_bpm_bits);
        let samples = (beats.max(0.0) / tempo * 60.0 * self.sample_rate as f32) as u64;
        self.playhead_samples.store(samples, Ordering::Relaxed);
    }

    pub fn set_tempo(&self, bpm: f32) {
        store_f32(&self.tempo_bpm_bits, bpm);
    }

    pub fn set_time_sig_num(&self, n: u32) {
        self.time_sig_num.store(n, Ordering::Relaxed);
    }

    pub fn set_master_volume(&self, v: f32) {
        store_f32(&self.master_volume_bits, v);
    }

    pub fn set_master_pan(&self, v: f32) {
        store_f32(&self.master_pan_bits, v);
    }

    pub fn playhead_beats(&self) -> f32 {
        let samples = self.playhead_samples.load(Ordering::Relaxed) as f32;
        let tempo = load_f32(&self.tempo_bpm_bits);
        samples / self.sample_rate as f32 / 60.0 * tempo
    }
}

/// Builds and starts a cpal output stream at `sample_rate`/`frames`
/// (`None` for the device's default buffer size, clamped into the
/// device's supported range if it reports one), wiring the callback to
/// the given shared state. Used by both `AudioEngine::new` and
/// `set_buffer_size` so a buffer-size change is just "build a fresh
/// stream, swap it in" rather than a special code path.
#[allow(clippy::too_many_arguments)]
fn build_stream(
    device: &cpal::Device,
    range: &cpal::SupportedStreamConfigRange,
    sample_rate: u32,
    frames: Option<u32>,
    playing: Arc<AtomicBool>,
    playhead_samples: Arc<AtomicU64>,
    tempo_bpm_bits: Arc<AtomicU32>,
    time_sig_num: Arc<AtomicU32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>>,
    master_effects: Arc<EffectChain>,
    observed_buffer_frames: Arc<AtomicU32>,
) -> Result<(cpal::Stream, u32), String> {
    let supported = range.clone().with_sample_rate(cpal::SampleRate(sample_rate));
    let mut config: cpal::StreamConfig = supported.config();
    config.buffer_size = match frames {
        Some(n) => match range.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => cpal::BufferSize::Fixed(n.clamp(*min, *max)),
            cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Fixed(n),
        },
        None => cpal::BufferSize::Default,
    };
    let out_channels = config.channels as usize;
    let sample_rate = config.sample_rate.0;
    eprintln!("Audio output: {out_channels} channel(s) @ {sample_rate}Hz, buffer {:?}", config.buffer_size);

    let mut track_scratch: Vec<f32> = Vec::new();

    let stream = device
        .build_output_stream(
            &config,
            move |output: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                observed_buffer_frames.store((output.len() / out_channels.max(1)) as u32, Ordering::Relaxed);
                mix_callback(
                    output,
                    out_channels,
                    sample_rate,
                    &playing,
                    &playhead_samples,
                    &tempo_bpm_bits,
                    &time_sig_num,
                    &master_volume_bits,
                    &master_pan_bits,
                    &tracks,
                    &master_effects,
                    &mut track_scratch,
                );
            },
            |err| eprintln!("audio stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate))
}

#[allow(clippy::too_many_arguments)]
fn mix_callback(
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    playing: &AtomicBool,
    playhead_samples: &AtomicU64,
    tempo_bpm_bits: &AtomicU32,
    time_sig_num: &AtomicU32,
    master_volume_bits: &AtomicU32,
    master_pan_bits: &AtomicU32,
    tracks: &Mutex<Vec<Arc<TrackHandle>>>,
    master_effects: &EffectChain,
    track_scratch: &mut Vec<f32>,
) {
    output.fill(0.0);
    if out_channels == 0 {
        return;
    }

    let frame_count = output.len() / out_channels;
    let is_playing = playing.load(Ordering::Relaxed);
    let base_sample = playhead_samples.load(Ordering::Relaxed);
    let tempo = load_f32(tempo_bpm_bits).max(1.0);
    let master = load_f32(master_volume_bits) / 100.0;
    let sr = sample_rate as f32;

    if track_scratch.len() != output.len() {
        track_scratch.resize(output.len(), 0.0);
    }

    if let Ok(tracks) = tracks.try_lock() {
        for track in tracks.iter() {
            if track.muted.load(Ordering::Relaxed) {
                continue;
            }
            let in_gain = load_f32(&track.input_gain_bits) / 100.0;
            let out_gain = load_f32(&track.output_gain_bits) / 100.0;
            let pan = (load_f32(&track.pan_bits) / 100.0).clamp(0.0, 1.0);
            let gain = in_gain * out_gain * master;
            let gain_l = gain * (1.0 - pan).sqrt();
            let gain_r = gain * pan.sqrt();

            track_scratch.fill(0.0);

            // Instruments render live regardless of transport state, so a
            // MIDI keyboard (or the test-note button) can be monitored
            // while the project is stopped, same as any real DAW.
            if let Ok(mut instrument) = track.instrument.try_lock() {
                if let Some(instrument) = instrument.as_mut() {
                    // Piano-roll playback: trigger any note whose start or
                    // end sample falls within this block. Block-granular,
                    // not sample-accurate — same precision the clip
                    // playback above already uses.
                    if is_playing {
                        if let Ok(notes) = track.midi_notes.try_lock() {
                            let block_start = base_sample as i64;
                            let block_end = block_start + frame_count as i64;
                            for note in notes.iter() {
                                let start_sample = (note.start_beat / tempo * 60.0 * sr) as i64;
                                let end_sample = ((note.start_beat + note.length_beats) / tempo * 60.0 * sr) as i64;
                                if start_sample >= block_start && start_sample < block_end {
                                    track.mark_note_on(note.note);
                                    instrument.note_on(note.note, note.velocity);
                                }
                                if end_sample >= block_start && end_sample < block_end {
                                    track.mark_note_off(note.note);
                                    instrument.note_off(note.note);
                                }
                            }
                        }
                    }
                    instrument.render(track_scratch, out_channels, sample_rate, gain_l, gain_r);
                }
            }

            // Insert effects run on this track's own signal — post-gain,
            // pre-mix — before it's summed into the shared master buffer.
            track.effects.process(track_scratch, out_channels, sample_rate);

            for (o, s) in output.iter_mut().zip(track_scratch.iter()) {
                *o += *s;
            }
        }
    }

    // Master bus insert effects: run once on the fully summed mix, after
    // every track's own chain, before the final master pan stage.
    master_effects.process(output, out_channels, sample_rate);

    // Master pan: a final stereo balance applied once, after all per-track
    // mixing, rather than a per-track parameter — same knob shape as every
    // other mixer strip, but it acts on the whole bus.
    if out_channels >= 2 {
        let master_pan = (load_f32(master_pan_bits) / 100.0).clamp(0.0, 1.0);
        let mpan_l = (1.0 - master_pan).sqrt();
        let mpan_r = master_pan.sqrt();
        for frame in 0..frame_count {
            let base = frame * out_channels;
            output[base] *= mpan_l;
            output[base + 1] *= mpan_r;
        }
    }

    if is_playing {
        let time_sig = time_sig_num.load(Ordering::Relaxed);
        let total_samples = (total_beats(time_sig) / tempo * 60.0 * sr) as u64;
        let new_pos = base_sample + frame_count as u64;
        let wrapped = if total_samples > 0 {
            new_pos % total_samples
        } else {
            new_pos
        };
        playhead_samples.store(wrapped, Ordering::Relaxed);
    }
}

/// Loads a WAV file, downmixes to stereo, and linearly resamples it to
/// `target_sample_rate` so the audio callback never has to resample (or
/// allocate) per-frame.
pub fn load_wav_resampled(path: &Path, target_sample_rate: u32) -> Result<Arc<AudioBuffer>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let src_rate = spec.sample_rate;

    let samples_f32: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|s| s.unwrap_or(0.0))
            .collect(),
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max)
                .collect()
        }
    };

    let frame_count_src = if channels > 0 { samples_f32.len() / channels } else { 0 };
    let mut stereo_src = Vec::with_capacity(frame_count_src * 2);
    for f in 0..frame_count_src {
        let base = f * channels;
        let (l, r) = if channels == 1 {
            (samples_f32[base], samples_f32[base])
        } else {
            (samples_f32[base], samples_f32[base + 1])
        };
        stereo_src.push(l);
        stereo_src.push(r);
    }

    let resampled = if src_rate == target_sample_rate || frame_count_src == 0 {
        stereo_src
    } else {
        let ratio = target_sample_rate as f64 / src_rate as f64;
        let out_frames = ((frame_count_src as f64) * ratio).round() as usize;
        let mut out = Vec::with_capacity(out_frames * 2);
        let last = frame_count_src.saturating_sub(1);
        for i in 0..out_frames {
            let src_pos = i as f64 / ratio;
            let idx0 = (src_pos.floor() as usize).min(last);
            let idx1 = (idx0 + 1).min(last);
            let frac = (src_pos - idx0 as f64) as f32;
            let l = stereo_src[idx0 * 2] * (1.0 - frac) + stereo_src[idx1 * 2] * frac;
            let r = stereo_src[idx0 * 2 + 1] * (1.0 - frac) + stereo_src[idx1 * 2 + 1] * frac;
            out.push(l);
            out.push(r);
        }
        out
    };

    let frames = resampled.len() / 2;
    Ok(Arc::new(AudioBuffer { samples: resampled, frames }))
}
