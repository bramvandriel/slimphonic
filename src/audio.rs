use crate::atomic_value::AtomicF32;
use crate::lock::{AudioMutex, LockIgnorePoison};
use crate::published::Published;
use crate::rt_priority::{
    current_thread_id, enable_flush_denormals, raise_audio_thread_priority_async,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::effects::EffectChain;
use crate::instrument::Instrument;

mod device;
mod metronome;
mod preview;
mod schedule;
mod track_handle;

pub use device::*;
use metronome::*;
pub use preview::*;
pub use schedule::*;
pub use track_handle::*;

/// Default/minimum loop length in bars; a song with nothing placed past
/// here still loops over a sensible span (see `set_loop_length_beats`).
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

/// `pending_seek`'s "no seek pending"; a real target is always below it.
const NO_SEEK: u64 = u64::MAX;

pub struct AudioEngine {
    /// `None` only while `set_sample_rate` re-activates the plugins.
    stream: Option<cpal::Stream>,
    pub sample_rate: u32,
    /// The device's advertised rate range, refreshed on every stream
    /// rebuild — the Settings dialog only offers rates inside it.
    sample_rate_min: u32,
    sample_rate_max: u32,
    /// The requested buffer size (`None` = device default); cpal doesn't
    /// report what Default resolves to.
    pub buffer_size_frames: Option<u32>,
    /// Frames per callback as actually observed; zero until the first
    /// callback. Fresh per stream (see `rebuild_stream`).
    observed_buffer_frames: Arc<AtomicU32>,
    /// Everything the GUI and the callback share, kept across stream
    /// rebuilds.
    shared: Arc<EngineShared>,
    /// Master insert chain, run once on the summed mix: the same `Arc` as
    /// `shared.master_effects`, public for the GUI.
    pub master_effects: Arc<EffectChain>,
}

/// The transport, master and meter state the GUI (`AudioEngine`) and the
/// audio callback (`mix_callback`) share: plain atomics the GUI writes
/// and the callback reads (or the other way round for meters), plus the
/// `Published` lists. One `Arc` for the whole set, kept across stream
/// rebuilds.
pub(crate) struct EngineShared {
    playing: AtomicBool,
    playhead_samples: AtomicU64,
    tempo_bpm: AtomicF32,
    time_sig_num: AtomicU32,
    time_sig_den: AtomicU32,
    /// Where playback wraps, in beats — the GUI pushes the song's length
    /// here every frame.
    loop_length_beats: AtomicF32,
    /// Master hard-clip oversampling factor (1/2/4/8, see `oversampling`).
    oversampling_factor: AtomicU32,
    /// The highest per-block share of the real-time budget since the GUI
    /// last took it, 0..100 (past 100 on an overrun). A peak, not the
    /// latest block, so a one-block spike between two GUI frames still
    /// shows; the GUI adds peak-hold on top.
    cpu_load: AtomicF32,
    master_volume: AtomicF32,
    master_pan: AtomicF32,
    /// Master peak level in dBFS, post hard-clip (combined, both
    /// channels) -- feeds the loudness chart.
    master_level_dbfs: AtomicF32,
    /// Master peak level in dBFS, post hard-clip, split by channel --
    /// feeds the Mixer's Master Pan (left) and Gain (right) VU discs, the
    /// same treatment `TrackHandle::level_l_dbfs_bits` gives every track.
    master_level_l_dbfs: AtomicF32,
    master_level_r_dbfs: AtomicF32,
    /// Master momentary LUFS and dB(A), from the same block.
    master_level_lufs: AtomicF32,
    master_level_dba: AtomicF32,
    tracks: Published<Vec<Arc<TrackHandle>>>,
    /// Master insert chain, run once on the summed mix.
    master_effects: Arc<EffectChain>,
    /// Track-bound automation, evaluated once per block against the
    /// playhead.
    automation_tracks: Published<Vec<crate::automation::PlacedAutomationTrack>>,
    /// Clip-bound automation lanes, emitted as MIDI CC/pitch bend to the
    /// named track's instrument (see `PlacedMidiAutomation`).
    midi_automation: Published<Vec<crate::automation::PlacedMidiAutomation>>,
    /// A pending Stop/seek position (`NO_SEEK` for none), applied by the
    /// callback itself so `playhead_samples` has exactly one writer.
    pending_seek: AtomicU64,
    /// Incremented per callback; the GUI watchdog rebuilds the stream if
    /// it stops moving (an unrecovered ALSA underrun, observed live).
    heartbeat: AtomicU64,
    dropouts: DropoutCounters,
    /// Bumped by `stop` (and `reset_all_and_wait`) to ask for every
    /// instrument to be reset; the callback resets each track whose
    /// `TrackHandle::reset_applied` is behind, at its next block, on the
    /// audio thread (`apply_reset`).
    reset_generation: AtomicU64,
    /// The Browser's sample-audition voice.
    preview: PreviewPlayer,
    /// Whether the top bar's metronome toggle is on -- clicked on every
    /// beat while playing (`render_metronome`'s scan), independent of
    /// the count-in below.
    metronome_enabled: AtomicBool,
    /// A pre-roll count-in in progress: nonzero while one bar's worth of
    /// samples remain (see `start_count_in`). `playing` stays `false`
    /// throughout, so nothing else (note scheduling, playhead advance,
    /// recording) starts early; only the click itself sounds.
    count_in_target_samples: AtomicU32,
    count_in_elapsed_samples: AtomicU32,
    /// Set once by the callback when a count-in finishes; the GUI polls
    /// and clears it (`take_count_in_finished`), then starts playback for
    /// real.
    count_in_finished: AtomicBool,
    /// Set by the callback after `REBUILD_AFTER_CONSECUTIVE_PANICS`
    /// panicking blocks in a row; the GUI watchdog rebuilds the stream
    /// (`take_needs_rebuild`), which recreates all of the callback's state.
    needs_rebuild: AtomicBool,
    /// "Send MIDI clock": when set, the callback queues each block's
    /// clock messages here for `midi_sync`'s sender thread.
    midi_clock_out: Arc<crate::midi_sync::clock_out::ClockOutQueue>,
    midi_clock_out_enabled: AtomicBool,
}

impl EngineShared {
    /// A stopped transport at 120 bpm, 4/4, no tracks.
    fn new(oversampling_factor: u32) -> Self {
        Self {
            playing: AtomicBool::new(false),
            playhead_samples: AtomicU64::new(0),
            tempo_bpm: AtomicF32::new(120.0),
            time_sig_num: AtomicU32::new(4),
            time_sig_den: AtomicU32::new(4),
            loop_length_beats: AtomicF32::new(total_beats(4)),
            oversampling_factor: AtomicU32::new(oversampling_factor),
            cpu_load: AtomicF32::new(0.0),
            master_volume: AtomicF32::new(100.0),
            master_pan: AtomicF32::new(50.0),
            master_level_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_l_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_r_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_lufs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_dba: AtomicF32::new(f32::NEG_INFINITY),
            tracks: Published::new(Vec::new()),
            master_effects: Arc::new(EffectChain::new()),
            automation_tracks: Published::new(Vec::new()),
            midi_automation: Published::new(Vec::new()),
            pending_seek: AtomicU64::new(NO_SEEK),
            heartbeat: AtomicU64::new(0),
            dropouts: DropoutCounters::default(),
            reset_generation: AtomicU64::new(0),
            preview: PreviewPlayer::new(),
            metronome_enabled: AtomicBool::new(false),
            count_in_target_samples: AtomicU32::new(0),
            count_in_elapsed_samples: AtomicU32::new(0),
            count_in_finished: AtomicBool::new(false),
            needs_rebuild: AtomicBool::new(false),
            midi_clock_out: Arc::new(crate::midi_sync::clock_out::ClockOutQueue::new()),
            midi_clock_out_enabled: AtomicBool::new(false),
        }
    }
}

impl AudioEngine {
    pub fn new() -> Result<Self, String> {
        crate::rt_priority::init_process_limits();
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default output device")?;
        let range = pick_output_config(&device)?;

        let (min_rate, max_rate) = (range.min_sample_rate().0, range.max_sample_rate().0);
        let target_rate = pick_target_sample_rate(min_rate, max_rate);
        // The advertised range, not just the pick: a PipeWire "default"
        // device reports e.g. 1..384000 regardless of its real graph rate.
        eprintln!(
            "Audio device: {} — picked {target_rate}Hz (range {min_rate}..{max_rate})",
            device.name().unwrap_or_else(|_| "<unknown>".to_string())
        );

        let shared = Arc::new(EngineShared::new(default_oversampling_factor(target_rate)));
        let observed_buffer_frames = Arc::new(AtomicU32::new(0));

        // 512 frames by default: responsive, and clear of the sizes that
        // crackle.
        let (stream, sample_rate) = build_stream(
            &device,
            &range,
            target_rate,
            Some(512),
            shared.clone(),
            observed_buffer_frames.clone(),
        )?;

        Ok(Self {
            stream: Some(stream),
            sample_rate,
            sample_rate_min: min_rate,
            sample_rate_max: max_rate,
            buffer_size_frames: Some(512),
            observed_buffer_frames,
            master_effects: shared.master_effects.clone(),
            shared,
        })
    }

    /// See `PreviewPlayer::play`.
    pub fn preview_play(&self, buffer: Arc<AudioBuffer>) {
        self.shared.preview.play(buffer);
    }

    /// See `PreviewPlayer::play_stream`.
    pub fn preview_play_stream(&self, stream: Arc<PreviewStream>) {
        self.shared.preview.play_stream(stream);
    }

    /// The callback's heartbeat itself, for a GUI-side wait on the audio
    /// thread (`wait_while_callback_runs`).
    pub fn heartbeat_counter(&self) -> &AtomicU64 {
        &self.shared.heartbeat
    }

    /// See `heartbeat`.
    pub fn heartbeat(&self) -> u64 {
        self.shared.heartbeat.load(Ordering::Relaxed)
    }

    /// Whether the callback asked for a stream rebuild (see
    /// `needs_rebuild`), cleared on read.
    pub fn take_needs_rebuild(&self) -> bool {
        self.shared.needs_rebuild.swap(false, Ordering::Acquire)
    }

    /// See `DropoutCounters`.
    pub fn dropouts(&self) -> &DropoutCounters {
        &self.shared.dropouts
    }

    /// Called every GUI frame; publishes only when the list changed.
    pub fn set_automation_tracks(&self, tracks: Vec<crate::automation::PlacedAutomationTrack>) {
        self.shared
            .automation_tracks
            .publish_if_changed(tracks, |a, b| a == b);
    }

    /// Called every GUI frame; publishes only when the list changed.
    pub fn set_midi_automation(&self, lanes: Vec<crate::automation::PlacedMidiAutomation>) {
        self.shared
            .midi_automation
            .publish_if_changed(lanes, |a, b| a == b);
    }

    /// GUI, once per frame: drops every value the audio thread replaced
    /// since the last frame (track lists, notes, routes, automation,
    /// inputs, the preview source), on this thread.
    pub fn collect_retired(&self) {
        self.shared.tracks.collect_retired();
        self.shared
            .tracks
            .with_published(|tracks| tracks.iter().for_each(|t| t.collect_retired()));
        self.shared.automation_tracks.collect_retired();
        self.shared.midi_automation.collect_retired();
        self.shared.preview.collect_retired();
    }

    /// See `sample_rate_min`.
    pub fn sample_rate_range(&self) -> (u32, u32) {
        (self.sample_rate_min, self.sample_rate_max)
    }

    /// Rebuilds the stream at a new buffer size (`None` = device default);
    /// tracks, effects and transport are `Arc`-shared and untouched. If
    /// the new stream can't be built, falls back to one at the old size.
    pub fn set_buffer_size(&mut self, frames: Option<u32>) -> Result<(), String> {
        let rate = self.sample_rate;
        let old_frames = self.buffer_size_frames;
        if let Err(e) = self.rebuild_stream(rate, frames) {
            if frames != old_frames {
                let _ = self.rebuild_stream(rate, old_frames);
            }
            return Err(e);
        }
        self.buffer_size_frames = frames;
        Ok(())
    }

    /// Rebuilds the stream at a new sample rate, keeping the buffer size,
    /// and re-picks the master-clip oversampling for the new rate.
    ///
    /// Every plugin fixed its rate when it was activated, so each one is
    /// re-activated at the new rate (`reactivate_plugins`) while no stream
    /// runs: the old stream is dropped first. If the new stream can't be
    /// built, the plugins go back to the old rate with a stream at it.
    pub fn set_sample_rate(&mut self, rate: u32) -> Result<(), String> {
        let frames = self.buffer_size_frames;
        let old_rate = self.sample_rate;
        self.stream = None;
        self.reactivate_plugins(rate);
        if let Err(e) = self.rebuild_stream(rate, frames) {
            self.reactivate_plugins(old_rate);
            let _ = self.rebuild_stream(old_rate, frames);
            return Err(e);
        }
        self.set_oversampling_factor(default_oversampling_factor(rate));
        Ok(())
    }

    /// Re-activates every instrument and effect (every track's, and
    /// Master's) at `rate`, and re-queries their latency. Main thread, with
    /// no stream running. Returns how many plugins refused.
    fn reactivate_plugins(&self, rate: u32) -> usize {
        let tracks = self.shared.tracks.with_published(|tracks| tracks.clone());
        let mut refused = 0;
        for track in &tracks {
            refused += usize::from(!track.reactivate_instrument(rate));
            refused += track.effects.reactivate_all(rate);
        }
        refused + self.master_effects.reactivate_all(rate)
    }

    /// Re-queries the default device and recreates only the `cpal::Stream`.
    /// The old stream is dropped first (which joins its callback thread):
    /// two live streams would run two `mix_callback`s at once, breaking the
    /// single-writer rule on `playhead_samples` and the dropout counts.
    fn rebuild_stream(&mut self, rate: u32, frames: Option<u32>) -> Result<(), String> {
        self.stream = None;
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default output device")?;
        let range = pick_output_config(&device)?;
        self.sample_rate_min = range.min_sample_rate().0;
        self.sample_rate_max = range.max_sample_rate().0;

        // A fresh atomic, not the old one, so a stale observed size from
        // the previous stream can't briefly linger under the new one.
        self.observed_buffer_frames = Arc::new(AtomicU32::new(0));
        let (stream, sample_rate) = build_stream(
            &device,
            &range,
            rate,
            frames,
            self.shared.clone(),
            self.observed_buffer_frames.clone(),
        )?;

        self.stream = Some(stream);
        self.sample_rate = sample_rate;
        Ok(())
    }

    /// Observed frames per callback, `None` before the first one.
    pub fn observed_buffer_frames(&self) -> Option<u32> {
        match self.observed_buffer_frames.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    pub fn add_track(&self, id: u64) -> Arc<TrackHandle> {
        let handle = TrackHandle::new(id);
        // A new track has nothing to reset from an earlier Stop.
        handle.reset_applied.store(
            self.shared.reset_generation.load(Ordering::Acquire),
            Ordering::Relaxed,
        );
        self.shared
            .tracks
            .edit(|tracks| tracks.push(handle.clone()));
        handle
    }

    /// The track's last `Arc` held by the audio thread comes back through
    /// `collect_retired`, so the handle (and its plugins) is never dropped
    /// on the audio thread.
    pub fn remove_track(&self, track: &Arc<TrackHandle>) {
        self.shared
            .tracks
            .edit(|tracks| tracks.retain(|t| !Arc::ptr_eq(t, track)));
    }

    /// Replaces the whole track list with `tracks`, in that order, in one
    /// publish (undo/redo); handles left out retire like `remove_track`'s.
    pub fn set_track_order(&self, tracks: &[Arc<TrackHandle>]) {
        let unchanged = self.shared.tracks.with_published(|current| {
            current.len() == tracks.len()
                && current.iter().zip(tracks).all(|(a, b)| Arc::ptr_eq(a, b))
        });
        if !unchanged {
            self.shared
                .tracks
                .edit(|current| *current = tracks.to_vec());
        }
    }

    pub fn set_playing(&self, playing: bool) {
        self.shared.playing.store(playing, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        // A count-in in progress (metronome-on Play, not yet actually
        // playing) is cancelled the same way -- see `start_count_in`.
        self.shared
            .count_in_target_samples
            .store(0, Ordering::Relaxed);
        self.shared
            .count_in_elapsed_samples
            .store(0, Ordering::Relaxed);
        self.shared
            .count_in_finished
            .store(false, Ordering::Relaxed);
        // Posted for the callback to apply — see `pending_seek`.
        self.shared.pending_seek.store(0, Ordering::Relaxed);
        // Last, with Release: a callback that sees the new generation also
        // sees `playing == false`, so it never schedules new notes in the
        // block it resets in.
        self.shared.reset_generation.fetch_add(1, Ordering::Release);
    }

    /// Resets every instrument and waits until it happened, for shutdown,
    /// where no further audio block may come to deliver the note-offs.
    /// Bumps the generation, then polls each track's acknowledgement every
    /// 2 ms, for at most `timeout`, stopping early once the callback's
    /// heartbeat hasn't moved for 50 ms (the stream is dead). Tracks that
    /// didn't acknowledge get `TrackHandle::reset_offline`.
    pub fn reset_all_and_wait(&self, timeout: std::time::Duration) {
        let target = self.shared.reset_generation.fetch_add(1, Ordering::Release) + 1;
        let tracks = self.shared.tracks.with_published(|tracks| tracks.clone());
        let unacknowledged = wait_for_reset_acks(&tracks, target, &self.shared.heartbeat, timeout);
        for track in unacknowledged {
            track.reset_offline(self.sample_rate);
            track.reset_applied.store(target, Ordering::Release);
        }
    }

    pub fn set_metronome_enabled(&self, enabled: bool) {
        self.shared
            .metronome_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// Whether a pre-roll count-in is currently running (see
    /// `start_count_in`) -- `toggle_playback`/`start_transport_for_
    /// recording` treat this the same as "already playing" so pressing
    /// Play/Record again mid-count-in stops it instead of stacking a
    /// second one.
    pub fn is_counting_in(&self) -> bool {
        self.shared.count_in_target_samples.load(Ordering::Relaxed) > 0
    }

    /// Starts a one-bar count-in at the current tempo/time signature:
    /// `playing` stays `false` (so nothing else starts early) while
    /// `mix_callback` clicks out the bar and counts down; once it
    /// finishes, `take_count_in_finished` reports it so the GUI can
    /// start playback for real. Ignores whatever `metronome_enabled` does
    /// after this point -- once started, a count-in always finishes on
    /// schedule rather than getting stuck if the toggle changes mid-way.
    pub fn start_count_in(&self) {
        let time_sig_num = self.shared.time_sig_num.load(Ordering::Relaxed).max(1);
        let tempo = self.shared.tempo_bpm.get().max(1.0) as f64;
        let bar_samples =
            beats_to_sample(time_sig_num as f64, tempo, self.sample_rate as f64).max(1) as u32;
        self.shared
            .count_in_elapsed_samples
            .store(0, Ordering::Relaxed);
        self.shared
            .count_in_finished
            .store(false, Ordering::Relaxed);
        // Set last: this is what `is_counting_in` checks, so a concurrent
        // reader never sees a nonzero target before elapsed/finished are
        // already reset.
        self.shared
            .count_in_target_samples
            .store(bar_samples, Ordering::Release);
    }

    /// Whether a count-in just finished, cleared on read. The GUI's
    /// response is simply to start playback for real (`set_playing(true)`).
    pub fn take_count_in_finished(&self) -> bool {
        self.shared.count_in_finished.swap(false, Ordering::Relaxed)
    }

    pub fn seek(&self, beats: f32) {
        let tempo = self.shared.tempo_bpm.get();
        let samples = (beats.max(0.0) / tempo * 60.0 * self.sample_rate as f32) as u64;
        self.shared
            .pending_seek
            .store(samples.min(NO_SEEK - 1), Ordering::Relaxed);
    }

    /// The ring the callback queues MIDI clock messages into, for the
    /// sender thread.
    pub(crate) fn midi_clock_out_queue(&self) -> Arc<crate::midi_sync::clock_out::ClockOutQueue> {
        self.shared.midi_clock_out.clone()
    }

    /// Starts or stops queueing MIDI clock messages (see
    /// `midi_sync::clock_out`).
    pub(crate) fn set_midi_clock_out_enabled(&self, enabled: bool) {
        self.shared
            .midi_clock_out_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// A change keeps the playhead's beat position: the callback rescales
    /// it (see `begin_block`).
    pub fn set_tempo(&self, bpm: f32) {
        self.shared.tempo_bpm.set(bpm);
    }

    pub fn set_time_sig_num(&self, n: u32) {
        self.shared.time_sig_num.store(n, Ordering::Relaxed);
    }

    pub fn set_time_sig_den(&self, d: u32) {
        self.shared.time_sig_den.store(d, Ordering::Relaxed);
    }

    /// Loop length in beats, pushed every frame from the song's length.
    pub fn set_loop_length_beats(&self, beats: f32) {
        self.shared.loop_length_beats.set(beats.max(1.0));
    }

    /// Anything other than 1/2/4/8 acts as 1 (see `oversampling`).
    pub fn set_oversampling_factor(&self, factor: u32) {
        self.shared
            .oversampling_factor
            .store(factor, Ordering::Relaxed);
    }

    /// The peak CPU load since the last call (see `cpu_load`); resets it.
    pub fn take_cpu_load_peak_percent(&self) -> f32 {
        self.shared.cpu_load.swap(0.0)
    }

    pub fn set_master_volume(&self, v: f32) {
        self.shared.master_volume.set(v);
    }

    pub fn set_master_pan(&self, v: f32) {
        self.shared.master_pan.set(v);
    }

    /// Master peak, dBFS, post hard-clip (combined, both channels).
    pub fn master_level_dbfs(&self) -> f32 {
        self.shared.master_level_dbfs.get()
    }

    /// Master left-channel peak, dBFS, post hard-clip.
    pub fn master_level_l_dbfs(&self) -> f32 {
        self.shared.master_level_l_dbfs.get()
    }

    /// Master right-channel peak, dBFS, post hard-clip.
    pub fn master_level_r_dbfs(&self) -> f32 {
        self.shared.master_level_r_dbfs.get()
    }

    /// Master momentary LUFS.
    pub fn master_level_lufs(&self) -> f32 {
        self.shared.master_level_lufs.get()
    }

    /// Master A-weighted RMS.
    pub fn master_level_dba(&self) -> f32 {
        self.shared.master_level_dba.get()
    }

    pub fn playhead_beats(&self) -> f32 {
        let samples = self.shared.playhead_samples.load(Ordering::Relaxed) as f32;
        let tempo = self.shared.tempo_bpm.get();
        samples / self.sample_rate as f32 / 60.0 * tempo
    }
}

/// `reset_all_and_wait`'s polling, pure over its inputs so it has a direct
/// test: returns the tracks whose `reset_applied` hasn't reached `target`
/// when every track acknowledged, `timeout` passed, or `heartbeat` stood
/// still for 50 ms (no audio block is coming).
fn wait_for_reset_acks(
    tracks: &[Arc<TrackHandle>],
    target: u64,
    heartbeat: &AtomicU64,
    timeout: std::time::Duration,
) -> Vec<Arc<TrackHandle>> {
    let pending = |t: &&Arc<TrackHandle>| t.reset_applied.load(Ordering::Acquire) < target;
    wait_while_callback_runs(
        heartbeat,
        timeout,
        std::time::Duration::from_millis(2),
        || !tracks.iter().any(|t| pending(&t)),
    );
    tracks.iter().filter(pending).cloned().collect()
}

/// Polls `done` every `poll` until it holds (returns `true`), `timeout`
/// passed, or the callback's `heartbeat` stood still for 50 ms (no audio
/// block is coming). For a GUI-side wait on something only the audio
/// thread does.
pub(crate) fn wait_while_callback_runs(
    heartbeat: &AtomicU64,
    timeout: std::time::Duration,
    poll: std::time::Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    const STREAM_DEAD_AFTER: std::time::Duration = std::time::Duration::from_millis(50);
    let start = std::time::Instant::now();
    let mut last_beat = heartbeat.load(Ordering::Relaxed);
    let mut last_beat_at = start;
    loop {
        if done() {
            return true;
        }
        let now = std::time::Instant::now();
        let beat = heartbeat.load(Ordering::Relaxed);
        if beat != last_beat {
            last_beat = beat;
            last_beat_at = now;
        }
        if now - start >= timeout || now - last_beat_at >= STREAM_DEAD_AFTER {
            return false;
        }
        std::thread::sleep(poll);
    }
}

/// Builds and starts the output stream; shared by `new` and the rebuilds.
fn build_stream(
    device: &cpal::Device,
    range: &cpal::SupportedStreamConfigRange,
    sample_rate: u32,
    frames: Option<u32>,
    shared: Arc<EngineShared>,
    observed_buffer_frames: Arc<AtomicU32>,
) -> Result<(cpal::Stream, u32), String> {
    let supported = (*range).with_sample_rate(cpal::SampleRate(sample_rate));
    let mut config: cpal::StreamConfig = supported.config();
    config.buffer_size = match frames {
        Some(n) => match range.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => {
                cpal::BufferSize::Fixed(n.clamp(*min, *max))
            }
            cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Fixed(n),
        },
        None => cpal::BufferSize::Default,
    };
    let out_channels = config.channels as usize;
    let sample_rate = config.sample_rate.0;
    eprintln!(
        "Audio output: {out_channels} channel(s) @ {sample_rate}Hz, buffer {:?}",
        config.buffer_size
    );

    let mut scratch = CallbackScratch::new(out_channels, sample_rate);
    // A rebuilt stream continues the transport; it isn't a fresh Play or a
    // Stop reset, so it keeps every automation override.
    scratch.routing.continue_transport(
        shared.playing.load(Ordering::Acquire),
        shared.reset_generation.load(Ordering::Acquire),
    );
    let mut consecutive_panics = 0u32;
    let mut priority_tid_sent = false;
    // Priority escalation happens on the helper thread; here it's one
    // syscall and a channel send.
    let (tid_tx, tid_rx) = std::sync::mpsc::channel::<i32>();
    raise_audio_thread_priority_async(tid_rx);
    // The previous callback's output timestamp and frame count, for xrun
    // detection. Fresh per stream, so the first callback after a rebuild
    // is never compared against the old stream's.
    let mut previous_callback: Option<(cpal::StreamInstant, usize)> = None;
    let stream_error_shared = shared.clone();

    let stream = device
        .build_output_stream(
            &config,
            move |output: &mut [f32], info: &cpal::OutputCallbackInfo| {
                if !priority_tid_sent {
                    let _ = tid_tx.send(current_thread_id());
                    priority_tid_sent = true;
                    enable_flush_denormals();
                }
                let frames = output.len() / out_channels.max(1);
                observed_buffer_frames.store(frames as u32, Ordering::Relaxed);
                // cpal 0.15's ALSA backend, measured here: playback
                // timestamps advance by frames/rate per callback (jitter
                // well under 0.1 ms), so a longer step is a real gap.
                let playback = info.timestamp().playback;
                if let Some((previous, previous_frames)) = previous_callback {
                    if playback
                        .duration_since(&previous)
                        .is_some_and(|d| is_timeline_gap(d, previous_frames, sample_rate))
                    {
                        shared.dropouts.xruns.fetch_add(1, Ordering::Relaxed);
                    }
                }
                previous_callback = Some((playback, frames));
                // When this callback's first frame is heard, for MIDI clock
                // out: cpal's own output latency, or one buffer if it has
                // none to report.
                let latency_ns = playback.duration_since(&info.timestamp().callback).map_or(
                    frames as u64 * 1_000_000_000 / sample_rate.max(1) as u64,
                    |d| d.as_nanos() as u64,
                );
                scratch.clock_out.begin_callback(
                    crate::live_events::now_ns(),
                    latency_ns,
                    frames,
                    sample_rate,
                );
                // A plain counter, never a timestamp: nothing here can stall.
                shared.heartbeat.fetch_add(1, Ordering::Relaxed);
                // cpal's ALSA backend can hand over more frames than any
                // buffer is sized for (a long default period at a high rate,
                // or the catch-up after an xrun), so render in blocks of at
                // most `MAX_BLOCK_FRAMES`. Each `mix_callback` call is a
                // self-contained block (playhead, count-in and loop wrap all
                // advance per call), so splitting a callback is exact.
                let panicked =
                    render_in_blocks(output, out_channels, &mut consecutive_panics, |block| {
                        mix_callback(block, out_channels, sample_rate, &shared, &mut scratch);
                    });
                // Counted, not printed: this is the audio thread (the GUI
                // reports `DropoutCounters`).
                DropoutCounters::add(&shared.dropouts.panicked_blocks, panicked);
                if consecutive_panics >= REBUILD_AFTER_CONSECUTIVE_PANICS {
                    shared.needs_rebuild.store(true, Ordering::Release);
                }
            },
            move |err| {
                stream_error_shared
                    .dropouts
                    .stream_errors
                    .fetch_add(1, Ordering::Relaxed);
                eprintln!("audio stream error: {err}");
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate))
}

/// Panicking blocks in a row after which the callback asks for a stream
/// rebuild: one bad block is survivable, a block that panics every time
/// (state the panic left broken) needs all of it recreated.
const REBUILD_AFTER_CONSECUTIVE_PANICS: u32 = 8;

/// Runs `mix_block` on consecutive chunks of `output` of at most
/// `effects::MAX_BLOCK_FRAMES` frames each, every chunk inside its own
/// `catch_unwind`: a panic would kill the cpal thread for good while the
/// GUI's transport kept "working", so a panicking chunk is silenced
/// instead. `consecutive_panics` counts panicking chunks in a row, across
/// callbacks (any chunk that renders resets it). Returns how many chunks
/// panicked in this call.
fn render_in_blocks(
    output: &mut [f32],
    out_channels: usize,
    consecutive_panics: &mut u32,
    mut mix_block: impl FnMut(&mut [f32]),
) -> u32 {
    let mut panicked = 0;
    let chunk_len = crate::effects::MAX_BLOCK_FRAMES * out_channels.max(1);
    for block in output.chunks_mut(chunk_len) {
        let mixed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mix_block(block)));
        if mixed.is_err() {
            block.fill(0.0);
            panicked += 1;
            *consecutive_panics = consecutive_panics.saturating_add(1);
        } else {
            *consecutive_panics = 0;
        }
    }
    panicked
}

/// Plugin-delay-compensation arithmetic, pure so it has a direct unit
/// test. `own_latency[i]` is track `i`'s instrument + chain latency,
/// `order` a topological order of the routing graph, `out_edges[i]` the
/// tracks `i` feeds. Returns how many samples each track's final output
/// must be delayed so every path into master carries the same total.
/// Test-only wrapper over `compute_latency_compensation_into`.
#[cfg(test)]
fn compute_latency_compensation(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
) -> Vec<u32> {
    let n = own_latency.len();
    let mut incoming_max_latency = vec![0u32; n];
    let mut effective_latency = vec![0u32; n];
    let mut compensation = vec![0u32; n];
    compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        &mut incoming_max_latency,
        &mut effective_latency,
        &mut compensation,
    );
    compensation
}

/// Allocation-free form used per block: the three output slices are
/// caller-owned and pre-sized; the first two must be zero-filled.
fn compute_latency_compensation_into(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    incoming_max_latency: &mut [u32],
    effective_latency: &mut [u32],
    compensation: &mut [u32],
) {
    for &i in order {
        effective_latency[i] = own_latency[i] + incoming_max_latency[i];
        for &j in &out_edges[i] {
            incoming_max_latency[j] = incoming_max_latency[j].max(effective_latency[i]);
        }
    }
    let global_max_latency = effective_latency.iter().copied().max().unwrap_or(0);
    for (c, &e) in compensation.iter_mut().zip(effective_latency.iter()) {
        *c = global_max_latency - e;
    }
}

#[cfg(test)]
mod latency_compensation_tests {
    use super::*;

    #[test]
    fn every_track_matches_the_slowest_one_when_all_go_direct_to_master() {
        // Three tracks straight to master with latencies 0, 200, 500.
        let own_latency = vec![0, 200, 500];
        let order = vec![0, 1, 2];
        let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
        let compensation = compute_latency_compensation(&own_latency, &order, &out_edges);
        assert_eq!(
            compensation,
            vec![500, 300, 0],
            "each track should be delayed up to the slowest track's own latency"
        );
    }

    #[test]
    fn a_routed_chain_accumulates_latency_along_its_own_path() {
        // 0 (100) feeds 1 (50), so 1's effective latency is 150, the
        // global max; 2 (80) goes straight to master.
        let own_latency = vec![100, 50, 80];
        let order = vec![0, 2, 1]; // 0 must precede 1; 2's own position doesn't matter here
        let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![], vec![]];
        let compensation = compute_latency_compensation(&own_latency, &order, &out_edges);
        // Effective latencies: track0=100, track1=100+50=150, track2=80.
        assert_eq!(compensation, vec![50, 0, 70], "track 1's own inherited+own latency (150) should be the global max, so it needs zero further compensation");
    }

    #[test]
    fn zero_latency_everywhere_needs_no_compensation() {
        let own_latency = vec![0, 0, 0];
        let order = vec![0, 1, 2];
        let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
        assert_eq!(
            compute_latency_compensation(&own_latency, &order, &out_edges),
            vec![0, 0, 0]
        );
    }
}

/// Everything the stream callback keeps across blocks, sized once up
/// front (for `MAX_BLOCK_FRAMES` and `ROUTING_TRACKS_RESERVED` tracks), so
/// not even the first busy block grows a buffer on the audio thread.
/// `build_stream` and the test harness both build it here.
struct CallbackScratch {
    track: Vec<f32>,
    sidechain: Vec<f32>,
    /// Stereo-interleaved live input.
    input: Vec<f32>,
    routing: RoutingScratch,
    /// One weighting filter per channel: an IIR has memory, so one filter
    /// over interleaved L/R would mix the channels' histories.
    a_weighting: Vec<crate::metering::AWeighting>,
    k_weighting: Vec<crate::metering::KWeighting>,
    /// One oversampled clipper per channel.
    oversamplers: Vec<crate::oversampling::ChannelOversampler>,
    metronome: Metronome,
    /// "Send MIDI clock" state (see `midi_sync::clock_out`).
    clock_out: crate::midi_sync::clock_out::ClockOutScratch,
}

impl CallbackScratch {
    fn new(out_channels: usize, sample_rate: u32) -> Self {
        Self {
            track: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * out_channels),
            sidechain: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * out_channels),
            input: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2),
            routing: RoutingScratch::new(),
            a_weighting: (0..out_channels)
                .map(|_| crate::metering::AWeighting::new(sample_rate as f32))
                .collect(),
            k_weighting: (0..out_channels)
                .map(|_| crate::metering::KWeighting::new(sample_rate as f32))
                .collect(),
            oversamplers: (0..out_channels)
                .map(|_| {
                    crate::oversampling::ChannelOversampler::new(crate::effects::MAX_BLOCK_FRAMES)
                })
                .collect(),
            metronome: Metronome::new(),
            clock_out: Default::default(),
        }
    }
}

/// Tracks the routing scratch is sized for up front. More grows it once,
/// on the audio thread: rare enough to accept.
const ROUTING_TRACKS_RESERVED: usize = 64;
/// Routes (and sidechain edges) per track the scratch is sized for.
const ROUTING_EDGES_RESERVED: usize = 16;
/// Note events per track per block the note scratch is sized for.
const NOTES_RESERVED: usize = 256;

/// Per-block scratch for `mix_callback`, owned by the callback closure
/// and reused: every `Vec` is sized by track count and cleared in place,
/// never reallocated per block — an allocator lock can stall the audio
/// thread however small the request. It never shrinks either: the
/// per-track `Vec<Vec<_>>`s keep their high-water length (dropping an
/// inner `Vec` would free on the audio thread), and `mix_callback` only
/// reads their first `n` entries.
struct RoutingScratch {
    /// Per-parameter automation sums for this block.
    automation_writes: Vec<(crate::parameters::ParameterId, f32)>,
    /// `out_edges[i]`/`out_gains[i]`: which tracks `i` itself routes
    /// into, and at what gain.
    out_edges: Vec<Vec<usize>>,
    out_gains: Vec<Vec<f32>>,
    direct_to_master: Vec<bool>,
    direct_to_master_gain: Vec<f32>,
    /// Ordering-only edges from a sidechain source to its consumer; never
    /// merged into `out_edges` (those carry audio).
    sidechain_order_edges: Vec<Vec<usize>>,
    /// `out_edges` plus `sidechain_order_edges`, for the topological sort.
    combined_edges: Vec<Vec<usize>>,
    in_degree: Vec<u32>,
    queue: std::collections::VecDeque<usize>,
    processed: Vec<bool>,
    order: Vec<usize>,
    own_latency: Vec<u32>,
    /// Working buffers for `compute_latency_compensation_into`.
    incoming_max_latency: Vec<u32>,
    effective_latency: Vec<u32>,
    compensation: Vec<u32>,
    /// Per-track deferred note emission (see `queue_onset`): the
    /// note-offs swept this block and the onsets found, each with its
    /// intra-block offset, emitted to the instrument only once both
    /// scans are done so their relative order can be fixed up first.
    note_offs: Vec<(u8, u32)>,
    note_ons: Vec<(u8, u8, u32)>,
    /// This block's master-volume curve, one value per frame, ramped
    /// from where the previous block ended (see `ramp_gain`) — applied
    /// inside the direct-to-master sum so a master fader move doesn't
    /// step once per block.
    master_gain_curve: Vec<f32>,
    last_master_gain: f32,
    last_master_pan_l: f32,
    last_master_pan_r: f32,
    /// When the previous block started (`live_events::now_ns`), for
    /// placing live events; 0 before the first block.
    prev_block_start_ns: u64,
    /// The previous block wrapped the loop partway through, so this one is
    /// the first to evaluate clip-bound automation after the wrap.
    wrapped_mid_block: bool,
    /// The `reset_generation` and `playing` the previous block saw: a
    /// change to either (a Stop reset, a fresh Play) ends every
    /// automation override, as a loop wrap does.
    last_reset_generation: u64,
    was_playing: bool,
    /// The tempo the previous block ran at (NaN before the first), so a
    /// change can rescale the playhead (see `begin_block`).
    last_tempo: f32,
}

impl RoutingScratch {
    fn new() -> Self {
        let tracks = ROUTING_TRACKS_RESERVED;
        let per_track = |edges: usize| -> Vec<Vec<usize>> {
            (0..tracks).map(|_| Vec::with_capacity(edges)).collect()
        };
        Self {
            automation_writes: Vec::with_capacity(tracks),
            out_edges: per_track(ROUTING_EDGES_RESERVED),
            out_gains: (0..tracks)
                .map(|_| Vec::with_capacity(ROUTING_EDGES_RESERVED))
                .collect(),
            direct_to_master: Vec::with_capacity(tracks),
            direct_to_master_gain: Vec::with_capacity(tracks),
            sidechain_order_edges: per_track(ROUTING_EDGES_RESERVED),
            combined_edges: per_track(ROUTING_EDGES_RESERVED * 2),
            in_degree: Vec::with_capacity(tracks),
            queue: std::collections::VecDeque::with_capacity(tracks),
            processed: Vec::with_capacity(tracks),
            order: Vec::with_capacity(tracks),
            own_latency: Vec::with_capacity(tracks),
            incoming_max_latency: Vec::with_capacity(tracks),
            effective_latency: Vec::with_capacity(tracks),
            compensation: Vec::with_capacity(tracks),
            note_offs: Vec::with_capacity(NOTES_RESERVED),
            note_ons: Vec::with_capacity(NOTES_RESERVED),
            master_gain_curve: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES),
            last_master_gain: f32::NAN,
            last_master_pan_l: f32::NAN,
            last_master_pan_r: f32::NAN,
            prev_block_start_ns: 0,
            wrapped_mid_block: false,
            last_reset_generation: 0,
            was_playing: false,
            last_tempo: f32::NAN,
        }
    }

    /// Seeds the transport state the previous block would have seen, so
    /// the first block of a new stream doesn't read the current `playing`/
    /// `reset_generation` as a fresh Play or a Stop reset.
    fn continue_transport(&mut self, playing: bool, reset_generation: u64) {
        self.was_playing = playing;
        self.last_reset_generation = reset_generation;
    }

    /// Sizes every field to `n` tracks (a no-op while the count is
    /// stable). Fields that are accumulated into (`in_degree`,
    /// `processed`, the latency buffers) are zero-filled every call; the
    /// rest are fully overwritten by index each block.
    fn ensure_len(&mut self, n: usize) {
        resize_vov(&mut self.out_edges, n);
        resize_vov(&mut self.out_gains, n);
        resize_vov(&mut self.sidechain_order_edges, n);
        resize_vov(&mut self.combined_edges, n);
        self.direct_to_master.resize(n, false);
        self.direct_to_master_gain.resize(n, 0.0);
        self.own_latency.resize(n, 0);
        self.in_degree.resize(n, 0);
        self.in_degree.fill(0);
        self.processed.resize(n, false);
        self.processed.fill(false);
        self.incoming_max_latency.resize(n, 0);
        self.incoming_max_latency.fill(0);
        self.effective_latency.resize(n, 0);
        self.effective_latency.fill(0);
        self.compensation.resize(n, 0);
        self.order.clear();
        self.queue.clear();
        self.automation_writes.clear();
    }
}

/// Applies a gain to one interleaved channel of `buf`, ramping linearly
/// from `from` (the value the previous block ended on) to `to` across
/// the block, and returns the value the block ended on. `from == NaN`
/// (no previous block) jumps straight to `to`. This is what keeps a
/// fader/pan move or a steep automation curve from stepping once per
/// block — zipper noise — on sustained material.
fn ramp_gain(buf: &mut [f32], channel: usize, channel_count: usize, from: f32, to: f32) -> f32 {
    let frame_count = buf.len() / channel_count.max(1);
    if frame_count == 0 {
        return to;
    }
    let from = if from.is_nan() { to } else { from };
    if from == to {
        for frame in 0..frame_count {
            buf[frame * channel_count + channel] *= to;
        }
        return to;
    }
    let step = (to - from) / frame_count as f32;
    let mut g = from;
    for frame in 0..frame_count {
        g += step;
        buf[frame * channel_count + channel] *= g;
    }
    to
}

/// Resizes a `Vec<Vec<T>>` to `n`, clearing surviving inner `Vec`s so
/// their capacity is kept.
/// Makes at least `n` entries available, cleared. Never shrinks: dropping
/// an inner `Vec` would free on the audio thread (see `RoutingScratch`).
fn resize_vov<T>(v: &mut Vec<Vec<T>>, n: usize) {
    if v.len() < n {
        v.resize_with(n, || Vec::with_capacity(ROUTING_EDGES_RESERVED));
    }
    for inner in v.iter_mut() {
        inner.clear();
    }
}

fn mix_callback(
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    shared: &EngineShared,
    scratch: &mut CallbackScratch,
) {
    let EngineShared {
        cpu_load, dropouts, ..
    } = shared;
    // CPU load = wall-clock used against this block's real-time budget,
    // measured across the whole function.
    let block_start = std::time::Instant::now();
    let report_load = |frame_count: usize| {
        let budget_secs = frame_count as f64 / sample_rate.max(1) as f64;
        let used_secs = block_start.elapsed().as_secs_f64();
        let load_percent = if budget_secs > 0.0 {
            (used_secs / budget_secs * 100.0) as f32
        } else {
            0.0
        };
        cpu_load.fetch_max(load_percent);
        if load_percent >= 100.0 {
            dropouts.overrun_blocks.fetch_add(1, Ordering::Relaxed);
        }
    };

    output.fill(0.0);
    if out_channels == 0 {
        report_load(0);
        return;
    }
    // Mixed in first so it passes through the master chain/pan/clip like
    // everything else.
    shared.preview.process_into(output, out_channels);

    let frame_count = output.len() / out_channels;
    let clock = begin_block(shared, &mut scratch.routing, sample_rate, frame_count);
    scratch.clock_out.process_block(
        shared.midi_clock_out_enabled.load(Ordering::Relaxed),
        &crate::midi_sync::clock_out::ClockBlock {
            is_playing: clock.is_playing,
            seeked: clock.seeked,
            base_sample: clock.base_sample,
            frame_count,
            wrap_at: clock.wrap_at,
            tempo: clock.tempo64,
            sample_rate: clock.sr64,
        },
        &shared.midi_clock_out,
    );
    render_metronome(
        shared,
        &mut scratch.metronome,
        output,
        out_channels,
        sample_rate,
        &clock,
    );

    if scratch.track.len() != output.len() {
        scratch.track.resize(output.len(), 0.0);
    }

    // Everything the GUI published since the last block, installed before
    // anything reads it, so the whole block sees one consistent state.
    shared.tracks.refresh();
    shared.automation_tracks.refresh();
    shared.midi_automation.refresh();
    // `current` can't miss: only this thread locks it.
    if let Some(tracks) = shared.tracks.current() {
        for track in tracks.iter() {
            track.refresh_published();
            if let Some(ratio) = clock.tempo_rescale {
                track.rescale_note_off_deadlines(ratio);
            }
        }
        apply_track_automation(shared, &tracks, &mut scratch.routing, &clock);
        send_clip_automation(shared, &tracks, &mut scratch.routing, &clock);
        plan_routing(&tracks, &mut scratch.routing, output, &clock);
        render_tracks(
            shared,
            &tracks,
            scratch,
            output,
            out_channels,
            sample_rate,
            &clock,
        );
    }

    render_master(shared, scratch, output, out_channels, sample_rate, &clock);

    let BlockClock {
        is_playing,
        wrap_at,
        base_sample,
        ..
    } = clock;
    let playhead_samples = &shared.playhead_samples;
    if is_playing {
        // Without a wrap the playhead may land exactly on the loop end;
        // the next block then wraps at offset 0 (`loop_wrap_offset`).
        let next = match wrap_at {
            None => base_sample + frame_count as u64,
            Some(w) => (frame_count - w as usize) as u64,
        };
        playhead_samples.store(next, Ordering::Relaxed);
    }

    report_load(frame_count);
}

/// One block's transport and song position, worked out once by
/// `begin_block` and read by every later phase of `mix_callback`.
#[derive(Clone, Copy)]
struct BlockClock {
    frame_count: usize,
    /// When this block's live events land (see `LiveTiming`).
    live_timing: crate::live_events::LiveTiming,
    /// A GUI Stop/seek was applied at the start of this block.
    seeked: bool,
    /// The tempo changed since the previous block: old tempo over new, by
    /// which the playhead was just rescaled (and every frozen note-off
    /// deadline still has to be).
    tempo_rescale: Option<f64>,
    reset_generation: u64,
    is_playing: bool,
    /// The playhead as this block found it.
    base_sample: u64,
    /// The master fader, linear.
    master: f32,
    tempo64: f64,
    sr64: f64,
    /// See `loop_wrap_offset`.
    wrap_at: Option<u32>,
    /// Where this block's song time starts (see `begin_block`).
    effective_base: u64,
    song_pos_beats: f64,
    override_epoch: u64,
    transport: crate::instrument::TransportInfo,
}

/// `mix_callback`'s first phase: applies a pending Stop/seek, reads the
/// transport, finds the loop wrap, and ends every automation override
/// at the start of a new pass.
fn begin_block(
    shared: &EngineShared,
    routing_scratch: &mut RoutingScratch,
    sample_rate: u32,
    frame_count: usize,
) -> BlockClock {
    let EngineShared {
        playing,
        playhead_samples,
        tempo_bpm,
        time_sig_num,
        time_sig_den,
        loop_length_beats,
        master_volume,
        pending_seek,
        reset_generation,
        ..
    } = shared;
    // Live events land one block after they arrived (see `LiveTiming`).
    let block_start_ns = crate::live_events::now_ns();
    let live_timing = crate::live_events::LiveTiming {
        prev_block_start_ns: routing_scratch.prev_block_start_ns,
        sample_rate,
        frames: frame_count,
    };
    routing_scratch.prev_block_start_ns = block_start_ns;
    // `playhead_samples` has exactly one writer, this callback: a GUI
    // Stop/seek posts here instead. Two writers used to race, and Stop
    // visibly snapped the cursor back.
    let target = pending_seek.swap(NO_SEEK, Ordering::Relaxed);
    if target != NO_SEEK {
        playhead_samples.store(target, Ordering::Relaxed);
    }
    // Loaded before `playing`, with Acquire pairing with the Release
    // `fetch_add` at the end of `AudioEngine::stop`: stop stores `playing =
    // false` first, so a block that sees the new generation also sees the
    // transport stopped and never schedules notes in the block it resets.
    let reset_generation = reset_generation.load(Ordering::Acquire);
    let is_playing = playing.load(Ordering::Relaxed);
    let tempo = tempo_bpm.get().max(1.0);
    // The playhead is kept in samples, so a tempo change alone would move
    // its beat position (at bar 33 a 120 -> 128 BPM change jumped it
    // eight beats ahead). Rescaling it keeps the song where it was. A
    // seek applied this block was already converted at the new tempo.
    let tempo_rescale = rescale_ratio(routing_scratch.last_tempo, tempo, target != NO_SEEK);
    routing_scratch.last_tempo = tempo;
    let mut base_sample = playhead_samples.load(Ordering::Relaxed);
    if let Some(ratio) = tempo_rescale {
        base_sample = (base_sample as f64 * ratio).round() as u64;
        playhead_samples.store(base_sample, Ordering::Relaxed);
    }
    let master = master_volume.get() / 100.0;
    let sr64 = sample_rate as f64;
    let tempo64 = tempo as f64;
    // The loop wraps inside this callback, at its exact frame (see
    // `loop_wrap_offset`, `schedule_block`). The loop is always on: its
    // length is pushed every frame from the song's length.
    let loop_total_samples = if is_playing {
        let loop_length_beats = loop_length_beats.get().max(1.0);
        beats_to_sample(loop_length_beats as f64, tempo64, sr64).max(0) as u64
    } else {
        0
    };
    let wrap_at = loop_wrap_offset(base_sample, frame_count, loop_total_samples);
    // A new pass through the song (a loop wrap, a Stop reset, a fresh Play)
    // hands every parameter the user took over back to automation: one
    // counter bump, no control visited.
    let started = is_playing && !routing_scratch.was_playing;
    let stop_reset = reset_generation != routing_scratch.last_reset_generation;
    routing_scratch.was_playing = is_playing;
    routing_scratch.last_reset_generation = reset_generation;
    if wrap_at.is_some() || stop_reset || started {
        crate::automation_override::advance();
    }
    let override_epoch = crate::automation_override::current();
    // Where this block's song time starts for everything block-level
    // (automation, transport, metronome, effect playheads): a block that
    // starts at or past the loop end plays from the loop start, so nothing
    // ever runs at a position past the loop.
    let effective_base = if wrap_at == Some(0) { 0 } else { base_sample };
    let song_pos_beats = effective_base as f64 / sr64 / 60.0 * tempo64;
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: tempo,
        time_sig_num: time_sig_num.load(Ordering::Relaxed),
        time_sig_den: time_sig_den.load(Ordering::Relaxed),
        playing: is_playing,
        song_pos_beats,
    };
    BlockClock {
        frame_count,
        live_timing,
        seeked: target != NO_SEEK,
        tempo_rescale,
        reset_generation,
        is_playing,
        base_sample,
        master,
        tempo64,
        sr64,
        wrap_at,
        effective_base,
        song_pos_beats,
        override_epoch,
        transport,
    }
}

/// Old tempo over new when the tempo changed since the previous block
/// (`last` is NaN before the first block) and no seek (already at the new
/// tempo) was applied this block.
fn rescale_ratio(last: f32, tempo: f32, seeked: bool) -> Option<f64> {
    (!seeked && last.is_finite() && last != tempo).then(|| last as f64 / tempo as f64)
}

/// The metronome click, mixed onto `output`.
fn render_metronome(
    shared: &EngineShared,
    metronome: &mut Metronome,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let EngineShared {
        time_sig_num,
        metronome_enabled,
        count_in_target_samples,
        count_in_elapsed_samples,
        count_in_finished,
        ..
    } = shared;
    let BlockClock {
        frame_count,
        is_playing,
        tempo64,
        sr64,
        effective_base,
        song_pos_beats,
        ..
    } = *clock;
    // The metronome: find at most one beat trigger for this block (a
    // count-in bar takes priority over ordinary per-beat clicking while
    // playing -- `playing` stays false throughout a count-in, so the two
    // never actually overlap), then render one continuous pass over the
    // whole block so a click still ringing from a previous block (with
    // or without a new trigger landing in this one) carries through
    // cleanly instead of getting silently dropped.
    let mut metronome_trigger: Option<(usize, bool)> = None;
    let count_in_left = count_in_target_samples.load(Ordering::Relaxed);
    if count_in_left > 0 {
        let time_sig_num_val = time_sig_num.load(Ordering::Relaxed).max(1);
        let elapsed_before = count_in_elapsed_samples.load(Ordering::Relaxed);
        let elapsed_after = (elapsed_before + frame_count as u32).min(count_in_left);
        // One bar, beats 0..time_sig_num counted from the count-in's own
        // start (not the song's playhead) -- beat 0 is the accented
        // "downbeat" of the count-in bar, same as any real bar's beat 1.
        for beat in 0..time_sig_num_val {
            let beat_sample = beats_to_sample(beat as f64, tempo64, sr64).max(0) as u32;
            if beat_sample >= elapsed_before && beat_sample < elapsed_after {
                metronome_trigger = Some(((beat_sample - elapsed_before) as usize, beat == 0));
                break;
            }
        }
        if elapsed_after >= count_in_left {
            count_in_target_samples.store(0, Ordering::Relaxed);
            count_in_elapsed_samples.store(0, Ordering::Relaxed);
            count_in_finished.store(true, Ordering::Relaxed);
        } else {
            count_in_elapsed_samples.store(elapsed_after, Ordering::Relaxed);
        }
    } else if is_playing && metronome_enabled.load(Ordering::Relaxed) {
        let time_sig_num_val = time_sig_num.load(Ordering::Relaxed).max(1) as i64;
        let block_end = effective_base + frame_count as u64;
        let mut beat = song_pos_beats.floor() as i64;
        // Bounded: a block is always far shorter than one beat at any
        // real tempo, so this finds at most one boundary in practice.
        loop {
            let beat_sample = beats_to_sample(beat as f64, tempo64, sr64).max(0) as u64;
            if beat_sample >= block_end {
                break;
            }
            if beat_sample >= effective_base {
                let accent = beat.rem_euclid(time_sig_num_val) == 0;
                metronome_trigger = Some(((beat_sample - effective_base) as usize, accent));
                break;
            }
            beat += 1;
        }
    }
    if metronome_trigger.is_some() || metronome.remaining > 0 {
        for frame in 0..frame_count {
            if let Some((offset, accent)) = metronome_trigger {
                if frame == offset {
                    metronome.trigger(accent, sample_rate);
                }
            }
            let s = metronome.next_sample(sample_rate);
            mix_preview_frame(output, out_channels, frame, s, s);
        }
    }
}

/// Track-bound automation, evaluated once per block while playing (a
/// stopped transport shouldn't fight a manual knob edit). Several
/// tracks targeting one parameter *sum*, then clamp to 0..100%, in
/// track-list order for determinism; the percent is scaled into the
/// target's range.
fn apply_track_automation(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    clock: &BlockClock,
) {
    let EngineShared {
        automation_tracks,
        master_effects,
        ..
    } = shared;
    let BlockClock {
        is_playing,
        song_pos_beats,
        ..
    } = *clock;
    if let Some(automation_tracks) = automation_tracks.current() {
        if is_playing {
            let writes = &mut routing_scratch.automation_writes;
            writes.clear();
            for auto_track in automation_tracks.iter() {
                let Some(target) = auto_track.target else {
                    continue;
                };
                let Some(value_percent) =
                    crate::automation::evaluate_track(auto_track, song_pos_beats as f32)
                else {
                    continue;
                };
                match writes.iter_mut().find(|(id, _)| *id == target) {
                    Some((_, sum)) => *sum += value_percent,
                    None => writes.push((target, value_percent)),
                }
            }
            // Summed in knob-travel percent, then clipped, before the
            // taper maps it to a value: two tracks at 30 % each turn a
            // frequency knob to 60 % of its travel, never to the sum of
            // two frequencies.
            for &(target, value_percent) in routing_scratch.automation_writes.iter() {
                let value_percent = value_percent.clamp(0.0, 100.0);
                // `ParameterId` has one variant, so this destructure is
                // irrefutable; `apply_automated_percent` honours the
                // user's override itself.
                let crate::parameters::ParameterId::PluginParam(owner, index) = target;
                match owner {
                    // Built-in Volume (0) / Pan (1).
                    crate::parameters::ParameterOwner::TrackStrip(track_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            match index {
                                0 => handle.volume_control.apply_automated_percent(value_percent),
                                1 => handle.pan_control.apply_automated_percent(value_percent),
                                _ => {}
                            }
                        }
                    }
                    // The instrument slot is behind `dyn Instrument`,
                    // hence `param_cells()`.
                    crate::parameters::ParameterOwner::Instrument(track_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            if let Ok(guard) = handle.instrument.try_lock_audio() {
                                if let Some(cell) = guard
                                    .as_ref()
                                    .and_then(|inst| inst.param_cells().get(index))
                                {
                                    cell.apply_automated_percent(value_percent);
                                }
                            }
                        }
                    }
                    // A track's insert slot.
                    crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            if let Ok(slots) = handle.effects.try_audio_slots() {
                                if let Some(ctl) = slots
                                    .iter()
                                    .find(|s| s.id == slot_id)
                                    .and_then(|slot| slot.controls.get(index))
                                {
                                    ctl.apply_automated_percent(value_percent);
                                }
                            }
                        }
                    }
                    // A Master insert slot.
                    crate::parameters::ParameterOwner::MasterEffect(slot_id) => {
                        if let Ok(slots) = master_effects.try_audio_slots() {
                            if let Some(ctl) = slots
                                .iter()
                                .find(|s| s.id == slot_id)
                                .and_then(|slot| slot.controls.get(index))
                            {
                                ctl.apply_automated_percent(value_percent);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Clip-bound automation, sent to each track's instrument.
fn send_clip_automation(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    clock: &BlockClock,
) {
    let midi_automation = &shared.midi_automation;
    let BlockClock {
        seeked,
        is_playing,
        wrap_at,
        song_pos_beats,
        override_epoch,
        ..
    } = *clock;
    // Clip-bound automation: resolved to MIDI CC/pitch bend on the named
    // track's instrument, never through `ParameterId`, and sent only when
    // the wire value changed (`sent_controllers`), plus once on the first
    // block after a seek or a loop wrap.
    let after_wrap = wrap_at == Some(0) || routing_scratch.wrapped_mid_block;
    routing_scratch.wrapped_mid_block = matches!(wrap_at, Some(w) if w > 0);
    if seeked || after_wrap {
        for track in tracks.iter() {
            track.forget_sent_controllers();
        }
    }
    if let Some(midi_automation) = midi_automation.current() {
        if is_playing {
            for entry in midi_automation.iter() {
                let Some(value_percent) =
                    crate::automation::evaluate_track(&entry.track, song_pos_beats as f32)
                else {
                    continue;
                };
                let (slot, value) = controller_slot(entry.target, value_percent.clamp(0.0, 100.0));
                let Some(handle) = tracks.iter().find(|t| t.id() == entry.track_id) else {
                    continue;
                };
                // A live controller took this one over for the pass.
                if handle.controller_override[slot].load(Ordering::Relaxed) == override_epoch
                    || handle.sent_controllers[slot].load(Ordering::Relaxed) == value
                {
                    continue;
                }
                if let Ok(mut instrument) = handle.instrument.try_lock_audio() {
                    if let Some(instrument) = instrument.as_mut() {
                        if slot == CONTROLLER_SLOTS - 1 {
                            instrument.pitch_bend(value);
                        } else {
                            instrument.control_change(slot as u8, value as u8);
                        }
                        handle.sent_controllers[slot].store(value, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

/// The routing graph for this block: the master fader ramp, every edge,
/// the rendering order, plugin-delay compensation, and cleared
/// incoming-routing accumulators.
fn plan_routing(
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    output: &[f32],
    clock: &BlockClock,
) {
    let BlockClock {
        frame_count,
        master,
        ..
    } = *clock;
    let n = tracks.len();
    routing_scratch.ensure_len(n);
    let RoutingScratch {
        out_edges,
        out_gains,
        direct_to_master,
        direct_to_master_gain,
        sidechain_order_edges,
        combined_edges,
        in_degree,
        queue,
        processed,
        order,
        own_latency,
        incoming_max_latency,
        effective_latency,
        compensation,
        master_gain_curve,
        last_master_gain,
        ..
    } = routing_scratch;
    master_gain_curve.resize(frame_count, 1.0);
    master_gain_curve.fill(1.0);
    *last_master_gain = ramp_gain(master_gain_curve, 0, 1, *last_master_gain, master);

    // Snapshot the routing graph as indices into `tracks`: any track can
    // feed any other, so rendering order is a topological sort.
    for (i, track) in tracks.iter().enumerate() {
        if let Some(targets) = track.route_targets.current() {
            for (target, gain) in targets.iter() {
                if let Some(j) = tracks.iter().position(|c| Arc::ptr_eq(c, target)) {
                    out_edges[i].push(j);
                    out_gains[i].push(*gain / 100.0);
                }
            }
        }
        direct_to_master[i] = track.routes_to_master.load(Ordering::Relaxed);
        direct_to_master_gain[i] = load_f32(&track.master_gain_bits) / 100.0;
    }

    // A sidechain tap needs the same "source before consumer" ordering
    // but must never join `out_edges`: those carry audio into the mix, a
    // sidechain only feeds a detector.
    for (i, track) in tracks.iter().enumerate() {
        track.effects.for_each_sidechain_source(|source_id| {
            if let Some(j) = tracks.iter().position(|t| t.id() == source_id) {
                sidechain_order_edges[j].push(i);
            }
        });
    }
    for i in 0..n {
        combined_edges[i].extend_from_slice(&out_edges[i]);
        combined_edges[i].extend_from_slice(&sidechain_order_edges[i]);
    }

    // Kahn's algorithm; anything left in a routing cycle is processed
    // last rather than hanging.
    for edges in combined_edges[..n].iter() {
        for &j in edges {
            in_degree[j] += 1;
        }
    }
    queue.extend((0..n).filter(|&i| in_degree[i] == 0));
    while let Some(i) = queue.pop_front() {
        if processed[i] {
            continue;
        }
        processed[i] = true;
        order.push(i);
        for &j in &combined_edges[i] {
            in_degree[j] = in_degree[j].saturating_sub(1);
            if in_degree[j] == 0 && !processed[j] {
                queue.push_back(j);
            }
        }
    }
    for (i, &done) in processed.iter().enumerate() {
        if !done {
            order.push(i);
        }
    }

    // Plugin-delay compensation, recomputed every block (cheap, scalar,
    // and needs no invalidation when a plugin's latency changes):
    // effective latency propagates along `out_edges` in topological
    // order, and every track is delayed by the global maximum minus
    // its own.
    for (i, track) in tracks.iter().enumerate() {
        own_latency[i] = track.instrument_latency() + track.effects.total_latency_samples();
    }
    compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        incoming_max_latency,
        effective_latency,
        compensation,
    );

    // Clear every incoming-routing accumulator; several tracks can feed
    // one.
    for track in tracks.iter() {
        if let Ok(mut received) = track.received_input.try_lock_ignore_poison() {
            if received.len() != output.len() {
                received.resize(output.len(), 0.0);
            } else {
                received.fill(0.0);
            }
        }
    }
}

/// Renders every track in `plan_routing`'s order: instrument, live
/// input, routed-in audio, inserts, fader/pan, compensation, meters, then
/// into master and the tracks it feeds.
fn render_tracks(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    scratch: &mut CallbackScratch,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let dropouts = &shared.dropouts;
    let CallbackScratch {
        track: track_scratch,
        // Reused sidechain-lookup scratch (see the closure below).
        sidechain: sidechain_scratch,
        // Reused live-input scratch (stereo-interleaved), see the bound-
        // input mixing step below.
        input: input_scratch,
        routing: routing_scratch,
        ..
    } = scratch;
    let RoutingScratch {
        out_edges,
        out_gains,
        direct_to_master,
        direct_to_master_gain,
        order,
        compensation,
        note_offs,
        note_ons,
        master_gain_curve,
        ..
    } = routing_scratch;
    let BlockClock {
        frame_count,
        live_timing,
        reset_generation,
        is_playing,
        tempo64,
        sr64,
        wrap_at,
        effective_base,
        transport,
        ..
    } = *clock;
    // Resolves a sidechain source id to that track's latest
    // `sidechain_tap`, copied into the caller-owned scratch (no
    // allocation). One scratch is enough: slots run strictly in
    // sequence, and the topological order guarantees the source's tap
    // for this block is already written.
    let mut sidechain_lookup = |source_id: u64, scratch: &mut Vec<f32>| -> bool {
        let Some(track) = tracks.iter().find(|t| t.id() == source_id) else {
            return false;
        };
        let Ok(tap) = track.sidechain_tap.try_lock_ignore_poison() else {
            return false;
        };
        if scratch.len() != tap.len() {
            scratch.resize(tap.len(), 0.0);
        }
        scratch.copy_from_slice(&tap);
        true
    };

    for &i in order.iter() {
        let track = &tracks[i];
        // A pending Stop/shutdown reset, acknowledged even by a muted
        // track or one without an instrument, so `reset_all_and_wait`
        // never waits on them. A busy instrument retries next block.
        if track.reset_applied.load(Ordering::Relaxed) != reset_generation {
            if let Ok(mut slot) = track.instrument.try_lock_audio() {
                if let Some(instrument) = slot.as_mut() {
                    track.apply_reset(instrument.as_mut());
                }
                track
                    .reset_applied
                    .store(reset_generation, Ordering::Release);
            }
        }
        if track.muted.load(Ordering::Relaxed) {
            // Not processed, but a save may be waiting on its plugins.
            track.deliver_requested_params();
            continue;
        }
        let in_gain = load_f32(&track.input_gain_bits) / 100.0;

        track_scratch.fill(0.0);

        // Instruments render regardless of transport so live input can be
        // monitored while stopped. Pan and fader apply further down, once.
        if let Ok(mut instrument) = track.instrument.try_lock_audio() {
            if let Some(instrument) = instrument.as_mut() {
                // Live input first (a held key, the test-note
                // button, a clip preview), regardless of transport.
                track.drain_live_events(instrument.as_mut(), &live_timing);
                // Piano-roll/sample-clip playback, sample-accurate:
                // every onset and note-off inside this block reaches
                // the instrument with its own frame offset
                // (`Instrument::note_on_at`/`note_off_at`).
                if is_playing {
                    schedule_block(
                        track,
                        instrument.as_mut(),
                        note_offs,
                        note_ons,
                        effective_base as i64,
                        frame_count,
                        wrap_at,
                        tempo64,
                        sr64,
                    );
                }
                let render_start = std::time::Instant::now();
                instrument.render(
                    track_scratch,
                    out_channels,
                    sample_rate,
                    in_gain,
                    in_gain,
                    &transport,
                );
                let budget_secs = frame_count as f64 / sample_rate.max(1) as f64;
                if budget_secs > 0.0 {
                    track.instrument_cpu_load.fetch_max(
                        (render_start.elapsed().as_secs_f64() / budget_secs * 100.0) as f32,
                    );
                }
            }
        } else {
            DropoutCounters::add(&dropouts.lost_instrument_lock, 1);
        }

        // Live external input (a bound Recording track, `plans/
        // 20260919.AudioInput.md`): mixed in on top of
        // whatever the hidden Sampler already rendered above, at the
        // same input-gain knob an Instrument track's own knob reads.
        // `try_lock` only, like every other per-block read here: a
        // miss is silence for this block, never a stall.
        if out_channels >= 2 {
            if let Some(input) = track.input.current() {
                if let Some(capture) = input.as_ref() {
                    let frames = track_scratch.len() / out_channels;
                    if input_scratch.len() < frames * 2 {
                        input_scratch.resize(frames * 2, 0.0);
                    }
                    let popped = capture.pop_monitor_stereo(&mut input_scratch[..frames * 2]);
                    for f in 0..popped {
                        track_scratch[f * out_channels] += input_scratch[f * 2] * in_gain;
                        track_scratch[f * out_channels + 1] += input_scratch[f * 2 + 1] * in_gain;
                    }
                }
            }
        }

        // Fold in what upstream tracks routed here (already scaled by each
        // edge's gain).
        if let Ok(received) = track.received_input.try_lock_ignore_poison() {
            if received.len() == track_scratch.len() {
                for (d, s) in track_scratch.iter_mut().zip(received.iter()) {
                    *d += *s;
                }
            }
        }

        // Insert effects run on the combined signal — post-gain,
        // pre-mix — before it's forwarded onward.
        let missed = track.effects.process(
            track_scratch,
            out_channels,
            sample_rate,
            &transport,
            effective_base,
            sidechain_scratch,
            &mut sidechain_lookup,
        );
        DropoutCounters::add(&dropouts.lost_effect_lock, missed);

        // Publish the post-effects, pre-fader signal for sidechain
        // consumers.
        if let Ok(mut tap) = track.sidechain_tap.try_lock_ignore_poison() {
            if tap.len() != track_scratch.len() {
                tap.resize(track_scratch.len(), 0.0);
            }
            tap.copy_from_slice(track_scratch);
        }

        // Fader/pan, applied once to the whole strip, ramped (see
        // `ramp_gain`).
        let out_gain = track.volume_control.value.get() / 100.0;
        let pan = (track.pan_control.value.get() / 100.0).clamp(0.0, 1.0);
        if out_channels >= 2 {
            let gain_l = out_gain * (1.0 - pan).sqrt();
            let gain_r = out_gain * pan.sqrt();
            let ended_l = ramp_gain(
                track_scratch,
                0,
                out_channels,
                load_f32(&track.last_gain_l_bits),
                gain_l,
            );
            let ended_r = ramp_gain(
                track_scratch,
                1,
                out_channels,
                load_f32(&track.last_gain_r_bits),
                gain_r,
            );
            store_f32(&track.last_gain_l_bits, ended_l);
            store_f32(&track.last_gain_r_bits, ended_r);
        } else {
            let ended = ramp_gain(
                track_scratch,
                0,
                1,
                load_f32(&track.last_gain_l_bits),
                out_gain,
            );
            store_f32(&track.last_gain_l_bits, ended);
        }

        // Plugin-delay compensation: delay this track's final output by
        // `compensation[i]` so it lines up with the slowest path.
        // `.max(1.0)` because `DelayLine::read` reads behind the latest
        // write; one sample on the slowest track is inaudible.
        if out_channels >= 2 {
            if let (Ok(mut delay_l), Ok(mut delay_r)) = (
                track.compensation_delay_l.try_lock_ignore_poison(),
                track.compensation_delay_r.try_lock_ignore_poison(),
            ) {
                let comp = (compensation[i] as f32).max(1.0);
                for frame in 0..(track_scratch.len() / out_channels) {
                    let base = frame * out_channels;
                    delay_l.write(track_scratch[base]);
                    delay_r.write(track_scratch[base + 1]);
                    track_scratch[base] = delay_l.read(comp);
                    track_scratch[base + 1] = delay_r.read(comp);
                }
            }
        }

        // The mixer's VU meter readings, post-fader, split by channel
        // (see `level_l_dbfs_bits`'s own doc comment). A mono output
        // device has no real right channel to read, so both meters
        // just read the same combined peak.
        if out_channels >= 2 {
            store_f32(
                &track.level_l_dbfs_bits,
                crate::metering::dbfs_peak_channel(track_scratch, 0, out_channels),
            );
            store_f32(
                &track.level_r_dbfs_bits,
                crate::metering::dbfs_peak_channel(track_scratch, 1, out_channels),
            );
        } else {
            let combined = crate::metering::dbfs_peak(track_scratch);
            store_f32(&track.level_l_dbfs_bits, combined);
            store_f32(&track.level_r_dbfs_bits, combined);
        }

        if direct_to_master[i] {
            let edge_gain = direct_to_master_gain[i];
            for (frame, &master_g) in master_gain_curve.iter().enumerate() {
                let g = master_g * edge_gain;
                let base = frame * out_channels;
                for o in 0..out_channels {
                    output[base + o] += track_scratch[base + o] * g;
                }
            }
        }
        for (k, &j) in out_edges[i].iter().enumerate() {
            let g = out_gains[i][k];
            if let Ok(mut received) = tracks[j].received_input.try_lock_ignore_poison() {
                if received.len() == track_scratch.len() {
                    for (d, s) in received.iter_mut().zip(track_scratch.iter()) {
                        *d += *s * g;
                    }
                }
            }
        }
    }
}

/// The master stage: inserts, pan, the oversampled hard clip, and the
/// master meters.
fn render_master(
    shared: &EngineShared,
    scratch: &mut CallbackScratch,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let EngineShared {
        master_effects,
        dropouts,
        master_pan,
        oversampling_factor,
        master_level_dbfs,
        master_level_l_dbfs,
        master_level_r_dbfs,
        master_level_lufs,
        master_level_dba,
        ..
    } = shared;
    let CallbackScratch {
        sidechain: sidechain_scratch,
        routing: routing_scratch,
        a_weighting: master_a_weighting,
        k_weighting: master_k_weighting,
        oversamplers,
        ..
    } = scratch;
    let master_a_weighting: &mut [crate::metering::AWeighting] = master_a_weighting;
    let master_k_weighting: &mut [crate::metering::KWeighting] = master_k_weighting;
    let oversamplers: &mut [crate::oversampling::ChannelOversampler] = oversamplers;
    let BlockClock {
        frame_count,
        effective_base,
        transport,
        ..
    } = *clock;
    // Master inserts, on the summed mix. No sidechain here: the per-track
    // taps live under the `tracks` lock already released above, and the
    // UI offers no sidechain picker on Master slots.
    let missed = master_effects.process(
        output,
        out_channels,
        sample_rate,
        &transport,
        effective_base,
        sidechain_scratch,
        &mut |_source_id, _scratch| false,
    );
    DropoutCounters::add(&dropouts.lost_effect_lock, missed);

    // Master pan, ramped (see `ramp_gain`).
    if out_channels >= 2 {
        let master_pan = (master_pan.get() / 100.0).clamp(0.0, 1.0);
        let mpan_l = (1.0 - master_pan).sqrt();
        let mpan_r = master_pan.sqrt();
        routing_scratch.last_master_pan_l = ramp_gain(
            output,
            0,
            out_channels,
            routing_scratch.last_master_pan_l,
            mpan_l,
        );
        routing_scratch.last_master_pan_r = ramp_gain(
            output,
            1,
            out_channels,
            routing_scratch.last_master_pan_r,
            mpan_r,
        );
    }

    // Hard clip: the final safety net. Oversampled so the clip's harmonics
    // don't fold back as aliasing (see `oversampling`).
    let oversampling_factor = oversampling_factor.load(Ordering::Relaxed);
    for (ch, sampler) in oversamplers.iter_mut().enumerate().take(out_channels) {
        sampler.process_clip_interleaved(output, ch, out_channels, oversampling_factor);
    }

    // Master VU reading, post-clip: combined (feeds the loudness chart)
    // and split by channel (feeds the Mixer's Pan/Gain VU discs -- see
    // `EngineShared::master_level_l_dbfs`'s doc comment).
    master_level_dbfs.set(crate::metering::dbfs_peak(output));
    if out_channels >= 2 {
        master_level_l_dbfs.set(crate::metering::dbfs_peak_channel(output, 0, out_channels));
        master_level_r_dbfs.set(crate::metering::dbfs_peak_channel(output, 1, out_channels));
    } else {
        let combined = crate::metering::dbfs_peak(output);
        master_level_l_dbfs.set(combined);
        master_level_r_dbfs.set(combined);
    }

    // Momentary LUFS/dB(A): each channel through its own weighting filter,
    // then the mean of the per-channel mean-squares (BS.1770).
    if out_channels > 0
        && frame_count > 0
        && master_a_weighting.len() == out_channels
        && master_k_weighting.len() == out_channels
    {
        let mut k_mean_sq_sum = 0.0f64;
        let mut a_mean_sq_sum = 0.0f64;
        for ch in 0..out_channels {
            let mut k_sum_sq = 0.0f64;
            let mut a_sum_sq = 0.0f64;
            for frame in 0..frame_count {
                let s = output[frame * out_channels + ch];
                let k = master_k_weighting[ch].process(s) as f64;
                k_sum_sq += k * k;
                let a = master_a_weighting[ch].process(s) as f64;
                a_sum_sq += a * a;
            }
            k_mean_sq_sum += k_sum_sq / frame_count as f64;
            a_mean_sq_sum += a_sum_sq / frame_count as f64;
        }
        let k_mean_sq = k_mean_sq_sum / out_channels as f64;
        let lufs = if k_mean_sq > 0.0 {
            (-0.691 + 10.0 * k_mean_sq.log10()) as f32
        } else {
            f32::NEG_INFINITY
        };
        master_level_lufs.set(lufs);

        let a_mean_sq = a_mean_sq_sum / out_channels as f64;
        let dba = if a_mean_sq > 0.0 {
            (10.0 * a_mean_sq.log10()) as f32
        } else {
            f32::NEG_INFINITY
        };
        master_level_dba.set(dba);
    }
}

/// 64 taps total. Offline, so cost is irrelevant; the width buys a sharp
/// cutoff (well under -80dB stopband) so downsampling doesn't alias.
const IMPORT_SINC_HALF_WIDTH: usize = 32;

/// Band-limited sample-rate conversion of an interleaved stereo buffer,
/// via `resampling::sinc_interpolate` — the same windowed-sinc kernel
/// the Sampler plays back with. When downsampling, the kernel's cutoff
/// is scaled to the *target* Nyquist so content above it is removed
/// rather than folded back (plain linear interpolation, which this
/// replaced, did no filtering at all).
#[cfg(test)]
pub(crate) fn resample_stereo_sinc(
    stereo_src: &[f32],
    src_rate: u32,
    target_rate: u32,
) -> Vec<f32> {
    let frame_count_src = stereo_src.len() / 2;
    let ratio = target_rate as f64 / src_rate as f64;
    let out_frames = ((frame_count_src as f64) * ratio).round() as usize;
    let left: Vec<f32> = stereo_src.iter().step_by(2).copied().collect();
    let right: Vec<f32> = stereo_src.iter().skip(1).step_by(2).copied().collect();
    let cutoff_scale = (ratio as f32).min(1.0);
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = i as f64 / ratio;
        out.push(resampling::sinc_interpolate(
            &left[..],
            pos,
            cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        out.push(resampling::sinc_interpolate(
            &right[..],
            pos,
            cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
    }
    out
}

/// How many source frames `load_audio_file_resampled_cancellable` feeds
/// the streaming resampler at a time (about a tenth of a second at
/// 44.1 kHz): the cancel-check granularity.
const RESAMPLE_CHUNK_FRAMES: usize = 4096;

/// `resample_stereo_sinc` for audio that arrives in chunks: keeps the
/// last `IMPORT_SINC_HALF_WIDTH` source frames as history and holds back
/// output positions whose kernel would reach past the frames received so
/// far, so the result is sample-for-sample what the whole-buffer
/// reference produces (`streaming_resampler_matches_the_whole_buffer_
/// reference`). `finish` flushes the held-back frames once the total
/// length is known.
pub(crate) struct StreamingResampler {
    /// Output frames per source frame.
    ratio: f64,
    cutoff_scale: f32,
    left: Vec<f32>,
    right: Vec<f32>,
    /// Source frames drained from the front of `left`/`right` so far;
    /// output frame `n` sits at source position `n / ratio - dropped`.
    dropped: usize,
    /// Source frames received so far, drained or not.
    received: usize,
    emitted: usize,
}

impl StreamingResampler {
    pub(crate) fn new(src_rate: u32, target_rate: u32) -> Self {
        let ratio = target_rate as f64 / src_rate as f64;
        Self {
            ratio,
            cutoff_scale: (ratio as f32).min(1.0),
            left: Vec::new(),
            right: Vec::new(),
            dropped: 0,
            received: 0,
            emitted: 0,
        }
    }

    /// Whether `src_rate == target_rate`, in which case a caller can skip
    /// the resampler and pass samples straight through.
    pub(crate) fn is_identity(&self) -> bool {
        self.ratio == 1.0
    }

    /// Feeds `stereo` (interleaved) in and appends every output frame
    /// that is now fully computable to `out`.
    pub(crate) fn push(&mut self, stereo: &[f32], out: &mut Vec<f32>) {
        for [l, r] in stereo.as_chunks::<2>().0 {
            self.left.push(*l);
            self.right.push(*r);
        }
        self.received += stereo.len() / 2;
        // A kernel centered at `pos` reads up to `floor(pos) + half_width`.
        let limit = self.left.len() as f64 - IMPORT_SINC_HALF_WIDTH as f64 - 1.0;
        while self.next_pos() <= limit {
            self.emit_one(out);
        }
        // Drop history no future kernel can reach.
        let keep_from = (self.next_pos().floor() as usize).saturating_sub(IMPORT_SINC_HALF_WIDTH);
        if keep_from > 0 {
            self.left.drain(..keep_from);
            self.right.drain(..keep_from);
            self.dropped += keep_from;
        }
    }

    /// Emits the frames `push` held back, up to the whole-buffer
    /// reference's own count for the total input length.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) {
        let total = (self.received as f64 * self.ratio).round() as usize;
        while self.emitted < total {
            self.emit_one(out);
        }
    }

    /// The next output frame's source position, in `left`/`right`'s
    /// current coordinates -- computed from the count, not accumulated,
    /// so it never drifts from the reference's `i / ratio`.
    fn next_pos(&self) -> f64 {
        self.emitted as f64 / self.ratio - self.dropped as f64
    }

    fn emit_one(&mut self, out: &mut Vec<f32>) {
        let pos = self.next_pos();
        out.push(resampling::sinc_interpolate(
            &self.left[..],
            pos,
            self.cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        out.push(resampling::sinc_interpolate(
            &self.right[..],
            pos,
            self.cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        self.emitted += 1;
    }
}

/// An open audio file being decoded a packet at a time (any format
/// `symphonia` supports, see the feature list in `Cargo.toml`), yielding
/// interleaved stereo at the file's own rate. `decode_audio_file` is this
/// run to the end; the streaming preview (`sample_preview.rs`) pulls
/// chunks as playback needs them.
pub(crate) struct AudioFileDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    /// Known once the first packet has decoded (a container may not say
    /// up front); `sample_rate()` falls back to the track's own header.
    sample_rate: Option<u32>,
    header_sample_rate: Option<u32>,
    /// Same two-stage shape as `sample_rate`/`header_sample_rate`:
    /// `channels()` is the source track's real channel count (not the
    /// 2-channel shape `next_chunk` always hands back), used by
    /// `waveform_overview.rs` to know whether a file is mono.
    channels: Option<u16>,
    header_channels: Option<u16>,
    /// The container's own frame count, when it says one up front (WAV/
    /// AIFF/MP4 do; a plain MP3/OGG stream usually doesn't) -- lets a
    /// caller get a file's duration without decoding it at all.
    frame_count: Option<u64>,
}

impl AudioFileDecoder {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
        use symphonia::core::formats::FormatOptions;
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;
        use symphonia::core::probe::Hint;

        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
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
        let format = probed.format;

        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("no supported audio track found in this file")?;
        let track_id = track.id;
        let header_sample_rate = track.codec_params.sample_rate;
        let header_channels = track.codec_params.channels.map(|c| c.count() as u16);
        let frame_count = track.codec_params.n_frames;
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate: None,
            header_sample_rate,
            channels: None,
            header_channels,
            frame_count,
        })
    }

    /// The file's own rate, once known (see the field's doc comment).
    pub(crate) fn sample_rate(&self) -> Option<u32> {
        self.sample_rate.or(self.header_sample_rate)
    }

    /// The file's own channel count, once known (see the field's doc
    /// comment) -- 1 for mono, 2+ for anything `next_chunk` reduces to
    /// stereo.
    pub(crate) fn channels(&self) -> Option<u16> {
        self.channels.or(self.header_channels)
    }

    /// The container's own reported frame count, if it has one (see the
    /// field's doc comment); `None` when only a full decode would know.
    pub(crate) fn frame_count(&self) -> Option<u64> {
        self.frame_count
    }

    /// The next packet's worth of interleaved stereo frames; `Ok(None)`
    /// at the end of the file.
    pub(crate) fn next_chunk(&mut self) -> Result<Option<Vec<f32>>, String> {
        use symphonia::core::audio::SampleBuffer;
        use symphonia::core::errors::Error as SymphoniaError;

        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                // A truncated trailing packet and a clean end of stream
                // both surface as an IO error; keep what was decoded.
                Err(SymphoniaError::IoError(_)) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                // A single bad packet mid-stream shouldn't sink an
                // otherwise-decodable file.
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(e) => return Err(e.to_string()),
            };
            let spec = *decoded.spec();
            self.sample_rate.get_or_insert(spec.rate);
            self.channels.get_or_insert(spec.channels.count() as u16);
            let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            sample_buf.copy_interleaved_ref(decoded);
            let samples = sample_buf.samples();
            let channels = spec.channels.count().max(1);
            let mut stereo = Vec::with_capacity(samples.len() / channels * 2);
            for frame in samples.chunks(channels) {
                let (l, r) = if channels == 1 {
                    (frame[0], frame[0])
                } else {
                    (frame[0], frame[1])
                };
                stereo.push(l);
                stereo.push(r);
            }
            return Ok(Some(stereo));
        }
    }
}

/// Decodes a whole file to interleaved stereo plus its native rate.
pub(crate) fn decode_audio_file(path: &Path) -> Result<(Vec<f32>, u32), String> {
    decode_audio_file_cancellable(path, None)
}

/// `decode_audio_file` that gives up (with an error) as soon as `cancel`
/// reads true between packets, so a background decode the user no
/// longer wants stops within one packet.
pub(crate) fn decode_audio_file_cancellable(
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<f32>, u32), String> {
    let mut decoder = AudioFileDecoder::open(path)?;
    let mut stereo_src: Vec<f32> = Vec::new();
    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(DECODE_CANCELLED.to_string());
        }
        stereo_src.extend_from_slice(&chunk);
    }
    let src_rate = decoder
        .sample_rate()
        .ok_or("file contained no decodable audio")?;
    Ok((stereo_src, src_rate))
}

/// The error text a cancelled decode returns; callers that cancelled on
/// purpose match on it to stay quiet.
pub(crate) const DECODE_CANCELLED: &str = "decode cancelled";

/// Loads any supported audio file as stereo at `target_sample_rate`
/// (band-limited sinc conversion) so the callback never resamples.
pub fn load_audio_file_resampled(
    path: &Path,
    target_sample_rate: u32,
) -> Result<Arc<AudioBuffer>, String> {
    load_audio_file_resampled_cancellable(path, target_sample_rate, None)
}

/// `load_audio_file_resampled` that checks `cancel` between decode
/// packets and between resampler chunks; see `decode_audio_file_cancellable`.
pub fn load_audio_file_resampled_cancellable(
    path: &Path,
    target_sample_rate: u32,
    cancel: Option<&AtomicBool>,
) -> Result<Arc<AudioBuffer>, String> {
    let (stereo_src, src_rate) = decode_audio_file_cancellable(path, cancel)?;
    let frame_count_src = stereo_src.len() / 2;

    let resampled = if src_rate == target_sample_rate || frame_count_src == 0 {
        stereo_src
    } else {
        // Chunked through the streaming resampler so a cancel lands
        // between chunks rather than after the whole file.
        let mut resampler = StreamingResampler::new(src_rate, target_sample_rate);
        let mut out = Vec::with_capacity(
            (frame_count_src as f64 * target_sample_rate as f64 / src_rate as f64) as usize * 2 + 2,
        );
        for chunk in stereo_src.chunks(RESAMPLE_CHUNK_FRAMES * 2) {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(DECODE_CANCELLED.to_string());
            }
            resampler.push(chunk, &mut out);
        }
        resampler.finish(&mut out);
        out
    };

    let frames = resampled.len() / 2;
    Ok(Arc::new(AudioBuffer {
        samples: resampled,
        frames,
    }))
}

/// Writes stereo f32 as a plain 44-byte-header IEEE-float WAV.
/// Hand-rolled: one call site, no dependency worth it.
pub(crate) fn write_wav_stereo_f32(
    path: &Path,
    sample_rate: u32,
    interleaved: &[f32],
) -> std::io::Result<()> {
    use std::io::Write;
    let channels: u16 = 2;
    let bits_per_sample: u16 = 32;
    let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
    let block_align = channels * (bits_per_sample / 8);
    let data_size = (interleaved.len() * 4) as u32;
    let file = std::fs::File::create(path)?;
    let mut w = std::io::BufWriter::new(file);
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + data_size).to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&3u16.to_le_bytes())?; // IEEE float
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&bits_per_sample.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_size.to_le_bytes())?;
    for &s in interleaved {
        w.write_all(&s.to_le_bytes())?;
    }
    w.flush()
}

/// `test_fixtures/` holds one self-generated tone in every supported
/// format (no third-party audio, so it's committed).
#[cfg(test)]
mod multi_format_decode_tests {
    use super::*;

    fn fixture(name: &str) -> String {
        concat!(env!("CARGO_MANIFEST_DIR"), "/test_fixtures/").to_string() + name
    }

    fn assert_decodes_to_real_audio(name: &str) {
        let buf = load_audio_file_resampled(Path::new(&fixture(name)), 48000)
            .unwrap_or_else(|e| panic!("{name} failed to decode: {e}"));
        assert!(buf.frames > 0, "{name}: decoded zero frames");
        let energy: f32 = buf.samples.iter().map(|s| s.abs()).sum();
        assert!(energy > 0.0, "{name}: decoded silence");
    }

    #[test]
    fn decodes_wav() {
        assert_decodes_to_real_audio("tone.wav");
    }
    #[test]
    fn decodes_flac() {
        assert_decodes_to_real_audio("tone.flac");
    }
    #[test]
    fn decodes_mp3() {
        assert_decodes_to_real_audio("tone.mp3");
    }
    #[test]
    fn decodes_ogg_vorbis() {
        assert_decodes_to_real_audio("tone.ogg");
    }
    #[test]
    fn decodes_aac_m4a() {
        assert_decodes_to_real_audio("tone.m4a");
    }
    #[test]
    fn decodes_aiff() {
        assert_decodes_to_real_audio("tone.aiff");
    }

    fn stereo_tone(freq_hz: f64, sample_rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = (2.0 * std::f64::consts::PI * freq_hz * i as f64 / sample_rate as f64).sin()
                    as f32;
                [s, s]
            })
            .collect()
    }

    fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
    }

    #[test]
    fn downsampling_removes_content_above_the_target_nyquist_instead_of_aliasing() {
        // A 30kHz tone at 96kHz is inaudible; naively decimated to 48kHz
        // it would fold back to an audible 18kHz alias at full level.
        let above = stereo_tone(30_000.0, 96_000, 9600);
        let out = resample_stereo_sinc(&above, 96_000, 48_000);
        assert_eq!(out.len(), 4800 * 2);
        let interior = &out[1000..out.len() - 1000];
        assert!(
            rms(interior) < 0.02,
            "30kHz content should be removed, got rms {}",
            rms(interior)
        );
    }

    #[test]
    fn resampling_preserves_an_in_band_tone_at_unity_gain() {
        let tone = stereo_tone(1_000.0, 44_100, 8820);
        let out = resample_stereo_sinc(&tone, 44_100, 48_000);
        assert_eq!(out.len(), 9600 * 2);
        let interior = &out[1000..out.len() - 1000];
        let expected = 1.0 / 2f32.sqrt();
        assert!(
            (rms(interior) - expected).abs() < 0.01,
            "1kHz tone should pass at unity, got rms {}",
            rms(interior)
        );
    }

    /// The chunked resampler behind `load_audio_file_resampled` and the
    /// streamed preview must produce what the whole-buffer reference
    /// does, whatever chunk size the input arrives in.
    #[test]
    fn streaming_resampler_matches_the_whole_buffer_reference() {
        let src_rate = 44_100u32;
        let frames = 8_000usize;
        let tone: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let t = i as f32 / src_rate as f32;
                let l = (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
                let r = (2.0 * std::f32::consts::PI * 330.0 * t).sin() * 0.5;
                [l, r]
            })
            .collect();
        let reference = resample_stereo_sinc(&tone, src_rate, 48_000);
        for chunk_frames in [1usize, 7, 1000, 4096, frames] {
            let mut streaming = StreamingResampler::new(src_rate, 48_000);
            let mut out = Vec::new();
            for chunk in tone.chunks(chunk_frames * 2) {
                streaming.push(chunk, &mut out);
            }
            streaming.finish(&mut out);
            assert_eq!(
                out.len(),
                reference.len(),
                "chunk={chunk_frames}: length differs"
            );
            let max_diff = out
                .iter()
                .zip(&reference)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(max_diff < 1e-4, "chunk={chunk_frames}: max diff {max_diff}");
        }
    }

    #[test]
    fn write_wav_stereo_f32_round_trips_through_decode_audio_file() {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_write_wav_{}.wav",
            std::process::id()
        ));
        let interleaved: Vec<f32> = vec![0.0, 0.0, 0.5, -0.5, -1.0, 1.0, 0.25, -0.25];
        write_wav_stereo_f32(&path, 44100, &interleaved).expect("write_wav_stereo_f32 failed");

        let (decoded, sample_rate) =
            decode_audio_file(&path).expect("decode_audio_file failed to read it back");
        assert_eq!(sample_rate, 44100);
        assert_eq!(decoded.len(), interleaved.len());
        for (a, b) in decoded.iter().zip(interleaved.iter()) {
            assert!((a - b).abs() < 1e-6, "expected {b}, got {a}");
        }

        std::fs::remove_file(&path).ok();
    }
}

/// Calls `mix_callback` directly with fabricated tracks and trivial
/// instruments — no plugin or device needed.
#[cfg(test)]
mod bus_routing_tests;
